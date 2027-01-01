// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live stacking service (M14, T155): sessions per target and filter that stack saved light
//! frames while the night runs.
//!
//! The service stays off the capture path:
//!
//! - it consumes only [`ImagingEvent::Saved`] and reads the saved file; it never touches pooled
//!   frames or the save queue;
//! - one dedicated OS thread does all the work, on its own small rayon pool, behind a bounded
//!   queue of 2 that drops the oldest waiting frame;
//! - the memory budget is checked when a session starts (or, when no image size is known yet,
//!   at its first frame), and nothing is allocated before a session exists;
//! - stopping a session frees its stack and masters.

use crate::events::Event;
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::EventBus;
use ferrosky_core::clock::Clock;
use ferrosky_core::frame::{FramePool, Pixels, RawFrame, SensorType};
use ferrosky_core::meta::{GenericHeader, HeaderValue, ImageMetadata, ImageType};
use ferrosky_image::debayer::BayerPattern;
use ferrosky_image::stretch::StretchParams;
use ferrosky_imageio::{FitsWriteOptions, read_fits, read_tiff, read_xisf, write_fits};
use ferrosky_imaging::{ImageFilter, ImageRecord, ImagingEvent, ImagingService, StoredFile};
use ferrosky_livestack::{
    Calibration, Combine, FrameOutcome, MasterBuilder, MasterFrame, PreviewFormat, PreviewOptions,
    Stacker, StackerConfig, composite_rgb, estimate_bytes, plane_statistics, reduce,
    render_preview, thread_pool,
};
use ferrosky_profile::FileFormat;
use ferrosky_proto::{
    LivestackCombine, LivestackFrameEvent, LivestackFrameOutcome, LivestackMasterFlags,
    LivestackMasterInfo, LivestackMasterKind, LivestackMasterList, LivestackSaved,
    LivestackSession, LivestackSessionCreate, LivestackSessionList, LivestackSessionState,
    LivestackStack, LivestackStackEvent,
};
use jiff::Timestamp;
use parking_lot::{Condvar, Mutex};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use uuid::Uuid;

/// Frames that may wait for the stacking thread; the oldest is dropped beyond this.
pub const QUEUE_CAPACITY: usize = 2;
/// Most frames averaged into one master.
pub const MAX_MASTER_FRAMES: usize = 64;
/// Reason of a session that cannot get its memory.
pub const REASON_MEMORY_BUDGET: &str = "livestack-memory-budget";
/// Reason of a stack request on a session that holds no stack.
pub const REASON_NO_SESSION: &str = "livestack-no-session";
const DEFAULT_KAPPA: f32 = 3.0;

/// What the service publishes on the bus.
#[derive(Clone, Debug)]
pub enum LivestackEvent {
    /// A frame was stacked, rejected or dropped (`livestack.frame`).
    Frame(LivestackFrameEvent),
    /// A session changed (`livestack.stack`).
    Stack(LivestackStackEvent),
}

/// Why a live-stack request failed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum LivestackError {
    /// No session has this id.
    #[error("live-stack session {0} not found")]
    NotFound(Uuid),
    /// The request is malformed.
    #[error("{0}")]
    Invalid(String),
    /// The sessions would exceed the memory budget.
    #[error(
        "the session needs {needed} bytes but only {available} of the {budget} byte live-stack \
         memory budget are free"
    )]
    MemoryBudget {
        /// Bytes the session needs.
        needed: u64,
        /// Bytes still free.
        available: u64,
        /// The configured budget.
        budget: u64,
    },
    /// The session holds no stack (it waits for its first frame, or it was stopped).
    #[error("live-stack session {0} holds no stack")]
    NoStack(Uuid),
    /// The operation does not fit the state of the session.
    #[error("{0}")]
    State(String),
    /// A referenced image does not exist or has no file.
    #[error("image {0} not found or not saved")]
    ImageNotFound(Uuid),
    /// A frame or master does not fit the stack.
    #[error("{0}")]
    Mismatch(String),
    /// Reading, encoding or writing failed.
    #[error("{0}")]
    Io(String),
}

impl LivestackError {
    /// The stable reason id (`livestack-*`).
    #[must_use]
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NotFound(_) | Self::NoStack(_) => REASON_NO_SESSION,
            Self::MemoryBudget { .. } => REASON_MEMORY_BUDGET,
            Self::Invalid(_) => "livestack-invalid",
            Self::State(_) => "livestack-session-state",
            Self::ImageNotFound(_) => "livestack-image-not-found",
            Self::Mismatch(_) => "livestack-master-mismatch",
            Self::Io(_) => "livestack-io",
        }
    }
}

/// Settings of the service.
#[derive(Clone, Copy, Debug)]
pub struct LivestackOptions {
    /// Bytes all running sessions may hold together.
    pub memory_budget_bytes: u64,
    /// Threads of the stacking pool.
    pub threads: usize,
    /// Binning of a session that names none.
    pub default_binning: u8,
}

impl From<&crate::config::LivestackConfig> for LivestackOptions {
    fn from(config: &crate::config::LivestackConfig) -> Self {
        Self {
            memory_budget_bytes: config.memory_budget_mib.saturating_mul(1024 * 1024),
            threads: config.threads.max(1),
            default_binning: config.default_binning.clamp(1, 4),
        }
    }
}

/// What the service needs from the daemon.
pub struct LivestackDeps {
    /// The event bus.
    pub bus: EventBus<Event>,
    /// Source of saved frames and the image catalog.
    pub imaging: ImagingService,
    /// The daemon clock.
    pub clock: Arc<dyn Clock>,
    /// Daemon shutdown.
    pub shutdown: CancellationToken,
    /// Settings.
    pub options: LivestackOptions,
}

#[derive(Clone, Copy)]
struct Settings {
    binning: u8,
    combine: LivestackCombine,
    kappa: f32,
    hfr_factor: Option<f64>,
}

impl Settings {
    fn stacker(&self) -> StackerConfig {
        StackerConfig {
            binning: self.binning,
            combine: match self.combine {
                LivestackCombine::Mean => Combine::Mean,
                LivestackCombine::KappaSigma => Combine::KappaSigma { kappa: self.kappa },
            },
            hfr_factor: self.hfr_factor,
            ..StackerConfig::default()
        }
    }
}

#[derive(Default)]
struct Masters {
    bias: Option<MasterFrame>,
    dark: Option<MasterFrame>,
    flat: Option<MasterFrame>,
}

impl Masters {
    fn any(&self) -> bool {
        self.bias.is_some() || self.dark.is_some() || self.flat.is_some()
    }

    fn slot(&mut self, kind: LivestackMasterKind) -> &mut Option<MasterFrame> {
        match kind {
            LivestackMasterKind::Bias => &mut self.bias,
            LivestackMasterKind::Dark => &mut self.dark,
            LivestackMasterKind::Flat => &mut self.flat,
        }
    }

    fn calibration(&self) -> Result<Calibration, ferrosky_livestack::StackError> {
        Calibration::from_masters(self.bias.as_ref(), self.dark.as_ref(), self.flat.as_ref())
    }
}

struct Data {
    state: LivestackSessionState,
    stacker: Option<Stacker>,
    frames: u32,
    rejected_frames: u32,
    rejections: BTreeMap<String, u32>,
    rejected_samples: u64,
    size: Option<(u32, u32, u8)>,
    reference_image: Option<Uuid>,
    last_image: Option<Uuid>,
    reference: Option<Arc<ImageRecord>>,
    exposure_s: f64,
    updated_at: Option<Timestamp>,
    reason: Option<&'static str>,
    masters: Masters,
    /// Bytes reserved without masters.
    base_bytes: usize,
}

impl Data {
    fn new() -> Self {
        Self {
            state: LivestackSessionState::Waiting,
            stacker: None,
            frames: 0,
            rejected_frames: 0,
            rejections: BTreeMap::new(),
            rejected_samples: 0,
            size: None,
            reference_image: None,
            last_image: None,
            reference: None,
            exposure_s: 0.0,
            updated_at: None,
            reason: None,
            masters: Masters::default(),
            base_bytes: 0,
        }
    }

    fn reject(&mut self, reason: &str) {
        self.rejected_frames += 1;
        *self.rejections.entry(reason.to_owned()).or_default() += 1;
    }

    fn active(&self) -> bool {
        matches!(
            self.state,
            LivestackSessionState::Waiting | LivestackSessionState::Running
        )
    }
}

struct Session {
    id: Uuid,
    target: Option<String>,
    filter: Option<String>,
    settings: Settings,
    started_at: Timestamp,
    reserved: AtomicU64,
    data: Mutex<Data>,
}

fn same(wanted: Option<&String>, have: Option<&String>) -> bool {
    wanted.is_none_or(|w| have.is_some_and(|h| h.eq_ignore_ascii_case(w)))
}

impl Session {
    fn accepts(&self, record: &ImageRecord) -> bool {
        same(self.target.as_ref(), record.target_name.as_ref())
            && same(self.filter.as_ref(), record.filter.as_ref())
            && self.data.lock().active()
    }

    fn view(&self) -> LivestackSession {
        let data = self.data.lock();
        let bytes = data.stacker.as_ref().map_or(0, Stacker::bytes) as u64;
        LivestackSession {
            id: self.id,
            target: self.target.clone(),
            filter: self.filter.clone(),
            state: data.state,
            binning: self.settings.binning,
            combine: self.settings.combine,
            kappa: self.settings.kappa,
            hfr_factor: self.settings.hfr_factor,
            frames: data.frames,
            rejected_frames: data.rejected_frames,
            rejections: data.rejections.clone(),
            rejected_samples: data.rejected_samples,
            width: data.size.map(|s| s.0),
            height: data.size.map(|s| s.1),
            channels: data.size.map(|s| s.2),
            memory_bytes: bytes,
            started_at: self.started_at.into(),
            updated_at: data.updated_at.map(Into::into),
            reference_image: data.reference_image,
            last_image: data.last_image,
            reason: data.reason.map(str::to_owned),
            masters: LivestackMasterFlags {
                bias: data.masters.bias.is_some(),
                dark: data.masters.dark.is_some(),
                flat: data.masters.flat.is_some(),
            },
        }
    }
}

#[derive(Default)]
struct State {
    sessions: Vec<Arc<Session>>,
    queue: VecDeque<Arc<ImageRecord>>,
}

struct Shared {
    budget: u64,
    default_binning: u8,
    pool: ferrosky_livestack::Pool,
    state: Mutex<State>,
    wake: Condvar,
    reserved: AtomicU64,
    dropped: AtomicU64,
    busy: AtomicBool,
    bus: EventBus<Event>,
    imaging: ImagingService,
    clock: Arc<dyn Clock>,
    stop: CancellationToken,
}

struct Guard(Arc<Shared>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.shut_down();
    }
}

/// Handle to the live-stack service. Cheap to clone; the last drop stops the thread.
#[derive(Clone)]
pub struct LivestackService {
    shared: Arc<Shared>,
    _guard: Arc<Guard>,
}

/// A copy of a stack as `u16` samples, taken under the session lock.
#[derive(Debug)]
pub struct StackSnapshot {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Interleaved channels: 1 or 3.
    pub channels: u8,
    /// `width * height * channels` samples.
    pub pixels: Vec<u16>,
    /// Frames in the stack.
    pub frames: u32,
    /// Frames that were not stacked.
    pub rejected_frames: u32,
    /// Samples skipped by kappa-sigma rejection.
    pub rejected_samples: u64,
    /// When the stack last changed.
    pub updated_at: Timestamp,
}

impl LivestackService {
    /// Start the service. It allocates only the idle thread pool; stacks come with sessions.
    ///
    /// # Errors
    /// [`LivestackError::Io`] when the threads cannot be started.
    pub fn start(deps: LivestackDeps) -> Result<Self, LivestackError> {
        let pool =
            thread_pool(deps.options.threads).map_err(|e| LivestackError::Io(e.to_string()))?;
        let shared = Arc::new(Shared {
            budget: deps.options.memory_budget_bytes,
            default_binning: deps.options.default_binning,
            pool,
            state: Mutex::new(State::default()),
            wake: Condvar::new(),
            reserved: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            busy: AtomicBool::new(false),
            bus: deps.bus,
            imaging: deps.imaging,
            clock: deps.clock,
            stop: deps.shutdown.child_token(),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("livestack".into())
            .spawn(move || worker.run())
            .map_err(|e| LivestackError::Io(e.to_string()))?;
        let listener = shared.clone();
        tokio::spawn(async move { listener.listen().await });
        Ok(Self {
            _guard: Arc::new(Guard(shared.clone())),
            shared,
        })
    }

    /// Offer a saved frame (the bus listener calls this; tests may too).
    pub fn offer(&self, record: Arc<ImageRecord>) {
        self.shared.offer(record);
    }

    /// Frames dropped because the queue was full, since the start.
    #[must_use]
    pub fn dropped_frames(&self) -> u64 {
        self.shared.dropped.load(Ordering::Relaxed)
    }

    /// Bytes reserved by all sessions.
    #[must_use]
    pub fn reserved_bytes(&self) -> u64 {
        self.shared.reserved.load(Ordering::Relaxed)
    }

    /// Wait until the queue is empty and the thread is idle (for tests).
    #[must_use]
    pub fn idle(&self) -> bool {
        let state = self.shared.state.lock();
        state.queue.is_empty() && !self.shared.busy.load(Ordering::Acquire)
    }

    /// Start a session.
    ///
    /// # Errors
    /// [`LivestackError::Invalid`] for bad settings, [`LivestackError::MemoryBudget`] when the
    /// frame size is known and the stack does not fit.
    pub fn create(
        &self,
        request: &LivestackSessionCreate,
    ) -> Result<LivestackSession, LivestackError> {
        let shared = &self.shared;
        let clean = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
        };
        let binning = request.binning.unwrap_or(shared.default_binning);
        if !(1..=4).contains(&binning) {
            return Err(LivestackError::Invalid("binning must be 1 to 4".into()));
        }
        let kappa = request.kappa.unwrap_or(DEFAULT_KAPPA);
        if !(1.0..=10.0).contains(&kappa) {
            return Err(LivestackError::Invalid("kappa must be 1 to 10".into()));
        }
        if request
            .hfr_factor
            .is_some_and(|f| !(1.1..=10.0).contains(&f))
        {
            return Err(LivestackError::Invalid(
                "hfrFactor must be 1.1 to 10".into(),
            ));
        }
        let session = Arc::new(Session {
            id: Uuid::now_v7(),
            target: clean(&request.target),
            filter: clean(&request.filter),
            settings: Settings {
                binning,
                combine: request.combine.unwrap_or_default(),
                kappa,
                hfr_factor: request.hfr_factor,
            },
            started_at: shared.clock.now(),
            reserved: AtomicU64::new(0),
            data: Mutex::new(Data::new()),
        });
        shared.reserve_hint(&session)?;
        let view = session.view();
        shared.state.lock().sessions.push(session.clone());
        shared.publish_stack(&session);
        Ok(view)
    }

    /// All sessions, newest first, with the memory figures.
    #[must_use]
    pub fn list(&self) -> LivestackSessionList {
        let sessions: Vec<_> = self.shared.state.lock().sessions.clone();
        LivestackSessionList {
            items: sessions.iter().rev().map(|s| s.view()).collect(),
            memory_budget_bytes: self.shared.budget,
            memory_used_bytes: self.shared.reserved.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames(),
        }
    }

    /// One session.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`].
    pub fn get(&self, id: Uuid) -> Result<LivestackSession, LivestackError> {
        Ok(self.shared.session(id)?.view())
    }

    /// Stop a session and free its stack and masters. Stopping a stopped session does nothing.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`].
    pub fn stop(&self, id: Uuid) -> Result<LivestackSession, LivestackError> {
        let session = self.shared.session(id)?;
        self.shared.free(&session, LivestackSessionState::Stopped);
        Ok(session.view())
    }

    /// Start a stopped or failed session again with an empty stack.
    ///
    /// # Errors
    /// [`LivestackError::State`] for a session that runs, [`LivestackError::MemoryBudget`].
    pub fn restart(&self, id: Uuid) -> Result<LivestackSession, LivestackError> {
        let session = self.shared.session(id)?;
        {
            let mut data = session.data.lock();
            if data.active() {
                return Err(LivestackError::State(
                    "the live-stack session is already running".into(),
                ));
            }
            *data = Data::new();
        }
        self.shared.reserve_hint(&session)?;
        self.shared.publish_stack(&session);
        Ok(session.view())
    }

    /// Stop a session and remove it.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`].
    pub fn delete(&self, id: Uuid) -> Result<(), LivestackError> {
        let session = self.shared.session(id)?;
        self.shared.free(&session, LivestackSessionState::Stopped);
        self.shared.state.lock().sessions.retain(|s| s.id != id);
        Ok(())
    }

    /// Copy the stack as `u16` samples. Blocking: call from a blocking context.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`] and [`LivestackError::NoStack`].
    pub fn snapshot(&self, id: Uuid) -> Result<StackSnapshot, LivestackError> {
        let session = self.shared.session(id)?;
        let data = session.data.lock();
        let stacker = data
            .stacker
            .as_ref()
            .filter(|s| s.frames() > 0)
            .ok_or(LivestackError::NoStack(id))?;
        let (w, h) = stacker.size();
        let mut pixels = Vec::new();
        stacker.accumulator().to_u16(&mut pixels);
        Ok(StackSnapshot {
            width: w as u32,
            height: h as u32,
            channels: stacker.channels() as u8,
            pixels,
            frames: stacker.frames(),
            rejected_frames: data.rejected_frames,
            rejected_samples: stacker.rejected_samples(),
            updated_at: data.updated_at.unwrap_or(session.started_at),
        })
    }

    /// Check that a session holds a stack without copying it.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`] and [`LivestackError::NoStack`].
    pub fn stack_info_light(&self, id: Uuid) -> Result<(), LivestackError> {
        let session = self.shared.session(id)?;
        let data = session.data.lock();
        data.stacker
            .as_ref()
            .filter(|s| s.frames() > 0)
            .map(|_| ())
            .ok_or(LivestackError::NoStack(id))
    }

    /// Summary of a stack. Blocking.
    ///
    /// # Errors
    /// As [`Self::snapshot`].
    pub fn stack_info(&self, id: Uuid) -> Result<LivestackStack, LivestackError> {
        let snap = self.snapshot(id)?;
        let stats = plane_statistics(
            &snap.pixels,
            snap.width * u32::from(snap.channels),
            snap.height,
        );
        Ok(LivestackStack {
            session_id: id,
            frames: snap.frames,
            rejected_frames: snap.rejected_frames,
            rejected_samples: snap.rejected_samples,
            width: snap.width,
            height: snap.height,
            channels: snap.channels,
            median: stats.median,
            noise: stats.mad * 1.4826,
            updated_at: snap.updated_at.into(),
        })
    }

    /// Encode the stack. Blocking.
    ///
    /// # Errors
    /// As [`Self::snapshot`], and [`LivestackError::Io`] when encoding fails.
    pub fn preview(
        &self,
        id: Uuid,
        options: &PreviewOptions,
    ) -> Result<bytes::Bytes, LivestackError> {
        let snap = self.snapshot(id)?;
        render_preview(
            &snap.pixels,
            snap.width as usize,
            snap.height as usize,
            usize::from(snap.channels),
            options,
        )
        .map_err(|e| LivestackError::Io(e.to_string()))
    }

    /// Compose mono stacks into one RGB image (PNG or JPEG per `options`). Blocking.
    ///
    /// # Errors
    /// [`LivestackError::Invalid`] without a session or with stacks of different sizes or
    /// colour stacks; otherwise as [`Self::snapshot`].
    pub fn composite(
        &self,
        red: Option<Uuid>,
        green: Option<Uuid>,
        blue: Option<Uuid>,
        options: &PreviewOptions,
    ) -> Result<bytes::Bytes, LivestackError> {
        if red.is_none() && green.is_none() && blue.is_none() {
            return Err(LivestackError::Invalid(
                "name at least one of red, green and blue".into(),
            ));
        }
        let [first, second, third] =
            [red, green, blue].map(|id| id.map(|id| self.snapshot(id)).transpose());
        let planes = [first?, second?, third?];
        let present: Vec<&StackSnapshot> = planes.iter().flatten().collect();
        let (width, height) = (present[0].width, present[0].height);
        if present
            .iter()
            .any(|s| s.channels != 1 || (s.width, s.height) != (width, height))
        {
            return Err(LivestackError::Invalid(
                "a composite needs mono stacks of one size".into(),
            ));
        }
        composite_rgb(
            planes
                .each_ref()
                .map(|plane| plane.as_ref().map(|s| &s.pixels[..])),
            width as usize,
            height as usize,
            options,
        )
        .map_err(|e| LivestackError::Io(e.to_string()))
    }

    /// The masters of a session.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`].
    pub fn masters(&self, id: Uuid) -> Result<LivestackMasterList, LivestackError> {
        let session = self.shared.session(id)?;
        let data = session.data.lock();
        let mut items = Vec::new();
        for (kind, master) in [
            (LivestackMasterKind::Bias, &data.masters.bias),
            (LivestackMasterKind::Dark, &data.masters.dark),
            (LivestackMasterKind::Flat, &data.masters.flat),
        ] {
            if let Some(master) = master {
                items.push(LivestackMasterInfo {
                    kind,
                    frames: master.frames,
                });
            }
        }
        Ok(LivestackMasterList { items })
    }

    /// Average saved images into a master of the session. Blocking: reads the files.
    ///
    /// # Errors
    /// [`LivestackError::Invalid`] for a bad list, [`LivestackError::ImageNotFound`],
    /// [`LivestackError::Mismatch`] for another size than the stack, and
    /// [`LivestackError::MemoryBudget`].
    pub fn set_master(
        &self,
        id: Uuid,
        kind: LivestackMasterKind,
        image_ids: &[Uuid],
    ) -> Result<LivestackMasterInfo, LivestackError> {
        if image_ids.is_empty() || image_ids.len() > MAX_MASTER_FRAMES {
            return Err(LivestackError::Invalid(format!(
                "a master needs 1 to {MAX_MASTER_FRAMES} images"
            )));
        }
        let session = self.shared.session(id)?;
        if !session.data.lock().active() {
            return Err(LivestackError::State(
                "the live-stack session is not running".into(),
            ));
        }
        let binning = session.settings.binning;
        let mut builder: Option<MasterBuilder> = None;
        let mut shape = None;
        for image in image_ids {
            let record = self
                .shared
                .imaging
                .catalog()
                .get(*image)
                .ok_or(LivestackError::ImageNotFound(*image))?;
            let frame = read_frame(&record).map_err(|e| match e {
                ReadError::NotSaved => LivestackError::ImageNotFound(*image),
                ReadError::Io(detail) => LivestackError::Io(detail),
            })?;
            let reduced = self
                .shared
                .pool
                .install(|| reduce(&frame, binning))
                .map_err(|e| LivestackError::Mismatch(e.to_string()))?;
            let this = (reduced.width, reduced.height, reduced.channels);
            let builder = builder.get_or_insert_with(|| {
                shape = Some(this);
                MasterBuilder::new(this.0, this.1, this.2)
            });
            if shape != Some(this) {
                return Err(LivestackError::Mismatch(
                    "the master images differ in size".into(),
                ));
            }
            builder
                .add(&reduced.data)
                .map_err(|e| LivestackError::Mismatch(e.to_string()))?;
        }
        let master = builder
            .and_then(MasterBuilder::finish)
            .ok_or_else(|| LivestackError::Invalid("no image was read".into()))?;
        let info = LivestackMasterInfo {
            kind,
            frames: master.frames,
        };
        let mut data = session.data.lock();
        if !data.active() {
            return Err(LivestackError::State(
                "the live-stack session is not running".into(),
            ));
        }
        if let Some((w, h, c)) = data.size
            && (master.width, master.height, master.channels)
                != (w as usize, h as usize, usize::from(c))
        {
            return Err(LivestackError::Mismatch(
                "the master does not match the stack size".into(),
            ));
        }
        *data.masters.slot(kind) = Some(master);
        match self.shared.apply_masters(&session, &mut data) {
            Ok(()) => Ok(info),
            Err(error) => {
                *data.masters.slot(kind) = None;
                let _ = self.shared.apply_masters(&session, &mut data);
                Err(error)
            }
        }
    }

    /// Remove a master.
    ///
    /// # Errors
    /// [`LivestackError::NotFound`].
    pub fn clear_master(&self, id: Uuid, kind: LivestackMasterKind) -> Result<(), LivestackError> {
        let session = self.shared.session(id)?;
        let mut data = session.data.lock();
        *data.masters.slot(kind) = None;
        self.shared.apply_masters(&session, &mut data)
    }

    /// Write the stack as FITS (one file for a mono stack, `_R`, `_G` and `_B` for colour) with
    /// `NCOMBINE` and `STACKCNT`, and register the images in the catalog. Blocking.
    ///
    /// # Errors
    /// As [`Self::snapshot`], and [`LivestackError::Io`] for write failures.
    pub fn save(&self, id: Uuid, name: Option<&str>) -> Result<LivestackSaved, LivestackError> {
        let session = self.shared.session(id)?;
        let (snap, reference, exposure_s) = {
            let data = session.data.lock();
            let stacker = data
                .stacker
                .as_ref()
                .filter(|s| s.frames() > 0)
                .ok_or(LivestackError::NoStack(id))?;
            let mut pixels = Vec::new();
            stacker.accumulator().to_u16(&mut pixels);
            let (w, h) = stacker.size();
            (
                StackSnapshot {
                    width: w as u32,
                    height: h as u32,
                    channels: stacker.channels() as u8,
                    pixels,
                    frames: stacker.frames(),
                    rejected_frames: data.rejected_frames,
                    rejected_samples: stacker.rejected_samples(),
                    updated_at: data.updated_at.unwrap_or(session.started_at),
                },
                data.reference.clone(),
                data.exposure_s,
            )
        };
        let reference = reference.ok_or(LivestackError::NoStack(id))?;
        let dir = self.shared.imaging.picture_folder().path.join("livestack");
        let stem = file_stem(name, &session, snap.frames);
        let planes = split_planes(&snap);
        let tags: &[&str] = if planes.len() == 3 {
            &["_R", "_G", "_B"]
        } else {
            &[""]
        };
        let now = self.shared.clock.now();
        let mut ids = Vec::new();
        for (plane, tag) in planes.into_iter().zip(tags) {
            let (path, relative) = unique_path(&dir, &format!("{stem}{tag}"));
            let meta = stack_meta(&reference, &session, &snap, exposure_s, now);
            let frame = RawFrame {
                width: snap.width,
                height: snap.height,
                bit_depth: 16,
                pixels: Pixels::from_vec(plane),
                sensor_type: SensorType::Monochrome,
                bayer_offset: (0, 0),
                exposure_start: now,
                exposure_duration: std::time::Duration::from_secs_f64(exposure_s.max(0.0)),
            };
            let size = write_fits(&path, &frame, &meta, &FitsWriteOptions::default())
                .map_err(|e| LivestackError::Io(format!("writing {}: {e}", path.display())))?;
            let stats = plane_statistics(&frame.pixels, snap.width, snap.height);
            let mut record = (*reference).clone();
            record.id = meta.image.id;
            record.captured_at = now;
            record.image_type = ImageType::Snapshot;
            record.exposure = frame.exposure_duration;
            record.width = snap.width;
            record.height = snap.height;
            record.binning = meta.image.binning.0;
            record.stats = Some(stats);
            record.stars = None;
            record.saved = true;
            record.file = Some(StoredFile {
                path,
                relative: format!("livestack/{relative}"),
                format: FileFormat::Fits,
                size_bytes: size,
            });
            record.meta = Arc::new(meta);
            ids.push(self.shared.imaging.register_saved(record).id);
        }
        Ok(LivestackSaved {
            image_ids: ids,
            frames: snap.frames,
        })
    }
}

fn file_stem(name: Option<&str>, session: &Session, frames: u32) -> String {
    let raw = match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(name) => name.to_owned(),
        None => format!(
            "{}_{}_stack_{frames}x",
            session.target.as_deref().unwrap_or("target"),
            session.filter.as_deref().unwrap_or("all")
        ),
    };
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    clean.chars().take(80).collect()
}

fn unique_path(dir: &Path, stem: &str) -> (PathBuf, String) {
    let mut n = 1u32;
    loop {
        let file = if n == 1 {
            format!("{stem}.fits")
        } else {
            format!("{stem}-{n}.fits")
        };
        let path = dir.join(&file);
        if !path.exists() {
            return (path, file);
        }
        n += 1;
    }
}

fn split_planes(snap: &StackSnapshot) -> Vec<Vec<u16>> {
    if snap.channels == 1 {
        return vec![snap.pixels.clone()];
    }
    (0..3)
        .map(|c| snap.pixels.iter().skip(c).step_by(3).copied().collect())
        .collect()
}

fn stack_meta(
    reference: &ImageRecord,
    session: &Session,
    snap: &StackSnapshot,
    exposure_s: f64,
    now: Timestamp,
) -> ImageMetadata {
    let mut meta = (*reference.meta).clone();
    meta.image.id = Uuid::now_v7();
    meta.image.image_type = ImageType::Snapshot;
    meta.image.exposure_s = exposure_s;
    meta.image.exposure_start = Some(reference.captured_at);
    meta.image.exposure_mid = Some(now);
    let bin = session.settings.binning;
    let base = meta.image.binning;
    meta.image.binning = (base.0.saturating_mul(bin), base.1.saturating_mul(bin));
    meta.camera.sensor_type = Some(SensorType::Monochrome);
    meta.camera.bayer_offset = None;
    let card = |key: &str, value: HeaderValue, comment: &str| GenericHeader {
        key: key.to_owned(),
        value,
        comment: Some(comment.to_owned()),
    };
    meta.extra.extend([
        card(
            "NCOMBINE",
            HeaderValue::Int(i64::from(snap.frames)),
            "Frames combined into this stack",
        ),
        card(
            "STACKCNT",
            HeaderValue::Int(i64::from(snap.frames)),
            "Frames in the live stack",
        ),
        card(
            "STACKMOD",
            HeaderValue::Str(
                match session.settings.combine {
                    LivestackCombine::Mean => "mean",
                    LivestackCombine::KappaSigma => "kappa-sigma",
                }
                .to_owned(),
            ),
            "Combine mode",
        ),
        card(
            "STACKBIN",
            HeaderValue::Int(i64::from(bin)),
            "Binning applied while stacking",
        ),
    ]);
    meta
}

enum ReadError {
    NotSaved,
    Io(String),
}

/// Read the saved file of a record into a frame with the sensor layout the capture recorded.
fn read_frame(record: &ImageRecord) -> Result<RawFrame, ReadError> {
    let file = record.file.as_ref().ok_or(ReadError::NotSaved)?;
    // No idle buffers: the frame's memory goes back to the allocator when it is dropped.
    let pool = FramePool::new(0);
    let mut frame = match file.format {
        FileFormat::Fits => read_fits(&file.path, &pool).map(|r| r.0),
        FileFormat::Tiff => read_tiff(&file.path, &pool),
        FileFormat::Xisf => read_xisf(&file.path, &pool).map(|r| r.0),
    }
    .map_err(|e| ReadError::Io(format!("reading {}: {e}", file.path.display())))?;
    if let Some(sensor) = record.meta.camera.sensor_type {
        frame.sensor_type = sensor;
    }
    if let Some(offset) = record.meta.camera.bayer_offset {
        frame.bayer_offset = offset;
    }
    Ok(frame)
}

impl Shared {
    fn session(&self, id: Uuid) -> Result<Arc<Session>, LivestackError> {
        self.state
            .lock()
            .sessions
            .iter()
            .find(|s| s.id == id)
            .cloned()
            .ok_or(LivestackError::NotFound(id))
    }

    fn shut_down(&self) {
        let _state = self.state.lock();
        self.stop.cancel();
        self.wake.notify_all();
    }

    /// Reserve `bytes` for the session or report how much is free.
    fn reserve(&self, session: &Session, bytes: usize) -> Result<(), LivestackError> {
        let bytes = bytes as u64;
        let old = session.reserved.load(Ordering::Acquire);
        let mut total = self.reserved.load(Ordering::Acquire);
        loop {
            let others = total.saturating_sub(old);
            if others + bytes > self.budget {
                return Err(LivestackError::MemoryBudget {
                    needed: bytes,
                    available: self.budget.saturating_sub(others),
                    budget: self.budget,
                });
            }
            match self.reserved.compare_exchange(
                total,
                others + bytes,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    session.reserved.store(bytes, Ordering::Release);
                    return Ok(());
                }
                Err(actual) => total = actual,
            }
        }
    }

    fn release(&self, session: &Session) {
        let old = session.reserved.swap(0, Ordering::AcqRel);
        self.reserved.fetch_sub(old, Ordering::AcqRel);
    }

    /// Check the budget at session start from the newest saved light frame, when there is one.
    fn reserve_hint(&self, session: &Session) -> Result<(), LivestackError> {
        let filter = ImageFilter {
            image_type: Some(ImageType::Light),
            saved_only: true,
            ..ImageFilter::default()
        };
        let (newest, _) = self.imaging.catalog().list(&filter, None, 1);
        let Some(record) = newest.first() else {
            return Ok(());
        };
        let mosaic = record
            .meta
            .camera
            .sensor_type
            .is_some_and(|s| BayerPattern::from_sensor(s, (0, 0)).is_some());
        let need = estimate_bytes(
            &session.settings.stacker(),
            record.width,
            record.height,
            mosaic,
            false,
        )
        .map_err(|e| LivestackError::Invalid(e.to_string()))?;
        self.reserve(session, need)
    }

    /// Drop the stack and masters of a session and leave it in `state`.
    fn free(&self, session: &Session, state: LivestackSessionState) {
        {
            let mut data = session.data.lock();
            data.stacker = None;
            data.reference = None;
            data.masters = Masters::default();
            data.state = state;
            data.updated_at = Some(self.clock.now());
            self.release(session);
        }
        self.publish_stack(session);
    }

    /// Rebuild the calibration from the masters and reserve their memory.
    fn apply_masters(&self, session: &Session, data: &mut Data) -> Result<(), LivestackError> {
        let calibration = data
            .masters
            .calibration()
            .map_err(|e| LivestackError::Mismatch(e.to_string()))?;
        let Some(stacker) = data.stacker.as_mut() else {
            return Ok(()); // applied when the first frame creates the stack
        };
        let samples = {
            let (w, h) = stacker.size();
            w * h * stacker.channels()
        };
        let need = data.base_bytes
            + if data.masters.any() {
                Calibration::bytes_for(samples)
            } else {
                0
            };
        self.reserve(session, need)?;
        stacker
            .set_calibration(calibration)
            .map_err(|e| LivestackError::Mismatch(e.to_string()))
    }

    fn publish_stack(&self, session: &Session) {
        let data = session.data.lock();
        let event = LivestackStackEvent {
            session_id: session.id,
            state: data.state,
            frames: data.frames,
            rejected_frames: data.rejected_frames,
            width: data.size.map(|s| s.0),
            height: data.size.map(|s| s.1),
            reason: data.reason.map(str::to_owned),
            updated_at: data.updated_at.unwrap_or(session.started_at).into(),
        };
        drop(data);
        self.bus
            .emit(Event::Livestack(Arc::new(LivestackEvent::Stack(event))));
    }

    fn publish_frame(&self, event: LivestackFrameEvent) {
        self.bus
            .emit(Event::Livestack(Arc::new(LivestackEvent::Frame(event))));
    }

    fn offer(&self, record: Arc<ImageRecord>) {
        if record.image_type != ImageType::Light || record.file.is_none() {
            return;
        }
        let mut state = self.state.lock();
        if !state.sessions.iter().any(|s| s.accepts(&record)) {
            return;
        }
        let mut dropped = None;
        if state.queue.len() >= QUEUE_CAPACITY {
            dropped = state.queue.pop_front();
        }
        state.queue.push_back(record);
        self.wake.notify_one();
        drop(state);
        if let Some(old) = dropped {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            self.publish_frame(LivestackFrameEvent {
                session_id: None,
                image_id: old.id,
                outcome: LivestackFrameOutcome::Dropped,
                reason: Some("queue-full".to_owned()),
                stars: None,
                inliers: None,
                rms_px: None,
                shift_px: None,
                rotation_deg: None,
                hfr_px: None,
                frames: 0,
            });
        }
    }

    async fn listen(self: Arc<Self>) {
        let mut events = self.bus.subscribe();
        loop {
            tokio::select! {
                () = self.stop.cancelled() => break,
                received = events.recv() => match received {
                    Ok(stamped) => {
                        if let Event::Imaging(ImagingEvent::Saved(record)) = stamped.event {
                            self.offer(record);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
        self.shut_down();
    }

    /// The stacking thread.
    fn run(self: &Arc<Self>) {
        loop {
            let record = {
                let mut state = self.state.lock();
                loop {
                    if self.stop.is_cancelled() {
                        return;
                    }
                    if let Some(record) = state.queue.pop_front() {
                        self.busy.store(true, Ordering::Release);
                        break record;
                    }
                    self.wake.wait(&mut state);
                }
            };
            self.handle(&record);
            let _state = self.state.lock();
            self.busy.store(false, Ordering::Release);
        }
    }

    fn handle(&self, record: &Arc<ImageRecord>) {
        let sessions: Vec<Arc<Session>> = {
            let state = self.state.lock();
            state
                .sessions
                .iter()
                .filter(|s| s.accepts(record))
                .cloned()
                .collect()
        };
        if sessions.is_empty() {
            return;
        }
        let frame = match read_frame(record) {
            Ok(frame) => frame,
            Err(error) => {
                if let ReadError::Io(detail) = &error {
                    tracing::warn!(image = %record.id, "live stack cannot read the frame: {detail}");
                }
                for session in &sessions {
                    self.rejected(session, record, "unreadable");
                }
                return;
            }
        };
        for session in &sessions {
            self.process(session, record, &frame);
        }
    }

    fn rejected(&self, session: &Session, record: &ImageRecord, reason: &str) {
        let frames = {
            let mut data = session.data.lock();
            data.reject(reason);
            data.frames
        };
        self.publish_frame(LivestackFrameEvent {
            session_id: Some(session.id),
            image_id: record.id,
            outcome: LivestackFrameOutcome::Rejected,
            reason: Some(reason.to_owned()),
            stars: None,
            inliers: None,
            rms_px: None,
            shift_px: None,
            rotation_deg: None,
            hfr_px: None,
            frames,
        });
        self.publish_stack(session);
    }

    fn process(&self, session: &Arc<Session>, record: &Arc<ImageRecord>, frame: &RawFrame) {
        let mut data = session.data.lock();
        if !data.active() {
            return;
        }
        if data.stacker.is_none()
            && let Err(error) = self.allocate(session, &mut data, frame)
        {
            let (state, reason) = match &error {
                LivestackError::MemoryBudget { .. } => {
                    (LivestackSessionState::Failed, Some(REASON_MEMORY_BUDGET))
                }
                _ => (LivestackSessionState::Waiting, None),
            };
            if state == LivestackSessionState::Failed {
                data.state = state;
                data.reason = reason;
                data.updated_at = Some(self.clock.now());
            }
            drop(data);
            tracing::warn!(session = %session.id, "live stack cannot allocate: {error}");
            self.rejected(session, record, "memory");
            return;
        }
        let Some(stacker) = data.stacker.as_mut() else {
            return;
        };
        let outcome = self.pool.install(|| stacker.add_frame(frame));
        let frames = stacker.frames();
        let rejected_samples = stacker.rejected_samples();
        let mut event = LivestackFrameEvent {
            session_id: Some(session.id),
            image_id: record.id,
            outcome: LivestackFrameOutcome::Accepted,
            reason: None,
            stars: None,
            inliers: None,
            rms_px: None,
            shift_px: None,
            rotation_deg: None,
            hfr_px: None,
            frames,
        };
        match outcome {
            FrameOutcome::Reference(info) | FrameOutcome::Accepted(info) => {
                let is_reference = matches!(outcome, FrameOutcome::Reference(_));
                event.outcome = if is_reference {
                    LivestackFrameOutcome::Reference
                } else {
                    LivestackFrameOutcome::Accepted
                };
                event.stars = Some(u32::try_from(info.stars).unwrap_or(u32::MAX));
                event.inliers = Some(u32::try_from(info.inliers).unwrap_or(u32::MAX));
                event.rms_px = Some(info.rms_px);
                event.shift_px = Some(info.shift_px);
                event.rotation_deg = Some(info.rotation_deg);
                event.hfr_px = info.hfr_px;
                data.frames = frames;
                data.rejected_samples = rejected_samples;
                data.exposure_s += record.exposure.as_secs_f64();
                data.last_image = Some(record.id);
                if is_reference {
                    data.reference_image = Some(record.id);
                    data.reference = Some(record.clone());
                }
                data.state = LivestackSessionState::Running;
                data.updated_at = Some(self.clock.now());
            }
            FrameOutcome::Rejected(rejection) => {
                event.outcome = LivestackFrameOutcome::Rejected;
                event.reason = Some(rejection.reason().to_owned());
                data.reject(rejection.reason());
                data.updated_at = Some(self.clock.now());
            }
        }
        drop(data);
        self.publish_frame(event);
        self.publish_stack(session);
    }

    /// Create the stack of a session from its first frame.
    fn allocate(
        &self,
        session: &Session,
        data: &mut Data,
        frame: &RawFrame,
    ) -> Result<(), LivestackError> {
        let config = session.settings.stacker();
        let mosaic = BayerPattern::from_sensor(frame.sensor_type, frame.bayer_offset).is_some();
        let estimate = |masters: bool| {
            estimate_bytes(&config, frame.width, frame.height, mosaic, masters)
                .map_err(|e| LivestackError::Invalid(e.to_string()))
        };
        let need = estimate(data.masters.any())?;
        data.base_bytes = estimate(false)?;
        self.reserve(session, need)?;
        let created = Stacker::new(config, frame)
            .map_err(|e| LivestackError::Invalid(e.to_string()))
            .and_then(|mut stacker| {
                let calibration = data
                    .masters
                    .calibration()
                    .map_err(|e| LivestackError::Mismatch(e.to_string()))?;
                stacker
                    .set_calibration(calibration)
                    .map_err(|e| LivestackError::Mismatch(e.to_string()))?;
                Ok(stacker)
            });
        match created {
            Ok(stacker) => {
                let (w, h) = stacker.size();
                data.size = Some((w as u32, h as u32, stacker.channels() as u8));
                data.stacker = Some(stacker);
                Ok(())
            }
            Err(error) => {
                self.release(session);
                Err(error)
            }
        }
    }
}

/// Convert the API preview query into the compute options.
#[must_use]
pub fn preview_options(
    width: Option<u32>,
    png: bool,
    quality: Option<u8>,
    stretch: Option<StretchParams>,
) -> PreviewOptions {
    PreviewOptions {
        width: Some(width.unwrap_or(1024).max(16)),
        format: if png {
            PreviewFormat::Png
        } else {
            PreviewFormat::Jpeg {
                quality: quality.unwrap_or(85).clamp(1, 100),
            }
        },
        stretch,
    }
}
