// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.Incidents.cs

//! Flight recorder integration (port of `Guider.Incidents.cs`, docs/INCIDENTS.md): hands every
//! frame processed while calibrating or guiding, the alerts and the state changes to the
//! [`IncidentRecorder`], and forwards the store's saved/deleted notifications as events. The
//! frame is recorded after its pulses went out.
//!
//! The recorder lives in the guider state, so the providers it calls while the state is locked
//! (context, settings JSON, pixel scale of the tags) read snapshots that the guide loop keeps up
//! to date before each recorder call. Events of the recorder and of the store are queued and
//! delivered like C# `PublishEvent`: by the guide loop, or at once (on the calling thread, with
//! the state unlocked) while no loop runs.
//!
//! The loop hands the frame, its mount snapshot and its preprocessing to
//! [`IncidentSeam::frame_captured`]. Until it does, the frame of the `FrameReady` event of the
//! frame is recorded (every frame at the default `frame_event_interval` of 1), with the mount
//! snapshot read at the end of the frame and default preprocessing facts.

use std::collections::VecDeque;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use super::{
    Guider, GuiderInner, PendingKind, SharedState, panic_message, to_star_infos, unknown_mount,
};
use crate::algorithms::predictive::as_predictive;
use crate::core::clock::Time;
use crate::core::directions::{GuideAxis, GuideDirection};
use crate::core::guide_frame::GuideFrame;
use crate::core::hardware::MountSnapshot;
use crate::core::pulse_command::PulseCommand;
use crate::guiding::events::{CalibratingEvent, GuideStepEvent, GuiderEvent, StarLostEvent};
use crate::guiding::guide_errors::{GuideErrorCatalog, GuideErrorCode};
use crate::guiding::state::GuiderState;
use crate::imaging::frame_preprocessor::PreprocessInfo;
use crate::incidents::model::{IncidentContext, IncidentFrameRecord, IncidentTags};
use crate::incidents::recorder::{IncidentFrameInfo, IncidentRecorder, TagsFn};
use crate::incidents::store::IncidentStore;
use crate::multi_star::measurement_uncertainty::MeasurementUncertainty;
use crate::multi_star::types::MultiStarFrameResult;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Events of the recorder and the store waiting for the guider (C# `PublishEvent` queue).
type EventQueue = Arc<Mutex<VecDeque<GuiderEvent>>>;

/// The flight-recorder state of the guider (fields of `Guider.Incidents.cs`).
#[derive(Default)]
pub(crate) struct IncidentSeam {
    recorder: Option<IncidentRecorder>,
    store: Option<Arc<IncidentStore>>,
    // stores whose saved/deleted notifications are forwarded (C# `+=`; the store has no `-=`)
    subscribed: Vec<Weak<IncidentStore>>,
    // address of the store in use (0: none): notifications of other stores are dropped
    current_store: Arc<AtomicUsize>,
    events: EventQueue,
    // what the providers of the recorder read while the state is locked
    context: Arc<Mutex<IncidentContext>>,
    settings_json: Arc<Mutex<Option<String>>>,
    pixel_scale: Arc<AtomicU64>,

    // what the current frame produced (loop only)
    frame_preprocess: PreprocessInfo,
    frame_start_state: GuiderState,
    frame_time: Option<Time>,
    in_frame: bool,
    frame_settling: bool,
    frame_dithering: bool,
    frame_result: Option<MultiStarFrameResult>,
    frame_pulses: Vec<PulseCommand>,
    frame_step: Option<GuideStepEvent>,
    frame_lost: Option<StarLostEvent>,
    frame_calibration: Option<CalibratingEvent>,
    frame: Option<Arc<GuideFrame>>,
    frame_snapshot: Option<MountSnapshot>,
}

impl std::fmt::Debug for IncidentSeam {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncidentSeam")
            .field("recorder", &self.recorder)
            .field("store", &self.store)
            .field("in_frame", &self.in_frame)
            .finish_non_exhaustive()
    }
}

impl IncidentSeam {
    /// The frame's pulses.
    pub(crate) fn frame_pulses(&mut self, pulses: &[PulseCommand]) {
        if self.recorder.is_some() {
            self.frame_pulses = pulses.to_vec();
        }
    }

    /// The frame being processed (after `begin_frame`), the mount snapshot taken before its
    /// exposure and what the preprocessor did (C# `EndIncidentFrame(frame, snapshot, …)` and
    /// `framePreprocess`).
    pub(crate) fn frame_captured(
        &mut self,
        frame: &Arc<GuideFrame>,
        snapshot: &MountSnapshot,
        preprocess: PreprocessInfo,
    ) {
        if self.recorder.is_some() {
            self.frame = Some(frame.clone());
            self.frame_snapshot = Some(*snapshot);
            self.frame_preprocess = preprocess;
        }
    }
}

// ------------------------------------------------------------------------------- public API

impl Guider {
    /// Where incidents are saved, `None` when the host set none.
    #[must_use]
    pub fn incidents(&self) -> Option<Arc<IncidentStore>> {
        self.read(|g| g.incidents.store.clone())
    }

    /// Id of the incident being recorded right now, `None` when none.
    #[must_use]
    pub fn recording_incident_id(&self) -> Option<String> {
        self.read(|g| {
            g.incidents
                .recorder
                .as_ref()
                .and_then(|r| r.recording_id().map(str::to_owned))
        })
    }

    /// Sets where incidents are saved (`None` stops recording; an open incident is saved as
    /// stopped) and where their tags come from (called on the guide loop when an incident starts
    /// and when guiding starts: keep it cheap; a tag without a pixel scale gets the guider's).
    /// Recording also needs [`IncidentSettings::enabled`](crate::incidents::IncidentSettings).
    pub fn set_incident_store(&self, store: Option<Arc<IncidentStore>>, tags: Option<TagsFn>) {
        let shared = Arc::downgrade(&self.shared);
        let clock = self.shared.clock.clone();
        self.with_inner_now(|g| {
            if g.incidents.recorder.is_none() {
                g.incidents.recorder = Some(g.new_incident_recorder());
            }

            let seam = &mut g.incidents;
            if let Some(s) = &store {
                seam.subscribed.retain(|w| w.strong_count() > 0);
                if !seam
                    .subscribed
                    .iter()
                    .any(|w| std::ptr::eq(w.as_ptr(), Arc::as_ptr(s)))
                {
                    seam.subscribed.push(Arc::downgrade(s));
                    subscribe(s, &seam.current_store, &seam.events, &shared, &clock);
                }
            }
            seam.current_store.store(
                store.as_ref().map_or(0, |s| Arc::as_ptr(s).addr()),
                Ordering::SeqCst,
            );

            let pixel_scale = seam.pixel_scale.clone();
            let tags = tags.map(|f| -> TagsFn {
                Box::new(move || {
                    let t = f();
                    if t.pixel_scale > 0.0 {
                        t
                    } else {
                        IncidentTags {
                            pixel_scale: f64::from_bits(pixel_scale.load(Ordering::SeqCst)),
                            ..t
                        }
                    }
                })
            });

            g.refresh_incident_snapshots(true);
            let settings = g.settings.incidents.clone();
            if let Some(r) = &mut g.incidents.recorder {
                r.configure(&settings);
                r.set_store(store.clone(), tags);
            }
            g.incidents.store = store;
            g.move_incident_events();
        });
        deliver_if_idle(&self.shared);
    }

    /// Records the last 2 minutes and the next 30 s as a manual incident with an optional note,
    /// or adds the mark to the incident being recorded. Returns the incident id.
    ///
    /// # Errors
    /// Why no mark was made: the recorder is off, or the guider is neither guiding nor
    /// calibrating.
    pub fn mark_incident(&self, note: Option<&str>) -> Result<String, String> {
        let r = self.with_inner_now(|g| {
            g.refresh_incident_snapshots(false);
            let st = g.state;
            let r = match &mut g.incidents.recorder {
                Some(r) => r.mark(note, st),
                None => Err("The incident recorder is off".to_owned()),
            };
            g.move_incident_events();
            r
        });
        deliver_if_idle(&self.shared);
        r
    }

    /// Completes when the incidents closed so far are saved (their `IncidentSaved` events
    /// delivered while no loop runs).
    pub fn flush_incidents(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let saves = self.read(|g| g.incidents.recorder.as_ref().map(IncidentRecorder::saves));
        let shared = Arc::downgrade(&self.shared);
        async move {
            if let Some(s) = saves {
                s.await;
            }
            if let Some(sh) = shared.upgrade() {
                deliver_if_idle(&sh);
            }
        }
    }

    /// Runs `f` on the flight recorder, `None` while there is none (C# internal
    /// `IncidentRecorder`; for tests and cost measurements). Events it raises are delivered by
    /// the loop, or at once when no loop runs.
    pub fn with_incident_recorder<R>(
        &self,
        f: impl FnOnce(&mut IncidentRecorder) -> R,
    ) -> Option<R> {
        let r = self.with_inner_now(|g| {
            let r = g.incidents.recorder.as_mut().map(f);
            g.move_incident_events();
            r
        });
        deliver_if_idle(&self.shared);
        r
    }
}

/// Forwards the saved/deleted notifications of `store` while it is the guider's store.
fn subscribe(
    store: &Arc<IncidentStore>,
    current: &Arc<AtomicUsize>,
    events: &EventQueue,
    shared: &Weak<SharedState>,
    clock: &Arc<dyn crate::core::clock::Clock>,
) {
    let me = Arc::as_ptr(store).addr();
    {
        let (current, events, shared, clock) = (
            current.clone(),
            events.clone(),
            shared.clone(),
            clock.clone(),
        );
        store.on_saved(Arc::new(move |summary| {
            if current.load(Ordering::SeqCst) != me {
                return;
            }
            lock(&events).push_back(GuiderEvent::IncidentSaved {
                t: clock.utc_now(),
                summary: Box::new(summary.clone()),
            });
            if let Some(sh) = shared.upgrade() {
                deliver_if_idle(&sh);
            }
        }));
    }

    let (current, events, shared, clock) = (
        current.clone(),
        events.clone(),
        shared.clone(),
        clock.clone(),
    );
    store.on_deleted(Arc::new(move |id| {
        if current.load(Ordering::SeqCst) != me {
            return;
        }
        lock(&events).push_back(GuiderEvent::IncidentDeleted {
            t: clock.utc_now(),
            id: id.to_owned(),
        });
        if let Some(sh) = shared.upgrade() {
            deliver_if_idle(&sh);
        }
    }));
}

/// C# `PublishEvent` while no loop runs: delivers the queued events now. Never called with the
/// state locked by this thread.
fn deliver_if_idle(shared: &SharedState) {
    if !shared.is_loop_running() {
        shared.with_inner(|g| {
            g.move_incident_events();
            g.drain_published_events();
        });
    }
}

// ------------------------------------------------------------------------------- loop hooks

impl GuiderInner {
    fn new_incident_recorder(&self) -> IncidentRecorder {
        let events = self.incidents.events.clone();
        let context = self.incidents.context.clone();
        let settings_json = self.incidents.settings_json.clone();
        IncidentRecorder::new(
            self.clock.clone(),
            Arc::new(move |e| lock(&events).push_back(e)),
            Box::new(move || lock(&context).clone()),
            Box::new(move || lock(&settings_json).clone()),
        )
    }

    /// Hands the queued recorder and store events to the guider's published events (delivered
    /// by the loop).
    fn move_incident_events(&mut self) {
        let queued = std::mem::take(&mut *lock(&self.incidents.events));
        for e in queued {
            self.publish_event(e);
        }
    }

    /// Brings the snapshots the recorder's providers read up to date (C# `IncidentContextNow`,
    /// `IncidentSettingsJson`, `pixelScale`).
    fn refresh_incident_snapshots(&mut self, settings_changed: bool) {
        self.incidents
            .pixel_scale
            .store(self.pixel_scale.to_bits(), Ordering::SeqCst);
        if self.incidents.recorder.is_none() {
            return;
        }

        *lock(&self.incidents.context) = self.incident_context_now();
        if settings_changed {
            *lock(&self.incidents.settings_json) = incident_settings_json(&self.settings);
        }
    }

    /// The settings of the recorder changed (C# `recorder?.Configure(s.Incidents)` in
    /// `ApplySettings`).
    pub(super) fn configure_incidents(&mut self) {
        self.refresh_incident_snapshots(true);
        let settings = self.settings.incidents.clone();
        if let Some(r) = &mut self.incidents.recorder {
            r.configure(&settings);
        }
        self.move_incident_events();
    }

    /// The incident an alert with its detail started or joined (see
    /// [`IncidentRecorder::kind_of`]), `None` when none (C# `IncidentForAlert(code, info,
    /// detail)`).
    pub(super) fn incident_for_alert_with_detail(
        &mut self,
        code: GuideErrorCode,
        detail: Option<&str>,
    ) -> Option<String> {
        if self.incidents.recorder.is_none() || IncidentRecorder::kind_of(code).is_none() {
            return None;
        }

        self.refresh_incident_snapshots(false);
        let title = GuideErrorCatalog::get(code).title;
        let state = self.state;
        let frame = self.incidents.in_frame.then_some(self.frame_number);
        let recorder = self.incidents.recorder.as_mut()?;
        let r = std::panic::catch_unwind(AssertUnwindSafe(|| {
            recorder.on_alert(code, &title, detail, state, frame)
        }));
        let id = match r {
            Ok(id) => id,
            Err(payload) => {
                // the recorder must never break alerting or the guide loop
                self.report_fault(
                    "IncidentRecorder.OnAlert",
                    "panic",
                    &panic_message(payload.as_ref()),
                );
                None
            }
        };
        self.move_incident_events();
        id
    }

    /// Called by `emit` for every event: collects the current frame's results and follows the
    /// state.
    pub(super) fn observe_incident_event(&mut self, e: &GuiderEvent) {
        if self.incidents.recorder.is_none() {
            return;
        }

        match e {
            GuiderEvent::GuideStep(s) => self.incidents.frame_step = Some(s.clone()),
            GuiderEvent::StarLost(l) => self.incidents.frame_lost = Some(l.clone()),
            GuiderEvent::Calibrating(c) => self.incidents.frame_calibration = Some(c.clone()),
            GuiderEvent::FrameReady { frame, .. } => {
                if self.incidents.in_frame && self.incidents.frame.is_none() {
                    self.incidents.frame = Some(frame.clone());
                }
            }
            GuiderEvent::AppState {
                state, previous, ..
            } => {
                let (next, prev, in_frame) = (*state, *previous, self.incidents.in_frame);
                self.call_incident_recorder("IncidentRecorder.OnEvent", |r| {
                    r.on_state_changed(next, prev, in_frame);
                });
            }
            GuiderEvent::StartGuiding { .. } => {
                self.call_incident_recorder(
                    "IncidentRecorder.OnEvent",
                    IncidentRecorder::on_guiding_started,
                );
            }
            GuiderEvent::Resumed { .. } => {
                self.call_incident_recorder(
                    "IncidentRecorder.OnEvent",
                    IncidentRecorder::on_resumed,
                );
            }
            _ => {}
        }
    }

    /// Runs `f` on the recorder; a panic is reported as an engine fault of `source` (the
    /// recorder must never break event delivery or the guide loop).
    fn call_incident_recorder(&mut self, source: &str, f: impl FnOnce(&mut IncidentRecorder)) {
        self.refresh_incident_snapshots(false);
        let Some(recorder) = self.incidents.recorder.as_mut() else {
            return;
        };
        if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| f(recorder))) {
            self.report_fault(source, "panic", &panic_message(payload.as_ref()));
        }
        self.move_incident_events();
    }

    pub(super) fn begin_incident_frame(&mut self) {
        if self.incidents.recorder.is_none() {
            return;
        }

        let now = self.now();
        let settling = self.settle.is_active();
        let dithering = self.recenter.is_active()
            || (settling
                && self
                    .pending
                    .as_ref()
                    .is_some_and(|p| matches!(p.kind, PendingKind::Dither)));
        let state = self.state;
        let seam = &mut self.incidents;
        seam.in_frame = true;
        seam.frame_start_state = state;
        seam.frame_time = Some(now);
        seam.frame_settling = settling;
        seam.frame_dithering = dithering;
        seam.frame_result = None;
        seam.frame_pulses.clear();
        seam.frame_step = None;
        seam.frame_lost = None;
        seam.frame_calibration = None;
        seam.frame = None;
        seam.frame_snapshot = None;
        seam.frame_preprocess = PreprocessInfo::default();
    }

    pub(super) fn end_incident_frame(&mut self, processed: bool) {
        if self.incidents.recorder.is_none() {
            self.incidents.in_frame = false;
            return;
        }

        let frame = self.incidents.frame.take();
        let recording = IncidentRecorder::is_recording_state(self.incidents.frame_start_state)
            || IncidentRecorder::is_recording_state(self.state);
        let active = self
            .incidents
            .recorder
            .as_ref()
            .is_some_and(IncidentRecorder::is_active);
        if let (true, true, true, Some(frame)) = (processed, recording, active, frame) {
            self.refresh_incident_snapshots(false);
            let snapshot = self
                .incidents
                .frame_snapshot
                .take()
                .unwrap_or_else(|| self.safe_snapshot());
            let record = self.incident_record(&frame, &snapshot);
            let info = IncidentFrameInfo {
                preprocess: self.incidents.frame_preprocess,
                dark_library: self.preprocessor.darks.as_ref().and_then(|d| d.name()),
                pixel_scale: self.pixel_scale,
                search_region: self.tracker.search_region(),
            };
            self.call_incident_recorder("IncidentRecorder.OnFrame", |r| {
                r.on_frame(record, &frame, info);
            });
        }

        self.incidents.in_frame = false;
        self.incidents.frame_result = None;
        self.incidents.frame_step = None;
        self.call_incident_recorder("IncidentRecorder.FrameDone", IncidentRecorder::frame_done);
    }

    /// The tracker's result of the frame, for the recorder.
    pub(super) fn note_frame_result(&mut self, result: Option<&MultiStarFrameResult>) {
        if self.incidents.recorder.is_some() && self.incidents.in_frame {
            self.incidents.frame_result = result.cloned();
        }
    }

    #[allow(
        clippy::similar_names,
        reason = "the C# names: ra/dec duration and direction"
    )]
    fn incident_record(&self, frame: &GuideFrame, snapshot: &MountSnapshot) -> IncidentFrameRecord {
        let seam = &self.incidents;
        let r = seam.frame_result.as_ref();
        let step = seam.frame_step.as_ref();
        let cal = seam.frame_calibration.as_ref();
        let lost = seam.frame_lost.as_ref();
        let found = r.is_some_and(MultiStarFrameResult::star_found);
        let (mut ra_ms, mut dec_ms) = (0, 0);
        let (mut ra_dir, mut dec_dir): (Option<GuideDirection>, Option<GuideDirection>) =
            (None, None);
        for p in &seam.frame_pulses {
            if p.direction.axis() == GuideAxis::Ra {
                ra_ms += p.duration_ms;
                ra_dir = Some(p.direction);
            } else {
                dec_ms += p.duration_ms;
                dec_dir = Some(p.direction);
            }
        }

        let finite = |v: Option<f64>| v.filter(|x| x.is_finite());
        IncidentFrameRecord {
            frame: frame.frame_number,
            time: step
                .map(|s| s.t)
                .or(lost.map(|l| l.t))
                .or(cal.map(|c| c.t))
                .or(seam.frame_time)
                .unwrap_or_else(|| self.now()),
            exposure_ms: if frame.exposure_ms > 0.0 {
                frame.exposure_ms
            } else {
                self.settings.exposure_ms
            },
            state: self.state,
            settling: step.map_or(seam.frame_settling, |s| s.is_settling),
            dithering: seam.frame_dithering || step.is_some_and(|s| s.is_recenter_move),
            coach_measurement: step
                .map_or_else(|| self.is_coach_measuring(), |s| s.coach_measurement),
            star_found: found,
            primary_estimated: r.is_some_and(MultiStarFrameResult::is_estimated),
            lost_status: match r {
                Some(r) if !found => Some(self.lost_status(r)),
                _ => None,
            },
            lock: self.lock_position.is_valid.then_some(self.lock_position),
            star: r
                .filter(|r| found && r.primary.position.is_valid)
                .map(|r| r.primary.position),
            dx: finite(step.map(|s| s.dx).or(cal.map(|c| c.dx))),
            dy: finite(step.map(|s| s.dy).or(cal.map(|c| c.dy))),
            ra_distance_raw: finite(step.map(|s| s.ra_distance_raw)),
            dec_distance_raw: finite(step.map(|s| s.dec_distance_raw)),
            ra_duration_ms: ra_ms,
            ra_direction: ra_dir,
            dec_duration_ms: dec_ms,
            dec_direction: dec_dir,
            ra_limited: step.is_some_and(|s| s.ra_limited),
            dec_limited: step.is_some_and(|s| s.dec_limited),
            snr: finite(lost.map(|l| l.snr).or(r.map(|r| r.primary.snr))),
            star_mass: finite(lost.map(|l| l.star_mass).or(r.map(|r| r.primary.mass))),
            hfd: finite(lost.map(|l| l.hfd).or(r.map(|r| r.primary.hfd))),
            measurement_sigma_px: finite(match step {
                Some(s) => s.measurement_sigma_px,
                None => match r {
                    Some(r) if found => MeasurementUncertainty::frame_sigma_px(
                        r,
                        self.tracker.finder_options.find_mode,
                    ),
                    _ => None,
                },
            }),
            stars: match (step, r) {
                (Some(s), _) => s.stars.clone(),
                (None, Some(r)) => to_star_infos(r),
                (None, None) => Vec::new(),
            },
            mount: (*snapshot != unknown_mount()).then_some(*snapshot),
            calibration_direction: cal.map(|c| c.direction.clone()).filter(|d| !d.is_empty()),
            calibration_step: cal.map(|c| c.step),
            ..IncidentFrameRecord::default()
        }
    }

    /// Why the star was not found: the tracker's find result and its status text, e.g.
    /// "`MassChange`: Star lost - mass changed".
    fn lost_status(&self, r: &MultiStarFrameResult) -> String {
        let text = self
            .incidents
            .frame_lost
            .as_ref()
            .map_or(r.status.as_str(), |l| l.status.as_str());
        if text.is_empty() {
            format!("{:?}", r.error_code)
        } else {
            format!("{:?}: {text}", r.error_code)
        }
    }

    fn incident_context_now(&self) -> IncidentContext {
        let cal = self.calibration.as_ref();
        let s = &self.settings;
        let valid = cal.filter(|c| c.is_valid());
        let dec = cal.filter(|c| c.has_dec_calibration());
        IncidentContext {
            search_region_px: self.tracker.search_region(),
            max_ra_duration_ms: s.max_ra_duration_ms,
            max_dec_duration_ms: s.max_dec_duration_ms,
            ra_rate_px_per_ms: valid.map(|c| c.x_rate),
            dec_rate_px_per_ms: dec.map(|c| c.y_rate),
            ra_angle_deg: valid.map(|c| c.x_angle * 180.0 / std::f64::consts::PI),
            dec_angle_deg: dec
                .filter(|c| c.y_angle.is_finite())
                .map(|c| c.y_angle * 180.0 / std::f64::consts::PI),
            // only a worm's period (tooth count set or snapped, or period set in seconds): any
            // other detected period is not the worm
            worm_period_seconds: as_predictive(self.corrector.ra_algorithm.as_ref())
                .and_then(|p| p.periodic_error())
                .filter(|pe| pe.period_fixed())
                .and_then(
                    crate::algorithms::periodic_error::PeriodicErrorEstimator::period_seconds,
                ),
            ..IncidentContext::default()
        }
    }
}

/// C# `JsonSerializer.Serialize(settings, IncidentStore.Json)`: `camelCase` names and integral
/// numbers without a fraction.
fn incident_settings_json(settings: &super::GuiderSettings) -> Option<String> {
    let value = serde_json::to_value(settings).ok()?;
    serde_json::to_string(&net_style(value)).ok()
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "only integral values within ±2^53 are converted"
)]
fn net_style(v: serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(k, v)| (camel_case(&k), net_style(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(net_style).collect()),
        Value::Number(n) => match n.as_f64() {
            Some(f) if !n.is_i64() && !n.is_u64() && f.fract() == 0.0 && f.abs() < 9.0e15 => {
                Value::from(f as i64)
            }
            _ => Value::Number(n),
        },
        other => other,
    }
}

fn camel_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}
