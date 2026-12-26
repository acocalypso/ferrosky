// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Incidents/IncidentRecorder.cs

//! The flight recorder (C# `IncidentRecorder`, docs/INCIDENTS.md §1): keeps the last minutes of
//! frames (telemetry, star crops and a binned context image), opens an incident on a trigger,
//! extends it until the guiding recovered (plus a tail) and saves it through the
//! [`IncidentStore`] on a background thread.
//!
//! Differences to C#, none of them visible in the recorded data:
//! - The recorder is fed by the guide loop with `&mut self` (the guider holds it inside its
//!   state), so the C# `gate` only guards what the save thread shares: the ids being saved and
//!   the event outbox.
//! - Saves run in order on one `std` worker thread (C# `saves.ContinueWith`); [`saves`]
//!   completes through a oneshot once the saves queued so far are written. Images are copied
//!   from the shared buffers there, not on the guide loop.
//! - Pixel buffers and records are shared through `Arc`s where C# shares references.
//! - A panic of a provider (tags, context, settings), of the diagnoser, of a save or of an event
//!   subscriber is what C# catches as an exception: it is reported as an `EngineFault` with the
//!   type `panic`.
//!
//! [`saves`]: IncidentRecorder::saves

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

use super::diagnoser::IncidentDiagnoser;
use super::model::{
    Incident, IncidentContext, IncidentEndReason, IncidentFrameRecord, IncidentKind,
    IncidentMarker, IncidentMarkerType, IncidentTags, IncidentTrigger,
};
use super::settings::IncidentSettings;
use super::store::{IncidentImage, IncidentImageKind, IncidentStore};
use crate::core::clock::{Clock, Time};
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::guiding::engine_faults::EngineFaults;
use crate::guiding::events::GuiderEvent;
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::state::GuiderState;
use crate::imaging::fits_writer;
use crate::imaging::frame_preprocessor::PreprocessInfo;

/// Frame facts the recorder writes as FITS keywords and uses for the crops (C# `internal`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IncidentFrameInfo {
    /// How the frame was preprocessed.
    pub preprocess: PreprocessInfo,
    /// Name of the dark library in use.
    pub dark_library: Option<String>,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
    /// Search region half-size, px.
    pub search_region: i32,
}

/// Provider of the guider context at the end of an incident.
pub type ContextFn = Box<dyn Fn() -> IncidentContext + Send>;
/// Provider of the guider settings JSON.
pub type SettingsJsonFn = Box<dyn Fn() -> Option<String> + Send>;
/// Provider of the incident tags.
pub type TagsFn = Box<dyn Fn() -> IncidentTags + Send>;
/// Event sink.
pub type PublishFn = Arc<dyn Fn(GuiderEvent) + Send + Sync>;

/// A star crop of a frame (C# `IncidentRecorder.Crop`). Positions are sensor pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crop {
    /// Index of the star in the frame's star list (the primary's index for the primary crop).
    pub star: i32,
    /// Left edge.
    pub x0: i32,
    /// Top edge.
    pub y0: i32,
    /// Width.
    pub width: i32,
    /// Height.
    pub height: i32,
    /// Row-major pixels.
    pub pixels: Vec<u16>,
}

// Longest history (frames) kept in a long calibration; its middle keeps telemetry only.
const MAX_HISTORY: usize = 4000;

// secondary star crops per frame: every secondary of the default 9 guide stars
// (StarFinderOptions.MaxStars)
const SECONDARY_CROPS: usize = 8;

// side of a secondary crop, px: PHD2's default search region (15 px) on each side of the star
const SECONDARY_CROP_SIZE: i32 = 31;

// side of the primary crop, px: 2 × the search region + 1, at least a secondary crop; at most
// 95 px (a 47 px search region) to bound the memory per buffered frame
const PRIMARY_CROP_MIN: i32 = SECONDARY_CROP_SIZE;
const PRIMARY_CROP_MAX: i32 = 95;

// guide frames before the rolling RMS counts (spike threshold and recovery): fewer give no
// stable RMS
const MIN_RMS_FRAMES: usize = 10;

// long side of the context image, px: enough to see the field, small enough to keep minutes of
// frames in memory
const CONTEXT_LONG_SIDE_PX: f64 = 480.0;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the save thread shares with the recorder (the C# `gate` parts it touches).
struct Sink {
    clock: Arc<dyn Clock>,
    publish: PublishFn,
    faults: EngineFaults,
    outbox: Mutex<Vec<GuiderEvent>>,
    saving: Mutex<HashSet<String>>,
}

impl Sink {
    /// A swallowed panic, reported as an `EngineFault` with the next flush; false while that
    /// source is rate-limited.
    fn fault(&self, source: &str, message: &str) -> bool {
        let Some(e) = self
            .faults
            .report(self.clock.utc_now(), source, "panic", message, None)
        else {
            return false;
        };

        lock(&self.outbox).push(e);
        true
    }

    /// A swallowed error, reported like [`Self::fault`].
    fn fault_error<E: std::error::Error>(&self, source: &str, error: &E) -> bool {
        let Some(e) = self
            .faults
            .report_error(self.clock.utc_now(), source, error)
        else {
            return false;
        };

        lock(&self.outbox).push(e);
        true
    }

    /// C# `Flush`: hands the queued events to the subscriber, outside every lock.
    fn flush(&self) {
        let events: Vec<GuiderEvent> = {
            let mut outbox = lock(&self.outbox);
            if outbox.is_empty() {
                return;
            }
            std::mem::take(&mut *outbox)
        };

        for e in events {
            let publish = self.publish.clone();
            if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| publish(e))) {
                // subscribers must not break recording
                self.fault("IncidentRecorder.Publish", &panic_message(payload.as_ref()));
            }
        }
    }
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown panic".to_owned()
    }
}

/// A frame in the history.
struct Entry {
    record: Arc<IncidentFrameRecord>,
    context: Option<Arc<Vec<u16>>>,
    crops: Option<Arc<Vec<Crop>>>,
    width: i32,
    height: i32,
    binning: i32,
    start: Time,
    keywords: Arc<BTreeMap<String, String>>,
    /// An incident holds its images (they must not be reused).
    shared: bool,
}

/// A frame of an open incident.
struct Slot {
    record: Arc<IncidentFrameRecord>,
    context: Option<Arc<Vec<u16>>>,
    crops: Option<Arc<Vec<Crop>>>,
    width: i32,
    height: i32,
    binning: i32,
    start: Time,
    keywords: Option<Arc<BTreeMap<String, String>>>,
    /// Reopened incidents: the images are kept (around a trigger or the recovery).
    keep: bool,
}

impl Slot {
    fn telemetry(r: Arc<IncidentFrameRecord>) -> Self {
        let start = r.time;
        Self {
            record: r,
            context: None,
            crops: None,
            width: 0,
            height: 0,
            binning: 1,
            start,
            keywords: None,
            keep: false,
        }
    }

    fn drop_images(&mut self) {
        self.context = None;
        self.crops = None;
    }
}

/// A frame with its telemetry (the C# key ring tuple).
type KeyFrame = (Arc<GuideFrame>, Arc<IncidentFrameRecord>);

struct TriggerBuilder {
    time: Time,
    kind: IncidentKind,
    code: Option<GuideErrorCode>,
    message: String,
    detail: Option<String>,
    /// Note of a manual mark.
    note: Option<String>,
    /// `None` until the next frame when the trigger came between frames.
    frame: Option<i64>,
    /// A held spike: the last good frame before it (for the key frames).
    last_good: Option<KeyFrame>,
    /// A held spike: its own frame (for the key frames).
    trigger_frame: Option<Arc<GuideFrame>>,
    /// A held spike: the rolling RMS before it.
    baseline: Option<f64>,
}

impl TriggerBuilder {
    fn new(
        time: Time,
        kind: IncidentKind,
        code: Option<GuideErrorCode>,
        message: String,
        detail: Option<String>,
        frame: Option<i64>,
        note: Option<String>,
    ) -> Self {
        Self {
            time,
            kind,
            code,
            message,
            detail,
            note,
            frame,
            last_good: None,
            trigger_frame: None,
            baseline: None,
        }
    }

    fn build(&self) -> IncidentTrigger {
        IncidentTrigger {
            time: self.time,
            kind: self.kind,
            code: self.code,
            message: self.message.clone(),
            detail: self.detail.clone(),
            frame: self.frame,
        }
    }
}

struct Open {
    id: String,
    kind: IncidentKind,
    /// The stored incident this one continues (reopened), else `None`.
    previous: Option<Incident>,
    occurrences: i32,
    reopened: bool,
    tags: IncidentTags,
    note: Option<String>,
    settings_json: Option<String>,
    cap_at: Time,
    /// Rolling RMS (″) when the occurrence started: the recovery threshold is a multiple of it.
    baseline: Option<f64>,
    triggers: Vec<TriggerBuilder>,
    markers: Vec<IncidentMarker>,
    frames: Vec<Slot>,
    keys: BTreeMap<i64, Arc<GuideFrame>>,
    /// Frames whose full image becomes a key frame when they are recorded.
    key_wanted: HashSet<i64>,
    needs_recovery: bool,
    manual_until: Time,
    calm_frames: i32,
    recovered_at: Option<Time>,
    pending_stop: bool,
    images_after_trigger: usize,
    images_after_recovery: usize,
}

impl Open {
    fn new(id: String, kind: IncidentKind, tags: IncidentTags) -> Self {
        Self {
            id,
            kind,
            previous: None,
            occurrences: 1,
            reopened: false,
            tags,
            note: None,
            settings_json: None,
            cap_at: Time::MIN,
            baseline: None,
            triggers: Vec::new(),
            markers: Vec::new(),
            frames: Vec::new(),
            keys: BTreeMap::new(),
            key_wanted: HashSet::new(),
            needs_recovery: false,
            manual_until: Time::MIN,
            calm_frames: 0,
            recovered_at: None,
            pending_stop: false,
            images_after_trigger: 0,
            images_after_recovery: 0,
        }
    }
}

/// The last closed incident (telemetry only), for reopening it.
struct Closed {
    id: String,
    kind: IncidentKind,
    at: Time,
    incident: Incident,
}

/// An image of a closed incident before it is copied out of the shared buffers.
struct ImageSource {
    image: IncidentImage,
    pixels: ImagePixels,
}

enum ImagePixels {
    Buffer(Arc<Vec<u16>>),
    Crop(Arc<Vec<Crop>>, usize),
    Frame(Arc<GuideFrame>),
}

impl ImageSource {
    fn into_image(self) -> IncidentImage {
        let pixels = match &self.pixels {
            ImagePixels::Buffer(b) => b.as_ref().clone(),
            ImagePixels::Crop(c, i) => c.get(*i).map_or_else(Vec::new, |c| c.pixels.clone()),
            ImagePixels::Frame(f) => f.pixels.clone(),
        };
        IncidentImage {
            pixels,
            ..self.image
        }
    }
}

struct SaveWork {
    target: Arc<IncidentStore>,
    incident: Incident,
    images: Vec<ImageSource>,
}

enum SaveJob {
    Save(Box<SaveWork>),
    Barrier(oneshot::Sender<()>),
}

/// The flight recorder (see the module documentation). Fed by the guide loop (frames, alerts,
/// state changes).
pub struct IncidentRecorder {
    sink: Arc<Sink>,
    context_now: ContextFn,
    settings_json: SettingsJsonFn,
    history: VecDeque<Entry>,
    recent: VecDeque<Arc<IncidentFrameRecord>>,
    key_ring: Vec<KeyFrame>,
    window: VecDeque<f64>,
    session_spikes: Vec<Time>,
    pool: Vec<Vec<u16>>,

    settings: IncidentSettings,
    store: Option<Arc<IncidentStore>>,
    tags_now: Option<TagsFn>,
    tags: IncidentTags,
    calibration_start: Option<Time>,
    window_sum_sq: f64,
    warmup_frames: i32,
    last_above: bool,
    last_coach: bool,
    open: Option<Open>,
    pending_spike: Option<TriggerBuilder>,
    last_closed: Option<Closed>,
    saver: Option<mpsc::Sender<SaveJob>>,
}

impl std::fmt::Debug for IncidentRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncidentRecorder")
            .field("recording_id", &self.recording_id())
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl IncidentRecorder {
    /// Most full-resolution key frames one occurrence keeps in memory (each is a whole frame).
    pub const MAX_KEY_FRAMES: usize = 8;
    /// Frames with images around a trigger or recovery of a reopened incident (each side).
    pub const REPEAT_IMAGE_FRAMES: usize = 5;
    /// Frames a spike waits before it opens an incident. A runaway, a mount that stopped
    /// responding or a lost star show as a jump of the error first; their alert, when it follows
    /// within these frames, gives the incident its kind and the spike joins it.
    pub const SPIKE_CONFIRM_FRAMES: usize = 8;

    /// A recorder publishing its events through `publish`.
    #[must_use]
    pub fn new(
        clock: Arc<dyn Clock>,
        publish: PublishFn,
        context_now: ContextFn,
        settings_json: SettingsJsonFn,
    ) -> Self {
        Self {
            sink: Arc::new(Sink {
                clock,
                publish,
                faults: EngineFaults::new(),
                outbox: Mutex::new(Vec::new()),
                saving: Mutex::new(HashSet::new()),
            }),
            context_now,
            settings_json,
            history: VecDeque::new(),
            recent: VecDeque::new(),
            key_ring: Vec::new(),
            window: VecDeque::new(),
            session_spikes: Vec::new(),
            pool: Vec::new(),
            settings: IncidentSettings::default(),
            store: None,
            tags_now: None,
            tags: IncidentTags::default(),
            calibration_start: None,
            window_sum_sq: 0.0,
            warmup_frames: 0,
            last_above: false,
            last_coach: false,
            open: None,
            pending_spike: None,
            last_closed: None,
            saver: None,
        }
    }

    /// Recording: enabled and a store is set.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.settings.enabled && self.store.is_some()
    }

    /// Id of the incident being recorded.
    #[must_use]
    pub fn recording_id(&self) -> Option<&str> {
        self.open.as_ref().map(|o| o.id.as_str())
    }

    /// Completes when the saves queued so far are written (C# `Saves` task).
    pub fn saves(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let rx = self.saver.as_ref().and_then(|tx| {
            let (done, rx) = oneshot::channel();
            tx.send(SaveJob::Barrier(done)).ok().map(|()| rx)
        });
        async move {
            if let Some(rx) = rx {
                let _ = rx.await;
            }
        }
    }

    /// Bytes of image data held in memory (history, key frames, open incident); for cost
    /// measurements.
    #[must_use]
    pub fn buffered_bytes(&self) -> i64 {
        let mut arrays: HashSet<usize> = HashSet::new();
        let mut bytes: i64 = 0;
        let mut count = |a: &[u16]| {
            if !a.is_empty() && arrays.insert(a.as_ptr().addr()) {
                bytes += i64::try_from(std::mem::size_of_val(a)).unwrap_or(i64::MAX);
            }
        };

        for e in &self.history {
            if let Some(c) = &e.context {
                count(c);
            }
            for c in e.crops.iter().flat_map(|c| c.iter()) {
                count(&c.pixels);
            }
        }

        for (f, _) in &self.key_ring {
            count(&f.pixels);
        }

        if let Some(o) = &self.open {
            for f in &o.frames {
                if let Some(c) = &f.context {
                    count(c);
                }
                for c in f.crops.iter().flat_map(|c| c.iter()) {
                    count(&c.pixels);
                }
            }

            for k in o.keys.values() {
                count(&k.pixels);
            }
        }

        bytes
    }

    /// True in the states the recorder records: calibrating and guiding (paused and lost
    /// included).
    #[must_use]
    pub fn is_recording_state(s: GuiderState) -> bool {
        s == GuiderState::Calibrating || s.is_guiding_active()
    }

    /// The incident kind an alert code triggers, `None` for codes that never trigger.
    #[must_use]
    pub fn kind_of(code: GuideErrorCode) -> Option<IncidentKind> {
        match code {
            GuideErrorCode::StarLost | GuideErrorCode::StarReacquireTimeout => {
                Some(IncidentKind::StarLost)
            }
            GuideErrorCode::RunawayDetected => Some(IncidentKind::Runaway),
            GuideErrorCode::MountNotResponding => Some(IncidentKind::MountNotResponding),
            GuideErrorCode::SettleTimeout => Some(IncidentKind::SettleTimeout),
            GuideErrorCode::CameraCaptureFailed
            | GuideErrorCode::CameraReconnecting
            | GuideErrorCode::CameraFailed => Some(IncidentKind::CameraFailure),
            GuideErrorCode::MountSlewing
            | GuideErrorCode::MountParked
            | GuideErrorCode::MountTrackingOff
            | GuideErrorCode::MountDisconnected => Some(IncidentKind::MountPaused),
            GuideErrorCode::CalibrationFailedRaNoMove
            | GuideErrorCode::CalibrationFailedDecNoMove
            | GuideErrorCode::CalibrationFailedBacklash
            | GuideErrorCode::CalibrationFailedStarLost => Some(IncidentKind::CalibrationFailed),
            GuideErrorCode::PulseLimitReached => Some(IncidentKind::PulseLimited),
            GuideErrorCode::PulseOutputFailed => Some(IncidentKind::PulseOutputFailed),
            GuideErrorCode::DecFlipCorrected => Some(IncidentKind::DecFlipCorrected),
            _ => None,
        }
    }

    /// New settings. Turning the recorder off saves an open incident (`Stopped`) and drops all
    /// buffers.
    pub fn configure(&mut self, s: &IncidentSettings) {
        self.settings = s.clone();
        if !self.is_active() {
            self.reset();
        }

        self.sink.flush();
    }

    /// Sets the store (`None` stops recording) and where the tags of new incidents come from.
    pub fn set_store(&mut self, s: Option<Arc<IncidentStore>>, tags: Option<TagsFn>) {
        let same = match (&s, &self.store) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.reset();
            self.last_closed = None;
        }

        self.store = s;
        self.tags_now = tags;
        self.refresh_tags();
        self.sink.flush();
    }

    // ------------------------------------------------------------------------- loop events

    /// The guider state changed; `in_frame` while the guide loop processes a frame.
    pub fn on_state_changed(&mut self, next: GuiderState, prev: GuiderState, in_frame: bool) {
        if !self.is_active() {
            return;
        }

        if next == GuiderState::Calibrating && prev != GuiderState::Calibrating {
            // the before-window of a calibration incident is the calibration from its first
            // frame
            self.calibration_start = Some(self.sink.clock.utc_now());
            self.clear_history();
        } else if next != GuiderState::Calibrating {
            self.calibration_start = None;
        }

        if !Self::is_recording_state(next)
            && self.open.is_none()
            && let Some(spike) = self.pending_spike.take()
        {
            // guiding ended before the spike was confirmed: record it now
            self.trigger_core(spike, None);
        }

        if !Self::is_recording_state(next) && self.open.is_some() {
            if in_frame {
                // the frame that ended guiding belongs to the incident: close after it was
                // recorded
                if let Some(o) = &mut self.open {
                    o.pending_stop = true;
                }
            } else {
                self.close(IncidentEndReason::Stopped);
            }
        }

        self.sink.flush();
    }

    /// Guiding started: a new session for the spike detection.
    pub fn on_guiding_started(&mut self) {
        self.window.clear();
        self.window_sum_sq = 0.0;
        self.warmup_frames = 0;
        self.last_above = false;
        self.session_spikes.clear();
        self.refresh_tags();
    }

    /// Guiding resumed after a pause: the first frames may carry the pause's error.
    pub fn on_resumed(&mut self) {
        self.warmup_frames = 0;
        self.last_above = false;
    }

    /// An alert: starts, joins or reopens an incident when its code triggers one while
    /// recording. Returns the incident id, `None` when the alert triggered nothing. `frame` is
    /// the frame being processed, `None` between frames (the trigger then belongs to the next
    /// frame).
    pub fn on_alert(
        &mut self,
        code: GuideErrorCode,
        msg: &str,
        detail: Option<&str>,
        st: GuiderState,
        frame: Option<i64>,
    ) -> Option<String> {
        let kind = Self::kind_of(code)?;
        if !Self::is_recording_state(st) {
            return None;
        }

        let id = if self.is_active() {
            let now = self.sink.clock.utc_now();
            Some(self.trigger_core(
                TriggerBuilder::new(
                    now,
                    kind,
                    Some(code),
                    msg.to_owned(),
                    detail.map(str::to_owned),
                    frame,
                    None,
                ),
                None,
            ))
        } else {
            None
        };

        self.sink.flush();
        id
    }

    /// A manual mark: the last 2 minutes and the next 30 s (or it joins the open incident).
    /// Returns the incident id.
    ///
    /// # Errors
    /// Why no mark was made: the recorder is off, or the guider is neither guiding nor
    /// calibrating.
    pub fn mark(&mut self, note: Option<&str>, st: GuiderState) -> Result<String, String> {
        let r = self.mark_core(note, st);
        self.sink.flush();
        r
    }

    fn mark_core(&mut self, note: Option<&str>, st: GuiderState) -> Result<String, String> {
        if !self.is_active() {
            return Err("The incident recorder is off".to_owned());
        }

        if !Self::is_recording_state(st) {
            return Err("Incidents can only be marked while guiding or calibrating".to_owned());
        }

        let mut note = note
            .filter(|n| !n.trim().is_empty())
            .map(|n| n.trim().to_owned());
        if let Some(n) = &mut note
            && n.encode_utf16().count() > 500
        {
            *n = utf16_prefix(n, 500);
        }

        let now = self.sink.clock.utc_now();
        Ok(self.trigger_core(
            TriggerBuilder::new(
                now,
                IncidentKind::Manual,
                None,
                "Marked by the user".to_owned(),
                note.clone(),
                None,
                note.clone(),
            ),
            note,
        ))
    }

    /// A frame processed while recording (its state before or after processing is a recording
    /// state). Builds the crops and the context image, keeps them in the history, detects
    /// spikes, extends/closes the open incident.
    #[allow(
        clippy::needless_pass_by_value,
        reason = "T63 contract signature (C# passes the record struct by value)"
    )]
    pub fn on_frame(
        &mut self,
        r: IncidentFrameRecord,
        f: &Arc<GuideFrame>,
        info: IncidentFrameInfo,
    ) {
        if !self.is_active() {
            return;
        }

        let s = self.settings.clone();
        let record = Arc::new(r);
        let frame = f;

        // images (a few ms)
        let binning = Self::context_binning(frame.width, frame.height);
        let len = usize::try_from(frame.width / binning * (frame.height / binning)).unwrap_or(0);
        let target = self.rent(len);
        let context = Self::bin_mean(frame, binning, Some(target));
        let crops = Self::crops(frame, &record, info.search_region);
        let keywords = keywords(&info);
        let mut entry = Entry {
            record: record.clone(),
            context: Some(Arc::new(context)),
            crops: Some(Arc::new(crops)),
            width: frame.width,
            height: frame.height,
            binning,
            start: frame_start(frame, &record),
            keywords: Arc::new(keywords),
            shared: false,
        };

        let now = record.time;
        self.detect_spike(&record, frame, &info, &s);
        let confirm = i64::try_from(Self::SPIKE_CONFIRM_FRAMES).unwrap_or(i64::MAX);
        if self.open.is_none()
            && self
                .pending_spike
                .as_ref()
                .is_some_and(|spike| spike.frame.is_some_and(|sf| record.frame - sf >= confirm))
            && let Some(spike) = self.pending_spike.take()
        {
            self.trigger_core(spike, None);
        }

        if let Some(o) = &mut self.open {
            for t in o.triggers.iter_mut().filter(|t| t.frame.is_none()) {
                t.frame = Some(record.frame);
                o.key_wanted.insert(record.frame);
            }

            add_slot(o, &mut entry);
            if o.key_wanted.contains(&record.frame) {
                add_key(o, frame, record.frame, false);
            }
        }

        self.add_history(entry, now, &s);
        self.add_recent(record.clone(), now, &s);
        self.key_ring.push((frame.clone(), record.clone()));
        if self.key_ring.len() > 2 {
            self.key_ring.remove(0);
        }

        if self.open.is_some() {
            self.update_recovery(&record, frame, &info, &s);
            self.check_close(now, &s);
        }

        self.sink.flush();
    }

    /// The loop finished a frame: an incident whose guiding stopped during the frame closes now
    /// if its frame was not recorded.
    pub fn frame_done(&mut self) {
        if self.open.as_ref().is_some_and(|o| o.pending_stop) {
            self.close(IncidentEndReason::Stopped);
        }

        self.sink.flush();
    }

    // ---------------------------------------------------------------------------- triggers

    fn trigger_core(&mut self, t: TriggerBuilder, note: Option<String>) -> String {
        let id = if self.open.is_some() {
            self.join(t, note);
            self.open
                .as_ref()
                .map_or_else(String::new, |o| o.id.clone())
        } else if self.last_closed.as_ref().is_some_and(|c| {
            c.kind == t.kind
                && seconds_between(t.time, c.at) <= self.settings.repeat_seconds
                && (lock(&self.sink.saving).contains(&c.id)
                    || self.store.as_ref().is_some_and(|s| s.exists(&c.id)))
        }) {
            match self.last_closed.take() {
                Some(c) => {
                    let id = c.id.clone();
                    self.reopen(c, t);
                    id
                }
                None => String::new(),
            }
        } else {
            let baseline = self
                .pending_spike
                .as_ref()
                .and_then(|p| p.baseline)
                .or(t.baseline);
            self.start(t, note, baseline)
        };

        if self.open.is_some()
            && let Some(spike) = self.pending_spike.take()
        {
            // the spike that preceded this trigger joins its incident
            self.join(spike, None);
        }

        id
    }

    /// `baseline`: rolling RMS before a held spike (the frames since then carry its error),
    /// else the current one.
    fn start(&mut self, t: TriggerBuilder, note: Option<String>, baseline: Option<f64>) -> String {
        self.refresh_tags();
        let id = match &self.store {
            Some(s) => s.reserve_id(t.time, t.kind),
            None => String::new(),
        };
        let mut o = Open::new(id, t.kind, self.tags.clone());
        o.note.clone_from(&note);
        o.settings_json = self.safe_settings_json();
        o.cap_at = self.cap_time(t.time);
        o.baseline = baseline.or_else(|| self.rms());
        for e in &mut self.history {
            add_slot(&mut o, e);
        }

        let (time, kind) = (t.time, t.kind);
        let id = o.id.clone();
        self.open = Some(o);
        self.last_closed = None;
        self.join(t, note);
        lock(&self.sink.outbox).push(GuiderEvent::IncidentStarted {
            t: time,
            id: id.clone(),
            kind,
        });
        id
    }

    fn reopen(&mut self, c: Closed, t: TriggerBuilder) {
        let baseline = self
            .pending_spike
            .as_ref()
            .and_then(|p| p.baseline)
            .or(t.baseline)
            .or_else(|| self.rms());
        let mut o = Open::new(c.id.clone(), c.kind, c.incident.tags.clone());
        o.occurrences = c.incident.occurrences + 1;
        o.note.clone_from(&c.incident.note);
        o.settings_json.clone_from(&c.incident.settings_json);
        o.cap_at = self.cap_time(t.time);
        o.baseline = baseline;
        o.reopened = true;

        // the telemetry since the incident closed, images only for the frames just before the
        // trigger
        let last_frame = c.incident.frames.last().map_or(i64::MIN, |f| f.frame);
        let after: Vec<usize> = (0..self.history.len())
            .filter(|&i| self.history[i].record.frame > last_frame)
            .collect();
        let with_images = &after[after.len().saturating_sub(Self::REPEAT_IMAGE_FRAMES)..];
        let first_with_images = with_images
            .first()
            .map_or(i64::MAX, |&i| self.history[i].record.frame);
        for r in self
            .recent
            .iter()
            .filter(|r| r.frame > last_frame && r.frame < first_with_images)
        {
            o.frames.push(Slot::telemetry(r.clone()));
        }

        for &i in with_images {
            add_slot(&mut o, &mut self.history[i]);
            if let Some(last) = o.frames.last_mut() {
                last.keep = true;
            }
        }

        o.previous = Some(c.incident);
        let (time, kind, id) = (t.time, t.kind, o.id.clone());
        self.open = Some(o);
        self.last_closed = None;
        self.join(t, None);
        lock(&self.sink.outbox).push(GuiderEvent::IncidentStarted { t: time, id, kind });
    }

    fn join(&mut self, t: TriggerBuilder, note: Option<String>) {
        let post_seconds = self.settings.post_seconds;
        let Some(o) = self.open.as_mut() else {
            return;
        };

        if let Some(n) = note
            && o.note.is_none()
        {
            o.note = Some(n);
        }

        if t.kind == IncidentKind::Spike {
            self.session_spikes.push(t.time);
        }

        if t.kind == IncidentKind::Manual {
            let until = add_seconds(t.time, post_seconds);
            o.manual_until = if o.manual_until > until {
                o.manual_until
            } else {
                until
            };
        } else {
            // restart the recovery condition
            o.needs_recovery = true;
            o.calm_frames = 0;
            o.recovered_at = None;
        }

        // key frames: the last good frame before the trigger, and the trigger frame (a held
        // spike brings both along)
        let last_good = t.last_good.clone().or_else(|| {
            self.key_ring
                .iter()
                .rev()
                .find(|k| k.1.star_found && t.frame.is_none_or(|f| k.1.frame < f))
                .cloned()
        });
        if let Some((frame, record)) = &last_good {
            add_key(o, frame, record.frame, false);
        }

        if let (Some(f), Some(image)) = (t.frame, &t.trigger_frame) {
            add_key(o, image, f, false);
        } else if let Some(wanted) = t.frame {
            o.key_wanted.insert(wanted);
        }

        if o.reopened {
            o.images_after_trigger = Self::REPEAT_IMAGE_FRAMES;
            keep_last_slots(o);
        }

        // the trigger and note markers are built when the incident closes: a trigger between
        // frames gets its frame later
        o.triggers.push(t);
    }

    fn detect_spike(
        &mut self,
        r: &Arc<IncidentFrameRecord>,
        frame: &Arc<GuideFrame>,
        info: &IncidentFrameInfo,
        s: &IncidentSettings,
    ) {
        if self.last_coach && !r.coach_measurement {
            // guiding output was off during the measurement: the first guided frames correct its
            // drift
            self.warmup_frames = 0;
            self.last_above = false;
        }

        self.last_coach = r.coach_measurement;
        let (Some(ra), Some(dec)) = (r.ra_distance_raw, r.dec_distance_raw) else {
            return;
        };
        if r.state != GuiderState::Guiding
            || !r.star_found
            || r.settling
            || r.dithering
            || r.coach_measurement
        {
            return;
        }

        let error = (ra * ra + dec * dec).sqrt() * info.pixel_scale;
        let rms = self.rms();
        let limit = self.absolute_limit(s);
        let above = rms.is_some_and(|v| error > s.spike_factor * v && error > limit);
        if above && !self.last_above && self.warmup_frames >= s.spike_warmup_frames {
            let v = rms.unwrap_or(f64::NAN);
            let message = format!(
                "Spike: total error {}″, {} × the rolling RMS {}″",
                fixed(error, 2),
                fixed(error / v, 1),
                fixed(v, 2)
            );
            let detail = format!("error {}″, RMS {}″", fixed(error, 2), fixed(v, 2));
            let mut spike = TriggerBuilder::new(
                r.time,
                IncidentKind::Spike,
                None,
                message,
                Some(detail),
                Some(r.frame),
                None,
            );
            spike.last_good = self.key_ring.iter().rev().find(|k| k.1.star_found).cloned();
            spike.trigger_frame = Some(frame.clone());
            spike.baseline = rms;
            if self.open.is_some() {
                self.trigger_core(spike, None);
            } else if self.pending_spike.is_none() {
                self.pending_spike = Some(spike);
            }
        }

        self.last_above = above;
        self.warmup_frames += 1;
        self.window.push_back(error);
        self.window_sum_sq += error * error;
        let max = usize::try_from(s.spike_window.max(1)).unwrap_or(1);
        while self.window.len() > max {
            if let Some(old) = self.window.pop_front() {
                self.window_sum_sq -= old * old;
            }
        }
    }

    fn update_recovery(
        &mut self,
        r: &IncidentFrameRecord,
        frame: &Arc<GuideFrame>,
        info: &IncidentFrameInfo,
        s: &IncidentSettings,
    ) {
        let absolute = self.absolute_limit(s);
        let Some(o) = self.open.as_mut() else {
            return;
        };
        if !o.needs_recovery || o.recovered_at.is_some() {
            return;
        }

        let limit = s.recovery_rms_factor * o.baseline.unwrap_or(absolute / s.recovery_rms_factor);
        let calm = r.state == GuiderState::Guiding
            && r.star_found
            && !r.coach_measurement
            && match (r.ra_distance_raw, r.dec_distance_raw) {
                (Some(ra), Some(dec)) => (ra * ra + dec * dec).sqrt() * info.pixel_scale < limit,
                _ => false,
            };
        o.calm_frames = if calm { o.calm_frames + 1 } else { 0 };
        if o.calm_frames < s.recovery_frames.max(1) {
            return;
        }

        o.recovered_at = Some(r.time);
        o.markers.push(IncidentMarker {
            time: r.time,
            frame: Some(r.frame),
            marker_type: IncidentMarkerType::Recovered,
            text: Some("Recovered".to_owned()),
        });
        add_key(o, frame, r.frame, true);
        if o.reopened {
            keep_last_slots(o);
            o.images_after_recovery = Self::REPEAT_IMAGE_FRAMES;
        }
    }

    fn check_close(&mut self, now: Time, s: &IncidentSettings) {
        let Some(o) = &self.open else {
            return;
        };

        let reason = if o.pending_stop {
            Some(IncidentEndReason::Stopped)
        } else if o.needs_recovery
            && o.recovered_at
                .is_some_and(|rec| now >= add_seconds(rec, s.post_seconds))
            && now >= o.manual_until
        {
            Some(IncidentEndReason::Recovered)
        } else if !o.needs_recovery && now >= o.manual_until {
            Some(IncidentEndReason::Manual)
        } else if now >= o.cap_at {
            Some(IncidentEndReason::Cap)
        } else {
            None
        };
        if let Some(r) = reason {
            self.close(r);
        }
    }

    // ------------------------------------------------------------------- closing and saving

    #[allow(
        clippy::too_many_lines,
        reason = "1:1 port of the C# Close: one incident record and its image list"
    )]
    fn close(&mut self, reason: IncidentEndReason) {
        let Some(mut o) = self.open.take() else {
            return;
        };
        let now = self.sink.clock.utc_now();
        let prev = o.previous.take();
        if o.reopened {
            // images only around the triggers and the recovery
            for slot in o.frames.iter_mut().filter(|f| !f.keep) {
                slot.drop_images();
            }
        }

        let records: Vec<IncidentFrameRecord> =
            o.frames.iter().map(|f| f.record.as_ref().clone()).collect();
        let mut frames: Vec<IncidentFrameRecord> =
            prev.as_ref().map_or_else(Vec::new, |p| p.frames.clone());
        frames.extend(records);
        let mut markers: Vec<IncidentMarker> = prev.as_ref().map_or_else(Vec::new, |p| {
            p.markers
                .iter()
                .filter(|m| m.marker_type != IncidentMarkerType::End)
                .cloned()
                .collect()
        });
        markers.extend(o.markers.iter().cloned());
        markers.extend(gap_markers(&o));
        for t in &o.triggers {
            markers.push(IncidentMarker {
                time: t.time,
                frame: t.frame,
                marker_type: IncidentMarkerType::Trigger,
                text: Some(t.message.clone()),
            });
            if let Some(note) = &t.note {
                markers.push(IncidentMarker {
                    time: t.time,
                    frame: t.frame,
                    marker_type: IncidentMarkerType::Note,
                    text: Some(note.clone()),
                });
            }
        }

        let start = prev.as_ref().map_or_else(
            || {
                o.frames.first().map_or_else(
                    || o.triggers.first().map_or(now, |t| t.time),
                    |f| f.record.time,
                )
            },
            |p| p.start,
        );
        let end = match frames.last() {
            Some(last) if last.time > start => last.time,
            _ => now,
        };
        markers.push(IncidentMarker {
            time: end,
            frame: frames.last().map(|f| f.frame),
            marker_type: IncidentMarkerType::End,
            text: Some(format!("{reason:?}")),
        });
        let first = o.frames.iter().find(|f| f.context.is_some());

        let context_now = &self.context_now;
        let context = match std::panic::catch_unwind(AssertUnwindSafe(context_now)) {
            Ok(c) => c,
            Err(payload) => {
                self.sink
                    .fault("IncidentRecorder.Context", &panic_message(payload.as_ref()));
                IncidentContext::default()
            }
        };

        let mut triggers: Vec<IncidentTrigger> =
            prev.as_ref().map_or_else(Vec::new, |p| p.triggers.clone());
        triggers.extend(o.triggers.iter().map(TriggerBuilder::build));

        // earlier spikes of the session: before the incident's (last) spike, or before its
        // first trigger
        let reference = if o.kind == IncidentKind::Spike {
            triggers
                .iter()
                .filter(|t| t.kind == IncidentKind::Spike)
                .map(|t| t.time)
                .max()
        } else {
            triggers.first().map(|t| t.time)
        };
        let mut earlier_spikes: Vec<Time> = Vec::new();
        for t in &self.session_spikes {
            if reference.is_some_and(|r| *t < r) && !earlier_spikes.contains(t) {
                earlier_spikes.push(*t);
            }
        }

        markers.sort_by_key(|m| m.time);
        let frame_count = i32::try_from(frames.len()).unwrap_or(i32::MAX);
        let incident = Incident {
            id: o.id.clone(),
            start,
            end,
            kind: o.kind,
            triggers,
            markers,
            occurrences: o.occurrences,
            end_reason: reason,
            note: o.note.clone(),
            tags: o.tags.clone(),
            context: IncidentContext {
                earlier_spikes,
                ..context
            },
            sensor_width: first
                .map(|f| f.width)
                .or(prev.as_ref().map(|p| p.sensor_width))
                .unwrap_or(0),
            sensor_height: first
                .map(|f| f.height)
                .or(prev.as_ref().map(|p| p.sensor_height))
                .unwrap_or(0),
            context_binning: first
                .map(|f| f.binning)
                .or(prev.as_ref().map(|p| p.context_binning))
                .unwrap_or(1),
            settings_json: o.settings_json.clone(),
            frames,
            frame_count,
            ..Incident::default()
        };

        let mut images: Vec<ImageSource> = Vec::new();
        for f in &o.frames {
            let keywords = f.keywords.as_ref().map(|k| k.as_ref().clone());
            if let Some(ctx) = &f.context {
                images.push(ImageSource {
                    image: IncidentImage {
                        frame: f.record.frame,
                        kind: IncidentImageKind::Context,
                        width: f.width / f.binning,
                        height: f.height / f.binning,
                        binning: f.binning,
                        time: f.start,
                        exposure_ms: f.record.exposure_ms,
                        keywords: keywords.clone(),
                        ..IncidentImage::default()
                    },
                    pixels: ImagePixels::Buffer(ctx.clone()),
                });
            }

            if let Some(crops) = &f.crops {
                for (i, c) in crops.iter().enumerate() {
                    images.push(ImageSource {
                        image: IncidentImage {
                            frame: f.record.frame,
                            kind: IncidentImageKind::Crop,
                            star: c.star,
                            x0: c.x0,
                            y0: c.y0,
                            width: c.width,
                            height: c.height,
                            time: f.start,
                            exposure_ms: f.record.exposure_ms,
                            keywords: keywords.clone(),
                            ..IncidentImage::default()
                        },
                        pixels: ImagePixels::Crop(crops.clone(), i),
                    });
                }
            }
        }

        for (&frame_number, key) in &o.keys {
            let slot = o
                .frames
                .iter()
                .rev()
                .find(|f| f.record.frame == frame_number);
            images.push(ImageSource {
                image: IncidentImage {
                    frame: frame_number,
                    kind: IncidentImageKind::Key,
                    width: key.width,
                    height: key.height,
                    time: slot.map_or(key.start_time, |s| s.start),
                    exposure_ms: key.exposure_ms,
                    keywords: slot
                        .and_then(|s| s.keywords.as_ref())
                        .map(|k| k.as_ref().clone()),
                    ..IncidentImage::default()
                },
                pixels: ImagePixels::Frame(key.clone()),
            });
        }

        self.last_closed = Some(Closed {
            id: o.id.clone(),
            kind: o.kind,
            at: now,
            incident: incident.clone(),
        });
        let Some(target) = self.store.clone() else {
            return;
        };
        lock(&self.sink.saving).insert(o.id.clone());
        self.queue_save(SaveWork {
            target,
            incident,
            images,
        });
    }

    /// Queues a save on the worker thread (started on first use; a save runs inline when no
    /// thread can be started).
    fn queue_save(&mut self, work: SaveWork) {
        if self.saver.is_none() {
            let (tx, rx) = mpsc::channel::<SaveJob>();
            let sink = self.sink.clone();
            let spawned = std::thread::Builder::new()
                .name("incident-saves".to_owned())
                .spawn(move || {
                    while let Ok(job) = rx.recv() {
                        match job {
                            SaveJob::Save(w) => save_core(&sink, *w),
                            SaveJob::Barrier(done) => {
                                let _ = done.send(());
                            }
                        }
                    }
                });
            if spawned.is_ok() {
                self.saver = Some(tx);
            }
        }

        let job = SaveJob::Save(Box::new(work));
        let rejected = match &self.saver {
            Some(tx) => tx.send(job).err().map(|e| e.0),
            None => Some(job),
        };
        if let Some(SaveJob::Save(w)) = rejected {
            self.saver = None;
            save_core(&self.sink, *w);
        }
    }

    // ----------------------------------------------------------------------------- buffers

    fn add_history(&mut self, e: Entry, now: Time, s: &IncidentSettings) {
        self.history.push_back(e);
        if let Some(cs) = self.calibration_start {
            // long calibration: keep its first and its last frames with images, the middle as
            // telemetry
            let head_end = add_seconds(cs, s.max_seconds / 2.0);
            let tail_start = add_seconds(now, -s.max_seconds / 2.0);
            for old in &mut self.history {
                if old.record.time >= tail_start {
                    break;
                }

                if old.record.time > head_end && old.context.is_some() {
                    release(&mut self.pool, old);
                }
            }

            while self.history.len() > MAX_HISTORY {
                let Some(i) = self.history.iter().position(|x| x.record.time > head_end) else {
                    break;
                };
                if let Some(mut victim) = self.history.remove(i) {
                    release(&mut self.pool, &mut victim);
                }
            }

            return;
        }

        let limit = add_seconds(now, -s.pre_seconds);
        while self.history.front().is_some_and(|f| f.record.time < limit) {
            if let Some(mut first) = self.history.pop_front() {
                release(&mut self.pool, &mut first);
            }
        }
    }

    fn add_recent(&mut self, r: Arc<IncidentFrameRecord>, now: Time, s: &IncidentSettings) {
        self.recent.push_back(r);
        let limit = add_seconds(now, -s.repeat_seconds);
        while self
            .recent
            .front()
            .is_some_and(|f| f.time < limit || self.recent.len() > MAX_HISTORY)
        {
            self.recent.pop_front();
        }
    }

    fn clear_history(&mut self) {
        for mut e in std::mem::take(&mut self.history) {
            release(&mut self.pool, &mut e);
        }
    }

    fn reset(&mut self) {
        if self.open.is_some() {
            self.close(IncidentEndReason::Stopped);
        }

        self.clear_history();
        self.recent.clear();
        self.key_ring.clear();
        self.pending_spike = None;
        self.window.clear();
        self.window_sum_sq = 0.0;
        self.warmup_frames = 0;
        self.last_above = false;
        self.calibration_start = None;
    }

    fn rent(&mut self, length: usize) -> Vec<u16> {
        while let Some(a) = self.pool.pop() {
            if a.len() == length {
                return a;
            }
        }

        vec![0; length]
    }

    // ----------------------------------------------------------------------------- helpers

    #[allow(clippy::cast_precision_loss, reason = "C# int → double")]
    fn rms(&self) -> Option<f64> {
        (self.window.len() >= MIN_RMS_FRAMES)
            .then(|| (self.window_sum_sq.max(0.0) / self.window.len() as f64).sqrt())
    }

    fn absolute_limit(&self, s: &IncidentSettings) -> f64 {
        match self.tags.imaging_scale {
            Some(scale) if scale > 0.0 => s.spike_imaging_fraction * scale,
            _ => s.spike_fallback_arcsec,
        }
    }

    fn cap_time(&self, trigger: Time) -> Time {
        add_seconds(
            trigger,
            (self.settings.max_seconds - self.settings.pre_seconds).max(self.settings.post_seconds),
        )
    }

    fn refresh_tags(&mut self) {
        let Some(f) = &self.tags_now else {
            self.tags = IncidentTags::default();
            return;
        };

        match std::panic::catch_unwind(AssertUnwindSafe(f)) {
            Ok(t) => self.tags = t,
            Err(payload) => {
                // keep the previous tags
                self.sink
                    .fault("IncidentRecorder.Tags", &panic_message(payload.as_ref()));
            }
        }
    }

    fn safe_settings_json(&self) -> Option<String> {
        let f = &self.settings_json;
        match std::panic::catch_unwind(AssertUnwindSafe(f)) {
            Ok(s) => s,
            Err(payload) => {
                self.sink.fault(
                    "IncidentRecorder.Settings",
                    &panic_message(payload.as_ref()),
                );
                None
            }
        }
    }

    /// Context image binning: about 480 px on the long side.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "C# (int)Math.Round of a small positive ratio"
    )]
    pub fn context_binning(width: i32, height: i32) -> i32 {
        ((f64::from(width.max(height)) / CONTEXT_LONG_SIDE_PX).round() as i32).max(1)
    }

    /// Mean of `binning` × `binning` blocks (whole blocks only), rounded half up; `target` is
    /// reused when it has the right length.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "C# (ushort) of a mean of 16-bit values; sizes are positive"
    )]
    pub fn bin_mean(frame: &GuideFrame, binning: i32, target: Option<Vec<u16>>) -> Vec<u16> {
        let b = usize::try_from(binning.max(1)).unwrap_or(1);
        let w = usize::try_from(frame.width).unwrap_or(0);
        let h = usize::try_from(frame.height).unwrap_or(0);
        let (bw, bh) = (w / b, h / b);
        let mut dst = match target {
            Some(t) if t.len() == bw * bh => t,
            _ => vec![0; bw * bh],
        };
        if b == 1 {
            dst.copy_from_slice(&frame.pixels[..bw * bh]);
            return dst;
        }

        let mut sums = vec![0u32; bw];
        let n = (b * b) as u32;
        for by in 0..bh {
            sums.fill(0);
            for j in 0..b {
                let start = (by * b + j) * w;
                let row = &frame.pixels[start..start + bw * b];
                for (sum, block) in sums.iter_mut().zip(row.chunks_exact(b)) {
                    *sum += block.iter().map(|&p| u32::from(p)).sum::<u32>();
                }
            }

            for (d, &sum) in dst[by * bw..(by + 1) * bw].iter_mut().zip(&sums) {
                *d = ((sum + n / 2) / n) as u16;
            }
        }

        dst
    }

    /// The primary crop (side clamp(2 × search region + 1, 31, 95)) and up to 8 secondary crops
    /// (31 px).
    #[must_use]
    pub fn crops(frame: &GuideFrame, r: &IncidentFrameRecord, search_region: i32) -> Vec<Crop> {
        let mut list = Vec::new();
        let primary_index = r.stars.iter().position(|s| s.is_primary);
        let center = match (r.star, primary_index) {
            (Some(star), _) if star.is_valid => star,
            (_, Some(i)) => GuidePoint::new(r.stars[i].x, r.stars[i].y),
            _ => match r.lock {
                Some(l) if l.is_valid => l,
                _ => GuidePoint::INVALID,
            },
        };
        let primary_star = primary_index.map_or(0, |i| i32::try_from(i).unwrap_or(i32::MAX));
        if center.is_valid {
            list.push(crop_at(
                frame,
                center,
                (2 * search_region + 1).clamp(PRIMARY_CROP_MIN, PRIMARY_CROP_MAX),
                primary_star,
            ));
        }

        let mut secondaries = 0;
        for (i, s) in r.stars.iter().enumerate() {
            if secondaries >= SECONDARY_CROPS {
                break;
            }
            if Some(i) == primary_index || !s.x.is_finite() || !s.y.is_finite() {
                continue;
            }

            list.push(crop_at(
                frame,
                GuidePoint::new(s.x, s.y),
                SECONDARY_CROP_SIZE,
                i32::try_from(i).unwrap_or(i32::MAX),
            ));
            secondaries += 1;
        }

        list
    }
}

/// C# `SaveCore`, on the save thread.
fn save_core(sink: &Sink, work: SaveWork) {
    let SaveWork {
        target,
        incident,
        images,
    } = work;
    let id = incident.id.clone();
    let mut faulted = false;
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let diagnosis = match std::panic::catch_unwind(AssertUnwindSafe(|| {
            IncidentDiagnoser::diagnose(&incident)
        })) {
            Ok(d) => Some(d),
            Err(payload) => {
                faulted |= sink.fault("IncidentDiagnoser", &panic_message(payload.as_ref()));
                None
            }
        };

        let images: Vec<IncidentImage> = images.into_iter().map(ImageSource::into_image).collect();
        target.save(
            Incident {
                diagnosis,
                ..incident
            },
            &images,
        )
    }));
    match outcome {
        Ok(Ok(_)) => {}
        Ok(Err(e)) => {
            // a failed save (disk full, folder deleted meanwhile) must not affect guiding
            faulted |= sink.fault_error("IncidentRecorder.Save", &e);
        }
        Err(payload) => {
            faulted |= sink.fault("IncidentRecorder.Save", &panic_message(payload.as_ref()));
        }
    }

    lock(&sink.saving).remove(&id);
    if faulted {
        sink.flush();
    }
}

/// Stretches of frames of this occurrence without images (reopened incidents, long
/// calibrations).
fn gap_markers(o: &Open) -> Vec<IncidentMarker> {
    let mut list = Vec::new();
    let mut i = 0;
    while i < o.frames.len() {
        if o.frames[i].context.is_some() {
            i += 1;
            continue;
        }

        let mut j = i;
        while j + 1 < o.frames.len() && o.frames[j + 1].context.is_none() {
            j += 1;
        }

        let a = &o.frames[i].record;
        let b = &o.frames[j].record;
        list.push(IncidentMarker {
            time: a.time,
            frame: Some(a.frame),
            marker_type: IncidentMarkerType::Gap,
            text: Some(format!(
                "frames {}-{} ({} s): telemetry only",
                a.frame,
                b.frame,
                fixed(seconds_between(b.time, a.time), 0)
            )),
        });
        i = j + 1;
    }

    list
}

fn add_slot(o: &mut Open, e: &mut Entry) {
    e.shared = true;
    let mut slot = Slot {
        record: e.record.clone(),
        context: e.context.clone(),
        crops: e.crops.clone(),
        width: e.width,
        height: e.height,
        binning: e.binning,
        start: e.start,
        keywords: Some(e.keywords.clone()),
        keep: false,
    };
    if o.reopened {
        if o.images_after_trigger > 0 {
            o.images_after_trigger -= 1;
            slot.keep = true;
        } else if o.images_after_recovery > 0 {
            o.images_after_recovery -= 1;
            slot.keep = true;
        }
    }

    o.frames.push(slot);
    if o.reopened {
        // tentative images: only the last few frames keep theirs until a trigger or the recovery
        // claims them
        let n = IncidentRecorder::REPEAT_IMAGE_FRAMES;
        let last = o.frames.len() - 1;
        if last >= n {
            let lowest = last.saturating_sub(2 * n);
            for k in (lowest..=last - n).rev() {
                if !o.frames[k].keep {
                    o.frames[k].drop_images();
                }
            }
        }
    }
}

fn keep_last_slots(o: &mut Open) {
    let from = o
        .frames
        .len()
        .saturating_sub(IncidentRecorder::REPEAT_IMAGE_FRAMES);
    for f in &mut o.frames[from..] {
        if f.context.is_some() {
            f.keep = true;
        }
    }
}

fn add_key(o: &mut Open, frame: &Arc<GuideFrame>, frame_number: i64, recovery: bool) {
    o.key_wanted.remove(&frame_number);
    if o.keys.contains_key(&frame_number) {
        return;
    }

    // one place stays free for the frame after the recovery
    let max = if recovery {
        IncidentRecorder::MAX_KEY_FRAMES
    } else {
        IncidentRecorder::MAX_KEY_FRAMES - 1
    };
    if o.keys.len() < max {
        o.keys.insert(frame_number, frame.clone());
    }
}

fn release(pool: &mut Vec<Vec<u16>>, e: &mut Entry) {
    if let Some(ctx) = e.context.take()
        && !e.shared
        && pool.len() < 4
        && let Ok(v) = Arc::try_unwrap(ctx)
    {
        pool.push(v);
    }

    e.crops = None;
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "C# (int)Math.Round of a pixel position; sizes are positive"
)]
fn crop_at(frame: &GuideFrame, center: GuidePoint, side: i32, star: i32) -> Crop {
    let w = side.min(frame.width);
    let h = side.min(frame.height);
    let x0 = (center.x.round_ties_even() as i32 - w / 2).clamp(0, frame.width - w);
    let y0 = (center.y.round_ties_even() as i32 - h / 2).clamp(0, frame.height - h);
    let (wu, hu) = (w as usize, h as usize);
    let fw = frame.width as usize;
    let mut pixels = vec![0u16; wu * hu];
    for y in 0..hu {
        let src = (y0 as usize + y) * fw + x0 as usize;
        pixels[y * wu..(y + 1) * wu].copy_from_slice(&frame.pixels[src..src + wu]);
    }

    Crop {
        star,
        x0,
        y0,
        width: w,
        height: h,
        pixels,
    }
}

fn frame_start(frame: &GuideFrame, r: &IncidentFrameRecord) -> Time {
    if frame.start_time == Time::UNIX_EPOCH {
        r.time
    } else {
        frame.start_time
    }
}

fn keywords(info: &IncidentFrameInfo) -> BTreeMap<String, String> {
    let p = &info.preprocess;
    let mut k = BTreeMap::new();
    k.insert(
        "DARKSUB".to_owned(),
        fits_writer::logical(p.dark_subtracted),
    );
    k.insert(
        "DARKEXP".to_owned(),
        fits_writer::number(p.dark_exposure_ms.unwrap_or(0.0) / 1000.0),
    );
    k.insert(
        "DARKLIB".to_owned(),
        fits_writer::quote(if p.dark_subtracted {
            info.dark_library.as_deref().unwrap_or("yes")
        } else {
            "none"
        }),
    );
    k.insert(
        "DEFECTS".to_owned(),
        fits_writer::logical(p.defect_map_applied),
    );
    k.insert(
        "NOISERED".to_owned(),
        fits_writer::quote(&format!("{:?}", p.noise_reduction)),
    );
    k.insert("SWBIN".to_owned(), p.software_binning.to_string());
    k
}

/// The first `n` UTF-16 code units of `s` (C# `s[..n]`), never splitting a character.
fn utf16_prefix(s: &str, n: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for c in s.chars() {
        units += c.len_utf16();
        if units > n {
            break;
        }
        out.push(c);
    }
    out
}

/// `t.AddSeconds(seconds)` (.NET truncates to whole ticks).
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# `(long)(seconds * TicksPerSecond)`"
)]
fn add_seconds(t: Time, seconds: f64) -> Time {
    let ticks = (seconds * 10_000_000.0) as i64;
    Time::from_nanosecond(t.as_nanosecond() + i128::from(ticks) * 100).unwrap_or(t)
}

/// `(later - earlier).TotalSeconds` with .NET tick resolution.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
fn seconds_between(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000_000.0
}

// digits beyond the requested ones that tell an exact tie
const EXTRA: usize = 30;

/// .NET `ToString("F<d>", InvariantCulture)`: like Rust's fixed format, but an exact tie rounds
/// away from zero and infinities print as `∞`.
fn fixed(x: f64, d: usize) -> String {
    if x.is_nan() {
        return "NaN".to_owned();
    }
    if x.is_infinite() {
        return if x > 0.0 { "∞" } else { "-∞" }.to_owned();
    }

    let long = format!("{x:.prec$}", prec = d + EXTRA);
    let tail = &long[long.len() - EXTRA..];
    if tail.starts_with('5') && tail[1..].bytes().all(|b| b == b'0') {
        let mut digits: Vec<u8> = long[..long.len() - EXTRA].bytes().collect();
        if digits.last() == Some(&b'.') {
            digits.pop();
        }
        // add one in the last place, away from zero
        let mut i = digits.len();
        let mut carry = true;
        while carry && i > 0 {
            i -= 1;
            match digits[i] {
                b'9' => digits[i] = b'0',
                b'0'..=b'8' => {
                    digits[i] += 1;
                    carry = false;
                }
                _ => {}
            }
        }
        if carry {
            let at = usize::from(digits.first() == Some(&b'-'));
            digits.insert(at, b'1');
        }
        return String::from_utf8(digits).unwrap_or_default();
    }

    format!("{x:.d$}")
}
