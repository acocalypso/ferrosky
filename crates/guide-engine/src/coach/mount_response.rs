// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/MountResponse.cs

//! Noise-aware evaluation of the pulse-response test (C# `MountResponseAnalyzer`) and the
//! frame-driven mount response measurement (C# `MountResponseProcedure`, internal).
//!
//! The C# procedure queues `Action` closures (`plan`) and completion closures (`Pending`); here
//! they are the enums [`PlanAction`] and `Completion` with the captured values as fields, run by
//! the same dispatch order.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use super::hooks::{CoachFrame, CoachFrameHook};
use super::measurements::{HookCompletion, ProgressFn, lock, seconds_between};
use super::models::{CoachPoint, CoachPulse, CoachResponse, coach_backlash_states};
use super::settings_map::round_digits;
use crate::core::clock::Time;
use crate::core::directions::{GuideAxis, GuideDirection};
use crate::core::hardware::MountSnapshot;
use crate::core::pulse_command::PulseCommand;
use crate::guiding::guide_errors::GuideErrorCode;
use crate::guiding::safety::MountStateWatcher;

/// Verdict for one tested pulse duration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PulseVerdict {
    /// The mean move reached at least 50 % of the expected move, and the expected move stands
    /// clear of the noise.
    Effective,
    /// The expected move is at least 3 σ of the measurement and the mean move stayed below 50 %
    /// of it.
    Ineffective,
    /// The expected move is too small compared with the measurement noise: no conclusion.
    Inconclusive,
}

/// Pulse-response result of one duration on one axis (both directions, all repetitions).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PulseSizeResult {
    /// Pulse length, ms.
    pub duration_ms: i32,
    /// Pulses of this length.
    pub count: i32,
    /// Mean expected move, arcsec.
    pub expected_arcsec: f64,
    /// Mean measured move, arcsec.
    pub moved_arcsec: f64,
    /// σ of the mean move, arcsec.
    pub sigma_arcsec: f64,
    /// Verdict.
    pub verdict: PulseVerdict,
}

/// C# `GuideDirection.ToString()`.
#[must_use]
pub fn direction_name(dir: GuideDirection) -> &'static str {
    match dir {
        GuideDirection::North => "North",
        GuideDirection::South => "South",
        GuideDirection::East => "East",
        GuideDirection::West => "West",
    }
}

/// Noise-aware evaluation of the pulse-response test (PINS docs/COACH.md §2.3; C#
/// `MountResponseAnalyzer`).
pub mod mount_response_analyzer {
    use std::collections::BTreeMap;

    use super::{CoachPulse, PulseSizeResult, PulseVerdict};

    /// A pulse is effective when it moves at least this fraction of the expected distance.
    pub const EFFECTIVE_RATIO: f64 = 0.5;

    /// The expected move must be at least this many σ of the measurement for a verdict.
    pub const CONCLUSIVE_SIGMAS: f64 = 3.0;

    /// Pulses at least this long are used for rate and asymmetry.
    pub const RATE_MIN_PULSE_MS: i32 = 500;

    /// True for East and West.
    #[must_use]
    pub fn is_ra(direction: &str) -> bool {
        matches!(direction, "East" | "West")
    }

    #[allow(clippy::cast_precision_loss, reason = "C# LINQ Average")]
    fn average(values: impl Iterator<Item = f64>) -> f64 {
        let mut sum = 0.0;
        let mut n = 0usize;
        for v in values {
            sum += v;
            n += 1;
        }
        sum / n as f64
    }

    /// Verdict per pulse duration of an axis. `sigma_move_arcsec` is the σ of one measured move;
    /// the σ of a duration's mean move is σ/√count. With σ = 0 every duration is conclusive.
    #[must_use]
    pub fn classify(
        pulses: &[CoachPulse],
        ra: bool,
        sigma_move_arcsec: f64,
    ) -> Vec<PulseSizeResult> {
        let sigma = if sigma_move_arcsec.is_finite() {
            sigma_move_arcsec.max(0.0)
        } else {
            0.0
        };
        let mut groups: BTreeMap<i32, Vec<&CoachPulse>> = BTreeMap::new();
        for p in pulses.iter().filter(|p| is_ra(&p.direction) == ra) {
            groups.entry(p.duration_ms).or_default().push(p);
        }

        groups
            .into_iter()
            .map(|(duration, g)| {
                let n = i32::try_from(g.len()).unwrap_or(i32::MAX);
                let expected = average(g.iter().map(|p| p.expected_arcsec));
                let moved = average(g.iter().map(|p| p.moved_arcsec));
                let sigma_mean = sigma / f64::from(n).sqrt();
                let verdict = if expected < CONCLUSIVE_SIGMAS * sigma_mean || expected <= 0.0 {
                    PulseVerdict::Inconclusive
                } else if moved < EFFECTIVE_RATIO * expected {
                    PulseVerdict::Ineffective
                } else {
                    PulseVerdict::Effective
                };
                PulseSizeResult {
                    duration_ms: duration,
                    count: n,
                    expected_arcsec: expected,
                    moved_arcsec: moved,
                    sigma_arcsec: sigma_mean,
                    verdict,
                }
            })
            .collect()
    }

    /// Smallest pulse duration of the axis that is conclusively effective while no longer
    /// duration is ineffective; `None` when no duration is conclusively effective.
    #[must_use]
    pub fn min_effective_pulse(
        pulses: &[CoachPulse],
        ra: bool,
        sigma_move_arcsec: f64,
    ) -> Option<i32> {
        let sizes = classify(pulses, ra, sigma_move_arcsec);
        let mut result = None;
        for s in sizes.iter().rev() {
            if s.verdict == PulseVerdict::Ineffective {
                break;
            }

            if s.verdict == PulseVerdict::Effective {
                result = Some(s.duration_ms);
            }
        }

        result
    }

    /// Stiction: the minimum effective pulse when a shorter duration was conclusively
    /// ineffective; `None` otherwise.
    #[must_use]
    pub fn stiction_pulse(pulses: &[CoachPulse], ra: bool, sigma_move_arcsec: f64) -> Option<i32> {
        let m = min_effective_pulse(pulses, ra, sigma_move_arcsec)?;
        classify(pulses, ra, sigma_move_arcsec)
            .iter()
            .any(|x| x.duration_ms < m && x.verdict == PulseVerdict::Ineffective)
            .then_some(m)
    }

    /// Ratio of the mean moves (moved/expected) of two directions for pulses ≥ `min_ms`; `None`
    /// when a direction is missing.
    #[must_use]
    pub fn asymmetry(
        pulses: &[CoachPulse],
        numerator: &str,
        denominator: &str,
        min_ms: i32,
    ) -> Option<f64> {
        let list: Vec<&CoachPulse> = pulses.iter().filter(|p| p.duration_ms >= min_ms).collect();
        let a: Vec<f64> = list
            .iter()
            .filter(|p| p.direction == numerator)
            .map(|p| p.ratio)
            .collect();
        let b: Vec<f64> = list
            .iter()
            .filter(|p| p.direction == denominator)
            .map(|p| p.ratio)
            .collect();
        if a.is_empty() || b.is_empty() || average(b.iter().copied()) <= 0.05 {
            return None;
        }

        Some(average(a.iter().copied()) / average(b.iter().copied()))
    }

    /// Measured/calibrated rate of an axis: mean ratio of both directions for pulses ≥ `min_ms`.
    #[must_use]
    pub fn rate_ratio(pulses: &[CoachPulse], ra: bool, min_ms: i32) -> Option<f64> {
        let list: Vec<f64> = pulses
            .iter()
            .filter(|p| is_ra(&p.direction) == ra && p.duration_ms >= min_ms)
            .map(|p| p.ratio)
            .collect();
        if list.is_empty() {
            None
        } else {
            Some(average(list.into_iter()))
        }
    }

    /// Pulse length used for rate/asymmetry: the effective minimum, at least 500 ms (or the
    /// longest tested).
    #[must_use]
    pub fn rate_basis(pulses: &[CoachPulse], ra: bool, min_effective: Option<i32>) -> i32 {
        let sizes: Vec<i32> = pulses
            .iter()
            .filter(|p| is_ra(&p.direction) == ra)
            .map(|p| p.duration_ms)
            .collect();
        let Some(&max) = sizes.iter().max() else {
            return RATE_MIN_PULSE_MS;
        };

        let basis = RATE_MIN_PULSE_MS.max(min_effective.unwrap_or(RATE_MIN_PULSE_MS));
        if sizes.iter().any(|&s| s >= basis) {
            basis
        } else {
            max
        }
    }
}

use mount_response_analyzer as analyzer;

/// Result of the mount response measurement (C# `MountResponseResult`, internal).
#[derive(Debug, Clone, PartialEq)]
pub struct MountResponseResult {
    /// The response.
    pub response: CoachResponse,
    /// The star was lost.
    pub star_lost: bool,
    /// Pulses were skipped for lack of room.
    pub truncated: bool,
    /// North rate measured by the backlash test, px/ms.
    pub backlash_px_per_ms: Option<f64>,
    /// Minimum effective RA pulse when stiction was significant, else `None`.
    pub stiction_ra_ms: Option<i32>,
    /// Likewise Dec.
    pub stiction_dec_ms: Option<i32>,
    /// Calibrated RA rate used for the expected moves (px/ms).
    pub ra_rate_px_per_ms: f64,
    /// Calibrated Dec rate (px/ms).
    pub dec_rate_px_per_ms: f64,
    /// σ of one measured RA move, arcsec.
    pub sigma_ra_arcsec: f64,
    /// σ of one measured Dec move, arcsec.
    pub sigma_dec_arcsec: f64,
}

/// A queued step of the procedure (the C# `plan` closures).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlanAction {
    /// `phase = …`.
    SetPhase(&'static str),
    /// `ResponsePulse(dir, ms)`.
    ResponsePulse(GuideDirection, i32),
    /// `ClearNorthStep`.
    ClearNorthStep,
    /// `SouthStep`.
    SouthStep,
    /// `Engage(dir)`.
    Engage(GuideDirection),
    /// `EngageRemainder(dir, remainingMs)`.
    EngageRemainder(GuideDirection, f64),
    /// `ReversalStep`.
    ReversalStep,
    /// `RecenterStep`.
    RecenterStep,
}

type MeanPos = (f64, f64, f64);

/// A completion closure of `Issue` with its captured values.
#[derive(Debug, Clone, Copy)]
enum Completion {
    Response {
        dir: GuideDirection,
        ms: i32,
        rate: f64,
        scale: f64,
        before: MeanPos,
    },
    ClearNorth {
        before: MeanPos,
        rate: f64,
    },
    South {
        south_origin: Time,
        r_north: f64,
    },
    Reversal {
        dir: GuideDirection,
        ms: i32,
        before: MeanPos,
        evaluated: bool,
        y_rate: f64,
        pixel_scale: f64,
    },
}

#[derive(Debug, Clone)]
struct Pending {
    frames_needed: usize,
    complete: Completion,
    issue_ra_hours: Option<f64>,
    issue_dec_deg: Option<f64>,
    expected_arcmin: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IssueKind {
    None,
    Response,
    Backlash,
    Reversal,
    Other,
}

const MAX_CLEARING_PULSES: usize = 15;
const MAX_RECENTER_STEPS: i32 = 10;
const MAX_REDOS: i32 = 3;
const MOVE_RATIO: f64 = 0.4;
const REVERSAL_CONCLUSIVE_SIGMAS: f64 = 3.0;

/// Frames averaged before and after each response pulse.
pub const AVERAGE_FRAMES: usize = 3;

/// Reversal-test pulse lengths as fractions of the large-move backlash.
pub const REVERSAL_LADDER: [f64; 4] = [0.25, 0.45, 0.65, 0.85];

/// Evaluated reversals per ladder step, after one lead-in pulse.
pub const REVERSALS_PER_STEP: usize = 2;

/// The reversal test runs only for a large-move backlash at least this long.
pub const REVERSAL_MIN_BACKLASH_MS: f64 = 100.0;

#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    clippy::struct_field_names,
    reason = "1:1 port of the C# fields"
)]
struct State {
    plan: VecDeque<PlanAction>,
    since_pulse: Vec<CoachFrame>,
    pulses: Vec<CoachPulse>,
    backlash_points: Vec<CoachPoint>,
    clear_moves: Vec<f64>,
    south_positions: Vec<(f64, f64)>,
    south_moves: Vec<f64>,

    pending: Option<Pending>,
    lost_since: Option<Time>,
    skip_requested: bool,
    finished: bool,
    truncated: bool,
    star_lost: bool,
    issued: i32,
    estimated_steps: i32,
    phase: &'static str,
    frame: Option<CoachFrame>,
    current_pulse: Option<PulseCommand>,
    next: Vec<PulseCommand>,

    // backlash state
    backlash_pulse_ms: i32,
    backlash_cumulative_ms: f64,
    backlash_start_y: f64,
    backlash_start_set: bool,
    north_rate: Option<f64>,
    south_rate: Option<f64>,
    backlash_ms: Option<f64>,
    backlash_state: &'static str,
    last_dec_direction: Option<GuideDirection>,
    clear_count: usize,
    recenter_steps: i32,
    south_start_time: Option<Time>,
    last_action: Option<PlanAction>,
    last_issue_kind: IssueKind,
    pending_disturbed: bool,
    redoing: bool,
    redo_count: i32,
    backlash_restarts: i32,

    // reversal test state (guide-scale backlash)
    reversal_steps: Vec<i32>,
    reversal_step: usize,
    reversal_step_issued: i32,
    reversal_restarts: i32,
    reversal_done: bool,
    guide_backlash_ms: Option<f64>,
    reversal_onset_ms: Option<i32>,
    reversal_moves: Vec<(GuideDirection, f64)>,
    reversal_pulses: Vec<CoachPulse>,

    // the last pulse issued through Issue: frames exposed while it ran are skipped
    last_issue: Option<(Time, i32)>,
    wait_requested: bool,
    origin: Option<Time>,
    window_ss_ra: f64,
    window_ss_dec: f64,
    window_dof: usize,
}

/// Configuration of the procedure (immutable C# fields).
#[derive(Debug, Clone)]
struct Config {
    ra_drift_px_per_sec: f64,
    dec_drift_px_per_sec: f64,
    sizes: Vec<i32>,
    repetitions: i32,
    measure_backlash: bool,
    lost_timeout_sec: f64,
    seeing_ra_px: Option<f64>,
    seeing_dec_px: Option<f64>,
}

/// Options of [`MountResponseProcedure::new`] (the C# optional constructor arguments).
#[derive(Debug, Clone, PartialEq)]
pub struct MountResponseOptions {
    /// Pulse sizes, ms (`None` = 100, 250, 500, 1000).
    pub pulse_sizes: Option<Vec<i32>>,
    /// Repetitions per size and direction (2).
    pub repetitions: i32,
    /// Run the backlash test (true).
    pub measure_backlash: bool,
    /// Star-lost timeout, s (30).
    pub lost_timeout_sec: f64,
    /// Per-frame RA position noise (drift step seeing, px); `None` = estimate from the averaging
    /// windows.
    pub seeing_ra_px: Option<f64>,
    /// Per-frame Dec position noise, px; `None` = estimate.
    pub seeing_dec_px: Option<f64>,
}

impl Default for MountResponseOptions {
    fn default() -> Self {
        Self {
            pulse_sizes: None,
            repetitions: 2,
            measure_backlash: true,
            lost_timeout_sec: 30.0,
            seeing_ra_px: None,
            seeing_dec_px: None,
        }
    }
}

/// Frame-driven mount response measurement (guiding output off): RA pulse response (W/E pairs),
/// Dec backlash with an own unbiased method, Dec pulse response per direction with the gear
/// engaged, a reversal test for the backlash guiding meets, then a recenter towards the lock
/// position. See the C# remarks of `MountResponseProcedure` for the method.
pub struct MountResponseProcedure {
    cfg: Config,
    on_progress: Option<ProgressFn<MountResponseProcedure>>,
    state: Mutex<State>,
    completion: HookCompletion<MountResponseResult>,
}

impl std::fmt::Debug for MountResponseProcedure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MountResponseProcedure")
            .finish_non_exhaustive()
    }
}

impl MountResponseProcedure {
    /// A procedure. `ra_drift_px_per_sec`/`dec_drift_px_per_sec`: linear drift (mount px/s)
    /// removed from the measured moves.
    #[must_use]
    pub fn new(
        ra_drift_px_per_sec: f64,
        dec_drift_px_per_sec: f64,
        options: MountResponseOptions,
        on_progress: Option<ProgressFn<MountResponseProcedure>>,
    ) -> Self {
        let mut sizes: Vec<i32> = options
            .pulse_sizes
            .unwrap_or_else(|| vec![100, 250, 500, 1000])
            .into_iter()
            .filter(|&s| s > 0)
            .collect();
        sizes.sort_unstable();
        sizes.dedup();
        let cfg = Config {
            ra_drift_px_per_sec: if ra_drift_px_per_sec.is_finite() {
                ra_drift_px_per_sec
            } else {
                0.0
            },
            dec_drift_px_per_sec: if dec_drift_px_per_sec.is_finite() {
                dec_drift_px_per_sec
            } else {
                0.0
            },
            sizes,
            repetitions: 1.max(options.repetitions),
            measure_backlash: options.measure_backlash,
            lost_timeout_sec: options.lost_timeout_sec,
            seeing_ra_px: options.seeing_ra_px.filter(|s| *s > 0.0),
            seeing_dec_px: options.seeing_dec_px.filter(|s| *s > 0.0),
        };
        let backlash_state = if cfg.measure_backlash {
            coach_backlash_states::MEASURING
        } else {
            coach_backlash_states::SKIPPED
        };
        Self {
            cfg,
            on_progress,
            state: Mutex::new(State {
                plan: VecDeque::new(),
                since_pulse: Vec::new(),
                pulses: Vec::new(),
                backlash_points: Vec::new(),
                clear_moves: Vec::new(),
                south_positions: Vec::new(),
                south_moves: Vec::new(),
                pending: None,
                lost_since: None,
                skip_requested: false,
                finished: false,
                truncated: false,
                star_lost: false,
                issued: 0,
                estimated_steps: 0,
                phase: "pulses",
                frame: None,
                current_pulse: None,
                next: Vec::new(),
                backlash_pulse_ms: 0,
                backlash_cumulative_ms: 0.0,
                backlash_start_y: 0.0,
                backlash_start_set: false,
                north_rate: None,
                south_rate: None,
                backlash_ms: None,
                backlash_state,
                last_dec_direction: None,
                clear_count: 0,
                recenter_steps: 0,
                south_start_time: None,
                last_action: None,
                last_issue_kind: IssueKind::None,
                pending_disturbed: false,
                redoing: false,
                redo_count: 0,
                backlash_restarts: 0,
                reversal_steps: Vec::new(),
                reversal_step: 0,
                reversal_step_issued: 0,
                reversal_restarts: 0,
                reversal_done: false,
                guide_backlash_ms: None,
                reversal_onset_ms: None,
                reversal_moves: Vec::new(),
                reversal_pulses: Vec::new(),
                last_issue: None,
                wait_requested: false,
                origin: None,
                window_ss_ra: 0.0,
                window_ss_dec: 0.0,
                window_dof: 0,
            }),
            completion: HookCompletion::default(),
        }
    }

    /// The result (C# `Completion`).
    #[must_use]
    pub fn completion(&self) -> &HookCompletion<MountResponseResult> {
        &self.completion
    }

    /// Current sub-phase: pulses (RA), backlash, pulses (Dec), recenter.
    #[must_use]
    pub fn phase(&self) -> &'static str {
        lock(&self.state).phase
    }

    /// Last response pulse issued (for the step detail), `None` before the first one.
    #[must_use]
    pub fn current_pulse(&self) -> Option<PulseCommand> {
        lock(&self.state).current_pulse
    }

    /// Progress 0..1.
    #[must_use]
    pub fn progress(&self) -> f64 {
        let s = lock(&self.state);
        if s.finished {
            1.0
        } else {
            0.99f64.min(f64::from(s.issued) / f64::from(1.max(s.estimated_steps)))
        }
    }

    /// Partial response data for live status.
    #[must_use]
    pub fn snapshot(&self) -> CoachResponse {
        let s = lock(&self.state);
        Run { cfg: &self.cfg, s }.build_response()
    }

    /// Stops after the current frame; results so far are kept.
    pub fn skip(&self) {
        lock(&self.state).skip_requested = true;
    }

    /// See [`CoachFrameHook::on_guiding_failed`].
    pub fn on_guiding_failed(&self, code: GuideErrorCode) -> bool {
        let s = lock(&self.state);
        if code == GuideErrorCode::StarReacquireTimeout {
            let mut r = Run { cfg: &self.cfg, s };
            r.s.star_lost = true;
            r.finish(&self.completion);
            return true;
        }

        false
    }

    /// See [`CoachFrameHook::on_frame`].
    pub fn on_frame(&self, f: &CoachFrame) -> Vec<PulseCommand> {
        let result = {
            let s = lock(&self.state);
            Run { cfg: &self.cfg, s }.on_frame(f, &self.completion)
        };

        if let Some(p) = &self.on_progress {
            p(self);
        }
        result
    }
}

impl CoachFrameHook for MountResponseProcedure {
    fn suspends_guiding(&self) -> bool {
        true
    }

    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand> {
        Self::on_frame(self, f)
    }

    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool {
        Self::on_guiding_failed(self, code)
    }
}

impl CoachFrameHook for Arc<MountResponseProcedure> {
    fn suspends_guiding(&self) -> bool {
        true
    }

    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand> {
        MountResponseProcedure::on_frame(self, f)
    }

    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool {
        MountResponseProcedure::on_guiding_failed(self, code)
    }
}

fn scale_of(f: &CoachFrame) -> f64 {
    if f.pixel_scale > 0.0 {
        f.pixel_scale
    } else {
        1.0
    }
}

fn axis_rate(f: &CoachFrame, dir: GuideDirection) -> f64 {
    if dir.axis() == GuideAxis::Ra {
        f.transform.x_rate
    } else {
        f.transform.y_rate
    }
}

/// `TimeSpan.TotalMilliseconds`.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalMilliseconds")]
fn millis_between(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000.0
}

/// `Math.Clamp` without the exception for min > max (callers never pass that).
fn clamp(v: f64, min: f64, max: f64) -> f64 {
    if v < min {
        min
    } else if v > max {
        max
    } else {
        v
    }
}

#[allow(clippy::cast_precision_loss, reason = "C# LINQ Average")]
fn average(values: impl Iterator<Item = f64>) -> f64 {
    let mut sum = 0.0;
    let mut n = 0usize;
    for v in values {
        sum += v;
        n += 1;
    }
    sum / n as f64
}

#[allow(clippy::neg_cmp_op_on_partial_ord, reason = "NaN-safe C# comparison")]
fn backlash_pulse(f: &CoachFrame) -> i32 {
    let rate = f.transform.y_rate;
    if !(rate > 0.0) {
        return 500;
    }

    // about 4 px per pulse (PHD2's backlash tool uses 4 px moves) but at most 60 % of the search
    // region
    let ms = (4.0 / rate).min(0.6 * f64::from(f.search_region) / rate);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "C# (int) of a clamped value"
    )]
    let v = clamp(
        (ms / 50.0).round_ties_even() * 50.0,
        200.0,
        f64::from(f.max_dec_duration_ms),
    ) as i32;
    v
}

fn consistent(a: f64, b: f64) -> bool {
    a.max(b) <= 1.35 * a.min(b)
}

/// Whether the mount-reported pointing moved more than the pulse explains while a condition was
/// active.
fn moved_during_condition(p: &Pending, now: &CoachFrame) -> bool {
    let a = MountSnapshot {
        right_ascension_hours: p.issue_ra_hours,
        declination_deg: p.issue_dec_deg,
        ..MountSnapshot::default()
    };
    let b = MountSnapshot {
        right_ascension_hours: now.right_ascension_hours,
        declination_deg: now.declination_deg,
        ..MountSnapshot::default()
    };
    MountStateWatcher::separation_arcmin(&a, &b)
        .is_some_and(|s| s > 0.5f64.max(3.0 * p.expected_arcmin))
}

/// One locked run of the procedure (the C# methods that run under the gate).
struct Run<'a> {
    cfg: &'a Config,
    s: std::sync::MutexGuard<'a, State>,
}

#[allow(clippy::cast_precision_loss, reason = "C# int to double")]
impl Run<'_> {
    fn frame(&self) -> &CoachFrame {
        // set before any plan action runs (C# `frame!`)
        self.s
            .frame
            .as_ref()
            .unwrap_or_else(|| unreachable!("frame is set before the plan runs"))
    }

    fn on_frame(
        &mut self,
        f: &CoachFrame,
        completion: &HookCompletion<MountResponseResult>,
    ) -> Vec<PulseCommand> {
        if self.s.finished {
            return Vec::new();
        }

        if self.s.skip_requested {
            self.finish(completion);
            return Vec::new();
        }

        if !f.star_found {
            let lost = *self.s.lost_since.get_or_insert(f.time);
            if self.s.pending.is_some() {
                self.disrupt();
            }

            self.s.since_pulse.clear();
            if seconds_between(f.time, lost) > self.cfg.lost_timeout_sec {
                self.s.star_lost = true;
                self.finish(completion);
            }

            return Vec::new();
        }

        self.s.lost_since = None;
        if f.pulses_dropped && self.s.frame.is_some() {
            // the pulses requested after the previous frame were not sent (the mount turned
            // busy): redo them
            self.disrupt();
        }

        if f.mount_busy {
            // the mount reports slewing/tracking off (possibly spuriously after a pulse): skip the
            // frame, don't pulse
            self.s.pending_disturbed |= self.s.pending.is_some();
            return Vec::new();
        }

        self.s.frame = Some(f.clone());
        if self.s.origin.is_none() {
            self.s.origin = Some(f.time);
        }
        if self.s.estimated_steps == 0 {
            self.build_plan(f);
        }

        if let Some((li_time, li_ms)) = self.s.last_issue
            && millis_between(f.time, li_time) < f64::from(li_ms) + f.exposure_ms
        {
            // arrived too soon to be exposed wholly after the last pulse (cameras can start the
            // next exposure early): its position lies partly before the move, so it counts
            // neither before nor after it
            return Vec::new();
        }

        self.s.since_pulse.push(f.clone());
        if let Some(p) = self.s.pending.clone() {
            if self.s.since_pulse.len() < p.frames_needed {
                // still collecting the frames after the pulse
                return Vec::new();
            }

            if self.s.pending_disturbed && moved_during_condition(&p, f) {
                // the mount really moved while it reported slewing: don't use a move measured
                // across it
                self.disrupt();
            } else {
                self.s.pending = None;
                self.s.pending_disturbed = false;
                self.s.redo_count = 0;
                let start = self.s.since_pulse.len() - p.frames_needed;
                let after: Vec<CoachFrame> = self.s.since_pulse[start..].to_vec();
                self.complete(p.complete, &after);
            }
        }

        self.s.next = Vec::new();
        while self.s.next.is_empty() && !self.s.finished {
            let Some(action) = self.s.plan.pop_front() else {
                self.finish(completion);
                break;
            };

            self.run_action(action);
            if self.s.wait_requested {
                // the action needs more frames (averaging window): retry it on the next frame
                self.s.wait_requested = false;
                self.prepend_first(action);
                break;
            }

            if !self.s.next.is_empty() {
                if !self.s.redoing {
                    self.s.redo_count = 0;
                }

                self.s.redoing = false;
                self.s.last_action = Some(action);
            }
        }

        self.s.next.clone()
    }

    fn run_action(&mut self, action: PlanAction) {
        match action {
            PlanAction::SetPhase(p) => self.s.phase = p,
            PlanAction::ResponsePulse(dir, ms) => self.response_pulse(dir, ms),
            PlanAction::ClearNorthStep => self.clear_north_step(),
            PlanAction::SouthStep => self.south_step(),
            PlanAction::Engage(dir) => self.engage(dir),
            PlanAction::EngageRemainder(dir, remaining) => self.engage_remainder(dir, remaining),
            PlanAction::ReversalStep => self.reversal_step(),
            PlanAction::RecenterStep => self.recenter_step(),
        }
    }

    #[allow(
        clippy::too_many_lines,
        clippy::manual_midpoint,
        reason = "the C# completion closures in one match; C# expression order"
    )]
    fn complete(&mut self, c: Completion, after: &[CoachFrame]) {
        match c {
            Completion::Response {
                dir,
                ms,
                rate,
                scale,
                before,
            } => {
                self.accumulate_window(after);
                let moved = self.move_of(dir, before, self.mean(after));
                let expected = f64::from(ms) * rate;
                self.s.pulses.push(CoachPulse {
                    direction: direction_name(dir).to_owned(),
                    duration_ms: ms,
                    expected_arcsec: round_digits(expected * scale, 3),
                    moved_arcsec: round_digits(moved * scale, 3),
                    ratio: if expected > 0.0 {
                        round_digits(moved / expected, 3)
                    } else {
                        0.0
                    },
                });
            }
            Completion::ClearNorth { before, rate } => {
                self.s.backlash_cumulative_ms += f64::from(self.s.backlash_pulse_ms);
                self.add_backlash_point(&after[0]);
                let m = self.move_of(GuideDirection::North, before, self.mean(after));
                self.s.clear_moves.push(m);
                let n = self.s.clear_moves.len();
                let min = MOVE_RATIO * f64::from(self.s.backlash_pulse_ms) * rate;
                let (last, prev) = if n >= 2 {
                    (self.s.clear_moves[n - 1], self.s.clear_moves[n - 2])
                } else {
                    (0.0, 0.0)
                };
                if n >= 2 && last >= min && prev >= min && consistent(last, prev) {
                    // engaged North: the actual North rate from the two consistent moves
                    self.s.north_rate =
                        Some((last + prev) / 2.0 / f64::from(self.s.backlash_pulse_ms));
                    self.s.south_positions.clear();
                    self.s.south_moves.clear();
                    self.prepend_first(PlanAction::SouthStep);
                } else {
                    self.prepend_first(PlanAction::ClearNorthStep);
                }
            }
            Completion::South {
                south_origin,
                r_north,
            } => {
                self.s.backlash_cumulative_ms += f64::from(self.s.backlash_pulse_ms);
                let after0 = &after[0];
                self.add_backlash_point(after0);
                let t = seconds_between(after0.time, south_origin);
                let y = after0.mount_position.y - self.cfg.dec_drift_px_per_sec * t;
                let last_y = self.s.south_positions.last().map_or(0.0, |p| p.0);
                self.s.south_moves.push(last_y - y);
                self.s.south_positions.push((y, t));

                // engaged South once three moves in a row are substantial and the last two agree:
                // motion then started no later than pulse k-2, so pulses k-1 and k moved at the
                // full South rate (which may differ from North)
                let k = self.s.south_moves.len();
                let p = f64::from(self.s.backlash_pulse_ms);
                let min = MOVE_RATIO * p * r_north;
                let engaged = {
                    let sm = &self.s.south_moves;
                    k >= 3
                        && sm[k - 3] >= min
                        && sm[k - 2] >= min
                        && sm[k - 1] >= min
                        && consistent(sm[k - 1], sm[k - 2])
                };
                if engaged {
                    let sm = &self.s.south_moves;
                    let r_south = (sm[k - 1] + sm[k - 2]) / 2.0 / p;
                    let sp = &self.s.south_positions;
                    let y0 = sp[0].0;
                    let pk = i32::try_from(k).unwrap_or(i32::MAX);
                    let pulse_ms = self.s.backlash_pulse_ms;
                    let d1 = f64::from(pk * pulse_ms) - (y0 - sp[k].0) / r_south;
                    let d2 = f64::from((pk - 1) * pulse_ms) - (y0 - sp[k - 1].0) / r_south;
                    let d = (d1 + d2) / 2.0;
                    self.s.backlash_ms = Some(d.max(0.0));
                    self.s.south_rate = Some(r_south);
                    self.s.backlash_state = if d >= 50.0 {
                        coach_backlash_states::MEASURED
                    } else {
                        coach_backlash_states::NONE
                    };
                } else {
                    self.prepend_first(PlanAction::SouthStep);
                }
            }
            Completion::Reversal {
                dir,
                ms,
                before,
                evaluated,
                y_rate,
                pixel_scale,
            } => {
                self.accumulate_window(after);
                if evaluated {
                    let moved = self.move_of(dir, before, self.mean(after));
                    let expected = f64::from(ms) * y_rate;
                    let scale = if pixel_scale > 0.0 { pixel_scale } else { 1.0 };
                    self.s.reversal_moves.push((dir, moved));
                    self.s.reversal_pulses.push(CoachPulse {
                        direction: direction_name(dir).to_owned(),
                        duration_ms: ms,
                        expected_arcsec: round_digits(expected * scale, 3),
                        moved_arcsec: round_digits(moved * scale, 3),
                        ratio: if expected > 0.0 {
                            round_digits(moved / expected, 3)
                        } else {
                            0.0
                        },
                    });
                    if self.s.reversal_moves.len() == REVERSALS_PER_STEP {
                        self.evaluate_reversal_step(ms);
                    }
                }

                if !self.s.reversal_done {
                    self.prepend_first(PlanAction::ReversalStep);
                }
            }
        }
    }

    fn build_plan(&mut self, f: &CoachFrame) {
        let mut ra_sizes: Vec<i32> = Vec::new();
        let mut dec_sizes: Vec<i32> = Vec::new();
        for &s in &self.cfg.sizes {
            let r = s.min(f.max_ra_duration_ms);
            if !ra_sizes.contains(&r) {
                ra_sizes.push(r);
            }
            let d = s.min(f.max_dec_duration_ms);
            if !dec_sizes.contains(&d) {
                dec_sizes.push(d);
            }
        }
        self.s.backlash_pulse_ms = backlash_pulse(f);

        let reps = self.cfg.repetitions;
        let plan = &mut self.s.plan;
        for &s in &ra_sizes {
            for _ in 0..reps {
                plan.push_back(PlanAction::ResponsePulse(GuideDirection::West, s));
                plan.push_back(PlanAction::ResponsePulse(GuideDirection::East, s));
            }
        }

        plan.push_back(PlanAction::SetPhase("backlash"));
        if self.cfg.measure_backlash {
            plan.push_back(PlanAction::ClearNorthStep);
        } else {
            plan.push_back(PlanAction::Engage(GuideDirection::South));
        }

        plan.push_back(PlanAction::SetPhase("pulses"));
        for &s in &dec_sizes {
            for _ in 0..reps {
                plan.push_back(PlanAction::ResponsePulse(GuideDirection::South, s));
            }
        }

        plan.push_back(PlanAction::Engage(GuideDirection::North));
        for &s in &dec_sizes {
            for _ in 0..reps {
                plan.push_back(PlanAction::ResponsePulse(GuideDirection::North, s));
            }
        }

        if self.cfg.measure_backlash {
            // the backlash guiding meets: reversals after small moves (runs only when the
            // large-move backlash is worth it)
            plan.push_back(PlanAction::SetPhase("backlash"));
            plan.push_back(PlanAction::ReversalStep);
        }

        plan.push_back(PlanAction::SetPhase("recenter"));
        plan.push_back(PlanAction::RecenterStep);
        let avg = i32::try_from(AVERAGE_FRAMES).unwrap_or(3);
        let ladder = i32::try_from(REVERSAL_LADDER.len()).unwrap_or(4);
        let per_step = i32::try_from(REVERSALS_PER_STEP).unwrap_or(2);
        let ra_len = i32::try_from(ra_sizes.len()).unwrap_or(i32::MAX);
        let dec_len = i32::try_from(dec_sizes.len()).unwrap_or(i32::MAX);
        self.s.estimated_steps = (ra_len * reps * 2 + dec_len * reps * 2) * avg
            + (if self.cfg.measure_backlash {
                10 + ladder * (1 + per_step) * avg
            } else {
                4
            })
            + 3;
    }

    fn has_room(&mut self, dir: GuideDirection, ms: i32) -> bool {
        let f = self.frame();
        let rate = axis_rate(f, dir);
        let mv = f64::from(ms) * rate.max(0.0);
        let margin = f64::from(f.search_region) + mv + 5.0;
        let c = f.star_position;
        let ok = c.x >= margin
            && c.y >= margin
            && c.x <= f64::from(f.frame_width) - 1.0 - margin
            && c.y <= f64::from(f.frame_height) - 1.0 - margin;
        if !ok {
            self.s.truncated = true;
        }

        ok
    }

    /// Issues a pulse after the current frame; `complete` gets the next `frames_after` frames.
    fn issue(
        &mut self,
        dir: GuideDirection,
        ms: i32,
        frames_after: usize,
        complete: Option<Completion>,
        kind: IssueKind,
    ) {
        let f = self.frame().clone();
        self.s.next = vec![PulseCommand::new(dir, ms)];
        self.s.issued += 1;
        self.s.since_pulse.clear();
        self.s.last_issue = Some((f.time, ms));
        self.s.last_issue_kind = kind;
        self.s.pending_disturbed = false;
        if dir.axis() == GuideAxis::Dec {
            self.s.last_dec_direction = Some(dir);
        }

        let rate = axis_rate(&f, dir);
        let expected_arcmin = f64::from(ms) * rate.max(0.0) * scale_of(&f) / 60.0;
        self.s.pending = complete.map(|complete| Pending {
            frames_needed: frames_after.max(1),
            complete,
            issue_ra_hours: f.right_ascension_hours,
            issue_dec_deg: f.declination_deg,
            expected_arcmin,
        });
    }

    /// A pulse or its measurement was disturbed (not sent, star lost, real mount motion): redo a
    /// response pulse or take-up (at most 3 times), restart the backlash test (at most twice,
    /// then it is unreliable).
    fn disrupt(&mut self) {
        self.s.pending = None;
        self.s.pending_disturbed = false;
        self.s.since_pulse.clear();
        match self.s.last_issue_kind {
            IssueKind::Backlash => self.restart_backlash(),
            IssueKind::Reversal => self.restart_reversal(),
            _ => {
                if let Some(a) = self.s.last_action
                    && self.s.redo_count < MAX_REDOS
                {
                    self.s.redo_count += 1;
                    self.s.redoing = true;
                    if self.s.last_issue_kind == IssueKind::Other {
                        // a take-up that was not sent did not engage the gear
                        self.s.last_dec_direction = None;
                    }

                    self.prepend_first(a);
                }
            }
        }

        self.s.last_issue_kind = IssueKind::None;
    }

    fn restart_backlash(&mut self) {
        self.s.clear_moves.clear();
        self.s.south_positions.clear();
        self.s.south_moves.clear();
        self.s.south_start_time = None;
        self.s.clear_count = 0;
        let restarts = self.s.backlash_restarts;
        self.s.backlash_restarts += 1;
        if restarts < 2 {
            self.s.backlash_points.clear();
            self.s.backlash_cumulative_ms = 0.0;
            self.s.backlash_start_set = false;
            self.prepend_first(PlanAction::ClearNorthStep);
        } else {
            self.s.backlash_state = coach_backlash_states::UNRELIABLE;
            self.s.last_dec_direction = None;
            self.prepend_first(PlanAction::Engage(GuideDirection::South));
        }
    }

    /// Mean mount position and time (s since the start) of frames.
    fn mean(&self, frames: &[CoachFrame]) -> MeanPos {
        let origin = self
            .s
            .origin
            .unwrap_or_else(|| unreachable!("origin is set with the frame"));
        let mut x = 0.0;
        let mut y = 0.0;
        let mut t = 0.0;
        for f in frames {
            x += f.mount_position.x;
            y += f.mount_position.y;
            t += seconds_between(f.time, origin);
        }

        let n = frames.len() as f64;
        (x / n, y / n, t / n)
    }

    /// Move along the pulse direction between two positions, drift-corrected (px).
    fn move_of(&self, dir: GuideDirection, before: MeanPos, after: MeanPos) -> f64 {
        let ra = dir.axis() == GuideAxis::Ra;
        let delta = if ra {
            after.0 - before.0
        } else {
            after.1 - before.1
        };
        let drift = (if ra {
            self.cfg.ra_drift_px_per_sec
        } else {
            self.cfg.dec_drift_px_per_sec
        }) * (after.2 - before.2);
        let sign = if matches!(dir, GuideDirection::East | GuideDirection::North) {
            1.0
        } else {
            -1.0
        };
        sign * (delta - drift)
    }

    fn accumulate_window(&mut self, window: &[CoachFrame]) {
        if window.len() < 2 {
            return;
        }

        let mx = average(window.iter().map(|f| f.mount_position.x));
        let my = average(window.iter().map(|f| f.mount_position.y));
        self.s.window_ss_ra += window
            .iter()
            .map(|f| (f.mount_position.x - mx) * (f.mount_position.x - mx))
            .sum::<f64>();
        self.s.window_ss_dec += window
            .iter()
            .map(|f| (f.mount_position.y - my) * (f.mount_position.y - my))
            .sum::<f64>();
        self.s.window_dof += window.len() - 1;
    }

    /// σ of one measured move (difference of two means of [`AVERAGE_FRAMES`] frames), px.
    fn move_sigma_px(&self, ra: bool) -> f64 {
        let mut per_frame = if ra {
            self.cfg.seeing_ra_px
        } else {
            self.cfg.seeing_dec_px
        };
        if per_frame.is_none() && self.s.window_dof > 0 {
            per_frame = Some(
                ((if ra {
                    self.s.window_ss_ra
                } else {
                    self.s.window_ss_dec
                }) / self.s.window_dof as f64)
                    .sqrt(),
            );
        }
        per_frame.unwrap_or(0.0) * (2.0 / AVERAGE_FRAMES as f64).sqrt()
    }

    fn response_pulse(&mut self, dir: GuideDirection, ms: i32) {
        if !self.has_room(dir, ms) {
            return;
        }

        if self.s.since_pulse.len() < AVERAGE_FRAMES {
            self.s.wait_requested = true;
            return;
        }

        let f = self.frame();
        let rate = axis_rate(f, dir);
        let scale = scale_of(f);
        let start = self.s.since_pulse.len() - AVERAGE_FRAMES;
        let before = self.mean(&self.s.since_pulse[start..]);
        self.s.current_pulse = Some(PulseCommand::new(dir, ms));
        self.issue(
            dir,
            ms,
            AVERAGE_FRAMES,
            Some(Completion::Response {
                dir,
                ms,
                rate,
                scale,
                before,
            }),
            IssueKind::Response,
        );
    }

    fn add_backlash_point(&mut self, f: &CoachFrame) {
        if !self.s.backlash_start_set {
            self.s.backlash_start_set = true;
            self.s.backlash_start_y = f.mount_position.y;
        }

        let scale = scale_of(f);
        let p = CoachPoint {
            x: round_digits(self.s.backlash_cumulative_ms, 1),
            y: round_digits((f.mount_position.y - self.s.backlash_start_y) * scale, 3),
        };
        self.s.backlash_points.push(p);
    }

    #[allow(clippy::neg_cmp_op_on_partial_ord, reason = "NaN-safe C# comparison")]
    fn clear_north_step(&mut self) {
        let f = self.frame().clone();
        let rate = f.transform.y_rate;
        if !(rate > 0.0) {
            self.s.backlash_state = coach_backlash_states::UNRELIABLE;
            self.prepend_first(PlanAction::Engage(GuideDirection::South));
            return;
        }

        // too much Dec drift per frame cycle: the dead band cannot be separated from the drift
        let pulse = f64::from(self.s.backlash_pulse_ms);
        let cycle_sec = f.exposure_ms / 1000.0 + pulse / 1000.0 + 0.5;
        if self.cfg.dec_drift_px_per_sec.abs() * cycle_sec > 0.35 * pulse * rate {
            self.s.backlash_state = coach_backlash_states::UNRELIABLE;
            self.prepend_first(PlanAction::Engage(GuideDirection::South));
            return;
        }

        if self.s.clear_count == 0 {
            self.add_backlash_point(&f);
        }

        if self.s.clear_count >= MAX_CLEARING_PULSES
            || !self.has_room(GuideDirection::North, self.s.backlash_pulse_ms)
        {
            // the mount never moved consistently North (or no room): no backlash result
            self.s.backlash_state = coach_backlash_states::UNRELIABLE;
            self.prepend_first(PlanAction::Engage(GuideDirection::South));
            return;
        }

        self.s.clear_count += 1;
        let before = self.mean(std::slice::from_ref(&f));
        let ms = self.s.backlash_pulse_ms;
        self.issue(
            GuideDirection::North,
            ms,
            1,
            Some(Completion::ClearNorth { before, rate }),
            IssueKind::Backlash,
        );
    }

    fn south_step(&mut self) {
        let f = self.frame().clone();
        let r_north = self.s.north_rate.unwrap_or(f.transform.y_rate);
        if self.s.south_positions.is_empty() {
            self.s.south_positions.push((f.mount_position.y, 0.0));
        }

        if self.s.south_moves.len() >= MAX_CLEARING_PULSES
            || !self.has_room(GuideDirection::South, self.s.backlash_pulse_ms)
        {
            self.s.backlash_state = coach_backlash_states::UNRELIABLE;
            self.prepend_first(PlanAction::Engage(GuideDirection::South));
            return;
        }

        let south_origin = *self.s.south_start_time.get_or_insert(f.time);
        let ms = self.s.backlash_pulse_ms;
        self.issue(
            GuideDirection::South,
            ms,
            1,
            Some(Completion::South {
                south_origin,
                r_north,
            }),
            IssueKind::Backlash,
        );
    }

    /// Reversal test: alternating Dec pulses whose length climbs a ladder
    /// ([`REVERSAL_LADDER`] × the large-move backlash), each measured like a response pulse.
    fn reversal_step(&mut self) {
        if self.s.reversal_done {
            return;
        }

        let f = self.frame().clone();
        if self.s.reversal_steps.is_empty() {
            let large = match self.s.backlash_ms {
                Some(large)
                    if self.s.backlash_state == coach_backlash_states::MEASURED
                        && large >= REVERSAL_MIN_BACKLASH_MS
                        && f.transform.y_rate > 0.0 =>
                {
                    large
                }
                _ => {
                    self.s.reversal_done = true;
                    return;
                }
            };

            let max = f64::from(100.max(f.max_dec_duration_ms));
            let mut steps = Vec::new();
            for x in REVERSAL_LADDER {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "C# (int) of a clamped value"
                )]
                let v = clamp((x * large / 50.0).round_ties_even() * 50.0, 100.0, max) as i32;
                if !steps.contains(&v) {
                    steps.push(v);
                }
            }
            self.s.reversal_steps = steps;
        }

        if self.s.reversal_step >= self.s.reversal_steps.len() {
            // no step moved the star: a hard dead band of about the large-move value, which stays
            self.s.reversal_done = true;
            return;
        }

        let ms = self.s.reversal_steps[self.s.reversal_step];
        let dir = if self.s.last_dec_direction == Some(GuideDirection::North) {
            GuideDirection::South
        } else {
            GuideDirection::North
        };
        if !self.has_room(dir, ms) {
            self.s.reversal_done = true;
            return;
        }

        if self.s.since_pulse.len() < AVERAGE_FRAMES {
            self.s.wait_requested = true;
            return;
        }

        let start = self.s.since_pulse.len() - AVERAGE_FRAMES;
        let before = self.mean(&self.s.since_pulse[start..]);
        let evaluated = self.s.reversal_step_issued > 0;
        self.s.reversal_step_issued += 1;
        self.issue(
            dir,
            ms,
            AVERAGE_FRAMES,
            Some(Completion::Reversal {
                dir,
                ms,
                before,
                evaluated,
                y_rate: f.transform.y_rate,
                pixel_scale: f.pixel_scale,
            }),
            IssueKind::Reversal,
        );
    }

    /// A ladder step's reversals move the star when their mean move reaches 3 σ of the mean: the
    /// backlash guiding meets is then their mean lost time, P − move/r, at most the large-move
    /// value. Otherwise the next, longer step follows.
    fn evaluate_reversal_step(&mut self, ms: i32) {
        let sigma_mean = self.move_sigma_px(false) / (self.s.reversal_moves.len() as f64).sqrt();
        let mean = average(self.s.reversal_moves.iter().map(|m| m.1));
        if mean > 0.0
            && mean >= REVERSAL_CONCLUSIVE_SIGMAS * sigma_mean
            && let Some(large) = self.s.backlash_ms
        {
            let lost = average(
                self.s
                    .reversal_moves
                    .iter()
                    .map(|m| f64::from(ms) - m.1 / self.dec_rate(m.0)),
            );
            self.s.guide_backlash_ms = Some(clamp(lost, 0.0, large));
            self.s.reversal_onset_ms = Some(ms);
            self.s.reversal_done = true;
            return;
        }

        self.s.reversal_moves.clear();
        self.s.reversal_step += 1;
        self.s.reversal_step_issued = 0;
    }

    /// Dec rate of a direction, px/ms: the calibrated rate times its ≥ 500 ms response pulses'
    /// mean ratio (0.5–1.5).
    fn dec_rate(&self, dir: GuideDirection) -> f64 {
        let name = direction_name(dir);
        let ratios: Vec<f64> = self
            .s
            .pulses
            .iter()
            .filter(|p| p.direction == name && p.duration_ms >= analyzer::RATE_MIN_PULSE_MS)
            .map(|p| p.ratio)
            .collect();
        let ratio = if ratios.is_empty() {
            1.0
        } else {
            clamp(average(ratios.into_iter()), 0.5, 1.5)
        };
        self.frame().transform.y_rate * ratio
    }

    /// A reversal pulse was disturbed: restart the reversal test once, then keep the large-move
    /// value.
    fn restart_reversal(&mut self) {
        self.s.reversal_moves.clear();
        self.s.reversal_pulses.clear();
        self.s.reversal_step = 0;
        self.s.reversal_step_issued = 0;
        let restarts = self.s.reversal_restarts;
        self.s.reversal_restarts += 1;
        if restarts < 1 {
            self.prepend_first(PlanAction::ReversalStep);
        } else {
            self.s.reversal_done = true;
        }
    }

    /// Takes up the Dec gear slack in `dir` before response pulses in that direction.
    fn engage(&mut self, dir: GuideDirection) {
        if self.s.last_dec_direction == Some(dir) {
            return;
        }

        let f = self.frame().clone();
        let pulse = if self.s.backlash_pulse_ms > 0 {
            self.s.backlash_pulse_ms
        } else {
            backlash_pulse(&f)
        };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "C# (int)Math.Min(double, double)"
        )]
        let ms = match self.s.backlash_ms {
            Some(d) => f64::from(f.max_dec_duration_ms).min(d + f64::from(pulse)) as i32,
            None => f.max_dec_duration_ms.min(2 * pulse),
        };
        if !self.has_room(dir, pulse) {
            return;
        }

        self.issue(dir, ms, 0, None, IssueKind::Other);
        if let Some(dd) = self.s.backlash_ms
            && dd + f64::from(pulse) > f64::from(f.max_dec_duration_ms)
        {
            // the take-up exceeds the max pulse: continue in further pulses
            let remaining = dd + f64::from(pulse) - f64::from(f.max_dec_duration_ms);
            self.prepend_first(PlanAction::EngageRemainder(dir, remaining));
        }
    }

    fn engage_remainder(&mut self, dir: GuideDirection, remaining_ms: f64) {
        let max = self.frame().max_dec_duration_ms;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "C# (int)Math.Min(double, double)"
        )]
        let ms = f64::from(max).min(remaining_ms.ceil()) as i32;
        if ms <= 0 || !self.has_room(dir, ms) {
            return;
        }

        self.issue(dir, ms, 0, None, IssueKind::Other);
        if remaining_ms > f64::from(ms) {
            self.prepend_first(PlanAction::EngageRemainder(
                dir,
                remaining_ms - f64::from(ms),
            ));
        }
    }

    fn recenter_step(&mut self) {
        let f = self.frame().clone();
        let ofs = f.mount_offset;
        if !ofs.is_valid
            || self.s.recenter_steps >= MAX_RECENTER_STEPS
            || (ofs.x.abs() < 1.0 && ofs.y.abs() < 1.0)
        {
            return;
        }

        self.s.recenter_steps += 1;
        let mut list = Vec::with_capacity(2);
        let ra = f.transform.ra_pulse(ofs.x);
        if ofs.x.abs() >= 1.0 && ra.duration_ms > 0 {
            list.push(PulseCommand::new(
                ra.direction,
                ra.duration_ms.min(f.max_ra_duration_ms),
            ));
        }

        let dec = f.transform.dec_pulse(ofs.y);
        if ofs.y.abs() >= 1.0 && dec.duration_ms > 0 {
            #[allow(clippy::cast_possible_truncation, reason = "C# (int)d")]
            let extra = match (
                self.s.last_dec_direction,
                self.s.guide_backlash_ms.or(self.s.backlash_ms),
            ) {
                (Some(last), Some(d)) if last != dec.direction => d as i32,
                _ => 0,
            };
            list.push(PulseCommand::new(
                dec.direction,
                (dec.duration_ms + extra).min(f.max_dec_duration_ms),
            ));
            self.s.last_dec_direction = Some(dec.direction);
        }

        if !list.is_empty() {
            let max = list.iter().map(|p| p.duration_ms).max().unwrap_or(0);
            self.s.next = list;
            self.s.issued += 1;
            self.s.last_issue = Some((f.time, max));
            self.prepend_first(PlanAction::RecenterStep);
        }
    }

    fn prepend_first(&mut self, a: PlanAction) {
        self.s.plan.push_front(a);
    }

    fn finish(&mut self, completion: &HookCompletion<MountResponseResult>) {
        if self.s.finished {
            return;
        }

        self.s.finished = true;
        if self.s.backlash_state == coach_backlash_states::MEASURING {
            // ended before the backlash test did (skipped, star lost)
            self.s.backlash_state = coach_backlash_states::UNRELIABLE;
        }

        self.s.pending = None;
        let scale = self.s.frame.as_ref().map_or(1.0, scale_of);
        let sigma_ra = self.move_sigma_px(true) * scale;
        let sigma_dec = self.move_sigma_px(false) * scale;
        let response = self.build_response();
        completion.try_set(MountResponseResult {
            response,
            star_lost: self.s.star_lost,
            truncated: self.s.truncated,
            backlash_px_per_ms: self.s.north_rate,
            stiction_ra_ms: analyzer::stiction_pulse(&self.s.pulses, true, sigma_ra),
            stiction_dec_ms: analyzer::stiction_pulse(&self.s.pulses, false, sigma_dec),
            ra_rate_px_per_ms: self.s.frame.as_ref().map_or(0.0, |f| f.transform.x_rate),
            dec_rate_px_per_ms: self.s.frame.as_ref().map_or(0.0, |f| f.transform.y_rate),
            sigma_ra_arcsec: sigma_ra,
            sigma_dec_arcsec: sigma_dec,
        });
    }

    fn build_response(&self) -> CoachResponse {
        let s = &self.s;
        let scale = s.frame.as_ref().map_or(1.0, scale_of);
        let rate = s
            .south_rate
            .or(s.north_rate)
            .or(s.frame.as_ref().map(|f| f.transform.y_rate));
        let min_ra =
            analyzer::min_effective_pulse(&s.pulses, true, self.move_sigma_px(true) * scale);
        let min_dec =
            analyzer::min_effective_pulse(&s.pulses, false, self.move_sigma_px(false) * scale);
        let ra_basis = analyzer::rate_basis(&s.pulses, true, min_ra);
        let dec_basis = analyzer::rate_basis(&s.pulses, false, min_dec);
        // while the reversal ladder is still to come, the large-move value is not the result: no
        // value until it is
        let ladder_pending = !s.finished
            && !s.reversal_done
            && s.backlash_state == coach_backlash_states::MEASURED
            && s.backlash_ms.is_some_and(|b| b >= REVERSAL_MIN_BACKLASH_MS);
        let state = if ladder_pending {
            coach_backlash_states::MEASURING
        } else {
            s.backlash_state
        };
        let known =
            state == coach_backlash_states::MEASURED || state == coach_backlash_states::NONE;
        let guide = if known {
            s.guide_backlash_ms.or(s.backlash_ms)
        } else {
            None
        };
        let large = if known { s.backlash_ms } else { None };
        CoachResponse {
            backlash_ms: guide.map(f64::round_ties_even),
            backlash_arcsec: match (guide, rate) {
                (Some(b), Some(r)) => Some(round_digits(b * r * scale, 2)),
                _ => None,
            },
            backlash_state: Some(state.to_owned()),
            backlash_points: s.backlash_points.clone(),
            large_move_backlash_ms: large.map(f64::round_ties_even),
            large_move_backlash_arcsec: match (large, rate) {
                (Some(l), Some(r)) => Some(round_digits(l * r * scale, 2)),
                _ => None,
            },
            reversal_pulse_ms: s.reversal_onset_ms,
            reversal_moves: s.reversal_pulses.clone(),
            pulses: s.pulses.clone(),
            min_effective_pulse_ra_ms: min_ra,
            min_effective_pulse_dec_ms: min_dec,
            asymmetry_ra: round3(analyzer::asymmetry(&s.pulses, "West", "East", ra_basis)),
            asymmetry_dec: round3(analyzer::asymmetry(&s.pulses, "North", "South", dec_basis)),
            rate_ratio_ra: round3(analyzer::rate_ratio(&s.pulses, true, ra_basis)),
            rate_ratio_dec: round3(analyzer::rate_ratio(&s.pulses, false, dec_basis)),
        }
    }
}

fn round3(v: Option<f64>) -> Option<f64> {
    v.map(|d| round_digits(d, 3))
}
