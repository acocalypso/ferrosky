// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/GuidingCoach.cs

//! The Guiding Coach (PINS docs/COACH.md): runs sessions of camera check, drift, mount response
//! and guided trials against a [`Guider`], builds the report card and applies recommendations
//! through the [`CoachHost`]. Status updates are published as
//! [`GuiderEvent::CoachStatus`] through the guider's event handlers.
//!
//! Threading: a session runs on its own blocking thread (C# `Task.Run`), driving its async steps
//! with the runtime handle of the caller of [`GuidingCoach::start`]. It needs a multi-thread
//! tokio runtime: in virtual time the guide loop never yields, so a current-thread runtime would
//! not drive the session's timers. Lock order: guider state → session state → status / settings
//! mirror; the session never calls the guider while holding its own state.
//!
//! The static helpers `BacklashSuggestion` and `PlayModelReason` of the C# class are
//! [`report_builder::backlash_suggestion`](super::report_builder::backlash_suggestion).

use std::collections::BTreeMap;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::panic::AssertUnwindSafe;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use tokio_util::sync::CancellationToken;

use super::camera_check::{self, CameraCombination, CameraSweep};
use super::drift_analyzer::{self, DriftAnalysis};
use super::findings;
use super::host::CoachHost;
use super::live_hint_analyser;
use super::measurements::{
    DriftMeasurement, DriftMeasurementResult, HookCompletion, TrialObserver, TrialStatistics, lock,
    seconds_between, trial_judge,
};
use super::models::{
    CoachCameraCheck, CoachCameraResult, CoachDrift, CoachFinding, CoachOptions, CoachReport,
    CoachResponse, CoachSample, CoachSettingChange, CoachStartResult, CoachStatus, CoachStepStatus,
    CoachTrial, coach_backlash_states, coach_codes, coach_detail_codes, coach_phases,
    coach_severities, coach_step_names, coach_step_states, coach_trial_ids, coach_trial_kinds,
    coach_trial_states,
};
use super::mount_response::{
    self, MountResponseOptions, MountResponseProcedure, MountResponseResult,
};
use super::report_builder::{self, CoachReportInput};
use super::settings_map::{self, coach_setting_names, round_digits};
use crate::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use crate::algorithms::min_move;
use crate::algorithms::periodic_error::{PeriodicErrorPhase, PeriodicErrorState};
use crate::algorithms::predictive::as_predictive;
use crate::core::clock::{Clock, Time};
use crate::core::directions::{DecGuideMode, GuideAxis, PierSide};
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::core::param_value::{ParamMap, ParamValue};
use crate::guiding::events::{GuiderEvent, StarInfo};
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::guider::Guider;
use crate::guiding::guider::coach::{CoachInterruptReason, CoachLink, InstalledHook};
use crate::guiding::settings::GuiderSettings;
use crate::guiding::settle_monitor::SettleParams;
use crate::guiding::state::GuiderState;
use crate::stars::star::Star;

/// Builds a [`ParamMap`] (C# `new Dictionary<string, object?> { ... }`).
macro_rules! params {
    ($($k:expr => $v:expr),* $(,)?) => {{
        #[allow(unused_mut)]
        let mut m = ParamMap::new();
        $(m.insert(String::from($k), ParamValue::from($v));)*
        m
    }};
}

/// C# `Math.Round(v, digits)` of a finite value, else `None` (C# `R`).
fn r(v: Option<f64>, digits: i32) -> Option<f64> {
    v.filter(|d| d.is_finite()).map(|d| round_digits(d, digits))
}

/// A step could not run; becomes a problem finding and a failed step (C# `StepFailedException`).
#[derive(Debug, Clone)]
struct StepFailed {
    code: &'static str,
    /// C# `Exception.Message`: the detail, else the code.
    message: String,
    parameters: ParamMap,
}

impl StepFailed {
    fn new(code: &'static str, detail: Option<String>) -> Self {
        Self {
            code,
            message: detail.unwrap_or_else(|| code.to_owned()),
            parameters: ParamMap::new(),
        }
    }
}

/// How a step or the session stops early (the C# exceptions).
#[derive(Debug, Clone)]
enum Flow {
    /// `OperationCanceledException`.
    Cancelled,
    /// `StepFailedException`.
    Failed(StepFailed),
    /// Any other exception (its message).
    Error(String),
}

type Res<T> = Result<T, Flow>;

fn fail<T>(code: &'static str) -> Res<T> {
    Err(Flow::Failed(StepFailed::new(code, None)))
}

/// Per-step state (C# `StepState`).
#[derive(Debug, Clone)]
struct StepState {
    name: &'static str,
    state: &'static str,
    detail: Option<String>,
    detail_code: Option<&'static str>,
    detail_parameters: ParamMap,
    progress: f64,
    started: Option<Time>,
    elapsed: f64,
    estimated: f64,
    message: Option<String>,
    code: Option<String>,
    message_parameters: ParamMap,
}

impl StepState {
    fn new(name: &'static str, estimated: f64) -> Self {
        Self {
            name,
            state: coach_step_states::PENDING,
            detail: None,
            detail_code: None,
            detail_parameters: ParamMap::new(),
            progress: 0.0,
            started: None,
            elapsed: 0.0,
            estimated,
            message: None,
            code: None,
            message_parameters: ParamMap::new(),
        }
    }
}

/// What a coach session leaves behind for [`GuidingCoach::status`].
struct CoachState {
    session: Option<Arc<Session>>,
    last_status: CoachStatus,
    completion: Shared<BoxFuture<'static, ()>>,
}

/// The coach shared with its sessions (C# `GuidingCoach` fields).
struct CoachShared {
    guider: Arc<Guider>,
    host: Arc<dyn CoachHost>,
    link: CoachLink,
    gate: Mutex<CoachState>,
    loop_token: Mutex<Option<CancellationToken>>,
}

impl CoachShared {
    /// C# `GainRange()`: min, max and current gain.
    fn gain_range(&self) -> (Option<i32>, Option<i32>, Option<i32>) {
        let range = self
            .host
            .gain_range()
            .or_else(|| self.link.camera().gain_range());
        let current = self
            .link
            .base_settings()
            .gain
            .or(range.and_then(|r| r.current_gain));
        (
            range.and_then(|r| r.gain_min),
            range.and_then(|r| r.gain_max),
            current,
        )
    }

    fn loop_token(&self) -> Option<CancellationToken> {
        lock(&self.loop_token).clone()
    }

    fn current_session(&self) -> Option<Arc<Session>> {
        lock(&self.gate).session.clone()
    }

    fn on_session_ended(&self, s: &Arc<Session>, final_status: CoachStatus) {
        let mut g = lock(&self.gate);
        if g.session.as_ref().is_some_and(|x| Arc::ptr_eq(x, s)) {
            g.session = None;
            g.last_status = final_status;
        }
    }

    fn status(&self) -> CoachStatus {
        let (s, last) = {
            let g = lock(&self.gate);
            (g.session.clone(), g.last_status.clone())
        };
        if let Some(s) = s {
            return s.current_status();
        }

        let (min, max, current) = self.gain_range();
        CoachStatus {
            gain_min: min,
            gain_max: max,
            current_gain: current,
            current_exposure_seconds: self.link.base_settings().exposure_ms / 1000.0,
            ..last
        }
    }
}

/// A Guiding Coach bound to a guider and its host. Cloning gives another handle to the same
/// coach.
#[derive(Clone)]
pub struct GuidingCoach {
    inner: Arc<CoachShared>,
}

impl std::fmt::Debug for GuidingCoach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuidingCoach")
            .field("running", &self.is_running())
            .finish_non_exhaustive()
    }
}

impl GuidingCoach {
    /// Above this declination (either hemisphere) a session is refused: RA pulses move the star
    /// by cos(Dec) of their equatorial distance (under 17 % here), so calibration fails or
    /// measures mostly noise, and the RA results with it.
    pub const MAX_DECLINATION_DEG: f64 = 80.0;

    /// A coach for `guider`, hosted by `host`.
    #[must_use]
    #[allow(
        clippy::needless_pass_by_value,
        reason = "contract signature (C# constructor)"
    )]
    pub fn new(guider: Arc<Guider>, host: Arc<dyn CoachHost>) -> Self {
        let link = guider.coach_link();
        let inner = Arc::new(CoachShared {
            guider: guider.clone(),
            host,
            link,
            gate: Mutex::new(CoachState {
                session: None,
                last_status: CoachStatus::default(),
                completion: futures::future::ready(()).boxed().shared(),
            }),
            loop_token: Mutex::new(None),
        });

        // the session's calibration flag (C# `guider.EventRaised += OnGuiderEvent` per session)
        let weak: Weak<CoachShared> = Arc::downgrade(&inner);
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            if !matches!(
                e,
                GuiderEvent::StartCalibration { .. }
                    | GuiderEvent::CalibrationComplete { .. }
                    | GuiderEvent::CalibrationFailed { .. }
            ) {
                return;
            }

            if let Some(s) = weak.upgrade().and_then(|c| c.current_session()) {
                s.on_guider_event(e);
            }
        }));
        Self { inner }
    }

    /// Token for capture loops the coach starts itself (e.g. after the camera check). Hosts
    /// leave it unset; virtual-time tests pass a deadline so the loop cannot run forever (C#
    /// `LoopToken`).
    pub fn set_loop_token(&self, token: Option<CancellationToken>) {
        *lock(&self.inner.loop_token) = token;
    }

    /// C# `Normalize`: the options with their lists and durations bounded.
    #[must_use]
    pub fn normalize(o: CoachOptions) -> CoachOptions {
        o.normalized()
    }

    /// Exposures of the shorter-exposure trials for the current one: 1 s (trial E) and, when it
    /// lies at least 0.5 s below the current exposure, the middle between the two rounded down
    /// to 0.5 s, at least 1.5 s (E2): 2 s → 1, 1.5 s; 3 s → 1, 2 s; 4 s → 1, 2.5 s. 1.5 s → 1 s
    /// only; empty below 1.5 s. Shortest first.
    #[must_use]
    pub fn shorter_trial_exposures(current_seconds: f64) -> Vec<f64> {
        if current_seconds
            .partial_cmp(&(1.5 - 1e-6))
            .is_none_or(std::cmp::Ordering::is_lt)
        {
            return Vec::new();
        }

        let middle = ((current_seconds + 1.0) + 1e-6).floor() / 2.0;
        if middle >= 1.5 && middle <= current_seconds - 0.5 + 1e-6 {
            vec![1.0, middle]
        } else {
            vec![1.0]
        }
    }

    /// Starts a session in the background. A rejection — another session runs or the guider is
    /// busy/calibrating (`coach.busy`), the camera is not connected (`coach.notConnected`), the
    /// mount points within 10° of a pole for a session with more than the camera check
    /// (`coach.nearPole`) — is reported only in the result; the status of a running or the last
    /// session is left untouched. Needs a tokio runtime (see the module documentation).
    #[must_use]
    pub fn start(&self, o: Option<CoachOptions>) -> CoachStartResult {
        let c = &self.inner;
        let options = Self::normalize(o.unwrap_or_default());
        let mut parameters = ParamMap::new();
        // only the steps after the camera check calibrate and pulse the mount
        let dec = if options
            .steps
            .iter()
            .any(|s| s != coach_step_names::CAMERA_CHECK)
        {
            self.current_declination()
        } else {
            None
        };
        let busy = c.host.is_busy() || c.guider.state() == GuiderState::Calibrating;
        let connected = c.link.camera().is_connected();
        let code: &'static str = {
            let mut g = lock(&c.gate);
            if g.session.is_none() {
                let mut reason = if busy {
                    Some(coach_codes::BUSY)
                } else if !connected {
                    Some(coach_codes::NOT_CONNECTED)
                } else if dec.is_some_and(|d| d.abs() > Self::MAX_DECLINATION_DEG) {
                    Some(coach_codes::NEAR_POLE)
                } else {
                    None
                };
                if reason == Some(coach_codes::NEAR_POLE)
                    && let Some(d) = dec
                {
                    parameters.insert("declinationDeg".into(), round_digits(d, 1).into());
                    parameters.insert("maxDeclinationDeg".into(), Self::MAX_DECLINATION_DEG.into());
                }

                if reason.is_none() {
                    match tokio::runtime::Handle::try_current() {
                        Ok(handle) => {
                            let s = Session::new(c.clone(), options);
                            let weak = Arc::downgrade(&s);
                            let attached = c.guider.attach_coach(Arc::new(
                                move |why: CoachInterruptReason| {
                                    if let Some(s) = weak.upgrade() {
                                        s.on_interrupt(why);
                                    }
                                },
                            ));
                            if attached {
                                g.session = Some(s.clone());
                                let run = s.clone();
                                let h = handle.clone();
                                let task = handle.spawn_blocking(move || {
                                    h.block_on(Session::run(run));
                                });
                                g.completion = task.map(|_| ()).boxed().shared();
                                return CoachStartResult {
                                    accepted: true,
                                    message: None,
                                    message_code: None,
                                    message_parameters: ParamMap::new(),
                                    status: s.current_status(),
                                };
                            }

                            reason = Some(coach_codes::BUSY);
                        }
                        Err(_) => reason = Some(coach_codes::INTERNAL),
                    }
                }

                reason.unwrap_or(coach_codes::BUSY)
            } else {
                coach_codes::BUSY
            }
        };

        CoachStartResult {
            accepted: false,
            message: Some(findings::message_for(code, &parameters)),
            message_code: Some(code.to_owned()),
            message_parameters: parameters,
            status: self.status(),
        }
    }

    /// The host's declination, else the mount's; `None` when unknown (e.g. guiding through the
    /// camera's ST4 port without a mount).
    fn current_declination(&self) -> Option<f64> {
        if let Some(d) = self.inner.host.declination_deg() {
            return Some(d);
        }

        let mount = self.inner.guider.mount_state();
        let m = std::panic::catch_unwind(AssertUnwindSafe(|| mount.snapshot())).ok()?;
        m.declination_deg
            .filter(|d| m.is_connected && d.is_finite())
    }

    /// Skips the running step (its partial results are kept when usable); false when no step
    /// runs.
    #[must_use]
    pub fn skip_step(&self) -> bool {
        self.inner.current_session().is_some_and(|s| s.skip())
    }

    /// Cancels the session: temporary settings are restored, guiding output re-enabled and
    /// guiding resumed if it was active. False when none runs.
    #[must_use]
    pub fn cancel(&self) -> bool {
        match self.inner.current_session() {
            Some(s) => {
                s.cancel();
                true
            }
            None => false,
        }
    }

    /// Applies the setting changes of findings ([`CoachFinding::id`], including active live
    /// hints) or trials (`trial:<id>`) of the current/last session through the host and marks
    /// them applied.
    ///
    /// # Errors
    /// The rejection reason (unknown id, nothing to apply, the host rejected the changes).
    pub fn apply_actions(&self, ids: &[String]) -> Result<(), String> {
        let c = &self.inner;
        let status = self.status();
        let mut found: Vec<CoachFinding> = Vec::new();
        let first = status
            .report
            .as_ref()
            .map_or(&status.findings, |r| &r.findings);
        for f in first.iter().chain(status.findings.iter()) {
            if !found.iter().any(|x| x.id == f.id) {
                found.push(f.clone());
            }
        }

        let hints = c.guider.active_hints();
        let mut changes: Vec<CoachSettingChange> = Vec::new();
        let mut applied_findings: Vec<String> = Vec::new();
        let mut applied_trials: Vec<String> = Vec::new();
        for id in ids {
            if let Some(trial_id) = id.strip_prefix("trial:") {
                let Some(trial) = status.trials.iter().find(|t| t.id == trial_id) else {
                    return Err(format!("unknown trial '{id}'"));
                };

                for ch in &trial.settings {
                    upsert(&mut changes, ch.clone());
                }

                applied_trials.push(trial.id.clone());
                continue;
            }

            let Some(f) = found
                .iter()
                .find(|x| x.id == *id)
                .or_else(|| hints.iter().find(|x| x.id == *id))
            else {
                return Err(format!("unknown finding '{id}'"));
            };

            for ch in &f.changes {
                upsert(&mut changes, ch.clone());
            }

            applied_findings.push(f.id.clone());
        }

        if changes.is_empty() {
            return Err("nothing to apply".to_owned());
        }

        c.host.apply_settings(&changes)?;
        for hint in hints.iter().filter(|h| applied_findings.contains(&h.id)) {
            // an applied hint has done its job
            let _ = c.guider.dismiss_hint(&hint.id);
        }

        let mark = |f: &CoachFinding| {
            let mut f = f.clone();
            if applied_findings.contains(&f.id) {
                f.applied = true;
            }
            f
        };
        let mark_trial = |t: &CoachTrial| {
            let mut t = t.clone();
            if applied_trials.contains(&t.id) {
                t.applied = true;
            }
            t
        };
        let mut report: Option<CoachReport> = None;
        let running = {
            let mut g = lock(&c.gate);
            if let Some(s) = g.session.clone() {
                Some(s)
            } else {
                report = g.last_status.report.as_ref().map(|r| CoachReport {
                    findings: r.findings.iter().map(mark).collect(),
                    trials: r.trials.iter().map(mark_trial).collect(),
                    ..r.clone()
                });
                let last = &mut g.last_status;
                last.findings = last.findings.iter().map(mark).collect();
                last.trials = last.trials.iter().map(mark_trial).collect();
                last.report.clone_from(&report);
                None
            }
        };
        if let Some(s) = running {
            s.mark_applied(&applied_findings, &applied_trials);
        }

        if let Some(r) = &report {
            // the settings are applied; the stored report just misses the flags on failure
            let host = c.host.clone();
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| host.save_report(r)));
        }

        c.link.publish_event(GuiderEvent::CoachStatus {
            t: c.link.clock().utc_now(),
            status: Box::new(self.status()),
        });
        Ok(())
    }

    /// Current or last session status (phase Idle before the first session); always carries
    /// the camera's gain range.
    #[must_use]
    pub fn status(&self) -> CoachStatus {
        self.inner.status()
    }

    /// Stored reports, newest first, without the raw samples.
    #[must_use]
    pub fn history(&self, max: usize) -> Vec<CoachReport> {
        self.inner.host.load_reports(max)
    }

    /// True while a session runs.
    #[must_use]
    pub fn is_running(&self) -> bool {
        lock(&self.inner.gate).session.is_some()
    }

    /// Completes when the current session (and its restore of the guider state) has finished
    /// (C# `Completion`).
    pub fn completion(&self) -> impl Future<Output = ()> + Send + 'static {
        lock(&self.inner.gate).completion.clone()
    }
}

/// Sets `c` by name, keeping the position of an existing entry (C# dictionary indexer).
fn upsert(list: &mut Vec<CoachSettingChange>, c: CoachSettingChange) {
    match list.iter_mut().find(|x| x.name == c.name) {
        Some(x) => *x = c,
        None => list.push(c),
    }
}

/// Index of a setting name in `CoachSettingNames.All` (-1 when unknown, as C# `IndexOf`).
fn setting_index(name: &str) -> i64 {
    coach_setting_names::ALL
        .iter()
        .position(|n| *n == name)
        .map_or(-1, |i| i64::try_from(i).unwrap_or(i64::MAX))
}

fn sort_by_setting(mut v: Vec<CoachSettingChange>) -> Vec<CoachSettingChange> {
    v.sort_by_key(|c| setting_index(&c.name));
    v
}

/// A setting change that the axis's algorithm reads: the Predictive algorithm sets its own
/// gain and needs no min move (C# `Applies`).
fn applies(c: &CoachSettingChange, s: &GuiderSettings) -> bool {
    match c.name.as_str() {
        coach_setting_names::RA_MIN_MOVE
        | coach_setting_names::RA_AGGRESSION
        | coach_setting_names::RA_HYSTERESIS => {
            s.ra_algorithm.kind != GuideAlgorithmKind::Predictive
        }
        coach_setting_names::DEC_MIN_MOVE | coach_setting_names::DEC_AGGRESSION => {
            s.dec_algorithm.kind != GuideAlgorithmKind::Predictive
        }
        _ => true,
    }
}

fn pier_side_name(p: PierSide) -> &'static str {
    match p {
        PierSide::Unknown => "Unknown",
        PierSide::East => "East",
        PierSide::West => "West",
    }
}

fn session_suffix() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(0x9e37_79b9_7f4a_7c15);
    format!("{:016x}", h.finish())[..6].to_owned()
}

// ------------------------------------------------------------------------------------ session

/// The mutable session state (C# `Session` fields under its `gate`).
struct SessionState {
    steps: Vec<StepState>,
    findings: Vec<CoachFinding>,
    camera_results: Vec<CoachCameraResult>,
    trials: Vec<CoachTrial>,
    effective_frames: BTreeMap<String, f64>,
    cloud_noise: BTreeMap<String, f64>,
    step_cts: Option<CancellationToken>,
    interrupt_reason: Option<CoachInterruptReason>,
    current: Option<usize>,
    current_name: Option<&'static str>,
    calibrating: bool,
    calibration_failed: bool,
    /// Index into `camera_results` (C# reference identity).
    camera_recommended: Option<usize>,
    drift_analysis: Option<DriftAnalysis>,
    drift: Option<CoachDrift>,
    response: Option<CoachResponse>,
    report: Option<CoachReport>,
    phase: &'static str,
    message: Option<String>,
    message_code: Option<String>,
    message_parameters: ParamMap,
    camera_changes: Option<Vec<CoachSettingChange>>,
    drift_hook: Option<Arc<DriftMeasurement>>,
    response_hook: Option<Arc<MountResponseProcedure>>,
    trial_hook: Option<Arc<TrialObserver>>,
    trial_index: i32,
}

/// One coach session (C# `GuidingCoach.Session`).
struct Session {
    coach: Arc<CoachShared>,
    guider: Arc<Guider>,
    host: Arc<dyn CoachHost>,
    link: CoachLink,
    options: CoachOptions,
    clock: Arc<dyn Clock>,
    cts: CancellationToken,
    id: String,
    started_at: Time,
    // guider state at the start
    was_capturing: bool,
    was_guiding: bool,
    was_paused: bool,
    window_rms: Option<(f64, f64, f64)>,
    window_oscillation: Option<f64>,
    events_on: AtomicBool,
    gate: Mutex<SessionState>,
    status: Mutex<CoachStatus>,
}

const LOST_TIMEOUT_SEC: f64 = 30.0;

/// C# `new SettleParams(1000, 0, 60, 1)`.
const QUICK_SETTLE: SettleParams = SettleParams {
    tolerance_px: 1000.0,
    settle_time_sec: 0.0,
    timeout_sec: 60.0,
    frames: 1,
};

impl Session {
    fn new(coach: Arc<CoachShared>, options: CoachOptions) -> Arc<Self> {
        let guider = coach.guider.clone();
        let clock = coach.link.clock();
        let started_at = clock.utc_now();
        let id = format!(
            "{}-{}",
            started_at.strftime("%Y%m%d-%H%M%S"),
            session_suffix()
        );
        let st = guider.state();
        let was_capturing = guider.is_loop_running() && st.is_capturing();
        let was_guiding = st.is_guiding_active();
        let was_paused = st == GuiderState::Paused;
        let mut window_rms = None;
        let mut window_oscillation = None;
        if was_guiding
            && let Some(stats) = guider.statistics()
            && stats.window.included_frames >= 20
        {
            let w = &stats.window;
            window_rms = Some((w.rms_total_arcsec, w.rms_ra_arcsec, w.rms_dec_arcsec));
            window_oscillation = Some(w.oscillation_index);
        }

        let exposure = guider.base_settings().exposure_ms / 1000.0;
        let steps: Vec<StepState> = options
            .steps
            .iter()
            .filter_map(|s| {
                coach_step_names::ALL
                    .iter()
                    .find(|n| **n == s.as_str())
                    .map(|n| StepState::new(n, estimate(&options, n, exposure)))
            })
            .collect();
        let s = Arc::new(Self {
            host: coach.host.clone(),
            link: coach.link.clone(),
            coach,
            guider,
            options,
            clock,
            cts: CancellationToken::new(),
            id,
            started_at,
            was_capturing,
            was_guiding,
            was_paused,
            window_rms,
            window_oscillation,
            events_on: AtomicBool::new(true),
            gate: Mutex::new(SessionState {
                steps,
                findings: Vec::new(),
                camera_results: Vec::new(),
                trials: Vec::new(),
                effective_frames: BTreeMap::new(),
                cloud_noise: BTreeMap::new(),
                step_cts: None,
                interrupt_reason: None,
                current: None,
                current_name: None,
                calibrating: false,
                calibration_failed: false,
                camera_recommended: None,
                drift_analysis: None,
                drift: None,
                response: None,
                report: None,
                phase: coach_phases::RUNNING,
                message: None,
                message_code: None,
                message_parameters: ParamMap::new(),
                camera_changes: None,
                drift_hook: None,
                response_hook: None,
                trial_hook: None,
                trial_index: -1,
            }),
            status: Mutex::new(CoachStatus::default()),
        });
        let st = s.build_status();
        *lock(&s.status) = st;
        s
    }

    fn current_status(&self) -> CoachStatus {
        lock(&self.status).clone()
    }

    fn on_interrupt(&self, reason: CoachInterruptReason) {
        lock(&self.gate).interrupt_reason = Some(reason);
        self.cancel();
    }

    fn cancel(&self) {
        self.cts.cancel();
    }

    fn skip(&self) -> bool {
        let g = lock(&self.gate);
        match &g.step_cts {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }

    fn mark_applied(&self, finding_ids: &[String], trial_ids: &[String]) {
        {
            let mut g = lock(&self.gate);
            for f in &mut g.findings {
                if finding_ids.contains(&f.id) {
                    f.applied = true;
                }
            }

            for t in &mut g.trials {
                if trial_ids.contains(&t.id) {
                    t.applied = true;
                }
            }
        }

        self.publish();
    }

    fn now(&self) -> Time {
        self.clock.utc_now()
    }

    async fn run(self: Arc<Self>) {
        let result = self.run_steps().await;
        match result {
            Ok(()) => {}
            Err(Flow::Cancelled) if self.cts.is_cancelled() => {
                let now = self.now();
                let mut g = lock(&self.gate);
                match g.interrupt_reason {
                    Some(CoachInterruptReason::Error) => {
                        g.phase = coach_phases::FAILED;
                        g.message_code = Some(coach_codes::INTERNAL.to_owned());
                        g.message = Some(findings::message_for(
                            coach_codes::INTERNAL,
                            &ParamMap::new(),
                        ));
                    }
                    Some(reason) => {
                        g.phase = coach_phases::CANCELLED;
                        g.message_code = Some(coach_codes::INTERRUPTED.to_owned());
                        let p = params! { "reason" => reason.as_str() };
                        g.message = Some(findings::message_for(coach_codes::INTERRUPTED, &p));
                        g.message_parameters = p.clone();
                        let step = g
                            .current
                            .map(|i| g.steps[i].name)
                            .or(g.current_name)
                            .unwrap_or(coach_step_names::REPORT);
                        g.findings.push(findings::create(
                            coach_codes::INTERRUPTED,
                            step,
                            coach_severities::PROBLEM,
                            now,
                            Some(p),
                            None,
                            None,
                            None,
                            None,
                        ));
                    }
                    None => {
                        g.phase = coach_phases::CANCELLED;
                        g.message = Some("Cancelled.".to_owned());
                    }
                }
            }
            Err(e) => {
                let message = match e {
                    Flow::Cancelled => "The operation was canceled.".to_owned(),
                    Flow::Failed(f) => f.message,
                    Flow::Error(m) => m,
                };
                let mut g = lock(&self.gate);
                g.phase = coach_phases::FAILED;
                g.message_code = Some(coach_codes::INTERNAL.to_owned());
                g.message = Some(message);
            }
        }

        self.finish().await;
    }

    async fn run_steps(self: &Arc<Self>) -> Res<()> {
        self.publish();
        let n = lock(&self.gate).steps.len();
        for i in 0..n {
            if self.cts.is_cancelled() {
                return Err(Flow::Cancelled);
            }
            self.run_step(i).await?;
        }

        if self.cts.is_cancelled() {
            return Err(Flow::Cancelled);
        }

        {
            let mut g = lock(&self.gate);
            g.current_name = Some(coach_step_names::REPORT);
            g.current = None;
        }

        self.publish();
        self.build_report();
        let mut g = lock(&self.gate);
        let all_failed =
            !g.steps.is_empty() && g.steps.iter().all(|s| s.state == coach_step_states::FAILED);
        if all_failed {
            let failed = g
                .steps
                .iter()
                .find(|s| s.state == coach_step_states::FAILED)
                .cloned();
            g.phase = coach_phases::FAILED;
            if let Some(f) = failed {
                g.message_code = f.code;
                g.message = f.message;
                g.message_parameters = f.message_parameters;
            }
        } else {
            g.phase = coach_phases::COMPLETE;
        }

        Ok(())
    }

    async fn finish(self: &Arc<Self>) {
        self.events_on.store(false, Ordering::SeqCst);
        self.guider.detach_coach();
        // restore is best effort; the guider also clears on interrupts
        self.on_loop(self.guider.clear_coach_state()).await;

        let report = {
            let mut g = lock(&self.gate);
            let phase = g.phase;
            let (message, code, params) = (
                g.message.clone(),
                g.message_code.clone(),
                g.message_parameters.clone(),
            );
            for s in &mut g.steps {
                if s.state == coach_step_states::RUNNING || s.state == coach_step_states::PENDING {
                    s.state = if phase == coach_phases::COMPLETE {
                        coach_step_states::SKIPPED
                    } else if s.state == coach_step_states::RUNNING {
                        coach_step_states::FAILED
                    } else {
                        coach_step_states::SKIPPED
                    };
                    if s.state == coach_step_states::FAILED {
                        s.message.clone_from(&message);
                        s.code.clone_from(&code);
                        s.message_parameters = params.clone();
                    }
                }
            }

            for t in &mut g.trials {
                if t.state == coach_trial_states::PENDING
                    || t.state == coach_trial_states::SETTLING
                    || t.state == coach_trial_states::RUNNING
                {
                    coach_trial_states::SKIPPED.clone_into(&mut t.state);
                }
            }

            g.current_name = None;
            g.current = None;
            g.report.clone()
        };

        if let Some(r) = &report {
            // storage problems must not break the session
            let host = self.host.clone();
            let _ = std::panic::catch_unwind(AssertUnwindSafe(|| host.save_report(r)));
            if let Some(seeing) = r.seeing_arcsec {
                self.guider
                    .live_hints()
                    .set_seeing_floor_arcsec(Some(seeing));
            }
        }

        let final_status = self.build_status();
        *lock(&self.status) = final_status.clone();
        self.coach.on_session_ended(self, final_status.clone());
        self.link.publish_event(GuiderEvent::CoachStatus {
            t: self.now(),
            status: Box::new(final_status),
        });

        // best effort
        self.restore_guiding().await;
    }

    /// Puts the guider back into its state at the start (unless a host command or the mount
    /// took over).
    async fn restore_guiding(&self) {
        let reason = lock(&self.gate).interrupt_reason;
        if reason.is_some() && reason != Some(CoachInterruptReason::Error) {
            return;
        }

        let st = self.guider.state();
        if self.was_guiding {
            let guiding_now = matches!(
                st,
                GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring
            );
            if !guiding_now {
                if !self.guider.is_loop_running() {
                    self.guider.wait_for_loop().await;
                }

                let start = self.guider.start_guiding_for_coach(
                    self.trial_settle(),
                    CancellationToken::new(),
                    self.coach.loop_token(),
                );
                if self.was_paused {
                    start.await;
                    self.guider.pause_for_coach();
                }
            } else if self.was_paused {
                self.guider.pause_for_coach();
            }
        } else if !self.was_capturing {
            if self.guider.is_loop_running() {
                self.guider.stop_capture_for_coach().await;
            }
        } else if st.is_guiding_active() || st == GuiderState::Calibrating {
            self.guider.stop_guiding_for_coach();
        } else if !self.guider.is_loop_running() {
            self.guider.start_looping_for_coach(self.coach.loop_token());
        }
    }

    // ---------------------------------------------------------------------------------- steps

    async fn run_step(self: &Arc<Self>, index: usize) -> Res<()> {
        let session_ct = self.cts.clone();
        let linked = session_ct.child_token();
        let name = {
            let mut g = lock(&self.gate);
            g.step_cts = Some(linked.clone());
            g.current = Some(index);
            g.current_name = Some(g.steps[index].name);
            g.steps[index].state = coach_step_states::RUNNING;
            g.steps[index].started = Some(self.now());
            g.steps[index].name
        };

        self.publish();
        let ct = &linked;
        let r = match name {
            coach_step_names::CAMERA_CHECK => self.camera_check(ct, &session_ct).await,
            coach_step_names::DRIFT => self.drift(index, ct, &session_ct).await,
            coach_step_names::MOUNT_RESPONSE => self.mount_response(index, ct, &session_ct).await,
            coach_step_names::TRIALS => self.trials_step(index, ct, &session_ct).await,
            _ => Ok(()),
        };

        let out = match r {
            Ok(()) => {
                self.end_step(
                    index,
                    if linked.is_cancelled() && !session_ct.is_cancelled() {
                        coach_step_states::SKIPPED
                    } else {
                        coach_step_states::DONE
                    },
                    None,
                );
                Ok(())
            }
            Err(Flow::Failed(f)) => {
                self.end_step(index, coach_step_states::FAILED, Some(&f));
                self.add_finding(findings::create(
                    f.code,
                    name,
                    coach_severities::PROBLEM,
                    self.now(),
                    Some(f.parameters.clone()),
                    None,
                    None,
                    Some(name),
                    None,
                ));
                Ok(())
            }
            Err(Flow::Cancelled) if !session_ct.is_cancelled() => {
                self.end_step(index, coach_step_states::SKIPPED, None);
                Ok(())
            }
            Err(e) => Err(e),
        };

        // finally
        {
            let mut g = lock(&self.gate);
            g.step_cts = None;
            g.drift_hook = None;
            g.response_hook = None;
            g.trial_hook = None;
        }

        if !session_ct.is_cancelled() {
            self.on_loop(self.guider.set_coach_hook(None)).await;
        }

        out
    }

    fn end_step(&self, index: usize, state: &'static str, failed: Option<&StepFailed>) {
        {
            let now = self.now();
            let mut g = lock(&self.gate);
            let step = &mut g.steps[index];
            step.state = state;
            if state != coach_step_states::FAILED {
                step.progress = 1.0;
            }
            step.code = failed.map(|f| f.code.to_owned());
            step.message_parameters = failed.map_or_else(ParamMap::new, |f| f.parameters.clone());
            step.message = failed.map(|f| f.message.clone());
            step.detail = None;
            step.detail_code = None;
            step.detail_parameters = ParamMap::new();
            if let Some(s) = step.started {
                step.elapsed = seconds_between(now, s);
            }
        }

        self.publish();
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    async fn camera_check(
        self: &Arc<Self>,
        ct: &CancellationToken,
        session_ct: &CancellationToken,
    ) -> Res<()> {
        if self.guider.is_loop_running() {
            self.set_detail("stopping looping", None, None, None);
            self.guider.stop_capture_for_coach().await;
        }

        if !self.guider.try_lease_camera() {
            if session_ct.is_cancelled() {
                return Err(Flow::Cancelled);
            }
            return fail(coach_codes::BUSY);
        }

        let s = self.guider.base_settings();
        let scale = self.guider.pixel_scale();
        let combos = self.combinations();
        let g2 = self.guider.clone();
        let mut sweep = CameraSweep::with_preprocess(
            self.link.camera(),
            Box::new(move |f| g2.preprocess_frame(f)),
            self.clock.clone(),
        );
        let finder = crate::stars::star_finder_options::StarFinderOptions {
            pixel_scale: scale,
            ..s.star_finder.clone()
        };
        let me = self.clone();
        let mut publish_frame = move |frame: &GuideFrame, star: Option<&Star>| {
            me.publish_frame(frame, star);
        };
        let me = self.clone();
        let mut wait_mount = move |ct: &CancellationToken| {
            let me = me.clone();
            let ct = ct.clone();
            async move { me.wait_for_mount(&ct).await }.boxed()
        };
        let total = combos.len();
        let mut result: Res<()> = Ok(());
        for (i, c) in combos.iter().enumerate() {
            if ct.is_cancelled() {
                result = Err(Flow::Cancelled);
                break;
            }

            let exposure = c.exposure_seconds;
            #[allow(clippy::cast_precision_loss, reason = "C# (double)i / count")]
            let progress = i as f64 / total as f64;
            self.set_detail(
                &format!(
                    "exposure {}s gain {}",
                    format_custom_g(exposure),
                    c.gain
                        .map_or_else(|| "default".to_owned(), |g| g.to_string())
                ),
                Some(coach_detail_codes::CAMERA_COMBINATION),
                Some(params! {
                    "exposureSeconds" => exposure,
                    "gain" => c.gain.unwrap_or(-1),
                    "index" => i32::try_from(i + 1).unwrap_or(i32::MAX),
                    "total" => i32::try_from(total).unwrap_or(i32::MAX),
                }),
                Some(progress),
            );
            let measured = sweep
                .measure(
                    *c,
                    self.options.frames_per_combination,
                    s.binning,
                    s.offset,
                    &finder,
                    s.multi_star.max_list_size,
                    Some(&mut publish_frame),
                    ct,
                    Some(&mut wait_mount),
                )
                .await;
            let (frames, stars) = match measured {
                Ok(m) => m,
                Err(crate::core::hardware::GuideCameraError::Cancelled) => {
                    result = Err(Flow::Cancelled);
                    break;
                }
                Err(crate::core::hardware::GuideCameraError::Failed(m)) => {
                    result = Err(Flow::Failed(StepFailed::new(
                        coach_codes::CAMERA_ERROR,
                        Some(m),
                    )));
                    break;
                }
            };

            let r = camera_check::evaluate(*c, &frames, stars, scale);
            {
                let mut g = lock(&self.gate);
                g.camera_results.push(r);
                g.camera_recommended = camera_check::select_recommended(&g.camera_results)
                    .and_then(|x| index_of(&g.camera_results, x));
            }

            self.publish();
        }

        // finally
        self.guider.release_camera();
        match result {
            // skipped: evaluate what was measured
            Err(Flow::Cancelled) if !session_ct.is_cancelled() => {}
            Err(e) => return Err(e),
            Ok(()) => {}
        }

        self.camera_findings();
        Ok(())
    }

    fn combinations(&self) -> Vec<CameraCombination> {
        let s = self.guider.base_settings();
        let current_exposure = round_digits(s.exposure_ms / 1000.0, 3);
        let exposures: Vec<f64> = if self.options.exposure_seconds.is_empty() {
            vec![1.0, 2.0, 3.0]
        } else {
            self.options.exposure_seconds.clone()
        };
        let (min, max, current_gain) = self.coach.gain_range();
        let mut gains: Vec<Option<i32>> = Vec::new();
        if self.options.gains.is_empty() {
            gains.push(current_gain);
            if let (Some(lo), Some(hi)) = (min, max)
                && hi > lo
            {
                let mut candidates: Vec<i32> = Vec::new();
                for f in [0.25, 0.5, 0.75] {
                    #[allow(clippy::cast_possible_truncation, reason = "C# (int)Math.Round")]
                    let g = (f64::from(lo) + f * f64::from(hi - lo)).round_ties_even() as i32;
                    if !candidates.contains(&g) {
                        candidates.push(g);
                    }
                }
                candidates.retain(|g| Some(*g) != current_gain);
                // OrderByDescending (stable) by the distance to the current gain
                candidates
                    .sort_by_key(|g| std::cmp::Reverse(current_gain.map_or(0, |c| (g - c).abs())));
                candidates.truncate(2);
                candidates.sort_unstable();
                gains.extend(candidates.into_iter().map(Some));
            }
        } else {
            for g in &self.options.gains {
                if !gains.contains(&Some(*g)) {
                    gains.push(Some(*g));
                }
            }
        }

        let mut distinct: Vec<Option<i32>> = Vec::new();
        for g in gains {
            if !distinct.contains(&g) {
                distinct.push(g);
            }
        }

        let mut combos = Vec::new();
        for g in &distinct {
            for e in &exposures {
                combos.push(CameraCombination::new(*e, *g));
            }
        }

        // always measure the current settings so the recommendation can be compared with them
        if !combos
            .iter()
            .any(|c| (c.exposure_seconds - current_exposure).abs() < 1e-6 && c.gain == current_gain)
        {
            combos.push(CameraCombination::new(current_exposure, current_gain));
        }

        combos
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    fn camera_findings(&self) {
        let ts = self.now();
        let s = self.guider.base_settings();
        let scale = self.guider.pixel_scale();
        let current_exposure = round_digits(s.exposure_ms / 1000.0, 3);
        let (_, _, current_gain) = self.coach.gain_range();
        let results = lock(&self.gate).camera_results.clone();

        // the current settings stay unless another combination is justified (not feasible, few
        // stars, significantly steadier)
        let cur = results.iter().find(|r| {
            (r.exposure_seconds - current_exposure).abs() < 1e-6
                && r.gain == current_gain.unwrap_or(-1)
        });
        let rec = camera_check::recommend(&results, cur);
        lock(&self.gate).camera_recommended = rec.and_then(|x| index_of(&results, x));
        match rec {
            None => {
                if !results.is_empty() {
                    self.add_finding(findings::create(
                        coach_codes::CAMERA_NO_FEASIBLE,
                        coach_step_names::CAMERA_CHECK,
                        coach_severities::PROBLEM,
                        ts,
                        Some(params! { "reason" => camera_check::dominant_reason(&results) }),
                        None,
                        None,
                        None,
                        None,
                    ));
                }
            }
            Some(rec) => {
                let rec_is_current = cur.is_some_and(|c| std::ptr::eq(c, rec));
                if rec_is_current {
                    self.add_finding(findings::create(
                        coach_codes::CAMERA_GOOD,
                        coach_step_names::CAMERA_CHECK,
                        coach_severities::GOOD,
                        ts,
                        Some(params! { "snr" => rec.snr, "jitterArcsec" => rec.jitter_arcsec }),
                        None,
                        None,
                        None,
                        None,
                    ));
                } else {
                    let changes = self.camera_changes(rec, current_exposure, current_gain);
                    let impact = match (cur, rec.jitter_arcsec) {
                        (Some(c), Some(rj)) if c.feasible => c.jitter_arcsec.map(|cj| cj - rj),
                        _ => None,
                    };
                    self.add_finding(findings::create(
                        coach_codes::CAMERA_RECOMMENDATION,
                        coach_step_names::CAMERA_CHECK,
                        coach_severities::INFO,
                        ts,
                        Some(params! {
                            "exposureSeconds" => rec.exposure_seconds,
                            "gain" => rec.gain,
                            "jitterArcsec" => rec.jitter_arcsec,
                            "snr" => rec.snr,
                            "stars" => rec.stars,
                            "currentJitterArcsec" => cur.and_then(|c| c.jitter_arcsec),
                        }),
                        impact,
                        Some(changes.clone()),
                        None,
                        None,
                    ));
                    lock(&self.gate).camera_changes = Some(changes);
                }

                if let Some(snr) = rec.snr
                    && snr < 25.0
                {
                    let noise = camera_check::centroid_noise_arcsec(rec.hfd, rec.snr, scale);
                    self.add_finding(findings::create(
                        coach_codes::CAMERA_SNR_LOW,
                        coach_step_names::CAMERA_CHECK,
                        coach_severities::WARNING,
                        ts,
                        Some(params! {
                            "snr" => snr,
                            "noiseArcsec" => noise.map(|n| round_digits(n, 3)),
                        }),
                        noise.map(|n| n * 0.5),
                        None,
                        None,
                        None,
                    ));
                }

                if let Some(hfd) = rec.hfd
                    && camera_check::is_defocused(hfd, scale)
                {
                    self.add_finding(findings::create(
                        coach_codes::CAMERA_DEFOCUSED,
                        coach_step_names::CAMERA_CHECK,
                        coach_severities::WARNING,
                        ts,
                        Some(params! {
                            "hfdPx" => round_digits(hfd, 2),
                            "hfdArcsec" => round_digits(hfd * scale, 2),
                        }),
                        camera_check::centroid_noise_arcsec(rec.hfd, rec.snr, scale)
                            .map(|n| n * 0.3),
                        None,
                        None,
                        None,
                    ));
                }

                if rec.stars < 3 {
                    self.add_finding(findings::create(
                        coach_codes::CAMERA_FEW_STARS,
                        coach_step_names::CAMERA_CHECK,
                        coach_severities::INFO,
                        ts,
                        Some(params! { "stars" => rec.stars }),
                        None,
                        None,
                        None,
                        None,
                    ));
                }
            }
        }

        if let Some(c) = cur
            && c.saturated
        {
            let changes = rec.map_or_else(Vec::new, |rec| {
                self.camera_changes(rec, current_exposure, current_gain)
            });
            self.add_finding(findings::create(
                coach_codes::CAMERA_SATURATED,
                coach_step_names::CAMERA_CHECK,
                coach_severities::WARNING,
                ts,
                Some(params! { "exposureSeconds" => c.exposure_seconds, "gain" => c.gain }),
                None,
                Some(changes),
                None,
                None,
            ));
        }

        if self.guider.has_no_dark_correction() {
            self.add_finding(findings::create(
                coach_codes::CAMERA_NO_DARKS,
                coach_step_names::CAMERA_CHECK,
                coach_severities::INFO,
                ts,
                None,
                None,
                None,
                None,
                None,
            ));
        }
    }

    fn camera_changes(
        &self,
        rec: &CoachCameraResult,
        current_exposure: f64,
        current_gain: Option<i32>,
    ) -> Vec<CoachSettingChange> {
        let mut changes = Vec::new();
        if (rec.exposure_seconds - current_exposure).abs() > 1e-6 {
            changes.push(self.change(
                coach_setting_names::EXPOSURE_SECONDS,
                settings_map::format(rec.exposure_seconds),
            ));
        }

        if rec.gain >= 0 && rec.gain != current_gain.unwrap_or(-1) {
            changes.push(self.change(
                coach_setting_names::GAIN,
                settings_map::format_int(rec.gain),
            ));
        }

        changes
    }

    async fn drift(
        self: &Arc<Self>,
        index: usize,
        ct: &CancellationToken,
        session_ct: &CancellationToken,
    ) -> Res<()> {
        let camera_changes = lock(&self.gate).camera_changes.clone();
        self.apply_overlay(camera_changes).await;
        self.ensure_guiding(ct).await?;
        self.set_detail(
            "measuring drift",
            Some(coach_detail_codes::DRIFT_MEASURING),
            None,
            None,
        );
        let weak = Arc::downgrade(self);
        let hook = Arc::new(DriftMeasurement::new(
            self.options.drift_seconds,
            LOST_TIMEOUT_SEC,
            Some(Box::new(move |h: &DriftMeasurement| {
                if let Some(me) = weak.upgrade() {
                    lock(&me.gate).steps[index].progress =
                        0.99_f64.min(h.elapsed_seconds() / h.target_seconds());
                    me.publish();
                }
            })),
        ));
        lock(&self.gate).drift_hook = Some(hook.clone());

        self.on_loop(
            self.guider
                .set_coach_hook(Some(InstalledHook::new(hook.clone()))),
        )
        .await;
        let h2 = hook.clone();
        let result = self
            .wait_hook(hook.completion(), move || h2.stop(), ct, session_ct, false)
            .await?;
        self.on_loop(self.guider.set_coach_hook(None)).await;

        let s = self.guider.base_settings();
        let smart = min_move::smart_default_from_optics(
            s.focal_length_mm,
            if s.pixel_size_um > 0.0 {
                s.pixel_size_um
            } else {
                self.link.camera().pixel_size_um()
            },
            s.binning,
        );
        let analysis = drift_analyzer::analyze(
            &result.samples,
            result.exposure_seconds,
            result.pixel_scale,
            self.host.declination_deg().or(result.declination_deg),
            smart,
        );
        let dto = self.drift_dto(Some(&result), analysis.as_ref(), None);
        // partial results stay visible; findings and later steps only use complete measurements
        lock(&self.gate).drift = Some(dto);

        let Some(analysis) = analysis.filter(|_| !result.star_lost) else {
            return fail(if result.star_lost {
                coach_codes::STAR_LOST
            } else {
                coach_codes::NO_STAR
            });
        };

        lock(&self.gate).drift_analysis = Some(analysis.clone());
        self.drift_findings(&analysis, self.guider.base_settings().exposure_ms / 1000.0);
        Ok(())
    }

    /// The RA periodic-error curve the Predictive algorithm learned or restored, on the sky at
    /// this target; also one too small to predict while it is stable; `None` without one.
    fn learned_periodic_error(&self) -> Option<PeriodicErrorState> {
        let pe = self.guider.with_algorithms(|ra, _| {
            as_predictive(ra).and_then(|p| p.state().periodic_error.clone())
        })?;
        let ok = pe.amplitude_in_arcsec
            && pe.amplitude.is_some_and(|a| a > 0.0)
            && pe.period_seconds.is_some_and(|p| p > 0.0)
            && (matches!(
                pe.phase,
                PeriodicErrorPhase::Ready | PeriodicErrorPhase::Predicting
            ) || (pe.phase == PeriodicErrorPhase::Negligible && pe.stable));
        ok.then_some(pe)
    }

    fn drift_dto(
        &self,
        raw: Option<&DriftMeasurementResult>,
        a: Option<&DriftAnalysis>,
        live: Option<&DriftMeasurement>,
    ) -> CoachDrift {
        let scale = raw
            .map(|x| x.pixel_scale)
            .or_else(|| live.map(DriftMeasurement::pixel_scale))
            .unwrap_or_else(|| self.guider.pixel_scale());
        let samples = raw
            .map(|x| x.samples.clone())
            .or_else(|| live.map(DriftMeasurement::samples))
            .unwrap_or_default();
        let elapsed = raw
            .map(|x| x.elapsed_seconds)
            .or_else(|| live.map(DriftMeasurement::elapsed_seconds))
            .unwrap_or(0.0);
        let out: Vec<CoachSample> = samples
            .iter()
            .map(|x| CoachSample {
                t: round_digits(x.t, 2),
                ra: round_digits((x.ra_px - samples[0].ra_px) * scale, 3),
                dec: round_digits((x.dec_px - samples[0].dec_px) * scale, 3),
            })
            .collect();
        CoachDrift {
            elapsed_seconds: round_digits(elapsed, 1),
            target_seconds: self.options.drift_seconds,
            samples: out,
            snr_avg: r(a.and_then(|a| a.snr_avg), 1),
            seeing_ra_arcsec: r(a.map(|a| a.seeing_ra_arcsec), 3),
            seeing_dec_arcsec: r(a.map(|a| a.seeing_dec_arcsec), 3),
            seeing_total_arcsec: r(a.map(|a| a.seeing_total_arcsec), 3),
            ra_peak_to_peak_arcsec: r(a.map(|a| a.ra_peak_to_peak_arcsec), 3),
            ra_max_rate_arcsec_per_sec: r(a.map(|a| a.ra_max_rate_arcsec_per_sec), 4),
            ra_drift_arcsec_per_min: r(a.map(|a| a.ra_drift_arcsec_per_min), 3),
            dec_drift_arcsec_per_min: r(a.map(|a| a.dec_drift_arcsec_per_min), 3),
            periodic_error_period_seconds: r(a.and_then(|a| a.period_seconds), 1),
            periodic_error_amplitude_arcsec: r(a.map(|a| a.periodic_amplitude_arcsec), 3),
            periodic_error_phase_rad: r(a.and_then(|a| a.periodic_phase_rad), 4),
            periodic_error_offset_arcsec: r(a.and_then(|a| a.periodic_offset_arcsec), 4),
            polar_alignment_error_arcmin: r(a.and_then(|a| a.polar_alignment_error_arcmin), 2),
            declination_assumed: a.is_some_and(|a| a.declination_assumed),
            drift_limiting_exposure_seconds: r(
                a.and_then(|a| a.drift_limiting_exposure_seconds),
                2,
            ),
            gust_percent: r(a.map(|a| a.gust_percent), 2),
        }
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    fn drift_findings(&self, a: &DriftAnalysis, exposure_seconds: f64) {
        let ts = self.now();
        let seeing = a.seeing_total_arcsec;
        let level = if seeing < 0.7 {
            "good"
        } else if seeing < 1.3 {
            "average"
        } else {
            "poor"
        };
        self.add_finding(findings::create(
            coach_codes::DRIFT_SEEING,
            coach_step_names::DRIFT,
            match level {
                "good" => coach_severities::GOOD,
                "average" => coach_severities::INFO,
                _ => coach_severities::WARNING,
            },
            ts,
            Some(params! { "rmsArcsec" => round_digits(seeing, 3), "level" => level }),
            None,
            None,
            None,
            None,
        ));

        let min_move_changes = vec![
            self.change(
                coach_setting_names::RA_MIN_MOVE,
                settings_map::format(a.min_move_ra_px),
            ),
            self.change(
                coach_setting_names::DEC_MIN_MOVE,
                settings_map::format(a.min_move_dec_px),
            ),
        ];
        self.add_finding(findings::create(
            coach_codes::DRIFT_MIN_MOVE,
            coach_step_names::DRIFT,
            coach_severities::INFO,
            ts,
            Some(params! { "raPx" => a.min_move_ra_px, "decPx" => a.min_move_dec_px }),
            None,
            Some(min_move_changes),
            None,
            None,
        ));

        // the worm curve Predictive guiding learned beats a drift measurement that is usually
        // shorter than a worm turn
        let learned = self.learned_periodic_error();
        let pe_amplitude = learned
            .as_ref()
            .and_then(|l| l.amplitude)
            .unwrap_or(a.periodic_amplitude_arcsec);
        let pe_period = learned
            .as_ref()
            .and_then(|l| l.period_seconds)
            .or(a.period_seconds);
        let pe_rate = match learned.as_ref().and_then(|l| l.period_seconds) {
            Some(lp) => a
                .ra_max_rate_arcsec_per_sec
                .max(2.0 * std::f64::consts::PI * pe_amplitude / lp),
            None => a.ra_max_rate_arcsec_per_sec,
        };
        let pe_large = pe_amplitude > 3.0_f64.max(2.0 * a.seeing_ra_arcsec);
        self.add_finding(findings::create(
            coach_codes::DRIFT_PERIODIC_ERROR,
            coach_step_names::DRIFT,
            if pe_large {
                coach_severities::WARNING
            } else {
                coach_severities::INFO
            },
            ts,
            Some(params! {
                "amplitudeArcsec" => round_digits(pe_amplitude, 3),
                "periodSeconds" => pe_period.map(|p| round_digits(p, 1)),
                "maxRateArcsecPerSec" => round_digits(pe_rate, 4),
                "learned" => learned.is_some(),
                "wormTeeth" => learned.as_ref().and_then(|l| l.teeth),
                "predicting" => learned.as_ref().is_some_and(|l| l.phase == PeriodicErrorPhase::Predicting),
            }),
            pe_large.then_some(pe_rate * exposure_seconds / 2.0),
            None,
            None,
            None,
        ));

        if let Some(limit) = a.drift_limiting_exposure_seconds {
            let too_long = exposure_seconds > limit * 1.05;
            let suggested = 0.5_f64.max((limit * 2.0).floor() / 2.0);
            let changes = if too_long {
                vec![self.change(
                    coach_setting_names::EXPOSURE_SECONDS,
                    settings_map::format(suggested),
                )]
            } else {
                Vec::new()
            };
            self.add_finding(findings::create(
                coach_codes::DRIFT_EXPOSURE_LIMIT,
                coach_step_names::DRIFT,
                if too_long {
                    coach_severities::WARNING
                } else {
                    coach_severities::GOOD
                },
                ts,
                Some(params! {
                    "seconds" => round_digits(limit, 2),
                    "currentSeconds" => round_digits(exposure_seconds, 2),
                }),
                too_long.then_some((exposure_seconds - limit) * a.ra_max_rate_arcsec_per_sec / 2.0),
                Some(changes),
                None,
                None,
            ));
        }

        // none near the pole, where the drift says nothing usable about the polar alignment
        if let Some(pae) = a.polar_alignment_error_arcmin {
            let severity = if pae < 3.0 {
                coach_severities::GOOD
            } else if pae < 5.0 {
                coach_severities::INFO
            } else if pae < 10.0 {
                coach_severities::WARNING
            } else {
                coach_severities::PROBLEM
            };
            self.add_finding(findings::create(
                coach_codes::DRIFT_POLAR_ALIGNMENT,
                coach_step_names::DRIFT,
                severity,
                ts,
                Some(params! {
                    "arcmin" => round_digits(pae, 2),
                    "decAssumed" => a.declination_assumed,
                    "driftArcsecPerMin" => round_digits(a.dec_drift_arcsec_per_min, 3),
                }),
                (pae >= 5.0).then(|| {
                    a.dec_drift_arcsec_per_min.abs() / 60.0 * exposure_seconds / 2.0 + 0.02 * pae
                }),
                None,
                None,
                None,
            ));
        }

        if a.gust_percent > 2.0 {
            let changes = vec![
                self.change(
                    coach_setting_names::RA_MIN_MOVE,
                    settings_map::format(round_digits(a.min_move_ra_px * 1.3, 2)),
                ),
                self.change(
                    coach_setting_names::DEC_MIN_MOVE,
                    settings_map::format(round_digits(a.min_move_dec_px * 1.3, 2)),
                ),
            ];
            self.add_finding(findings::create(
                coach_codes::DRIFT_WIND,
                coach_step_names::DRIFT,
                coach_severities::WARNING,
                ts,
                Some(params! { "gustPercent" => round_digits(a.gust_percent, 1) }),
                None,
                Some(changes),
                None,
                None,
            ));
        }
    }

    async fn mount_response(
        self: &Arc<Self>,
        index: usize,
        ct: &CancellationToken,
        session_ct: &CancellationToken,
    ) -> Res<()> {
        let camera_changes = lock(&self.gate).camera_changes.clone();
        self.apply_overlay(camera_changes).await;
        self.ensure_guiding(ct).await?;
        let a = lock(&self.gate).drift_analysis.clone();
        let weak = Arc::downgrade(self);
        let hook = Arc::new(MountResponseProcedure::new(
            a.as_ref().map_or(0.0, |a| a.ra_drift_px_per_sec),
            a.as_ref().map_or(0.0, |a| a.dec_drift_px_per_sec),
            MountResponseOptions {
                lost_timeout_sec: LOST_TIMEOUT_SEC,
                seeing_ra_px: a.as_ref().map(|a| a.seeing_ra_px),
                seeing_dec_px: a.as_ref().map(|a| a.seeing_dec_px),
                ..MountResponseOptions::default()
            },
            Some(Box::new(move |h: &MountResponseProcedure| {
                let Some(me) = weak.upgrade() else {
                    return;
                };
                let progress = h.progress();
                let (detail, code, p) = match h.phase() {
                    "backlash" => (
                        "measuring Dec backlash".to_owned(),
                        Some(coach_detail_codes::RESPONSE_BACKLASH),
                        ParamMap::new(),
                    ),
                    "recenter" => ("recentering".to_owned(), None, ParamMap::new()),
                    _ => match h.current_pulse() {
                        Some(cp) => {
                            let dir = mount_response::direction_name(cp.direction);
                            (
                                format!("{dir} {} ms pulses", cp.duration_ms),
                                Some(coach_detail_codes::RESPONSE_PULSES),
                                params! { "direction" => dir, "ms" => cp.duration_ms },
                            )
                        }
                        None => (
                            "pulses".to_owned(),
                            Some(coach_detail_codes::RESPONSE_PULSES),
                            ParamMap::new(),
                        ),
                    },
                };
                {
                    let mut g = lock(&me.gate);
                    let step = &mut g.steps[index];
                    step.progress = progress;
                    step.detail = Some(detail);
                    step.detail_code = code;
                    step.detail_parameters = p;
                }
                me.publish();
            })),
        ));
        lock(&self.gate).response_hook = Some(hook.clone());

        self.on_loop(
            self.guider
                .set_coach_hook(Some(InstalledHook::new(hook.clone()))),
        )
        .await;
        let h2 = hook.clone();
        let result = self
            .wait_hook(hook.completion(), move || h2.skip(), ct, session_ct, true)
            .await?;
        self.on_loop(self.guider.set_coach_hook(None)).await;
        lock(&self.gate).response = Some(result.response.clone());

        if result.star_lost {
            return fail(coach_codes::STAR_LOST);
        }

        self.response_findings(&result);
        self.dec_guide_mode_finding();
        Ok(())
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    fn response_findings(&self, result: &MountResponseResult) {
        let r = &result.response;
        let ts = self.now();
        let mut warnings = false;
        let scale = self.guider.pixel_scale();
        let a = lock(&self.gate).drift_analysis.clone();
        let s = self.guider.base_settings();
        let smart = min_move::smart_default_from_optics(
            s.focal_length_mm,
            if s.pixel_size_um > 0.0 {
                s.pixel_size_um
            } else {
                self.link.camera().pixel_size_um()
            },
            s.binning,
        );
        let measured = r.backlash_state.as_deref() == Some(coach_backlash_states::MEASURED);
        if measured && let Some(ms) = r.backlash_ms {
            // ms is the backlash guiding meets (reversal test), the large-move value only its
            // upper bound. The compensation works only while both directions are guided (in
            // Auto, as in PHD2), and one-way guiding along the drift is suggested instead when
            // that fits (drift.decGuideMode)
            let severity = if ms < 100.0 {
                coach_severities::GOOD
            } else if ms < 1000.0 {
                coach_severities::INFO
            } else {
                coach_severities::WARNING
            };
            let mut parameters = params! {
                "ms" => ms,
                "arcsec" => r.backlash_arcsec,
                "largeMoveMs" => r.large_move_backlash_ms,
                "largeMoveArcsec" => r.large_move_backlash_arcsec,
            };
            let fits = s.dec_guide_mode == DecGuideMode::Auto
                && !self.suggests_drift_mode(a.as_ref(), Some(r), &s);
            let changes: Vec<CoachSettingChange> = report_builder::backlash_suggestion(
                ms,
                r.large_move_backlash_ms,
                fits,
                s.dec_algorithm.kind,
                &mut parameters,
            )
            .into_iter()
            .map(|(name, value)| self.change(name, value))
            .collect();
            self.add_finding(findings::create(
                coach_codes::RESPONSE_DEC_BACKLASH,
                coach_step_names::MOUNT_RESPONSE,
                severity,
                ts,
                Some(parameters),
                (ms >= 100.0).then(|| 1.0_f64.min(r.backlash_arcsec.unwrap_or(0.0) * 0.25)),
                Some(changes),
                None,
                None,
            ));
            warnings |= severity == coach_severities::WARNING;
        } else if r.backlash_state.as_deref() == Some(coach_backlash_states::NONE) {
            self.add_finding(findings::create(
                coach_codes::RESPONSE_DEC_BACKLASH,
                coach_step_names::MOUNT_RESPONSE,
                coach_severities::GOOD,
                ts,
                Some(params! {
                    "ms" => r.backlash_ms.unwrap_or(0.0),
                    "arcsec" => r.backlash_arcsec.unwrap_or(0.0),
                    "largeMoveMs" => r.large_move_backlash_ms.unwrap_or(0.0),
                    "largeMoveArcsec" => r.large_move_backlash_arcsec.unwrap_or(0.0),
                }),
                None,
                None,
                None,
                None,
            ));
        }

        // stiction only when short pulses were conclusively ineffective (expected move ≥ 3 σ of
        // the measurement)
        for (axis, stiction, rate, seeing_min_move) in [
            (
                "Ra",
                result.stiction_ra_ms,
                result.ra_rate_px_per_ms,
                a.as_ref().map_or(smart, |a| a.min_move_ra_px),
            ),
            (
                "Dec",
                result.stiction_dec_ms,
                result.dec_rate_px_per_ms,
                a.as_ref().map_or(smart, |a| a.min_move_dec_px),
            ),
        ] {
            let Some(mp) = stiction else {
                continue;
            };

            // min-move so that corrections reach the effective pulse at the calibrated rate, but
            // never far above the seeing
            let cap = (2.0 * seeing_min_move).max(0.6);
            let min_move = round_digits(
                ((f64::from(mp) * rate / 0.05 - 1e-9).ceil() * 0.05).min(cap),
                2,
            );
            let changes = if min_move > 0.0 {
                vec![self.change(
                    if axis == "Ra" {
                        coach_setting_names::RA_MIN_MOVE
                    } else {
                        coach_setting_names::DEC_MIN_MOVE
                    },
                    settings_map::format(min_move),
                )]
            } else {
                Vec::new()
            };
            self.add_finding(findings::create(
                coach_codes::RESPONSE_MIN_PULSE,
                coach_step_names::MOUNT_RESPONSE,
                coach_severities::WARNING,
                ts,
                Some(params! { "axis" => axis, "ms" => mp }),
                Some(min_move * scale * 0.2),
                Some(changes),
                Some(axis),
                None,
            ));
            warnings = true;
        }

        for (axis, ratio) in [("Ra", r.asymmetry_ra), ("Dec", r.asymmetry_dec)] {
            if let Some(q) = ratio
                && (q < 0.7 || q > 1.0 / 0.7)
            {
                self.add_finding(findings::create(
                    coach_codes::RESPONSE_ASYMMETRY,
                    coach_step_names::MOUNT_RESPONSE,
                    coach_severities::WARNING,
                    ts,
                    Some(params! { "axis" => axis, "ratio" => round_digits(q, 2) }),
                    None,
                    None,
                    Some(axis),
                    None,
                ));
                warnings = true;
            }
        }

        for (axis, ratio) in [("Ra", r.rate_ratio_ra), ("Dec", r.rate_ratio_dec)] {
            if let Some(q) = ratio
                && (q - 1.0).abs() > 0.2
            {
                self.add_finding(findings::create(
                    coach_codes::RESPONSE_RATE_MISMATCH,
                    coach_step_names::MOUNT_RESPONSE,
                    coach_severities::WARNING,
                    ts,
                    Some(params! { "axis" => axis, "ratio" => round_digits(q, 2) }),
                    None,
                    None,
                    Some(axis),
                    None,
                ));
                warnings = true;
            }
        }

        if !warnings && !r.pulses.is_empty() {
            self.add_finding(findings::create(
                coach_codes::RESPONSE_GOOD,
                coach_step_names::MOUNT_RESPONSE,
                coach_severities::GOOD,
                ts,
                None,
                None,
                None,
                None,
                None,
            ));
        }
    }

    /// drift.decGuideMode: large backlash and a one-sided Dec drift → guide Dec in one direction
    /// only, with the Drift mode, which picks the direction from the drift it measures while
    /// guiding and follows it when it reverses.
    fn dec_guide_mode_finding(&self) {
        let (a, r) = {
            let g = lock(&self.gate);
            (g.drift_analysis.clone(), g.response.clone())
        };
        let s = self.guider.base_settings();
        if !self.suggests_drift_mode(a.as_ref(), r.as_ref(), &s) {
            return;
        }

        let (Some(a), Some(r)) = (a, r) else {
            return;
        };

        // the backlash compensation works only while both directions are guided (as with PHD2's
        // North and South): Drift goes without it
        let mode = settings_map::dec_guide_mode_name(DecGuideMode::Drift);
        let mut changes = vec![self.change(coach_setting_names::DEC_GUIDE_MODE, mode.to_owned())];
        if s.backlash.enabled {
            changes.push(self.change(coach_setting_names::BACKLASH_COMPENSATION, "false".into()));
        }

        self.add_finding(findings::create(
            coach_codes::DRIFT_DEC_GUIDE_MODE,
            coach_step_names::DRIFT,
            coach_severities::INFO,
            self.now(),
            Some(params! {
                "mode" => mode,
                "driftArcsecPerMin" => round_digits(a.dec_drift_arcsec_per_min, 3),
                "backlashMs" => r.backlash_ms,
            }),
            None,
            Some(changes),
            None,
            None,
        ));
    }

    // drift.decGuideMode fits: large backlash (1 s or more), a Dec drift of 0.5″/min or more,
    // and Dec not in Drift yet
    #[allow(clippy::unused_self, reason = "C# instance method")]
    fn suggests_drift_mode(
        &self,
        a: Option<&DriftAnalysis>,
        r: Option<&CoachResponse>,
        s: &GuiderSettings,
    ) -> bool {
        a.is_some_and(|a| a.dec_drift_arcsec_per_min.abs() >= 0.5)
            && r.is_some_and(|r| {
                r.backlash_state.as_deref() == Some(coach_backlash_states::MEASURED)
                    && r.backlash_ms.is_some_and(|ms| ms >= 1000.0)
            })
            && s.dec_guide_mode != DecGuideMode::Drift
    }

    async fn trials_step(
        self: &Arc<Self>,
        index: usize,
        ct: &CancellationToken,
        session_ct: &CancellationToken,
    ) -> Res<()> {
        let sets = self.trial_sets()?;
        lock(&self.gate).trials.extend(sets);
        self.publish();
        let count = lock(&self.gate).trials.len();
        for i in 0..count {
            if ct.is_cancelled() {
                break;
            }

            let trial = {
                let mut g = lock(&self.gate);
                g.trial_index = i32::try_from(i).unwrap_or(i32::MAX);
                g.trials[i].clone()
            };
            if trial.state == coach_trial_states::SKIPPED {
                continue;
            }

            match self.run_trial(index, i, &trial, ct, session_ct).await {
                Ok(()) => {}
                Err(Flow::Cancelled) if !session_ct.is_cancelled() => {
                    self.update_trial(
                        i,
                        |t| coach_trial_states::SKIPPED.clone_into(&mut t.state),
                        true,
                    );
                    break;
                }
                Err(Flow::Failed(f)) => {
                    self.update_trial(
                        i,
                        |t| coach_trial_states::FAILED.clone_into(&mut t.state),
                        true,
                    );
                    if matches!(
                        f.code,
                        coach_codes::CALIBRATION_FAILED
                            | coach_codes::NO_CALIBRATION
                            | coach_codes::NO_PULSE_OUTPUT
                            | coach_codes::NO_STAR
                    ) {
                        return Err(Flow::Failed(f));
                    }
                }
                Err(e) => return Err(e),
            }

            #[allow(clippy::cast_precision_loss, reason = "C# int to double")]
            {
                lock(&self.gate).steps[index].progress = (i as f64 + 1.0) / count as f64;
            }
        }

        {
            let mut g = lock(&self.gate);
            for t in &mut g.trials {
                if t.state == coach_trial_states::PENDING {
                    coach_trial_states::SKIPPED.clone_into(&mut t.state);
                }
            }

            g.trial_index = -1;
        }

        self.apply_overlay(None).await;
        self.trial_findings();
        Ok(())
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    async fn run_trial(
        self: &Arc<Self>,
        step_index: usize,
        index: usize,
        trial: &CoachTrial,
        ct: &CancellationToken,
        session_ct: &CancellationToken,
    ) -> Res<()> {
        self.update_trial(
            index,
            |t| coach_trial_states::SETTLING.clone_into(&mut t.state),
            true,
        );
        self.set_detail(
            &format!("trial {} settling", trial.id),
            Some(coach_detail_codes::TRIAL_SETTLING),
            Some(params! { "id" => trial.id.as_str() }),
            None,
        );
        self.apply_overlay(if trial.settings.is_empty() {
            None
        } else {
            Some(trial.settings.clone())
        })
        .await;
        self.ensure_guiding(ct).await?;

        // the observer is installed before settling so a runaway while settling also fails only
        // this trial
        let weak = Arc::downgrade(self);
        let trial_seconds = self.options.trial_seconds;
        let observer = Arc::new(TrialObserver::new(
            trial_seconds,
            LOST_TIMEOUT_SEC,
            Some(Box::new(move |h: &TrialObserver| {
                let Some(me) = weak.upgrade() else {
                    return;
                };
                let stats = h.current_statistics();
                let elapsed = h.elapsed_seconds();
                me.update_trial(index, |t| apply_stats(t, stats.as_ref(), elapsed), false);
                {
                    let mut g = lock(&me.gate);
                    let n = g.trials.len().max(1);
                    #[allow(clippy::cast_precision_loss, reason = "C# int to double")]
                    let p = (index as f64 + 1.0_f64.min(elapsed / trial_seconds)) / n as f64;
                    g.steps[step_index].progress = p;
                }
                me.publish();
            })),
        ));
        lock(&self.gate).trial_hook = Some(observer.clone());

        self.on_loop(
            self.guider
                .set_coach_hook(Some(InstalledHook::new(observer.clone()))),
        )
        .await;
        let mut settle_task = pin!(self.guider.start_guiding_for_coach(
            self.trial_settle(),
            ct.clone(),
            self.coach.loop_token()
        ));
        let mut settle_result = None;
        tokio::select! {
            r = &mut settle_task => settle_result = Some(r),
            _ = observer.completion().wait() => {}
        }
        if ct.is_cancelled() {
            return Err(Flow::Cancelled);
        }

        if !observer.completion().is_completed() {
            let settle = match settle_result {
                Some(r) => r,
                None => settle_task.await,
            };
            if !self.guider.state().is_guiding_active() {
                self.on_loop(self.guider.set_coach_hook(None)).await;
                return Err(Flow::Failed(StepFailed::new(
                    if settle.code == GuideErrorCode::None {
                        coach_codes::INTERNAL
                    } else {
                        coach_codes::STAR_LOST
                    },
                    settle.error,
                )));
            }

            self.update_trial(
                index,
                |t| coach_trial_states::RUNNING.clone_into(&mut t.state),
                true,
            );
            self.set_detail(
                &format!("trial {} guiding", trial.id),
                Some(coach_detail_codes::TRIAL_RUNNING),
                Some(params! { "id" => trial.id.as_str() }),
                None,
            );
            observer.begin_measurement();
        }

        let o2 = observer.clone();
        let obs = self
            .wait_hook(
                observer.completion(),
                move || o2.stop(),
                ct,
                session_ct,
                false,
            )
            .await?;
        self.on_loop(self.guider.set_coach_hook(None)).await;
        let final_stats = TrialStatistics::compute(&obs.samples, obs.pixel_scale);
        if let Some(f) = &final_stats {
            let mut g = lock(&self.gate);
            g.effective_frames
                .insert(trial.id.clone(), f.effective_frames);
            g.cloud_noise.insert(trial.id.clone(), f.cloud_noise_arcsec);
        }

        if obs.failure.is_some() || obs.star_lost {
            self.update_trial(
                index,
                |t| {
                    apply_stats(t, final_stats.as_ref(), obs.elapsed_seconds);
                    coach_trial_states::FAILED.clone_into(&mut t.state);
                },
                true,
            );
            if obs
                .failure
                .is_some_and(|f| f != GuideErrorCode::StarReacquireTimeout)
            {
                // the guider stopped (runaway): restart for the next trial with the next settings
                self.guider.wait_for_loop().await;
            }

            return Ok(());
        }

        let state = if ct.is_cancelled() {
            coach_trial_states::SKIPPED
        } else {
            coach_trial_states::DONE
        };
        self.update_trial(
            index,
            |t| {
                apply_stats(t, final_stats.as_ref(), obs.elapsed_seconds);
                state.clone_into(&mut t.state);
            },
            true,
        );
        Ok(())
    }

    fn update_trial(&self, index: usize, update: impl FnOnce(&mut CoachTrial), publish: bool) {
        {
            let mut g = lock(&self.gate);
            if let Some(t) = g.trials.get_mut(index) {
                update(t);
            }
        }

        if publish {
            self.publish();
        }
    }

    /// Settings sets A (current), B (suggestion), C (variant), E and E2 (shorter exposures) and
    /// A2 (current again).
    fn trial_sets(&self) -> Res<Vec<CoachTrial>> {
        let s = self.guider.base_settings();
        let (b, aggression_changed) = self.suggestion(&s);
        let mut list = vec![CoachTrial {
            id: coach_trial_ids::A.to_owned(),
            kind: coach_trial_kinds::CURRENT.to_owned(),
            ..CoachTrial::default()
        }];
        if !b.is_empty() {
            let c = self.variant(&s, &b, aggression_changed)?;
            list.push(CoachTrial {
                id: coach_trial_ids::B.to_owned(),
                kind: coach_trial_kinds::SUGGESTION.to_owned(),
                settings: b,
                ..CoachTrial::default()
            });
            if let Some(c) = c {
                list.push(CoachTrial {
                    id: coach_trial_ids::C.to_owned(),
                    kind: coach_trial_kinds::VARIANT.to_owned(),
                    settings: c,
                    ..CoachTrial::default()
                });
            }
        }

        if self.options.exposure_trial {
            let ids = [coach_trial_ids::E, coach_trial_ids::E2];
            let shorter = self.shorter_exposures(&s, &list);
            for (i, set) in shorter.into_iter().enumerate() {
                list.push(CoachTrial {
                    id: ids[i].to_owned(),
                    kind: coach_trial_kinds::EXPOSURE.to_owned(),
                    settings: set,
                    ..CoachTrial::default()
                });
            }
        }

        if self.options.repeat_baseline {
            list.push(CoachTrial {
                id: coach_trial_ids::A2.to_owned(),
                kind: coach_trial_kinds::CURRENT_REPEAT.to_owned(),
                ..CoachTrial::default()
            });
        }

        Ok(list)
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    fn suggestion(&self, s: &GuiderSettings) -> (Vec<CoachSettingChange>, bool) {
        let mut aggression_changed = false;
        let (a, r, rec, found, camera_changes) = {
            let g = lock(&self.gate);
            (
                g.drift_analysis.clone(),
                g.response.clone(),
                g.camera_recommended.map(|i| g.camera_results[i].clone()),
                g.findings.clone(),
                g.camera_changes.clone(),
            )
        };

        let mut changes: Vec<CoachSettingChange> = Vec::new();
        let add = |changes: &mut Vec<CoachSettingChange>, c: CoachSettingChange| {
            if Some(&c.value) != c.current_value.as_ref() && applies(&c, s) {
                upsert(changes, c);
            }
        };

        // exposure/gain from the camera check, capped by the drift-limiting exposure
        let mut exposure = s.exposure_ms / 1000.0;
        if let Some(cc) = camera_changes {
            for c in cc {
                add(&mut changes, c);
            }

            if let Some(rec) = &rec {
                exposure = rec.exposure_seconds;
            }
        }

        if let Some(limit) = a.as_ref().and_then(|a| a.drift_limiting_exposure_seconds)
            && exposure > limit * 1.05
        {
            exposure = 0.5_f64.max((limit * 2.0).floor() / 2.0);
            add(
                &mut changes,
                self.change(
                    coach_setting_names::EXPOSURE_SECONDS,
                    settings_map::format(exposure),
                ),
            );
        }

        // min-move from the seeing, raised above the stiction limit
        let mut ra_min = a.as_ref().map(|a| a.min_move_ra_px);
        let mut dec_min = a.as_ref().map(|a| a.min_move_dec_px);
        for f in found
            .iter()
            .filter(|f| f.code == coach_codes::RESPONSE_MIN_PULSE)
        {
            for c in &f.changes {
                let v: f64 = c.value.parse().unwrap_or(f64::NAN);
                if c.name == coach_setting_names::RA_MIN_MOVE {
                    ra_min = Some(ra_min.unwrap_or(0.0).max(v));
                } else if c.name == coach_setting_names::DEC_MIN_MOVE {
                    dec_min = Some(dec_min.unwrap_or(0.0).max(v));
                }
            }
        }

        if let Some(rm) = ra_min {
            add(
                &mut changes,
                self.change(coach_setting_names::RA_MIN_MOVE, settings_map::format(rm)),
            );
        }

        if let Some(dm) = dec_min {
            add(
                &mut changes,
                self.change(coach_setting_names::DEC_MIN_MOVE, settings_map::format(dm)),
            );
        }

        // RA aggression from the PE rate vs the seeing per exposure and the oscillation before
        // the session
        if let Some(aggr) =
            settings_map::get_parameter(&s.ra_algorithm, GuideAxis::Ra, "aggression")
            && s.ra_algorithm.kind == GuideAlgorithmKind::Hysteresis
        {
            let mut next = aggr;
            if let Some(a) = &a {
                let pe_per_exposure = a.ra_max_rate_arcsec_per_sec * exposure;
                if pe_per_exposure > a.seeing_ra_arcsec {
                    next += 0.1;
                } else if pe_per_exposure < 0.3 * a.seeing_ra_arcsec {
                    next -= 0.1;
                }
            }

            if let Some(osc) = self.window_oscillation {
                next += if osc > live_hint_analyser::OSCILLATION_HIGH {
                    -0.1
                } else if osc < live_hint_analyser::OSCILLATION_LOW {
                    0.1
                } else {
                    0.0
                };
            }

            next = round_digits(next.clamp(0.4, 1.0), 2);
            if (next - aggr).abs() > 1e-6 {
                add(
                    &mut changes,
                    self.change(
                        coach_setting_names::RA_AGGRESSION,
                        settings_map::format(next),
                    ),
                );
                aggression_changed = true;
            }
        }

        // Dec: one-sided guiding for large backlash with a steady drift, else backlash
        // compensation
        if let Some(mode) = found
            .iter()
            .find(|f| f.code == coach_codes::DRIFT_DEC_GUIDE_MODE)
        {
            for c in &mode.changes {
                add(&mut changes, c.clone());
            }
        } else if let Some(blc) = found
            .iter()
            .find(|f| f.code == coach_codes::RESPONSE_DEC_BACKLASH)
            && !blc.changes.is_empty()
            && r.is_some()
        {
            for c in &blc.changes {
                add(&mut changes, c.clone());
            }
        }

        (sort_by_setting(changes), aggression_changed)
    }

    /// Trials E and E2: the current settings with only a shorter exposure. An exposure is left
    /// out when another trial already guides with it or the camera check found it infeasible at
    /// the current gain. Shortest first; empty when the exposure is already short.
    fn shorter_exposures(
        &self,
        s: &GuiderSettings,
        planned: &[CoachTrial],
    ) -> Vec<Vec<CoachSettingChange>> {
        let current = round_digits(s.exposure_ms / 1000.0, 3);
        let exposures = GuidingCoach::shorter_trial_exposures(current);
        if exposures.is_empty() {
            return Vec::new();
        }

        let (_, _, current_gain) = self.coach.gain_range();
        let results = lock(&self.gate).camera_results.clone();
        let mut sets = Vec::new();
        for shorter in exposures {
            let value = settings_map::format(shorter);
            if planned.iter().any(|t| {
                t.settings
                    .iter()
                    .any(|c| c.name == coach_setting_names::EXPOSURE_SECONDS && c.value == value)
            }) {
                continue;
            }

            let measured = results.iter().find(|r| {
                (r.exposure_seconds - shorter).abs() < 1e-6 && r.gain == current_gain.unwrap_or(-1)
            });
            if measured.is_some_and(|m| !m.feasible) {
                continue;
            }

            sets.push(vec![
                self.change(coach_setting_names::EXPOSURE_SECONDS, value),
            ]);
        }

        sets
    }

    fn variant(
        &self,
        s: &GuiderSettings,
        b: &[CoachSettingChange],
        aggression_changed: bool,
    ) -> Res<Option<Vec<CoachSettingChange>>> {
        let mut c: Vec<CoachSettingChange> = b.to_vec();
        if aggression_changed
            && let Some(current) =
                settings_map::get_parameter(&s.ra_algorithm, GuideAxis::Ra, "aggression")
        {
            let Some(sv) = c
                .iter()
                .find(|x| x.name == coach_setting_names::RA_AGGRESSION)
            else {
                return Err(Flow::Error(
                    "The given key was not present in the dictionary.".to_owned(),
                ));
            };
            let suggested: f64 = sv.value.parse().unwrap_or(f64::NAN);
            let mut v = if suggested > current {
                suggested - 0.15
            } else {
                suggested + 0.15
            };
            if (v - current).abs() < 1e-6 {
                v = if suggested > current {
                    suggested + 0.15
                } else {
                    suggested - 0.15
                };
            }

            v = round_digits(v.clamp(0.3, 1.0), 2);
            if (v - suggested).abs() < 1e-6 {
                return Ok(None);
            }

            upsert(
                &mut c,
                self.change(coach_setting_names::RA_AGGRESSION, settings_map::format(v)),
            );
            return Ok(Some(sort_by_setting(c)));
        }

        // otherwise the alternative exposure: the second-best feasible camera result
        let (rec, results) = {
            let g = lock(&self.gate);
            (g.camera_recommended, g.camera_results.clone())
        };
        let rec_exposure = rec.map_or(0.0, |i| results[i].exposure_seconds);
        let mut candidates: Vec<(usize, &CoachCameraResult)> = results
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                r.feasible && Some(*i) != rec && (r.exposure_seconds - rec_exposure).abs() > 1e-6
            })
            .collect();
        // OrderBy (stable), null jitter first
        candidates.sort_by(|x, y| match (x.1.jitter_arcsec, y.1.jitter_arcsec) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (Some(_), None) => std::cmp::Ordering::Greater,
            (Some(p), Some(q)) => p.partial_cmp(&q).unwrap_or(std::cmp::Ordering::Equal),
        });
        if let Some((_, alt)) = candidates.first() {
            upsert(
                &mut c,
                self.change(
                    coach_setting_names::EXPOSURE_SECONDS,
                    settings_map::format(alt.exposure_seconds),
                ),
            );
            if alt.gain >= 0 {
                upsert(
                    &mut c,
                    self.change(
                        coach_setting_names::GAIN,
                        settings_map::format_int(alt.gain),
                    ),
                );
            }

            let kept: Vec<CoachSettingChange> = c
                .into_iter()
                .filter(|x| Some(&x.value) != x.current_value.as_ref())
                .collect();
            return Ok(Some(sort_by_setting(kept)));
        }

        Ok(None)
    }

    #[allow(clippy::too_many_lines, reason = "1:1 port of the C# method")]
    fn trial_findings(&self) {
        let (list, neff, clouds) = {
            let g = lock(&self.gate);
            (
                g.trials.clone(),
                g.effective_frames.clone(),
                g.cloud_noise.clone(),
            )
        };

        // autocorrelated guide errors: judged with the effective number of independent frames
        // of each trial; a cloud over the baseline does not make an alternative win
        let verdict = trial_judge::judge(&list, Some(&neff), Some(&clouds));
        let Some(baseline) = verdict.baseline.clone() else {
            return;
        };

        let ts = self.now();
        if verdict.conditions_changed {
            self.add_finding(findings::create(
                coach_codes::TRIALS_CONDITIONS_CHANGED,
                coach_step_names::TRIALS,
                coach_severities::WARNING,
                ts,
                Some(params! {
                    "changePercent" => round_digits(verdict.conditions_change_percent.unwrap_or(0.0), 1),
                }),
                None,
                None,
                None,
                None,
            ));
        }

        if !list.iter().any(|t| {
            t.kind == coach_trial_kinds::SUGGESTION
                || t.kind == coach_trial_kinds::VARIANT
                || t.kind == coach_trial_kinds::EXPOSURE
        }) {
            // only the current settings were guided (e.g. Predictive axes and nothing from the
            // camera check): no winner
            let s = self.guider.base_settings();
            self.add_finding(findings::create(
                coach_codes::TRIALS_NOTHING_TO_TRY,
                coach_step_names::TRIALS,
                coach_severities::INFO,
                ts,
                Some(params! {
                    "rmsArcsec" => baseline.rms_total_arcsec,
                    "predictive" => s.ra_algorithm.kind == GuideAlgorithmKind::Predictive
                        || s.dec_algorithm.kind == GuideAlgorithmKind::Predictive,
                }),
                None,
                None,
                None,
                None,
            ));
            self.publish();
            return;
        }

        let Some(winner) = verdict.winner.clone() else {
            return;
        };
        {
            let mut g = lock(&self.gate);
            for t in &mut g.trials {
                t.is_winner = t.id == winner.id;
            }
        }

        if verdict.significant {
            let improvement = verdict.improvement_percent.unwrap_or(0.0);
            let impact = match (baseline.rms_total_arcsec, winner.rms_total_arcsec) {
                (Some(b), Some(w)) => Some(b - w),
                _ => None,
            };
            self.add_finding(findings::create(
                coach_codes::TRIALS_WINNER,
                coach_step_names::TRIALS,
                if improvement >= 10.0 {
                    coach_severities::GOOD
                } else {
                    coach_severities::INFO
                },
                ts,
                Some(params! {
                    "id" => winner.id.as_str(),
                    "rmsArcsec" => winner.rms_total_arcsec,
                    "baselineRmsArcsec" => baseline.rms_total_arcsec,
                    "improvementPercent" => round_digits(improvement, 1),
                }),
                impact,
                Some(winner.settings.clone()),
                None,
                None,
            ));
        } else {
            // within the noise the current settings are as good as the alternatives (B/C stay
            // applicable as trials)
            self.add_finding(findings::create(
                coach_codes::TRIALS_NO_IMPROVEMENT,
                coach_step_names::TRIALS,
                coach_severities::GOOD,
                ts,
                Some(params! { "rmsArcsec" => baseline.rms_total_arcsec }),
                None,
                None,
                None,
                None,
            ));
        }

        self.publish();
    }

    // ------------------------------------------------------------------------ guiding helpers

    /// Makes sure the guider guides (calibrating first if needed and allowed).
    async fn ensure_guiding(&self, ct: &CancellationToken) -> Res<()> {
        if !self.guider.pulse_output().is_connected() {
            return fail(coach_codes::NO_PULSE_OUTPUT);
        }

        let st = self.guider.state();
        if matches!(
            st,
            GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring
        ) && self.guider.is_loop_running()
        {
            return Ok(());
        }

        let calibrated = self.guider.calibration().is_some();
        if !calibrated && !self.options.allow_calibration {
            return fail(coach_codes::NO_CALIBRATION);
        }

        if !calibrated && lock(&self.gate).calibration_failed {
            // don't repeat a failed calibration for every step
            return fail(coach_codes::CALIBRATION_FAILED);
        }

        if st == GuiderState::Failed || !self.guider.is_loop_running() {
            // a loop that just ended (e.g. after a trial runaway) must finish before it is
            // restarted
            self.guider.wait_for_loop().await;
        }

        if self.guider.calibration().is_none() {
            self.set_detail(
                "calibrating",
                Some(coach_detail_codes::CALIBRATING),
                None,
                None,
            );
        } else {
            self.set_detail("starting guiding", None, None, None);
        }

        let result = self
            .guider
            .start_guiding_for_coach(QUICK_SETTLE, ct.clone(), self.coach.loop_token())
            .await;
        if ct.is_cancelled() {
            return Err(Flow::Cancelled);
        }

        lock(&self.gate).calibrating = false;
        if result.success || self.guider.state().is_guiding_active() {
            return Ok(());
        }

        let code = match result.code {
            GuideErrorCode::CalibrationFailedRaNoMove
            | GuideErrorCode::CalibrationFailedDecNoMove
            | GuideErrorCode::CalibrationFailedBacklash
            | GuideErrorCode::CalibrationFailedStarLost
            | GuideErrorCode::CalibrationInvalidated => coach_codes::CALIBRATION_FAILED,
            GuideErrorCode::NoStarFound | GuideErrorCode::LockPositionNearEdge => {
                coach_codes::NO_STAR
            }
            GuideErrorCode::MountDisconnected | GuideErrorCode::PulseOutputFailed => {
                coach_codes::NO_PULSE_OUTPUT
            }
            GuideErrorCode::CameraFailed | GuideErrorCode::CameraCaptureFailed => {
                coach_codes::CAMERA_ERROR
            }
            _ => coach_codes::INTERNAL,
        };
        if code == coach_codes::CALIBRATION_FAILED {
            lock(&self.gate).calibration_failed = true;
        }

        Err(Flow::Failed(StepFailed::new(code, result.error)))
    }

    fn trial_settle(&self) -> SettleParams {
        let p = self
            .host
            .trial_settle()
            .unwrap_or(SettleParams::new(1.5, 5.0, 30.0));
        SettleParams {
            timeout_sec: p.timeout_sec.min(30.0),
            ..p
        }
    }

    async fn apply_overlay(&self, changes: Option<Vec<CoachSettingChange>>) {
        let overlay = changes.filter(|l| !l.is_empty()).map(|list| {
            let f: crate::guiding::guider::coach::CoachOverlay =
                Arc::new(move |s: &GuiderSettings| {
                    settings_map::apply(s, &list).unwrap_or_else(|_| s.clone())
                });
            f
        });
        self.on_loop(self.guider.set_coach_overlay(overlay)).await;
    }

    /// Awaits a command queued for the loop; if the loop stops meanwhile the command is run by
    /// this thread.
    async fn on_loop(&self, command: impl Future<Output = ()>) {
        let mut command = pin!(command);
        loop {
            if command.as_mut().now_or_never().is_some() {
                return;
            }

            self.guider.flush_commands_if_idle();
            tokio::select! {
                () = command.as_mut() => return,
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
        }
    }

    /// Waits for a hook; a skip stops it (keeping its partial result), a session cancel
    /// propagates.
    async fn wait_hook<T: Clone + Send + Sync + 'static>(
        &self,
        completion: &HookCompletion<T>,
        stop: impl FnOnce(),
        step_ct: &CancellationToken,
        session_ct: &CancellationToken,
        wait_for_frame: bool,
    ) -> Res<T> {
        if let Some(r) = completion.result() {
            return Ok(r);
        }

        tokio::select! {
            biased;
            r = completion.wait() => return Ok(r),
            () = step_ct.cancelled() => {}
        }

        if session_ct.is_cancelled() {
            return Err(Flow::Cancelled);
        }

        stop();
        if wait_for_frame {
            // the procedure finishes on its next frame; don't hang when the loop has stopped
            while !completion.is_completed() && self.guider.is_loop_running() {
                tokio::select! {
                    _ = completion.wait() => {}
                    () = tokio::time::sleep(Duration::from_millis(50)) => {}
                    () = session_ct.cancelled() => return Err(Flow::Cancelled),
                }
            }

            if !completion.is_completed() {
                return Err(Flow::Cancelled);
            }
        }

        tokio::select! {
            biased;
            r = completion.wait() => Ok(r),
            () = session_ct.cancelled() => Err(Flow::Cancelled),
        }
    }

    /// Camera check side of the mount debounce: waits while the mount reports a condition that
    /// is not confirmed yet, interrupts the session once it is.
    async fn wait_for_mount(
        &self,
        ct: &CancellationToken,
    ) -> Result<(), crate::core::clock::Cancelled> {
        loop {
            let verdict = self.guider.check_coach_mount();
            if let Some(reason) = verdict.interrupt_reason {
                self.on_interrupt(reason);
                self.guider.detach_coach();
                if self.cts.is_cancelled() {
                    return Err(crate::core::clock::Cancelled);
                }
            }

            if !verdict.busy {
                return Ok(());
            }

            self.clock.delay(Duration::from_millis(500), ct).await?;
        }
    }

    fn publish_frame(&self, frame: &GuideFrame, star: Option<&Star>) {
        let stars = star.map_or_else(Vec::new, |s| {
            vec![StarInfo {
                x: s.x(),
                y: s.y(),
                snr: s.snr,
                mass: s.mass,
                hfd: s.hfd,
                is_primary: true,
                used: true,
                weight: 1.0,
                reject_reason: None,
            }]
        });
        self.link.publish_event(GuiderEvent::FrameReady {
            t: self.now(),
            frame: Arc::new(frame.clone()),
            stars,
            lock_position: GuidePoint::INVALID,
        });
    }

    fn on_guider_event(&self, e: &GuiderEvent) {
        if !self.events_on.load(Ordering::SeqCst) {
            return;
        }

        let changed = {
            let mut g = lock(&self.gate);
            match e {
                GuiderEvent::StartCalibration { .. } => {
                    g.calibrating = true;
                    true
                }
                GuiderEvent::CalibrationComplete { .. } | GuiderEvent::CalibrationFailed { .. } => {
                    g.calibrating = false;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.publish();
        }
    }

    // ---------------------------------------------------------------------------------- status

    fn change(&self, name: &str, value: String) -> CoachSettingChange {
        let host = self.host.clone();
        let current = std::panic::catch_unwind(AssertUnwindSafe(|| host.setting_value(name)))
            .ok()
            .flatten();
        let current =
            current.or_else(|| settings_map::get_value(&self.guider.base_settings(), name));
        CoachSettingChange::new(name, value, current)
    }

    fn add_finding(&self, mut f: CoachFinding) {
        // min move, aggression and hysteresis are PHD2 algorithm parameters: nothing to apply on
        // a Predictive axis
        let s = self.guider.base_settings();
        if f.changes.iter().any(|c| !applies(c, &s)) {
            f.changes.retain(|c| applies(c, &s));
            if f.code == coach_codes::DRIFT_MIN_MOVE && f.changes.is_empty() {
                return;
            }
        }

        {
            let mut g = lock(&self.gate);
            g.findings.retain(|x| x.id != f.id);
            g.findings.push(f);
        }

        self.publish();
    }

    fn set_detail(
        &self,
        detail: &str,
        code: Option<&'static str>,
        parameters: Option<ParamMap>,
        progress: Option<f64>,
    ) {
        {
            let mut g = lock(&self.gate);
            if let Some(i) = g.current {
                let c = &mut g.steps[i];
                c.detail = Some(detail.to_owned());
                c.detail_code = code;
                c.detail_parameters = parameters.unwrap_or_default();
                if let Some(p) = progress {
                    c.progress = p;
                }
            }
        }

        self.publish();
    }

    fn build_report(&self) {
        let mount = self.guider.mount_state();
        let m = std::panic::catch_unwind(AssertUnwindSafe(|| mount.snapshot())).ok();
        let s = self.guider.base_settings();
        let learned = self
            .learned_periodic_error()
            .and_then(|l| l.amplitude)
            .map(|a| round_digits(a, 3));
        let profile_name = self.host.profile_name();
        let imaging_scale = self.host.imaging_scale();
        let declination = self
            .host
            .declination_deg()
            .or_else(|| m.as_ref().and_then(|m| m.declination_deg));
        let pier_side = self
            .host
            .pier_side()
            .or_else(|| m.as_ref().map(|m| m.pier_side))
            .map(|p| pier_side_name(p).to_owned());
        let camera_name = self.link.camera().name();
        let pixel_scale = round_digits(self.guider.pixel_scale(), 4);
        let input = {
            let g = lock(&self.gate);
            CoachReportInput {
                id: self.id.clone(),
                timestamp: self.now(),
                profile_name,
                camera_name: Some(camera_name),
                focal_length_mm: (s.focal_length_mm > 0.0).then_some(s.focal_length_mm),
                pixel_scale,
                imaging_scale,
                declination_deg: declination,
                pier_side,
                steps_done: g
                    .steps
                    .iter()
                    .filter(|x| x.state == coach_step_states::DONE)
                    .map(|x| x.name.to_owned())
                    .collect(),
                findings: g.findings.clone(),
                camera: camera_dto(&g),
                drift: g.drift.clone(),
                learned_periodic_error_arcsec: learned,
                response: g.response.clone(),
                trials: g.trials.clone(),
                window_rms: self.window_rms,
            }
        };

        let (r, _) = report_builder::build(&input);
        {
            let mut g = lock(&self.gate);
            // impacts estimated by the report apply to the session findings too
            g.findings.clone_from(&r.findings);
            g.report = Some(r);
        }

        self.publish();
    }

    fn publish(&self) {
        let s = self.build_status();
        *lock(&self.status) = s.clone();
        self.link.publish_event(GuiderEvent::CoachStatus {
            t: self.now(),
            status: Box::new(s),
        });
    }

    fn build_status(&self) -> CoachStatus {
        let (min, max, current_gain) = self.coach.gain_range();
        let exposure = self.link.base_settings().exposure_ms / 1000.0;
        let now = self.now();
        let g = lock(&self.gate);
        let total: f64 = g.steps.iter().map(|x| x.estimated).sum();
        let done: f64 = g
            .steps
            .iter()
            .map(|x| {
                if x.state == coach_step_states::DONE
                    || x.state == coach_step_states::SKIPPED
                    || x.state == coach_step_states::FAILED
                {
                    x.estimated
                } else if x.state == coach_step_states::RUNNING {
                    x.estimated * x.progress.clamp(0.0, 1.0)
                } else {
                    0.0
                }
            })
            .sum();
        let live_drift = g.drift.clone().or_else(|| {
            g.drift_hook
                .as_ref()
                .map(|dh| self.drift_dto(None, None, Some(dh)))
        });
        let live_response = g
            .response
            .clone()
            .or_else(|| g.response_hook.as_ref().map(|h| h.snapshot()));
        let running = g.phase == coach_phases::RUNNING;
        CoachStatus {
            phase: g.phase.to_owned(),
            message: g.message.clone(),
            message_code: g.message_code.clone(),
            message_parameters: g.message_parameters.clone(),
            session_id: Some(self.id.clone()),
            started_at: Some(self.started_at),
            step: if running {
                if g.calibrating {
                    Some(coach_step_names::CALIBRATING.to_owned())
                } else {
                    g.current_name.map(str::to_owned)
                }
            } else {
                None
            },
            steps: g
                .steps
                .iter()
                .map(|x| CoachStepStatus {
                    name: x.name.to_owned(),
                    state: x.state.to_owned(),
                    detail: x.detail.clone(),
                    detail_code: x.detail_code.map(str::to_owned),
                    detail_parameters: x.detail_parameters.clone(),
                    progress: round_digits(x.progress, 3),
                    elapsed_seconds: round_digits(
                        match (x.state == coach_step_states::RUNNING, x.started) {
                            (true, Some(st)) => seconds_between(now, st),
                            _ => x.elapsed,
                        },
                        1,
                    ),
                    estimated_seconds: x.estimated.round_ties_even(),
                    message: x.message.clone(),
                    message_code: x.code.clone(),
                    message_parameters: x.message_parameters.clone(),
                })
                .collect(),
            progress: if g.phase == coach_phases::COMPLETE {
                1.0
            } else if total > 0.0 {
                round_digits(done / total, 3)
            } else {
                0.0
            },
            elapsed_seconds: round_digits(seconds_between(now, self.started_at), 1),
            estimated_total_seconds: total.round_ties_even(),
            gain_min: min,
            gain_max: max,
            current_gain,
            current_exposure_seconds: exposure,
            camera: camera_dto(&g),
            drift: live_drift,
            response: live_response,
            trials: g.trials.clone(),
            findings: g.findings.clone(),
            report: g.report.clone(),
        }
    }
}

fn camera_dto(g: &SessionState) -> Option<CoachCameraCheck> {
    if g.camera_results.is_empty() && g.camera_recommended.is_none() {
        return None;
    }

    Some(CoachCameraCheck {
        results: g.camera_results.clone(),
        recommended: g.camera_recommended.map(|i| g.camera_results[i].clone()),
    })
}

fn index_of(list: &[CoachCameraResult], item: &CoachCameraResult) -> Option<usize> {
    list.iter().position(|x| std::ptr::eq(x, item))
}

fn apply_stats(t: &mut CoachTrial, s: Option<&TrialStatistics>, elapsed: f64) {
    t.elapsed_seconds = round_digits(elapsed, 1);
    t.frames = s.map_or(0, |s| s.frames);
    t.rms_ra_arcsec = r(s.map(|s| s.rms_ra_arcsec), 3);
    t.rms_dec_arcsec = r(s.map(|s| s.rms_dec_arcsec), 3);
    t.rms_total_arcsec = r(s.map(|s| s.rms_total_arcsec), 3);
    t.peak_arcsec = r(s.map(|s| s.peak_arcsec), 3);
    t.oscillation_index = r(s.map(|s| s.oscillation_index), 3);
    t.snr_avg = r(s.and_then(|s| s.snr_avg), 1);
}

/// C# `Estimate(step)`, s.
fn estimate(options: &CoachOptions, step: &str, exposure: f64) -> f64 {
    let frames = f64::from(options.frames_per_combination);
    match step {
        coach_step_names::CAMERA_CHECK => {
            (if options.exposure_seconds.is_empty() {
                6.0
            } else {
                options.exposure_seconds.iter().sum()
            }) * 3.0
                * frames
                + 3.0 * 3.0 * frames * 0.5
        }
        coach_step_names::DRIFT => options.drift_seconds + 15.0,
        coach_step_names::MOUNT_RESPONSE => {
            #[allow(clippy::cast_precision_loss, reason = "a small constant")]
            let average = mount_response::AVERAGE_FRAMES as f64;
            (32.0 * average + 20.0) * (exposure + 0.7)
        }
        coach_step_names::TRIALS => {
            #[allow(clippy::cast_precision_loss, reason = "at most two exposures")]
            let shorter = if options.exposure_trial {
                GuidingCoach::shorter_trial_exposures(exposure).len() as f64
            } else {
                0.0
            };
            ((if options.repeat_baseline { 4.0 } else { 3.0 }) + shorter)
                * (options.trial_seconds + 20.0)
        }
        _ => 0.0,
    }
}

/// C# `{0:0.##}` of an exposure.
fn format_custom_g(v: f64) -> String {
    findings::format_custom(v, "0.##")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coach::models::coach_interrupt_reasons;

    #[test]
    fn interrupt_reason_strings_match_the_contract() {
        assert_eq!(
            CoachInterruptReason::TrackingOff.as_str(),
            coach_interrupt_reasons::TRACKING_OFF
        );
    }

    #[test]
    fn estimate_of_the_mount_response_uses_the_average_frames() {
        let o = CoachOptions::default();
        assert!((estimate(&o, coach_step_names::MOUNT_RESPONSE, 2.0) - 116.0 * 2.7).abs() < 1e-9);
    }
}
