// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! [`ImagingService`]: capture orchestration, catalog, save worker and previews.

use crate::capture::{
    CameraSlot, CaptureProgress, CaptureRequest, CaptureStage, CapturedImage, ImagingEvent,
    ImagingState, LiveViewFrame,
};
use crate::error::ImagingError;
use crate::folder::{DriveFolder, FolderSource, PictureFolder, PictureFolders};
use crate::gate::CaptureGate;
use crate::history::{ImageCatalog, ImageRecord, ImageStarMetrics, StoredFile};
use crate::metadata::{self, Snapshot};
use crate::naming::{self, NameContext};
use crate::prepare::{
    self, DEFAULT_CACHE_BYTES, PreviewCache, PreviewParams, Rendered, compute_stats,
};
use crate::save_queue::{FitsFrameWriter, FrameWriter, SaveJob, SaveQueue, unique_relative};
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::clock::{Clock, SystemClock};
use ferrosky_core::coords::PierSide;
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::meta::{GenericHeader, ImageMeta, ImageMetadata, ImageType, RmsMeta};
use ferrosky_equipment::{
    CameraConfig, CameraHandle, DeviceManager, ExposureRequest, FilterWheelHandle, FocuserHandle,
    MountHandle, RotatorHandle, WeatherHandle,
};
use ferrosky_image::{
    StretchParams, aberration,
    stars::{StarAnalysis, detect_frame},
};
use ferrosky_imageio::{
    FitsCompression, XisfChecksum, XisfCompression, XisfWriteOptions, read_fits, read_tiff,
    read_xisf,
};
use ferrosky_profile::FitsCompression as ProfileFitsCompression;
use ferrosky_profile::{FileFormat, Profile, ProfileStore, Settings};
use ferrosky_profile::{
    XisfChecksum as ProfileXisfChecksum, XisfCompression as ProfileXisfCompression, XisfSettings,
};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::Instant;
use uuid::Uuid;

/// Source of connected device handles. Implemented for [`DeviceManager`]; tests supply their own.
pub trait EquipmentSource: Send + Sync + 'static {
    /// The imaging camera.
    fn camera(&self) -> Option<CameraHandle>;
    /// The guide camera.
    fn guide_camera(&self) -> Option<CameraHandle>;
    /// The mount.
    fn mount(&self) -> Option<MountHandle>;
    /// The focuser.
    fn focuser(&self) -> Option<FocuserHandle>;
    /// The filter wheel.
    fn filter_wheel(&self) -> Option<FilterWheelHandle>;
    /// The rotator, when available.
    fn rotator(&self) -> Option<RotatorHandle> {
        None
    }
    /// The weather device, when available.
    fn weather(&self) -> Option<WeatherHandle> {
        None
    }
}

impl EquipmentSource for DeviceManager {
    fn camera(&self) -> Option<CameraHandle> {
        DeviceManager::camera(self)
    }
    fn guide_camera(&self) -> Option<CameraHandle> {
        DeviceManager::guide_camera(self)
    }
    fn mount(&self) -> Option<MountHandle> {
        DeviceManager::mount(self)
    }
    fn focuser(&self) -> Option<FocuserHandle> {
        DeviceManager::focuser(self)
    }
    fn filter_wheel(&self) -> Option<FilterWheelHandle> {
        DeviceManager::filter_wheel(self)
    }
    fn rotator(&self) -> Option<RotatorHandle> {
        DeviceManager::rotator(self)
    }
    fn weather(&self) -> Option<WeatherHandle> {
        DeviceManager::weather(self)
    }
}

/// An exposure announced to the capture gate; the gate hears when it ends, however it ends.
struct AnnouncedExposure {
    gate: Arc<dyn CaptureGate>,
    interrupt: CancellationToken,
}

impl Drop for AnnouncedExposure {
    fn drop(&mut self) {
        // Stop whatever listens for the interrupt, then tell the gate the exposure is over.
        self.interrupt.cancel();
        self.gate.exposure_ended();
    }
}

/// Supplies the guider RMS window for the metadata of the frame being captured.
pub type GuiderRmsFn =
    Arc<dyn Fn(jiff::Timestamp, jiff::Timestamp) -> Option<RmsMeta> + Send + Sync>;

/// Supplies extra header cards (`FSKINST`, `FSKGRP`, ...) for the exposure that ran from the
/// first timestamp to the second. Called once per frame, so it must be O(1).
pub type ExtraHeadersFn =
    Arc<dyn Fn(jiff::Timestamp, jiff::Timestamp) -> Vec<GenericHeader> + Send + Sync>;

/// Star lists kept for the viewer and the tilt inspector, at most 200 KB each.
const MEASURED_IMAGES: usize = 8;

/// Construction parameters.
pub struct ImagingDeps {
    /// Device handles.
    pub equipment: Arc<dyn EquipmentSource>,
    /// Settings (imaging directory, name templates, queue length, preview defaults).
    pub profiles: Arc<ProfileStore>,
    /// Time source (zone for local-time name tokens, fallback exposure start).
    pub clock: Arc<dyn Clock>,
    /// Pool used when frames are read back from disk.
    pub frame_pool: FramePool,
    /// Images directory used when `imaging.directory` is unset.
    pub images_dir: PathBuf,
    /// Folder on a USB drive that is used while one is attached and the profile names no folder.
    pub drive: Option<DriveFolder>,
    /// Event sink.
    pub emitter: Emitter<ImagingEvent>,
    /// File writer.
    pub writer: Arc<dyn FrameWriter>,
}

impl ImagingDeps {
    /// Defaults: system clock, 3-frame pool, no event sink, FITS writer.
    #[must_use]
    pub fn new(
        equipment: Arc<dyn EquipmentSource>,
        profiles: Arc<ProfileStore>,
        images_dir: PathBuf,
    ) -> Self {
        Self {
            equipment,
            profiles,
            clock: Arc::new(SystemClock),
            frame_pool: FramePool::new(3),
            images_dir,
            drive: None,
            emitter: Emitter::noop(),
            writer: Arc::new(FitsFrameWriter::default()),
        }
    }
}

#[derive(Default)]
struct MemFrames {
    recent: VecDeque<Arc<CapturedImage>>,
    weak: HashMap<Uuid, Weak<CapturedImage>>,
}

impl MemFrames {
    fn insert_recent(&mut self, img: Arc<CapturedImage>) {
        self.weak.retain(|_, w| w.strong_count() > 0);
        self.weak.insert(img.id(), Arc::downgrade(&img));
        self.recent.push_back(img);
        while self.recent.len() > 2 {
            self.recent.pop_front();
        }
    }
    fn get(&self, id: Uuid) -> Option<Arc<CapturedImage>> {
        self.weak.get(&id).and_then(Weak::upgrade)
    }
    fn remove(&mut self, id: Uuid) {
        self.weak.remove(&id);
        self.recent.retain(|i| i.id() != id);
    }
}

struct Inner {
    equipment: Arc<dyn EquipmentSource>,
    profiles: Arc<ProfileStore>,
    clock: Arc<dyn Clock>,
    started_at: jiff::Timestamp,
    pool: FramePool,
    folders: PictureFolders,
    emitter: Emitter<ImagingEvent>,
    writer: Arc<dyn FrameWriter>,
    catalog: ImageCatalog,
    mem: Mutex<MemFrames>,
    guide_frame: Mutex<Option<Arc<CapturedImage>>>,
    queue: SaveQueue,
    previews: PreviewCache,
    state_tx: watch::Sender<ImagingState>,
    cam_locks: [Arc<Semaphore>; 2],
    live_previews: [Mutex<Option<(LiveViewFrame, Rendered)>>; 2],
    prepare_slots: Arc<Semaphore>,
    /// One star analysis on request at a time, so looking at pictures never slows down a capture.
    measure_slot: Arc<Semaphore>,
    measured: Mutex<VecDeque<(Uuid, Arc<StarAnalysis>)>>,
    counters: Mutex<HashMap<String, u32>>,
    /// Frames in a row that could not be saved.
    save_failures: AtomicUsize,
    busy: AtomicUsize,
    current_job: Mutex<Option<Uuid>>,
    last_image: Mutex<Option<Uuid>>,
    guider_rms: Mutex<Option<GuiderRmsFn>>,
    extra_headers: Mutex<Option<ExtraHeadersFn>>,
    gate: Mutex<Option<Arc<dyn CaptureGate>>>,
    rotated_side: Mutex<Option<PierSide>>,
}

impl Inner {
    fn publish_state(&self) {
        let st = ImagingState {
            busy: self.busy.load(Ordering::Relaxed) > 0,
            current_job: *self.current_job.lock(),
            last_image: *self.last_image.lock(),
            save_queue_len: self.queue.len(),
            save_queue_capacity: self.queue.capacity(),
        };
        self.state_tx.send_if_modified(|s| {
            if *s == st {
                false
            } else {
                *s = st;
                true
            }
        });
    }
}

struct BusyGuard(Arc<Inner>);

impl BusyGuard {
    fn new(inner: Arc<Inner>, job: Option<Uuid>) -> Self {
        inner.busy.fetch_add(1, Ordering::Relaxed);
        if job.is_some() {
            *inner.current_job.lock() = job;
        }
        inner.publish_state();
        Self(inner)
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        if self.0.busy.fetch_sub(1, Ordering::Relaxed) == 1 {
            *self.0.current_job.lock() = None;
        }
        self.0.publish_state();
    }
}

/// The imaging service. Cheap to clone.
#[derive(Clone)]
pub struct ImagingService {
    inner: Arc<Inner>,
}

impl ImagingService {
    /// Create the service and start its save worker on the current tokio runtime.
    #[must_use]
    pub fn new(deps: ImagingDeps) -> Self {
        let settings = deps.profiles.active().settings.imaging.save_queue_length;
        let (queue, rx) = SaveQueue::new(usize::from(settings));
        let (state_tx, _) = watch::channel(ImagingState {
            save_queue_capacity: queue.capacity(),
            ..ImagingState::default()
        });
        let inner = Arc::new(Inner {
            equipment: deps.equipment,
            profiles: deps.profiles,
            started_at: deps.clock.now(),
            clock: deps.clock,
            pool: deps.frame_pool,
            folders: PictureFolders {
                default: deps.images_dir,
                drive: deps.drive,
            },
            emitter: deps.emitter,
            writer: deps.writer,
            catalog: ImageCatalog::new(),
            mem: Mutex::new(MemFrames::default()),
            guide_frame: Mutex::new(None),
            queue,
            previews: PreviewCache::new(DEFAULT_CACHE_BYTES),
            state_tx,
            cam_locks: [Arc::new(Semaphore::new(1)), Arc::new(Semaphore::new(1))],
            live_previews: std::array::from_fn(|_| Mutex::new(None)),
            prepare_slots: Arc::new(Semaphore::new(2)),
            measure_slot: Arc::new(Semaphore::new(1)),
            measured: Mutex::new(VecDeque::new()),
            counters: Mutex::new(HashMap::new()),
            save_failures: AtomicUsize::new(0),
            busy: AtomicUsize::new(0),
            current_job: Mutex::new(None),
            last_image: Mutex::new(None),
            guider_rms: Mutex::new(None),
            extra_headers: Mutex::new(None),
            gate: Mutex::new(None),
            rotated_side: Mutex::new(None),
        });
        tokio::spawn(save_worker(Arc::downgrade(&inner), rx));
        Self { inner }
    }

    /// Show pictures taken on this pier side turned by half a turn (`None`: all as taken). The
    /// meridian flip sets it, so a later target before the meridian is shown normally again.
    pub fn set_rotated_side(&self, side: Option<PierSide>) {
        *self.inner.rotated_side.lock() = side;
    }

    /// The pier side on which pictures are shown turned by half a turn.
    #[must_use]
    pub fn rotated_side(&self) -> Option<PierSide> {
        *self.inner.rotated_side.lock()
    }

    /// The image catalog.
    #[must_use]
    pub fn catalog(&self) -> &ImageCatalog {
        &self.inner.catalog
    }

    /// Metadata for a captured image or the current guide image.
    #[must_use]
    pub fn record(&self, id: Uuid) -> Option<Arc<ImageRecord>> {
        if let Some(image) = self
            .inner
            .guide_frame
            .lock()
            .as_ref()
            .filter(|image| image.id() == id)
        {
            return Some(Self::image_record(image, id));
        }
        self.inner.catalog.get(id)
    }

    /// Frames in a row that could not be saved, up to now.
    #[must_use]
    pub fn save_failures(&self) -> usize {
        self.inner.save_failures.load(Ordering::Relaxed)
    }

    /// Start counting again: a person may have made room in the meantime.
    pub fn forget_save_failures(&self) {
        self.inner.save_failures.store(0, Ordering::Relaxed);
    }

    /// The folder the pictures of the active profile go to now. Looks at the disk, so call it
    /// where blocking is allowed.
    #[must_use]
    pub fn picture_folder(&self) -> PictureFolder {
        let profile = self.inner.profiles.active();
        self.inner
            .folders
            .choose(profile.settings.imaging.directory.as_deref())
    }

    /// The default directory of saved images.
    #[must_use]
    pub fn images_dir(&self) -> &std::path::Path {
        &self.inner.folders.default
    }

    /// Register a file that was written outside the save queue (a live-stack result) in the
    /// catalog and announce it with [`ImagingEvent::Saved`]. The record must carry its stored
    /// file.
    #[must_use]
    pub fn register_saved(&self, record: ImageRecord) -> Arc<ImageRecord> {
        let record = Arc::new(record);
        self.inner.catalog.insert(record.clone());
        *self.inner.last_image.lock() = Some(record.id);
        self.inner.emitter.emit(ImagingEvent::Saved(record.clone()));
        self.inner.publish_state();
        record
    }

    /// Imaging state (`GET /imaging`, `imaging.state`).
    #[must_use]
    pub fn state(&self) -> watch::Receiver<ImagingState> {
        self.inner.state_tx.subscribe()
    }

    /// Install the guider RMS source used for `ImageMeta::guider_rms`.
    pub fn set_guider_rms_source(&self, f: Option<GuiderRmsFn>) {
        *self.inner.guider_rms.lock() = f;
    }

    /// Install the source of extra header cards (the group keywords of M11). It runs for every
    /// frame, coordinated or not; its cards are appended to `ImageMetadata::extra`.
    pub fn set_extra_headers_source(&self, f: Option<ExtraHeadersFn>) {
        *self.inner.extra_headers.lock() = f;
    }

    /// Install the capture gate that pauses and aborts coordinated sequence captures. Without
    /// a gate (the default) the capture loop pays one `Option` check per frame.
    pub fn set_capture_gate(&self, gate: Option<Arc<dyn CaptureGate>>) {
        *self.inner.gate.lock() = gate;
    }

    /// Preview/thumbnail cache `(hits, misses, bytes, entries)`.
    #[must_use]
    pub fn preview_cache_stats(&self) -> (u64, u64, usize, usize) {
        self.inner.previews.stats()
    }

    /// Preview parameters from the active profile's `preview` settings.
    #[must_use]
    pub fn default_preview_params(&self) -> PreviewParams {
        let p = self.inner.profiles.active();
        let s = &p.settings.preview.stretch;
        PreviewParams {
            stretch: Some(StretchParams {
                target_median: s.target_median,
                shadow_clip_mad: s.shadow_clip_mad,
                linked: s.linked,
            }),
            ..PreviewParams::default()
        }
    }

    /// Most recent capture still in memory.
    #[must_use]
    pub fn last_captured(&self) -> Option<Arc<CapturedImage>> {
        self.inner.mem.lock().recent.back().cloned()
    }

    /// Wait until every queued frame has been written (or failed).
    pub async fn flush(&self) {
        self.inner.queue.flush().await;
        self.inner.publish_state();
    }

    /// Capture one frame.
    pub async fn capture(
        &self,
        req: CaptureRequest,
        ct: &CancellationToken,
    ) -> Result<Arc<CapturedImage>, ImagingError> {
        let mut out = None;
        self.capture_many(req, 1, |_, img| out = Some(img.clone()), ct)
            .await?;
        out.ok_or_else(|| ImagingError::Internal("no frame produced".into()))
    }

    /// Measure a single frame before publishing or saving it. The callback runs off the
    /// executor and returns its measurement plus whether to retain the frame.
    ///
    /// # Errors
    /// Camera, processing or save-queue admission can fail. A cancelled capture is discarded.
    pub async fn capture_measured<T: Send + 'static>(
        &self,
        req: CaptureRequest,
        measure: impl FnOnce(&RawFrame) -> (T, bool) + Send + 'static,
        ct: &CancellationToken,
    ) -> Result<(T, Option<Uuid>), ImagingError> {
        let inner = &self.inner;
        let profile = inner.profiles.active();
        let (_, camera, _lock) = self.lock_camera(req.camera, ct).await?;
        let _busy = BusyGuard::new(inner.clone(), req.job_id);
        let filter = self.select_filter(&req, &profile.settings, ct).await?;
        let image = self
            .expose_one(
                &camera,
                &req,
                &profile,
                filter.as_deref(),
                (0, 1),
                None,
                &mut |_| {},
                ct,
            )
            .await?
            .ok_or_else(|| ImagingError::Internal("exposure interrupted without a gate".into()))?;
        let measured = Arc::clone(&image);
        let (value, retain) = tokio::task::spawn_blocking(move || measure(&measured.frame))
            .await
            .map_err(|error| {
                ImagingError::Internal(format!("frame measurement failed: {error}"))
            })?;
        if ct.is_cancelled() {
            return Err(ImagingError::Cancelled);
        }
        if !retain {
            return Ok((value, None));
        }
        let prepare_slot = tokio::select! {
            () = ct.cancelled() => return Err(ImagingError::Cancelled),
            slot = inner.prepare_slots.clone().acquire_owned() => {
                slot.map_err(|_| ImagingError::Internal("image preparation queue closed".into()))?
            }
        };
        let save = if req.save {
            inner
                .queue
                .grow_to(usize::from(profile.settings.imaging.save_queue_length));
            let permit = inner.queue.reserve(ct).await?;
            inner.publish_state();
            Some((profile, permit))
        } else {
            None
        };
        let id = image.id();
        self.register(&image, id);
        tokio::spawn(self.clone().finish(image, save, prepare_slot));
        Ok((value, Some(id)))
    }

    /// Capture `count` frames in a row, holding the camera throughout.
    pub async fn capture_many(
        &self,
        req: CaptureRequest,
        count: u32,
        on_frame: impl FnMut(u32, &Arc<CapturedImage>) + Send,
        ct: &CancellationToken,
    ) -> Result<Vec<Uuid>, ImagingError> {
        self.capture_observed(req, count, on_frame, |_| {}, ct)
            .await
    }

    /// Like [`Self::capture_many`] with progress reports (`exposing`, `downloading`, `saving`).
    pub async fn capture_observed(
        &self,
        req: CaptureRequest,
        count: u32,
        on_frame: impl FnMut(u32, &Arc<CapturedImage>) + Send,
        on_progress: impl FnMut(CaptureProgress) + Send,
        ct: &CancellationToken,
    ) -> Result<Vec<Uuid>, ImagingError> {
        self.capture_between(
            req,
            count,
            on_frame,
            on_progress,
            |_| std::future::ready(Ok(())),
            ct,
        )
        .await
    }

    /// Capture with an async operation between successive frames while retaining the camera lock.
    pub async fn capture_between<F>(
        &self,
        req: CaptureRequest,
        count: u32,
        mut on_frame: impl FnMut(u32, &Arc<CapturedImage>) + Send,
        mut on_progress: impl FnMut(CaptureProgress) + Send,
        mut between: impl FnMut(u32) -> F + Send,
        ct: &CancellationToken,
    ) -> Result<Vec<Uuid>, ImagingError>
    where
        F: Future<Output = Result<(), ImagingError>> + Send,
    {
        if count == 0 {
            return Err(ImagingError::Invalid("count must be at least 1".into()));
        }
        let inner = &self.inner;
        let profile = inner.profiles.active();
        let settings = &profile.settings;
        let (_, cam, _cam_lock) = self.lock_camera(req.camera, ct).await?;
        let _busy = BusyGuard::new(inner.clone(), req.job_id);
        inner
            .queue
            .grow_to(usize::from(settings.imaging.save_queue_length));
        let filter = self.select_filter(&req, settings, ct).await?;
        // Only sequence batches obey the group's gate; one `Option` check per batch.
        let gate = if req.coordinated {
            inner.gate.lock().clone()
        } else {
            None
        };

        let mut ids = Vec::with_capacity(count as usize);
        for index in 0..count {
            if ct.is_cancelled() {
                return Err(ImagingError::Cancelled);
            }
            if let Some(gate) = &gate {
                gate.boundary(ct).await?;
            }
            let prepare_slot = tokio::select! {
                () = ct.cancelled() => return Err(ImagingError::Cancelled),
                p = inner.prepare_slots.clone().acquire_owned() => {
                    p.map_err(|_| ImagingError::Internal("image preparation queue closed".into()))?
                }
            };
            let permit = if req.save {
                let p = inner.queue.reserve(ct).await?;
                inner.publish_state();
                Some(p)
            } else {
                None
            };
            // An exposure the group interrupted is discarded and retaken after the gate lets it
            // through; the frame index and the count stay as they are.
            let img = loop {
                let exposed = self
                    .expose_one(
                        &cam,
                        &req,
                        &profile,
                        filter.as_deref(),
                        (index, count),
                        gate.as_ref(),
                        &mut on_progress,
                        ct,
                    )
                    .await?;
                if let Some(img) = exposed {
                    break img;
                }
                if let Some(gate) = &gate {
                    gate.boundary(ct).await?;
                }
            };
            let id = img.id();
            self.register(&img, id);
            on_frame(index, &img);
            if permit.is_some() {
                on_progress(CaptureProgress {
                    index,
                    count,
                    stage: CaptureStage::Saving,
                    fraction: f64::from(index + 1) / f64::from(count),
                });
            }
            let save = permit.map(|permit| (profile.clone(), permit));
            tokio::spawn(self.clone().finish(img, save, prepare_slot));
            ids.push(id);
            if index + 1 < count {
                between(index + 1).await?;
            }
        }
        Ok(ids)
    }

    /// Reserve the guide camera's capture stream for a native guiding session.
    pub fn try_lease_guide_camera(&self) -> Result<OwnedSemaphorePermit, ImagingError> {
        self.inner.cam_locks[1]
            .clone()
            .try_acquire_owned()
            .map_err(|error| match error {
                tokio::sync::TryAcquireError::NoPermits => {
                    ferrosky_core::error::DeviceError::busy("guide camera is already in use").into()
                }
                tokio::sync::TryAcquireError::Closed => {
                    ImagingError::Internal("guide camera lock closed".into())
                }
            })
    }

    async fn lock_camera(
        &self,
        slot: CameraSlot,
        ct: &CancellationToken,
    ) -> Result<(usize, CameraHandle, OwnedSemaphorePermit), ImagingError> {
        let inner = &self.inner;
        let (idx, kind) = match slot {
            CameraSlot::Camera => (0, DeviceKind::Camera),
            CameraSlot::GuideCamera => (1, DeviceKind::GuideCamera),
        };
        let permit = tokio::select! {
            biased;
            () = ct.cancelled() => return Err(ImagingError::Cancelled),
            p = inner.cam_locks[idx].clone().acquire_owned() => {
                p.map_err(|_| ImagingError::Internal("camera lock closed".into()))?
            }
        };
        let cam = match slot {
            CameraSlot::Camera => inner.equipment.camera(),
            CameraSlot::GuideCamera => inner.equipment.guide_camera(),
        }
        .filter(|camera| camera.is_connected())
        .ok_or(ImagingError::NoDevice(kind))?;
        Ok((idx, cam, permit))
    }

    /// Run unsaved repeated exposures, publishing at most one retained preview per camera.
    pub async fn live_view(
        &self,
        mut request: CaptureRequest,
        job_id: Uuid,
        ct: &CancellationToken,
    ) -> Result<(), ImagingError> {
        let (idx, camera, _camera) = self.lock_camera(request.camera, ct).await?;
        let inner = &self.inner;
        request.image_type = ImageType::Snapshot;
        request.exposure_number = Some(0);
        if let Some(binning) = request.binning.take() {
            camera
                .configure(CameraConfig {
                    binning: Some(binning),
                    ..CameraConfig::default()
                })
                .await?;
        }
        let result = self
            .live_view_loop(idx, &camera, &request, job_id, ct)
            .await;
        *inner.live_previews[idx].lock() = None;
        result
    }

    async fn live_view_loop(
        &self,
        idx: usize,
        camera: &CameraHandle,
        request: &CaptureRequest,
        job_id: Uuid,
        ct: &CancellationToken,
    ) -> Result<(), ImagingError> {
        let inner = &self.inner;
        let profile = inner.profiles.active();
        let params = PreviewParams {
            width: Some(640),
            ..self.default_preview_params()
        };
        let debayer = profile.settings.preview.debayer;
        loop {
            if ct.is_cancelled() {
                return Err(ImagingError::Cancelled);
            }
            let start = Instant::now();
            let capture = self
                .expose_one(
                    camera,
                    request,
                    &profile,
                    None,
                    (0, 1),
                    None,
                    &mut |_| {},
                    ct,
                )
                .await?
                .ok_or_else(|| {
                    ImagingError::Internal("exposure interrupted without a gate".into())
                })?;
            let id = capture.id();
            let info = LiveViewFrame {
                job_id,
                frame_id: id,
                camera: request.camera,
                captured_at: capture.frame.exposure_start,
            };
            let (_, etag) = prepare::cache_key(id, &params);
            let mut output = tokio::task::spawn_blocking(move || {
                let stats = compute_stats(&capture.frame);
                prepare::render_frame(&capture.frame, &stats, &params, debayer)
            })
            .await
            .map_err(|error| ImagingError::Internal(error.to_string()))??;
            if ct.is_cancelled() {
                return Err(ImagingError::Cancelled);
            }
            output.etag = etag;
            *inner.live_previews[idx].lock() = Some((info.clone(), output));
            inner.emitter.emit(ImagingEvent::LiveViewFrame(info));
            tokio::select! {
                () = ct.cancelled() => return Err(ImagingError::Cancelled),
                () = tokio::time::sleep_until(start + Duration::from_millis(500)) => {}
            }
        }
    }

    /// Fetch the newest live-view preview for a job, optionally requiring an exact frame id.
    #[must_use]
    pub fn live_preview(&self, job_id: Uuid, frame_id: Option<Uuid>) -> Option<Rendered> {
        self.inner.live_previews.iter().find_map(|current| {
            current.lock().as_ref().and_then(|(info, output)| {
                (info.job_id == job_id && frame_id.is_none_or(|id| id == info.frame_id))
                    .then(|| output.clone())
            })
        })
    }

    async fn select_filter(
        &self,
        req: &CaptureRequest,
        settings: &Settings,
        ct: &CancellationToken,
    ) -> Result<Option<String>, ImagingError> {
        let Some(want) = req.filter.as_deref() else {
            return Ok(None);
        };
        let wheel = self
            .inner
            .equipment
            .filter_wheel()
            .filter(|w| w.is_connected())
            .ok_or(ImagingError::NoDevice(DeviceKind::FilterWheel))?;
        let state = wheel.state();
        let by_id = Uuid::parse_str(want)
            .ok()
            .and_then(|u| settings.filters.iter().find(|f| f.id == u));
        let by_name = settings
            .filters
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case(want));
        let (slot, name) = if let Some(f) = by_id.or(by_name) {
            (f.slot, f.name.clone())
        } else if let Some(i) = state.capabilities.as_ref().and_then(|c| {
            c.names
                .iter()
                .position(|n| n.eq_ignore_ascii_case(want))
                .map(|i| (i, c.names[i].clone()))
        }) {
            (u16::try_from(i.0).unwrap_or(0), i.1)
        } else {
            return Err(ImagingError::Invalid(format!("unknown filter '{want}'")));
        };
        if state.status.as_ref().and_then(|s| s.slot) != Some(slot) {
            wheel.select(slot, ct).await?;
        }
        Ok(Some(name))
    }

    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    async fn expose_one(
        &self,
        cam: &CameraHandle,
        req: &CaptureRequest,
        profile: &Profile,
        filter: Option<&str>,
        (index, count): (u32, u32),
        gate: Option<&Arc<dyn CaptureGate>>,
        on_progress: &mut (impl FnMut(CaptureProgress) + Send),
        ct: &CancellationToken,
    ) -> Result<Option<Arc<CapturedImage>>, ImagingError> {
        let inner = &self.inner;
        let settings = &profile.settings;
        if req.subframe.is_some() {
            let state = cam.state();
            if let Some(caps) = state.capabilities.as_ref() {
                let bin = req
                    .binning
                    .or_else(|| state.status.as_ref().map(|s| s.binning))
                    .unwrap_or(1);
                req.validate_subframe(caps, bin)?;
            }
        }
        if req.gain.is_some()
            || req.offset.is_some()
            || req.binning.is_some()
            || req.readout_mode.is_some()
        {
            cam.configure(CameraConfig {
                gain: req.gain,
                offset: req.offset,
                binning: req.binning,
                readout_mode: req.readout_mode,
                ..CameraConfig::default()
            })
            .await?;
        }
        let eq = &inner.equipment;
        let mut snap = Snapshot {
            camera: cam.state(),
            mount: eq.mount().map(|h| h.state()),
            focuser: eq.focuser().map(|h| h.state()),
            filter_wheel: eq.filter_wheel().map(|h| h.state()),
            rotator: eq.rotator().map(|h| h.state()),
            weather: eq.weather().map(|h| h.state()),
        };

        let started = inner.clock.now();
        let t0 = Instant::now();
        let total = req.exposure;
        let light = !matches!(
            req.image_type,
            ImageType::Dark | ImageType::Bias | ImageType::DarkFlat
        );
        // The group may abort this exposure: the camera gets a child token that the gate's
        // interrupt cancels, while the job's own token still wins.
        let exposure_ct = ct.child_token();
        let announced = gate.map(|gate| {
            let end = jiff::SignedDuration::try_from(total)
                .ok()
                .and_then(|duration| started.checked_add(duration).ok())
                .unwrap_or(started);
            AnnouncedExposure {
                gate: gate.clone(),
                interrupt: gate.exposure_interrupt(end),
            }
        });
        let interrupt = announced.as_ref().map(|a| a.interrupt.clone());
        let mut interrupted = false;
        let expose = cam.expose(
            ExposureRequest {
                duration: total,
                light,
                subframe: req.subframe,
            },
            &exposure_ct,
        );
        let mut expose = std::pin::pin!(expose);
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let outcome = loop {
            tokio::select! {
                r = &mut expose => break r,
                () = async {
                    match &interrupt {
                        Some(token) => token.cancelled().await,
                        None => std::future::pending().await,
                    }
                }, if !interrupted => {
                    interrupted = true;
                    exposure_ct.cancel();
                }
                _ = tick.tick() => {
                    let el = t0.elapsed();
                    let (stage, f) = if el >= total {
                        (CaptureStage::Downloading, 1.0)
                    } else {
                        (CaptureStage::Exposing, el.as_secs_f64() / total.as_secs_f64())
                    };
                    on_progress(CaptureProgress {
                        index,
                        count,
                        stage,
                        fraction: ((f64::from(index) + f) / f64::from(count)).min(1.0),
                    });
                }
            }
        };
        let mut frame = match outcome {
            Ok(frame) => frame,
            // The group aborted the exposure (not the job): discard it, the caller retakes it.
            Err(error)
                if interrupted
                    && !ct.is_cancelled()
                    && error.kind == ferrosky_core::error::ErrorKind::Cancelled =>
            {
                return Ok(None);
            }
            Err(error) => return Err(ImagingError::from_exposure(error, &cam.descriptor().id)),
        };
        drop(announced);
        if let Some(sub) = req.subframe
            && (frame.width, frame.height) != (sub.width, sub.height)
        {
            tracing::warn!(
                requested = ?(sub.width, sub.height),
                received = ?(frame.width, frame.height),
                "camera returned a different sub-frame size than requested"
            );
        }
        if frame.exposure_start <= jiff::Timestamp::UNIX_EPOCH {
            frame.exposure_start = started;
        }
        if frame.exposure_duration.is_zero() {
            frame.exposure_duration = total;
        }
        snap.camera = cam.state();

        let id = Uuid::now_v7();
        let filter_name = filter.map(str::to_owned).or_else(|| {
            snap.filter_wheel
                .as_ref()
                .filter(|w| w.connected)
                .and_then(|w| w.status.as_ref().and_then(|s| s.filter_name.clone()))
        });
        let frame_number = req.exposure_number.unwrap_or_else(|| {
            let key = format!(
                "{:?}|{}|{}|{:.3}",
                req.image_type,
                filter_name.as_deref().unwrap_or(""),
                req.target_name.as_deref().unwrap_or(""),
                req.exposure.as_secs_f64()
            );
            let mut c = inner.counters.lock();
            let n = c.entry(key).or_insert(0);
            *n += 1;
            *n
        });
        let exposure_start = frame.exposure_start;
        let exposure_end = jiff::SignedDuration::try_from(frame.exposure_duration)
            .ok()
            .and_then(|duration| exposure_start.checked_add(duration).ok())
            .unwrap_or(exposure_start);
        let rms = inner
            .guider_rms
            .lock()
            .clone()
            .and_then(|f| f(exposure_start, exposure_end));
        let mut meta = metadata::assemble(&metadata::Inputs {
            settings,
            req,
            snapshot: &snap,
            frame: &frame,
            id,
            frame_number,
            filter: filter_name.as_deref(),
            guider_rms: rms,
            rotated_side: *inner.rotated_side.lock(),
        });
        let extra_headers = inner.extra_headers.lock().clone();
        if let Some(source) = extra_headers {
            meta.extra.extend(source(exposure_start, exposure_end));
        }
        Ok(Some(Arc::new(CapturedImage {
            frame,
            meta: Arc::new(meta),
        })))
    }

    /// Compute the target file for a frame.
    fn plan_save(
        &self,
        img: Arc<CapturedImage>,
        profile: &Profile,
        permit: crate::save_queue::SavePermit,
        stars: Option<ImageStarMetrics>,
    ) -> SaveJob {
        let settings = &profile.settings;
        let m = &img.meta;
        let ctx = NameContext {
            zone: self.inner.clock.zone(),
            application_started_at: self.inner.started_at,
            frame: &img.frame,
            meta: m,
            profile: &profile.name,
            star_count: stars.map(|s| s.count),
            hfr_px: stars.and_then(|s| s.hfr_px),
        };
        let t = &settings.imaging.name_templates;
        let template = match m.image.image_type {
            ImageType::Light => &t.light,
            ImageType::Dark | ImageType::DarkFlat => &t.dark,
            ImageType::Flat => &t.flat,
            ImageType::Bias => &t.bias,
            ImageType::Snapshot => &t.snapshot,
        };
        let relative = naming::render(template, &ctx)
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                tracing::warn!(template, "invalid name template, using fallback");
                naming::render("{datetime}_{exposureS}s_{frame:04}", &ctx)
                    .unwrap_or_else(|_| img.meta.image.id.to_string())
            });
        SaveJob {
            id: img.id(),
            image: img,
            sync: settings.imaging.sync_to_disk,
            permit,
            relative,
            directory: settings.imaging.directory.clone(),
            format: settings.imaging.file_format,
            fits_compression: match settings.imaging.fits.compression {
                ProfileFitsCompression::None => None,
                ProfileFitsCompression::Rice => Some(FitsCompression::Rice),
                ProfileFitsCompression::Gzip => Some(FitsCompression::Gzip),
            },
            xisf_options: xisf_options(settings.imaging.xisf),
        }
    }

    fn image_record(img: &CapturedImage, id: Uuid) -> Arc<ImageRecord> {
        let m = &img.meta;
        Arc::new(ImageRecord {
            id,
            captured_at: m.image.exposure_start.unwrap_or(img.frame.exposure_start),
            image_type: m.image.image_type,
            exposure: Duration::from_secs_f64(m.image.exposure_s.max(0.0)),
            filter: m.filter_wheel.filter.clone(),
            target_name: m.target.name.clone(),
            camera_name: m.camera.name.clone().unwrap_or_default(),
            width: img.frame.width,
            height: img.frame.height,
            binning: m.image.binning.0,
            gain: m.camera.gain,
            offset: m.camera.offset,
            sensor_temperature_c: m.camera.temperature_c,
            stats: None,
            stars: None,
            saved: false,
            file: None,
            meta: m.clone(),
        })
    }

    /// Insert the image into memory, the catalog and the event stream.
    fn register(&self, img: &Arc<CapturedImage>, id: Uuid) {
        let inner = &self.inner;
        let rec = Self::image_record(img, id);
        inner.mem.lock().insert_recent(img.clone());
        inner.catalog.insert(rec.clone());
        *inner.last_image.lock() = Some(id);
        inner.emitter.emit(ImagingEvent::Captured(rec));
        inner.publish_state();
    }

    /// Replace the previous guide image without entering the capture or save queue.
    #[must_use]
    pub fn publish_guide_frame(&self, frame: RawFrame) -> Uuid {
        let id = Uuid::now_v7();
        let meta = ImageMetadata {
            image: ImageMeta {
                id,
                image_type: ImageType::Snapshot,
                exposure_start: Some(frame.exposure_start),
                exposure_s: frame.exposure_duration.as_secs_f64(),
                ..ImageMeta::default()
            },
            ..ImageMetadata::default()
        };
        let image = Arc::new(CapturedImage {
            frame,
            meta: Arc::new(meta),
        });
        let mut current = self.inner.guide_frame.lock();
        if let Some(old) = current.replace(image) {
            self.inner.previews.remove_image(old.id());
        }
        id
    }

    /// Remove the current guide image and its cached previews.
    pub fn clear_guide_frame(&self) {
        let mut current = self.inner.guide_frame.lock();
        if let Some(old) = current.take() {
            self.inner.previews.remove_image(old.id());
        }
    }

    /// A frame by id: from memory (last 2 captures plus anything still referenced), else read
    /// from the saved file.
    pub async fn frame(&self, id: Uuid) -> Result<Arc<CapturedImage>, ImagingError> {
        if let Some(img) = self
            .inner
            .guide_frame
            .lock()
            .as_ref()
            .filter(|image| image.id() == id)
        {
            return Ok(img.clone());
        }
        if let Some(i) = self.inner.mem.lock().get(id) {
            return Ok(i);
        }
        let rec = self
            .inner
            .catalog
            .get(id)
            .ok_or(ImagingError::NotFound(id))?;
        let file = rec.file.clone().ok_or(ImagingError::Gone(id))?;
        let pool = self.inner.pool.clone();
        let meta = rec.meta.clone();
        let img = tokio::task::spawn_blocking(move || {
            let frame = match file.format {
                FileFormat::Fits => read_fits(&file.path, &pool)?.0,
                FileFormat::Tiff => read_tiff(&file.path, &pool)?,
                FileFormat::Xisf => read_xisf(&file.path, &pool)?.0,
            };
            Ok::<_, std::io::Error>(CapturedImage { frame, meta })
        })
        .await
        .map_err(|e| ImagingError::Internal(e.to_string()))??;
        let img = Arc::new(img);
        {
            let mut m = self.inner.mem.lock();
            if let Some(existing) = m.get(id) {
                return Ok(existing);
            }
            m.weak.insert(id, Arc::downgrade(&img));
        }
        Ok(img)
    }

    /// The stored file of an image; `None` = unsaved (the caller streams `write_fits_to`).
    pub fn open_file(&self, id: Uuid) -> Result<Option<StoredFile>, ImagingError> {
        let rec = self.record(id).ok_or(ImagingError::NotFound(id))?;
        Ok(rec.file.clone())
    }

    /// Remove an image from the catalog and memory, optionally deleting its file.
    pub async fn delete(&self, id: Uuid, delete_file: bool) -> Result<(), ImagingError> {
        let inner = &self.inner;
        let rec = {
            let guide = inner.guide_frame.lock();
            if guide.as_ref().is_some_and(|image| image.id() == id) {
                return Err(ferrosky_core::error::DeviceError::new(
                    ferrosky_core::error::ErrorKind::Conflict,
                    "the current guide image is managed by the guider",
                )
                .into());
            }
            inner.catalog.remove(id).ok_or(ImagingError::NotFound(id))?
        };
        inner.mem.lock().remove(id);
        inner.previews.remove_image(id);
        inner.measured.lock().retain(|(other, _)| *other != id);
        if delete_file && let Some(f) = &rec.file {
            match tokio::fs::remove_file(&f.path).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => tracing::warn!(path = %f.path.display(), "delete failed: {e}"),
            }
        }
        inner.emitter.emit(ImagingEvent::Deleted { id });
        Ok(())
    }

    /// Render a preview. Cache hits do not touch the frame.
    pub async fn render(&self, id: Uuid, params: PreviewParams) -> Result<Rendered, ImagingError> {
        let inner = &self.inner;
        let rec = self.record(id).ok_or(ImagingError::NotFound(id))?;
        let mut params = params;
        params.width = Some(prepare::clamp_width(params.width, rec.width));
        let (key, etag) = prepare::cache_key(id, &params);
        if let Some(r) = inner.previews.get(&key) {
            return Ok(r);
        }
        let img = self.frame(id).await?;
        let stats = rec.stats.clone();
        let debayer = inner.profiles.active().settings.preview.debayer;
        let mut out = tokio::task::spawn_blocking(move || {
            let stats = stats.unwrap_or_else(|| compute_stats(&img.frame));
            prepare::render_frame(&img.frame, &stats, &params, debayer)
        })
        .await
        .map_err(|e| ImagingError::Internal(e.to_string()))??;
        out.etag = etag;
        inner.previews.put(key, out.clone());
        Ok(out)
    }

    /// The 256-px JPEG thumbnail (cached).
    pub async fn thumbnail(&self, id: Uuid) -> Result<Rendered, ImagingError> {
        self.render(id, PreviewParams::thumbnail()).await
    }

    /// The stars of an image. They are measured on request, because the capture path keeps only
    /// their medians; the last few lists stay in memory.
    ///
    /// # Errors
    /// The image is unknown, was not saved and has left memory, or cannot be read.
    pub async fn stars(&self, id: Uuid) -> Result<Arc<StarAnalysis>, ImagingError> {
        let inner = &self.inner;
        let known = || {
            let measured = inner.measured.lock();
            let found = measured.iter().find(|(other, _)| *other == id);
            found.map(|(_, stars)| stars.clone())
        };
        self.record(id).ok_or(ImagingError::NotFound(id))?;
        if let Some(stars) = known() {
            return Ok(stars);
        }
        let slot = inner
            .measure_slot
            .clone()
            .acquire_owned()
            .await
            .map_err(|e| ImagingError::Internal(e.to_string()))?;
        // Somebody else may have asked for the same image.
        if let Some(stars) = known() {
            return Ok(stars);
        }
        let img = self.frame(id).await?;
        let stars = tokio::task::spawn_blocking(move || {
            // Held here: the work goes on when the client leaves.
            let _slot = slot;
            detect_frame(&img.frame)
        })
        .await
        .map_err(|e| ImagingError::Internal(e.to_string()))??;
        let stars = Arc::new(stars);
        let mut measured = inner.measured.lock();
        measured.push_back((id, stars.clone()));
        if measured.len() > MEASURED_IMAGES {
            measured.pop_front();
        }
        Ok(stars)
    }

    /// Crops of the corners, the sides and the centre in one JPEG, stretched like the preview.
    ///
    /// # Errors
    /// The image is unknown, was not saved and has left memory, or cannot be read.
    pub async fn aberration(&self, id: Uuid) -> Result<Rendered, ImagingError> {
        let inner = &self.inner;
        let rec = self.record(id).ok_or(ImagingError::NotFound(id))?;
        let params = PreviewParams {
            width: None,
            ..self.default_preview_params()
        };
        let (key, etag) = prepare::aberration_key(id, &params);
        if let Some(r) = inner.previews.get(&key) {
            return Ok(r);
        }
        let img = self.frame(id).await?;
        let debayer = inner.profiles.active().settings.preview.debayer;
        let mut out = tokio::task::spawn_blocking(move || {
            let crops = aberration::mosaic(&img.frame)?;
            // The stretch of the whole frame, so the crops look like the preview.
            let stats = rec.stats.clone();
            let stats = stats.unwrap_or_else(|| compute_stats(&img.frame));
            prepare::render_frame(&crops, &stats, &params, debayer)
        })
        .await
        .map_err(|e| ImagingError::Internal(e.to_string()))??;
        out.etag = etag;
        inner.previews.put(key, out.clone());
        Ok(out)
    }

    /// Prepare off the capture path, then submit the frame to the bounded save queue.
    async fn finish(
        self,
        img: Arc<CapturedImage>,
        save: Option<(Arc<Profile>, crate::save_queue::SavePermit)>,
        _prepare_slot: OwnedSemaphorePermit,
    ) {
        let id = img.id();
        let i2 = img.clone();
        let stars = match tokio::task::spawn_blocking(move || {
            let frame = &i2.frame;
            let stats = compute_stats(frame);
            let stars = if matches!(
                i2.meta.image.image_type,
                ImageType::Light | ImageType::Snapshot
            ) {
                match detect_frame(frame) {
                    Ok(analysis) => Some(ImageStarMetrics {
                        count: u32::try_from(analysis.stars.len()).unwrap_or(u32::MAX),
                        hfr_px: analysis.median_hfr_px(),
                        fwhm_px: analysis.median_fwhm_px(),
                        eccentricity: analysis.median_eccentricity(),
                    }),
                    Err(error) => {
                        tracing::debug!(%id, %error, "star analysis unavailable");
                        None
                    }
                }
            } else {
                None
            };
            (stats, stars)
        })
        .await
        {
            Ok((stats, stars)) => {
                self.inner.catalog.update(id, |record| {
                    record.stats = Some(stats);
                    record.stars = stars;
                });
                stars
            }
            Err(error) => {
                tracing::warn!(%id, %error, "image preparation task failed");
                None
            }
        };
        if let Some((profile, permit)) = save {
            let job = self.plan_save(img, &profile, permit, stars);
            self.inner.queue.submit(job);
        }
    }
}

async fn save_worker(inner: Weak<Inner>, mut rx: mpsc::UnboundedReceiver<SaveJob>) {
    while let Some(job) = rx.recv().await {
        let Some(inner) = inner.upgrade() else { break };
        save_one(&inner, job).await;
        inner.publish_state();
    }
}

async fn save_one(inner: &Arc<Inner>, job: SaveJob) {
    let SaveJob {
        id,
        image,
        directory,
        relative,
        format,
        fits_compression,
        xisf_options,
        sync,
        permit,
    } = job;
    let _permit = permit;
    if inner.catalog.get(id).is_none() {
        return; // deleted before it was written
    }
    let writer = inner.writer.clone();
    let folders = inner.folders.clone();
    let result = tokio::task::spawn_blocking(move || {
        let fits_compression = fits_compression.filter(|_| format == FileFormat::Fits);
        let extension = match format {
            FileFormat::Fits if fits_compression.is_some() => "fz",
            FileFormat::Fits => "fits",
            FileFormat::Tiff => "tiff",
            FileFormat::Xisf => "xisf",
        };
        let write = |base: &std::path::Path| {
            let rel = unique_relative(base, &relative, extension);
            let path = base.join(&rel);
            let size = if let Some(compression) = fits_compression {
                writer.write_compressed_fits(&path, &image.frame, &image.meta, compression)?
            } else if format == FileFormat::Xisf {
                writer.write_xisf(&path, &image.frame, &image.meta, xisf_options)?
            } else {
                writer.write(&path, &image.frame, &image.meta, format)?
            };
            if sync {
                sync_file(&path)?;
            }
            Ok::<_, std::io::Error>((rel, path, size))
        };
        let folder = folders.choose(directory.as_deref());
        if let Some(missing) = &folder.missing {
            tracing::warn!(
                wanted = %missing.display(),
                folder = %folder.path.display(),
                "the folder for pictures cannot be used, saving elsewhere"
            );
        }
        match write(&folder.path) {
            // The drive was pulled out or filled up. The picture is still in memory.
            Err(error) if folder.source != FolderSource::Default => {
                tracing::warn!(
                    folder = %folder.path.display(),
                    "saving failed, trying the default folder: {error}"
                );
                write(&folders.default).map_err(|_| error)
            }
            result => result,
        }
    })
    .await;
    match result {
        Ok(Ok((rel, path, size))) => {
            inner.save_failures.store(0, Ordering::Relaxed);
            let file = StoredFile {
                path: path.clone(),
                relative: rel,
                format,
                size_bytes: size,
            };
            let updated = inner.catalog.update(id, |r| {
                r.saved = true;
                r.file = Some(file);
            });
            match updated {
                Some(rec) => inner.emitter.emit(ImagingEvent::Saved(rec)),
                None => {
                    let _ = tokio::fs::remove_file(&path).await; // deleted while writing
                }
            }
        }
        Ok(Err(e)) => save_failed(inner, id, e.to_string()),
        Err(e) => save_failed(inner, id, e.to_string()),
    }
}

/// Wait until the disk holds the file, and on Unix its entry in the folder.
fn sync_file(path: &std::path::Path) -> std::io::Result<()> {
    // Windows flushes only a file that is open for writing.
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .sync_all()?;
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        std::fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

fn save_failed(inner: &Inner, id: Uuid, error: String) {
    inner.save_failures.fetch_add(1, Ordering::Relaxed);
    tracing::warn!(%id, "saving image failed: {error}");
    inner.emitter.emit(ImagingEvent::SaveFailed { id, error });
}

fn xisf_options(settings: XisfSettings) -> XisfWriteOptions {
    XisfWriteOptions {
        compression: match settings.compression {
            ProfileXisfCompression::None => XisfCompression::None,
            ProfileXisfCompression::Zlib => XisfCompression::Zlib,
            ProfileXisfCompression::Lz4 => XisfCompression::Lz4,
            ProfileXisfCompression::Lz4Hc => XisfCompression::Lz4Hc,
            ProfileXisfCompression::Zstd => XisfCompression::Zstd,
        },
        checksum: match settings.checksum {
            ProfileXisfChecksum::None => XisfChecksum::None,
            ProfileXisfChecksum::Sha1 => XisfChecksum::Sha1,
            ProfileXisfChecksum::Sha256 => XisfChecksum::Sha256,
            ProfileXisfChecksum::Sha512 => XisfChecksum::Sha512,
            ProfileXisfChecksum::Sha3_256 => XisfChecksum::Sha3_256,
            ProfileXisfChecksum::Sha3_512 => XisfChecksum::Sha3_512,
        },
        shuffle: settings.shuffle && settings.compression != ProfileXisfCompression::None,
        sync: false,
    }
}
