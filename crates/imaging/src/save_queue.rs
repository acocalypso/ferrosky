// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded save queue. A slot is reserved *before* the exposure starts, so a slow disk
//! back-pressures the next capture instead of piling frames up in memory.

use crate::capture::CapturedImage;
use crate::error::ImagingError;
use ferrosky_core::CancellationToken;
use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::ImageMetadata;
use ferrosky_imageio::{
    FitsCompression, FitsWriteOptions, XisfWriteOptions, write_compressed_fits, write_fits,
    write_tiff, write_xisf,
};
use ferrosky_profile::FileFormat;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use uuid::Uuid;

/// Writes one frame to `path` atomically (blocking). Replaceable for tests.
pub trait FrameWriter: Send + Sync + 'static {
    /// Write the frame; returns the file size.
    fn write(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        format: FileFormat,
    ) -> io::Result<u64>;

    /// Write a tiled FITS frame; returns the file size.
    fn write_compressed_fits(
        &self,
        _path: &Path,
        _frame: &RawFrame,
        _meta: &ImageMetadata,
        _compression: FitsCompression,
    ) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "FITS compression is unavailable for this writer",
        ))
    }
    /// Write an XISF frame using the configured attachment options.
    fn write_xisf(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        options: XisfWriteOptions,
    ) -> io::Result<u64> {
        if options == XisfWriteOptions::default() {
            self.write(path, frame, meta, FileFormat::Xisf)
        } else {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "XISF options are unavailable for this writer",
            ))
        }
    }
}

/// Built-in FITS, XISF and TIFF writer (`.part` then rename).
#[derive(Copy, Clone, Debug, Default)]
pub struct FitsFrameWriter {
    /// `fsync` before the rename.
    pub sync: bool,
}

impl FrameWriter for FitsFrameWriter {
    fn write(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        format: FileFormat,
    ) -> io::Result<u64> {
        match format {
            FileFormat::Fits => {
                write_fits(path, frame, meta, &FitsWriteOptions { sync: self.sync })
            }
            FileFormat::Tiff => write_tiff(path, frame, self.sync),
            FileFormat::Xisf => self.write_xisf(path, frame, meta, XisfWriteOptions::default()),
        }
    }

    fn write_compressed_fits(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        compression: FitsCompression,
    ) -> io::Result<u64> {
        write_compressed_fits(
            path,
            frame,
            meta,
            compression,
            &FitsWriteOptions { sync: self.sync },
        )
    }
    fn write_xisf(
        &self,
        path: &Path,
        frame: &RawFrame,
        meta: &ImageMetadata,
        options: XisfWriteOptions,
    ) -> io::Result<u64> {
        write_xisf(
            path,
            frame,
            meta,
            &XisfWriteOptions {
                sync: self.sync,
                ..options
            },
        )
    }
}

/// A reserved queue slot; releasing it (drop) frees the slot.
#[derive(Debug)]
pub struct SavePermit(#[allow(dead_code)] OwnedSemaphorePermit);

/// Work item for the save worker.
pub struct SaveJob {
    /// Image id.
    pub id: Uuid,
    /// The frame and metadata.
    pub image: Arc<CapturedImage>,
    /// Folder of the profile, if it names one. The worker looks whether it can be used.
    pub directory: Option<PathBuf>,
    /// Wanted path below the folder, without extension.
    pub relative: String,
    /// Format.
    pub format: FileFormat,
    /// Compression selected for a FITS capture.
    pub fits_compression: Option<FitsCompression>,
    /// XISF options from the captured profile.
    pub xisf_options: XisfWriteOptions,
    /// Wait until the disk has really written the file.
    pub sync: bool,
    /// Held until the file is written (or the job is dropped).
    pub permit: SavePermit,
}

/// The queue's bounded capacity accounting plus the channel to the worker.
pub struct SaveQueue {
    sem: Arc<Semaphore>,
    capacity: AtomicUsize,
    tx: mpsc::UnboundedSender<SaveJob>,
}

impl SaveQueue {
    /// Create a queue of `capacity` (at least 1) slots and the receiver for the worker.
    #[must_use]
    pub fn new(capacity: usize) -> (Self, mpsc::UnboundedReceiver<SaveJob>) {
        let capacity = capacity.max(1);
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                sem: Arc::new(Semaphore::new(capacity)),
                capacity: AtomicUsize::new(capacity),
                tx,
            },
            rx,
        )
    }

    /// Slot count.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity.load(Ordering::Relaxed)
    }

    /// Slots in use (waiting or being written).
    #[must_use]
    pub fn len(&self) -> usize {
        self.capacity().saturating_sub(self.sem.available_permits())
    }

    /// True when no slot is in use.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Increase the capacity (shrinking applies on restart).
    pub fn grow_to(&self, capacity: usize) {
        let cur = self.capacity.load(Ordering::Relaxed);
        if capacity > cur {
            self.sem.add_permits(capacity - cur);
            self.capacity.store(capacity, Ordering::Relaxed);
        }
    }

    /// Wait for a free slot (the back-pressure point). Cancellable.
    pub async fn reserve(&self, ct: &CancellationToken) -> Result<SavePermit, ImagingError> {
        tokio::select! {
            () = ct.cancelled() => Err(ImagingError::Cancelled),
            p = self.sem.clone().acquire_owned() => p
                .map(SavePermit)
                .map_err(|_| ImagingError::Internal("save queue closed".into())),
        }
    }

    /// Hand a job (holding a reserved slot) to the worker.
    pub fn submit(&self, job: SaveJob) {
        // The worker only goes away at shutdown; dropping the job frees its slot.
        let _ = self.tx.send(job);
    }

    /// Wait until every slot is free (all queued frames written or failed).
    pub async fn flush(&self) {
        let n = u32::try_from(self.capacity()).unwrap_or(u32::MAX);
        if let Ok(p) = self.sem.acquire_many(n).await {
            drop(p);
        }
    }
}

/// First of `rel.ext`, `rel_1.ext`, `rel_2.ext`... that does not exist under `base`.
/// Returns the relative path including the extension.
#[must_use]
pub fn unique_relative(base: &Path, rel: &str, ext: &str) -> String {
    let first = format!("{rel}.{ext}");
    if !base.join(&first).exists() {
        return first;
    }
    (1u32..=100_000)
        .map(|n| format!("{rel}_{n}.{ext}"))
        .find(|c| !base.join(c).exists())
        .unwrap_or(first)
}
