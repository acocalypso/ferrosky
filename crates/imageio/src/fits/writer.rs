// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Streaming FITS writer: 16-bit unsigned data as `BITPIX=16` + `BZERO=32768`, converted
//! and written through a single 1 MiB scratch buffer (no second full-frame copy).

#![allow(
    clippy::many_single_char_names,
    clippy::trivially_copy_pass_by_ref,
    clippy::chunks_exact_to_as_chunks
)]

use super::BLOCK;
use super::header::{encode_header, fits_header_cards};
use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::ImageMetadata;
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// Chunk size for streaming pixel data.
const CHUNK: usize = 1 << 20;

/// Options for [`write_fits`].
#[derive(Clone, Copy, Debug, Default)]
pub struct FitsWriteOptions {
    /// `fsync` the file before the atomic rename.
    pub sync: bool,
}

fn check(frame: &RawFrame) -> io::Result<()> {
    let expected = u64::from(frame.width) * u64::from(frame.height);
    if frame.pixels.len() as u64 != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "pixel count {} != {}x{}",
                frame.pixels.len(),
                frame.width,
                frame.height
            ),
        ));
    }
    Ok(())
}

/// Write header, big-endian biased pixels and zero padding. Returns total bytes written.
fn stream(w: &mut impl Write, frame: &RawFrame, meta: &ImageMetadata) -> io::Result<u64> {
    check(frame)?;
    let header = encode_header(&fits_header_cards(frame, meta));
    w.write_all(&header)?;
    let mut total = header.len() as u64;

    let mut buf = vec![0u8; CHUNK];
    for px in frame.pixels.chunks(CHUNK / 2) {
        let out = &mut buf[..px.len() * 2];
        for (dst, &p) in out.chunks_exact_mut(2).zip(px) {
            dst.copy_from_slice(&(p ^ 0x8000).to_be_bytes());
        }
        w.write_all(out)?;
        total += out.len() as u64;
    }
    let rem = (total % BLOCK as u64) as usize;
    if rem != 0 {
        let pad = BLOCK - rem;
        buf[..pad].fill(0);
        w.write_all(&buf[..pad])?;
        total += pad as u64;
    }
    Ok(total)
}

/// Write a FITS image to any writer (used for on-the-fly `/file` of unsaved images).
/// Returns the number of bytes written.
pub fn write_fits_to(
    w: &mut impl Write,
    frame: &RawFrame,
    meta: &ImageMetadata,
) -> io::Result<u64> {
    stream(w, frame, meta)
}

/// Write `frame` to `path` atomically through a sibling `.part` file. An error discards the
/// partial output and preserves any existing file at `path`. Returns the file size.
pub fn write_fits(
    path: &Path,
    frame: &RawFrame,
    meta: &ImageMetadata,
    opts: &FitsWriteOptions,
) -> io::Result<u64> {
    write_atomic(path, frame, meta, opts, |f| f)
}

/// Shared implementation; `wrap` lets tests inject a failing writer.
pub(crate) fn write_atomic<W: Write>(
    path: &Path,
    frame: &RawFrame,
    meta: &ImageMetadata,
    opts: &FitsWriteOptions,
    wrap: impl FnOnce(File) -> W,
) -> io::Result<u64> {
    check(frame)?;
    crate::write_atomic(path, opts.sync, |file| {
        let mut w = wrap(file);
        let n = stream(&mut w, frame, meta)?;
        w.flush()?;
        Ok(n)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::{Pixels, SensorType};
    use ferrosky_core::fsx::part_path;

    pub(crate) fn frame(w: u32, h: u32) -> RawFrame {
        let px: Vec<u16> = (0..w * h)
            .map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as u16)
            .collect();
        RawFrame {
            width: w,
            height: h,
            bit_depth: 16,
            pixels: Pixels::from_vec(px),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: std::time::Duration::from_secs(1),
        }
    }

    struct FailAfter(File, usize);
    impl Write for FailAfter {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.1 == 0 {
                return Err(io::Error::other("disk full"));
            }
            let n = b.len().min(self.1);
            self.1 -= n;
            self.0.write(&b[..n])
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    #[test]
    fn interrupted_write_leaves_no_final_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.fits");
        let f = frame(64, 64);
        let r = write_atomic(
            &p,
            &f,
            &ImageMetadata::default(),
            &FitsWriteOptions::default(),
            |file| FailAfter(file, 5000),
        );
        assert!(r.is_err());
        assert!(!p.exists());
        assert!(!part_path(&p).exists());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[test]
    fn overlapping_failed_write_leaves_the_complete_image() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overlap.fits");
        let frame = frame(64, 64);
        let meta = ImageMetadata::default();
        let options = FitsWriteOptions::default();

        let result = write_atomic(&path, &frame, &meta, &options, |file| {
            write_fits(&path, &frame, &meta, &options).unwrap();
            FailAfter(file, 5000)
        });
        assert!(result.is_err());
        let (saved, _) =
            super::super::read_fits(&path, &ferrosky_core::frame::FramePool::new(1)).unwrap();
        assert_eq!(&*saved.pixels, &*frame.pixels);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn size_mismatch_is_rejected() {
        let mut f = frame(4, 4);
        f.width = 5;
        let mut sink = Vec::new();
        assert!(write_fits_to(&mut sink, &f, &ImageMetadata::default()).is_err());
    }

    #[test]
    fn file_and_stream_output_match() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub/b.fits");
        let f = frame(33, 17);
        let m = ImageMetadata::default();
        let n = write_fits(&p, &f, &m, &FitsWriteOptions { sync: true }).unwrap();
        let mut v = Vec::new();
        let n2 = write_fits_to(&mut v, &f, &m).unwrap();
        assert_eq!(n, n2);
        assert_eq!(n % 2880, 0);
        assert_eq!(std::fs::metadata(&p).unwrap().len(), n);
        assert_eq!(v.len() as u64, n);
    }
}
