// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PredictiveAlgorithm.cs

//! Model-based guide algorithm: a Kalman filter per axis whose state is the position error and
//! the drift rate, with the corrections that actually went out as known inputs.
//!
//! How much a measurement is trusted follows the night instead of aggression and hysteresis
//! settings: a bank of filters on a grid of noise ratios learns the ratio of the mount's own
//! motion to the seeing, and a frame noisier than usual
//! ([`set_measurement_sigma_px`](PredictiveAlgorithm::set_measurement_sigma_px)) is trusted less.
//! Below a pace of 1 an offset is taken out over a few frames instead of at once. Hosts and the
//! guide loop detect the algorithm with [`as_predictive`]/[`as_predictive_mut`] (downcasts, never
//! a kind check).

use std::any::Any;
use std::collections::BTreeMap;

use super::guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
use super::i_guide_algorithm::GuideAlgorithm;
use super::periodic_error::{
    MAX_PERIOD_SECONDS, MAX_TEETH, MIN_PERIOD_SECONDS, PeriodicErrorContext,
    PeriodicErrorEstimator, PeriodicErrorModel, PeriodicErrorPhase, PeriodicErrorState,
};
use crate::core::clock::Time;
use crate::core::sidereal;
use crate::multi_star::measurement_uncertainty::USUAL_SIGMA_SPREAD;

/// Where the [`PredictiveAlgorithm`] stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PredictivePhase {
    /// The scores have been taught for fewer than
    /// [`PredictiveAlgorithm::SCORE_WINDOW_FRAMES`] frames or
    /// [`PredictiveAlgorithm::SCORE_WINDOW_SECONDS`]: the choice of model is provisional.
    #[default]
    Learning,
    /// Learned and settled on a model.
    Adapted,
}

/// What the [`PredictiveAlgorithm`] has learned about one axis (an immutable snapshot).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PredictiveState {
    /// Learning or adapted.
    pub phase: PredictivePhase,
    /// Frames that went into the model scores since the last reset.
    pub frames_learned: i32,
    /// The smaller of `frames_learned / SCORE_WINDOW_FRAMES` and the seconds those frames span /
    /// `SCORE_WINDOW_SECONDS`, at most 1.
    pub progress: f64,
    /// Share of each measurement taken over by the position estimate (Kalman gain, 0 … 1).
    pub gain: f64,
    /// Measurement noise (seeing and centroid), σ in px; 0 before the first estimate.
    pub seeing_px: f64,
    /// The mount's own random motion per frame, σ in px.
    pub wander_px: f64,
    /// Estimated drift, px/s.
    pub drift_px_per_sec: f64,
    /// Wander/seeing variance ratio of the model in use.
    pub wander_ratio: f64,
    /// Drift-change/seeing variance ratio of the model in use.
    pub drift_ratio: f64,
    /// Recent prediction error of the model in use (mean square over
    /// [`PredictiveAlgorithm::FIT_WINDOW_FRAMES`] frames) relative to its long-run one: about 1
    /// while nothing changes, larger when the seeing got worse or the mount moves more, smaller
    /// when the seeing got better. `None` before there is data.
    pub fit: Option<f64>,
    /// Model changes since the last reset.
    pub takeovers: i32,
    /// Frames since the last model change, `None` without one.
    pub frames_since_takeover: Option<i32>,
    /// The periodic-error prediction (RA), `None` on an axis without it.
    pub periodic_error: Option<PeriodicErrorState>,
}

/// Kinds of [`PredictiveNote`] (C# order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PredictiveNoteKind {
    /// Another model drives the correction.
    Takeover,
    /// A measurement far outside the noise was followed at once (bump, gust).
    Jump,
    /// The position estimate started over (start, dither, resume, gap); what was learned stays.
    Restart,
    /// Everything learned was forgotten.
    Reset,
    /// The learning phase ended.
    Learned,
    /// The recent prediction error left its long-run level, or came back (diagnostic only:
    /// without periodic-error and backlash terms in the model these swing it too, not only a
    /// change of the sky).
    Fit,
    /// The parameters changed; what was learned stays.
    Parameters,
    /// Periodic error: period detected, rejected as not stable, replaced or forgotten, fitted,
    /// small against the seeing, switched on or off, re-learned after a flip.
    PeriodicError,
    /// Periodic state, every [`PredictiveAlgorithm::SUMMARY_FRAMES`] frames.
    Summary,
    /// Frames noisier than usual (thin clouds) are trusted less, the noise is back to normal, or
    /// a noisier usual level was taken over by the seeing estimate.
    Noise,
}

/// A notable event of the [`PredictiveAlgorithm`] for diagnostics (debug log, guide log).
/// (C# `internal`; public here because the guider and the events carry it.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PredictiveNote {
    /// What happened.
    pub kind: PredictiveNoteKind,
    /// English text.
    pub message: String,
}

// Fit outside these bounds: noted as a possible change of the conditions (the seeing σ changed by
// about 1.6× or more); back inside the inner ones: noted again. Diagnostic only, not a phase: in
// steady simulated skies the fit stays within 0.49 … 1.78, but a large periodic error or Dec
// backlash swing it beyond the bounds too.
const CHANGED_ABOVE: f64 = 2.5;
const CHANGED_BELOW: f64 = 0.35;
const STEADY_ABOVE: f64 = 0.7;
const STEADY_BELOW: f64 = 1.4;

// q_e/r and q_d/r of the filter bank; the default filter drives the correction until the scores
// have data
const WANDER_RATIOS: [f64; 10] = [0.001, 0.003, 0.01, 0.03, 0.1, 0.3, 1.0, 3.0, 10.0, 30.0];
const DRIFT_RATIOS: [f64; 5] = [0.0, 1e-5, 1e-4, 1e-3, 1e-2];
const DEFAULT_WANDER_RATIO: f64 = 0.1;
const DEFAULT_DRIFT_RATIO: f64 = 1e-3;

// frames of scores before the best filter takes over
const MIN_SCORE_WEIGHT: f64 = 10.0;

// another filter takes over when its score is this much better (no flickering between near equals)
const SWITCH_MARGIN: f64 = 0.97;

// an innovation beyond this many sigmas is a real jump (bump, gust): the position follows it at once
const JUMP_SIGMAS: f64 = 4.0;

// time since the last measurement beyond this many frame intervals restarts the position (star
// lost, paused)
const GAP_INTERVALS: f64 = 5.0;

// the frame interval is an exponential mean with this weight for the newest interval (steady
// against one late frame)
const INTERVAL_WEIGHT: f64 = 0.2;

// the prediction scales with the time since the last frame, from this share of the usual interval
// (a frame right after another) up to GAP_INTERVALS
const MIN_INTERVAL_SCALE: f64 = 0.2;

// px², i.e. 0.01 px
const MIN_NOISE: f64 = 1e-4;

#[allow(
    clippy::cast_lossless,
    reason = "C# `1.0 / FitWindowFrames` converts the int constant"
)]
const FIT_LAMBDA: f64 = 1.0 - 1.0 / PredictiveAlgorithm::FIT_WINDOW_FRAMES as f64;

// notes nobody collects are dropped beyond this
const MAX_NOTES: usize = 100;

// periodic-error gate: on when the bank predicts this much better with it than without, off again
// above GATE_OFF; it fades in and out over these frames, and a curve that helps is stored every
// STORE_EVERY_FRAMES
const GATE_ON: f64 = 0.95;
const GATE_OFF: f64 = 0.99;
const FADE_IN_FRAMES: i32 = 20;
const FADE_OUT_FRAMES: i32 = 10;
const STORE_EVERY_FRAMES: i32 = 200;

// per-frame measurement noise: the usual centroid σ is the median of the last USUAL_SIGMA_FRAMES
// frames or USUAL_SIGMA_SECONDS, whichever holds more frames (a cloud over up to half of them is no
// new normal), from a buffer of at most MAX_USUAL_SIGMA_FRAMES (12 minutes down to 0.18 s per
// frame); up to USUAL_SIGMA_SPREAD × it is the frame-to-frame scatter, and a variance up to
// USUAL_VARIANCE_SHARE × r beyond it is too small to matter; a frame's variance is at most
// MAX_NOISE_FACTOR × r. From NOISY_FACTOR on a frame counts as trusted less for the notes; a
// stretch of them ends after CALM_FRAMES below it.
const USUAL_SIGMA_FRAMES: i32 = 3 * PredictiveAlgorithm::SCORE_WINDOW_FRAMES;
const USUAL_SIGMA_SECONDS: f64 = 3.0 * PredictiveAlgorithm::SCORE_WINDOW_SECONDS;
const MAX_USUAL_SIGMA_FRAMES: usize = 4000;
const USUAL_VARIANCE_SHARE: f64 = 0.25;
const MAX_NOISE_FACTOR: f64 = 100.0;
const NOISY_FACTOR: f64 = 2.0;
const CALM_FRAMES: i32 = 10;

const NAMES: [&str; 2] = ["minMove", "pace"];
const PERIODIC_NAMES: [&str; 5] = [
    "minMove",
    "pace",
    "wormTeeth",
    "wormPeriod",
    "periodicError",
];

/// Model-based guide algorithm (C# `PredictiveAlgorithm`). The correction sends the motion
/// predicted until the next measurement (drift, periodic error) in full and a share
/// ([`pace`](Self::pace)) of the estimated position error.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "faithful port of the C# fields"
)]
pub struct PredictiveAlgorithm {
    // the bank that guides (with the periodic-error prediction as a known input when there is
    // one) and the same models without it, the gate's yardstick and the correction while the
    // prediction fades
    bank: Vec<Filter>,
    reference: Vec<Filter>,
    default_index: usize,
    notes: Vec<PredictiveNote>,
    periodic: Option<PeriodicErrorEstimator>,

    min_move: f64,
    pace: f64,

    selected: usize,
    reference_selected: usize,
    tracking: bool,
    pending_correction: f64,
    last_time: Option<Time>,
    interval_sec: f64,

    // seeing estimate: weighted mean of the chosen filter's squared normalised innovation (px²)
    seeing_sum: f64,
    seeing_weight: f64,

    // what the scores were taught: frames, and the seconds they span (the learning phase needs
    // both)
    learned_frames: i32,
    learned_seconds: f64,

    // diagnostics
    takeovers: i32,
    frames_since_takeover: Option<i32>,
    misfit: bool,
    misfit_frames: i32,
    frames_since_summary: i32,
    restart_reason: Option<String>,
    state: PredictiveState,

    settling: bool,
    periodic_context: Option<PeriodicErrorContext>,
    measurement_sigma_px: Option<f64>,
    frame_weighting: bool,
    time_windows: bool,

    // periodic error
    periodic_enabled: bool,
    worm_teeth: i32,
    worm_period: f64,
    changing_parameters: bool,
    gate_on: bool,
    periodic_weight: f64,
    periodic_store_due: bool,
    frames_since_store: i32,
    previous_seconds: Option<f64>,
    previous_context: Option<PeriodicErrorContext>,

    // measurement noise: centroid σ of the recent frames (ring buffer, and a copy to sort), the
    // usual one, the usual σ² the seeing estimate r was learned with (0 = none yet), this frame's
    // σ and its measurement variance factor, and the debug notes
    sigmas: Vec<f64>,
    sorted_sigmas: Vec<f64>,
    sigma_count: usize,
    sigma_next: usize,
    usual_sigma: f64,
    learned_usual_variance: f64,
    frame_sigma: f64,
    noise_factor: f64,
    noisy: bool,
    noisy_noted: bool,
    noisy_frames: i32,
    noisy_stretch: i32,
    calm_frames: i32,
    noisy_max: f64,
    frames_since_noise_note: i32,
    noisy_since_summary: i32,
    noisy_max_since_summary: f64,
}

impl PredictiveAlgorithm {
    /// No dead band by default.
    pub const DEFAULT_MIN_MOVE: f64 = 0.0;
    /// Share of the estimated position error corrected per frame by default (1 = all of it).
    pub const DEFAULT_PACE: f64 = 1.0;
    /// Largest pace: correcting more than the estimated position error overshoots.
    pub const MAX_PACE: f64 = 1.0;
    /// Smallest pace; below it a real offset takes too many frames to remove.
    pub const MIN_PACE: f64 = 0.1;
    /// Shortest memory of the prediction scores and the seeing estimate in frames, and the frames
    /// the learning phase needs at least.
    pub const SCORE_WINDOW_FRAMES: i32 = 120;
    /// Memory of the prediction scores in seconds when that is more than
    /// [`SCORE_WINDOW_FRAMES`](Self::SCORE_WINDOW_FRAMES) frames (short exposures), and the time
    /// the learning phase needs at least.
    pub const SCORE_WINDOW_SECONDS: f64 = 240.0;
    /// Frames between two [`PredictiveNoteKind::Summary`] notes.
    pub const SUMMARY_FRAMES: i32 = 50;
    /// Memory in frames of the model fit check ([`PredictiveState::fit`]).
    pub const FIT_WINDOW_FRAMES: i32 = 20;

    /// A new algorithm; `periodic_error` adds the periodic-error prediction (RA).
    #[must_use]
    pub fn new(periodic_error: bool) -> Self {
        let (bank, default_index) = create_bank();
        let (reference, _) = create_bank();
        let mut a = Self {
            bank,
            reference,
            default_index,
            notes: Vec::new(),
            periodic: periodic_error.then(|| PeriodicErrorEstimator::new(None)),
            min_move: 0.0,
            pace: 0.0,
            selected: 0,
            reference_selected: 0,
            tracking: false,
            pending_correction: 0.0,
            last_time: None,
            interval_sec: 0.0,
            seeing_sum: 0.0,
            seeing_weight: 0.0,
            learned_frames: 0,
            learned_seconds: 0.0,
            takeovers: 0,
            frames_since_takeover: None,
            misfit: false,
            misfit_frames: 0,
            frames_since_summary: 0,
            restart_reason: None,
            state: PredictiveState::default(),
            settling: false,
            periodic_context: None,
            measurement_sigma_px: None,
            frame_weighting: true,
            time_windows: true,
            periodic_enabled: true,
            worm_teeth: 0,
            worm_period: 0.0,
            changing_parameters: false,
            gate_on: false,
            periodic_weight: 0.0,
            periodic_store_due: false,
            frames_since_store: 0,
            previous_seconds: None,
            previous_context: None,
            sigmas: vec![0.0; MAX_USUAL_SIGMA_FRAMES],
            sorted_sigmas: vec![0.0; MAX_USUAL_SIGMA_FRAMES],
            sigma_count: 0,
            sigma_next: 0,
            usual_sigma: 0.0,
            learned_usual_variance: 0.0,
            frame_sigma: 0.0,
            noise_factor: 1.0,
            noisy: false,
            noisy_noted: false,
            noisy_frames: 0,
            noisy_stretch: 0,
            calm_frames: 0,
            noisy_max: 0.0,
            frames_since_noise_note: i32::MAX / 2,
            noisy_since_summary: 0,
            noisy_max_since_summary: 0.0,
        };
        a.restore_defaults();
        a.reset();
        a
    }

    /// New parameters ([`param_names`](GuideAlgorithm::param_names); the ones not given go back
    /// to their defaults, `None` restores all defaults) for the running algorithm. What was
    /// learned stays: the parameters shape the correction, not the model.
    pub fn change_parameters(&mut self, p: Option<&BTreeMap<String, f64>>) {
        self.restore_defaults();
        self.changing_parameters = true;
        if let Some(p) = p {
            for (name, value) in p {
                self.try_set_param(name, *value);
            }
        }
        self.changing_parameters = false;

        // the worm once all parameters are in (one at a time, a tooth count and a period would
        // each forget the curve); one left out goes back to "detect" (a different one forgets the
        // curve)
        self.apply_worm();
        let message = format!(
            "parameters changed ({}), keeps what it learned in {} frames",
            self.settings_summary(),
            self.learned_frames
        );
        self.note(PredictiveNoteKind::Parameters, message);
    }

    /// True while the guider settles (C# `Settling`).
    #[must_use]
    pub fn settling(&self) -> bool {
        self.settling
    }

    /// Settling after a dither (C# `Settling` setter), set by the guider before each frame. The
    /// frames still guide, but teach the model nothing; the drift estimate is held meanwhile.
    pub fn set_settling(&mut self, v: bool) {
        self.settling = v;
    }

    /// Uncertainty of the next measurement, σ in px (C# `MeasurementSigmaPx` setter); `None` =
    /// unknown (the frame counts as a usual one). A frame noisier than usual is trusted less.
    pub fn set_measurement_sigma_px(&mut self, v: Option<f64>) {
        self.measurement_sigma_px = v;
    }

    /// Uncertainty of the next measurement, σ in px (C# `MeasurementSigmaPx` getter; addition
    /// to the contract).
    #[must_use]
    pub fn measurement_sigma_px(&self) -> Option<f64> {
        self.measurement_sigma_px
    }

    /// Mount context of the periodic-error prediction (C# `PeriodicContext` setter), set by the
    /// guider on the RA axis before each frame.
    pub fn set_periodic_context(&mut self, c: Option<PeriodicErrorContext>) {
        self.periodic_context = c;
    }

    /// Mount context of the periodic-error prediction (C# `PeriodicContext` getter; addition).
    #[must_use]
    pub fn periodic_context(&self) -> Option<PeriodicErrorContext> {
        self.periodic_context
    }

    /// Whether noisier frames are trusted less (C# `FrameWeighting`, on by default; off only for
    /// comparisons; addition to the contract).
    #[must_use]
    pub fn frame_weighting(&self) -> bool {
        self.frame_weighting
    }

    /// Switches the frame weighting (C# `FrameWeighting` setter; addition to the contract).
    pub fn set_frame_weighting(&mut self, v: bool) {
        self.frame_weighting = v;
    }

    /// Whether the memories are in time with a floor in frames (C# `TimeWindows`, on by default;
    /// off they count frames only; addition to the contract).
    #[must_use]
    pub fn time_windows(&self) -> bool {
        self.time_windows
    }

    /// Switches the time windows (C# `TimeWindows` setter; addition to the contract).
    pub fn set_time_windows(&mut self, v: bool) {
        self.time_windows = v;
    }

    /// Restores a stored periodic error; false when it is invalid or the axis has none.
    pub fn restore_periodic_error(&mut self, m: &PeriodicErrorModel) -> bool {
        let restored = self.periodic.as_mut().is_some_and(|p| p.restore(m));
        self.take_periodic_notes();
        self.update_state();
        restored
    }

    /// Forgets the learned periodic error (after mechanical work on the mount).
    pub fn forget_periodic_error(&mut self) {
        let Some(periodic) = self.periodic.as_mut() else {
            return;
        };

        periodic.forget();
        self.gate_on = false;
        self.periodic_weight = 0.0;
        self.note(
            PredictiveNoteKind::PeriodicError,
            "periodic error forgotten".to_owned(),
        );
        self.update_state();
    }

    /// The periodic-error curve to store, when one is due (it helps and was not stored for a
    /// while), else `None`.
    pub fn take_periodic_error_model(&mut self, now: Time) -> Option<PeriodicErrorModel> {
        if !self.periodic_store_due {
            return None;
        }
        let periodic = self.periodic.as_ref()?;

        self.periodic_store_due = false;
        periodic.model_for_storage(now)
    }

    /// The period (s) of a detected periodic error that no longer holds since the last call,
    /// else `None`: a stored curve with that period is to be discarded.
    pub fn take_discarded_periodic_error(&mut self) -> Option<f64> {
        self.periodic
            .as_mut()
            .and_then(PeriodicErrorEstimator::take_discarded_period)
    }

    /// Notes since the last call, oldest first (called by the guider after each frame).
    pub fn take_notes(&mut self) -> Vec<PredictiveNote> {
        std::mem::take(&mut self.notes)
    }

    /// Snapshot of what was learned, updated after every frame (C# `State`).
    #[must_use]
    pub fn state(&self) -> &PredictiveState {
        &self.state
    }

    /// Measurement variance of the last frame relative to the learned level (1 = a usual frame,
    /// larger = trusted less; C# `LastNoiseFactor`).
    #[must_use]
    pub fn last_noise_factor(&self) -> f64 {
        self.noise_factor
    }

    /// The usual centroid σ (px): the median of the recent frames; 0 before there are enough
    /// (C# `UsualSigmaPx`).
    #[must_use]
    pub fn usual_sigma_px(&self) -> f64 {
        self.usual_sigma
    }

    /// Kalman gain of the position in the last update (0 = measurement ignored, 1 = fully
    /// trusted; C# `LastGain`).
    #[must_use]
    pub fn last_gain(&self) -> f64 {
        self.bank[self.selected].last_gain
    }

    /// Estimated measurement noise (seeing and centroid), σ in px; 0 before the first estimate
    /// (C# `SeeingPx`).
    #[must_use]
    pub fn seeing_px(&self) -> f64 {
        self.seeing_variance().sqrt()
    }

    /// Estimated wander of the mount per frame, σ in px (`q_e` of the chosen filter; C#
    /// `WanderPx`; addition to the contract).
    #[must_use]
    pub fn wander_px(&self) -> f64 {
        (self.bank[self.selected].wander_ratio * self.seeing_variance()).sqrt()
    }

    /// Estimated drift, px/s (C# `DriftPxPerSec`; addition to the contract).
    #[must_use]
    pub fn drift_px_per_sec(&self) -> f64 {
        self.bank[self.selected].d
    }

    /// True while the filter tracks the position, after the first frame of a guiding run (C#
    /// `IsTracking`; addition to the contract).
    #[must_use]
    pub fn is_tracking(&self) -> bool {
        self.tracking
    }

    /// Share of the estimated position error corrected per frame, [`MIN_PACE`](Self::MIN_PACE)
    /// … [`MAX_PACE`](Self::MAX_PACE) (C# `Pace`). The drift and the periodic error's change
    /// until the next frame always go out in full.
    #[must_use]
    pub fn pace(&self) -> f64 {
        self.pace
    }

    /// The periodic-error estimator, `None` on an axis without it (C# `PeriodicError`).
    #[must_use]
    pub fn periodic_error(&self) -> Option<&PeriodicErrorEstimator> {
        self.periodic.as_ref()
    }

    /// Access the periodic-error estimator for open-loop replays that supply observations directly.
    pub fn periodic_error_mut(&mut self) -> Option<&mut PeriodicErrorEstimator> {
        self.periodic.as_mut()
    }

    /// True while the periodic-error prediction is applied; it may still be fading in or out
    /// (C# `PredictingPeriodicError`).
    #[must_use]
    pub fn predicting_periodic_error(&self) -> bool {
        self.periodic_weight > 0.0
    }

    /// Frames the score memory spans at the current frame interval: `SCORE_WINDOW_SECONDS` of
    /// frames, at least `SCORE_WINDOW_FRAMES`. The scores forget by λ = 1 − 1/N per frame (C#
    /// `ScoreMemoryFrames`; addition to the contract).
    #[must_use]
    pub fn score_memory_frames(&self) -> f64 {
        self.window_frames(Self::SCORE_WINDOW_FRAMES, Self::SCORE_WINDOW_SECONDS)
    }

    /// Frames the usual centroid σ is the median of at the current frame interval (C#
    /// `UsualSigmaWindow`; addition to the contract).
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "C# `(int)Math.Min(MaxUsualSigmaFrames, Math.Round(...))`"
    )]
    pub fn usual_sigma_window(&self) -> i32 {
        (MAX_USUAL_SIGMA_FRAMES as f64).min(
            self.window_frames(USUAL_SIGMA_FRAMES, USUAL_SIGMA_SECONDS)
                .round_ties_even(),
        ) as i32
    }

    /// Correction for the offset measured at `time` (px, reduces a positive offset; C#
    /// `Result(double, DateTimeOffset)`).
    #[allow(
        clippy::too_many_lines,
        reason = "faithful port of the C# method, one step of the filter bank"
    )]
    fn result_at_time(&mut self, input: f64, time: Time) -> f64 {
        if !input.is_finite() {
            return 0.0;
        }

        let dt = self.last_time.map_or(0.0, |lt| seconds_between(time, lt));
        let gap = self.last_time.is_none()
            || dt <= 0.0
            || (self.interval_sec > 0.0 && dt > GAP_INTERVALS * self.interval_sec);
        if !gap {
            self.interval_sec = if self.interval_sec > 0.0 {
                (1.0 - INTERVAL_WEIGHT) * self.interval_sec + INTERVAL_WEIGHT * dt
            } else {
                dt
            };
        }

        self.last_time = Some(time);
        let seconds = seconds_between(time, Time::UNIX_EPOCH);
        let context = if self.periodic_enabled {
            self.periodic_context
        } else {
            None
        };
        if !self.tracking || gap || self.interval_sec <= 0.0 {
            // the position is taken as it is measured
            self.noise_factor = 1.0;
            let reason = if self.tracking {
                if dt > 0.0 {
                    format!("gap of {} s", fixed(dt, 1))
                } else {
                    "clock went back".to_owned()
                }
            } else {
                self.restart_reason
                    .clone()
                    .unwrap_or_else(|| "first frame".to_owned())
            };
            let message = format!(
                "position restarted ({reason}) after {} frames learned, model {}, drift {} px/s",
                self.learned_frames,
                model(&self.bank[self.selected]),
                fixed(self.bank[self.selected].d, 4)
            );
            self.note(PredictiveNoteKind::Restart, message);
            self.restart_reason = None;
            let drift_prior = self.drift_prior();
            for f in self.bank.iter_mut().chain(self.reference.iter_mut()) {
                f.start(input, drift_prior);
            }

            // the open-loop motion stays continuous; the first frame of a run teaches nothing
            if let Some(ctx) = context.as_ref() {
                let seeing = self.seeing_variance();
                if let Some(periodic) = self.periodic.as_mut() {
                    periodic.observe(seconds, input, ctx, false, seeing, 0.0, 0.0, 1.0);
                }
                self.take_periodic_notes();
            }

            self.tracking = true;
        } else {
            self.frames_since_takeover = self.frames_since_takeover.map(|n| n + 1);

            // after the noise factor: a new usual noise level moves the seeing estimate
            let noise = self.compute_noise_factor();
            self.noise_factor = noise;
            let r = self.seeing_variance();
            let scale = (dt / self.interval_sec).clamp(MIN_INTERVAL_SCALE, GAP_INTERVALS);
            let lambda = 1.0 - 1.0 / self.score_memory_frames();
            let was_learned = self.learned();

            // the periodic error's change since the last frame is a known input like the
            // correction (same curve for both)
            let periodic_step = match (
                context.as_ref(),
                self.previous_seconds,
                self.previous_context,
            ) {
                (Some(ctx), Some(ps), Some(pc)) => {
                    self.periodic_px(seconds, ctx) - self.periodic_px(ps, &pc)
                }
                _ => 0.0,
            };
            let interval = self.interval_sec;
            let pending = self.pending_correction;
            let sel = self.selected;
            let chosen = &mut self.bank[sel];
            chosen.predict(dt, pending - periodic_step, scale, interval);
            let chosen_s = chosen.p11 + noise;
            let chosen_nu = input - chosen.e;
            let jump = self.seeing_weight >= MIN_SCORE_WEIGHT
                && chosen_nu * chosen_nu > JUMP_SIGMAS * JUMP_SIGMAS * chosen_s * r;
            let learn = !self.settling;
            if jump && learn {
                let message = format!(
                    "jump of {} px ({} σ of the prediction) followed at once, seeing σ {} px",
                    fixed(chosen_nu, 2),
                    fixed(chosen_nu.abs() / (chosen_s * r).sqrt(), 1),
                    fixed(r.sqrt(), 3)
                );
                self.note(PredictiveNoteKind::Jump, message);
            } else if !jump && learn {
                // a noisier frame teaches the seeing estimate less (its normalised innovation
                // already allows for its noise)
                let w = 1.0 / noise;
                let keep = keep(lambda, w);
                self.seeing_sum = keep * self.seeing_sum + w * chosen_nu * chosen_nu / chosen_s;
                self.seeing_weight = keep * self.seeing_weight + w;
                self.learned_frames += 1;
                self.learned_seconds += dt;
            }

            for (i, f) in self.bank.iter_mut().enumerate() {
                if i != sel {
                    f.predict(dt, pending - periodic_step, scale, interval);
                }

                f.update(input, jump, r, learn, noise, lambda);
            }

            for f in &mut self.reference {
                f.predict(dt, pending, scale, interval);
                f.update(input, jump, r, learn, noise, lambda);
            }

            if let Some(ctx) = context.as_ref() {
                let best0 = &self.bank[self.selected];
                let wander = best0.wander_ratio * r * scale;
                let drift = best0.drift_ratio * r / (interval * interval) * scale;
                if let Some(periodic) = self.periodic.as_mut() {
                    periodic.observe(seconds, input, ctx, learn && !jump, r, wander, drift, noise);
                    self.take_periodic_notes();
                }
            }

            self.note_noise(noise, r);
            if learn {
                self.select();
                self.select_reference();
                self.update_gate(context.as_ref());
                if !jump {
                    self.check_fit();
                }

                if !jump && !was_learned && self.learned() {
                    let message = format!(
                        "learned after {} frames: {}",
                        self.learned_frames,
                        self.describe()
                    );
                    self.note(PredictiveNoteKind::Learned, message);
                    self.frames_since_summary = 0;
                } else {
                    self.frames_since_summary += 1;
                    if self.frames_since_summary >= Self::SUMMARY_FRAMES {
                        let message = self.describe()
                            + &if self.noisy_since_summary > 0 {
                                format!(
                                    ", {} frames trusted less (variance up to ×{})",
                                    self.noisy_since_summary,
                                    fixed(self.noisy_max_since_summary, 1)
                                )
                            } else {
                                String::new()
                            };
                        self.note(PredictiveNoteKind::Summary, message);
                        self.frames_since_summary = 0;
                        self.noisy_since_summary = 0;
                        self.noisy_max_since_summary = 0.0;
                    }
                }
            }
        }

        self.pending_correction = 0.0;
        self.previous_seconds = Some(seconds);
        self.previous_context = context;
        self.update_state();
        let interval = self.interval_sec;

        // the error expected at the next frame is the position now plus the motion until then
        // (drift, and the periodic error's change); the correction sends the motion in full but
        // only the pace's share of the position (the sums keep their order, so a pace of 1 gives
        // exactly the correction without pace)
        let (plain_e, plain_d) = {
            let plain = &self.reference[self.reference_selected];
            (plain.e, plain.d)
        };
        let without_periodic = plain_e + plain_d * interval;
        let paced_without_periodic = self.pace * plain_e + plain_d * interval;
        let Some(ctx) = context.filter(|_| self.periodic_weight > 0.0) else {
            return self.output(without_periodic, paced_without_periodic);
        };

        let (best_e, best_d) = {
            let best = &self.bank[self.selected];
            (best.e, best.d)
        };
        let pe_next = self.periodic_px(seconds + interval, &self.next_context(ctx));
        let pe_now = self.periodic_px(seconds, &ctx);
        let with_periodic = best_e + best_d * interval + pe_next - pe_now;
        let paced_with_periodic = self.pace * best_e + best_d * interval + pe_next - pe_now;
        self.output(
            (1.0 - self.periodic_weight) * without_periodic + self.periodic_weight * with_periodic,
            (1.0 - self.periodic_weight) * paced_without_periodic
                + self.periodic_weight * paced_with_periodic,
        )
    }

    // a tooth count wins over a period in seconds; neither = detect
    fn apply_worm(&mut self) {
        let teeth = (self.worm_teeth > 0).then_some(self.worm_teeth);
        let period = (self.worm_period > 0.0).then_some(self.worm_period);
        if let Some(periodic) = self.periodic.as_mut() {
            periodic.set_worm(teeth, period);
        }
    }

    // the dead band applies to the whole predicted error, the pace only to what goes out
    fn output(&self, predicted: f64, paced: f64) -> f64 {
        if predicted.abs() < self.min_move {
            0.0
        } else {
            paced
        }
    }

    fn restart_position(&mut self, reason: &str) {
        // several in a row (stop, then start) are reported together at the next frame
        self.restart_reason = Some(match self.restart_reason.take() {
            Some(previous) if !self.tracking => previous + ", " + reason,
            _ => reason.to_owned(),
        });
        self.tracking = false;
        self.pending_correction = 0.0;
    }

    fn seeing_variance(&self) -> f64 {
        if self.seeing_weight > 0.0 {
            MIN_NOISE.max(self.seeing_sum / self.seeing_weight)
        } else {
            0.0
        }
    }

    // taught long enough to trust the choice of model: SCORE_WINDOW_FRAMES frames spanning
    // SCORE_WINDOW_SECONDS; counting both keeps it learned when a shorter exposure lengthens the
    // memory afterwards
    fn learned(&self) -> bool {
        self.learned_frames >= Self::SCORE_WINDOW_FRAMES
            && (!self.time_windows || self.learned_seconds >= Self::SCORE_WINDOW_SECONDS)
    }

    // frames the learning phase takes at the current frame interval, for the debug log
    #[allow(
        clippy::cast_possible_truncation,
        reason = "C# `(int)Math.Round(ScoreMemoryFrames)`"
    )]
    fn learning_frames(&self) -> i32 {
        self.score_memory_frames().round_ties_even() as i32
    }

    // N = max(minFrames, seconds / Δt) at the measured frame interval Δt: intervals of seconds /
    // minFrames (2 s) and longer keep exactly minFrames
    fn window_frames(&self, min_frames: i32, seconds: f64) -> f64 {
        if self.time_windows && self.interval_sec > 0.0 {
            f64::from(min_frames).max(seconds / self.interval_sec)
        } else {
            f64::from(min_frames)
        }
    }

    // this frame's measurement variance relative to r (see the type docs); remembers σ for the
    // usual level, and moves r to a new usual level (C# `NoiseFactor()`)
    fn compute_noise_factor(&mut self) -> f64 {
        let Some(s) = self
            .measurement_sigma_px
            .filter(|s| s.is_finite() && *s > 0.0)
        else {
            return 1.0;
        };

        self.frame_sigma = s;
        self.usual_sigma = self.median_sigma();
        self.sigmas[self.sigma_next] = s;
        self.sigma_next = (self.sigma_next + 1) % self.sigmas.len();
        self.sigma_count = (self.sigma_count + 1).min(self.sigmas.len());
        if !self.frame_weighting || self.usual_sigma <= 0.0 {
            return 1.0;
        }

        let usual = self.usual_sigma * self.usual_sigma;
        self.take_over_usual_level(usual);
        let r = self.seeing_variance();
        if r <= 0.0 {
            return 1.0;
        }

        let extra = s * s - usual_band(usual, r);
        if extra > 0.0 {
            MAX_NOISE_FACTOR.min(1.0 + extra / r)
        } else {
            1.0
        }
    }

    // r was learned on frames with the usual σ² learned_usual_variance. A new usual level beyond
    // its band (a fainter star, a shorter exposure, lasting haze) makes the frames usual (f = 1)
    // from one frame to the next: r takes over the difference at the same time. A lower level is
    // only remembered.
    fn take_over_usual_level(&mut self, usual: f64) {
        if self.learned_usual_variance <= 0.0 || usual < self.learned_usual_variance {
            self.learned_usual_variance = usual;
            return;
        }

        let r = self.seeing_variance();
        if usual <= usual_band(self.learned_usual_variance, r) {
            return;
        }

        self.seeing_sum += (usual - self.learned_usual_variance) * self.seeing_weight;
        if self.seeing_weight > 0.0 {
            let message = format!(
                "new usual centroid σ {} px (was {} px): seeing σ {} -> {} px",
                fixed(self.usual_sigma, 3),
                fixed(self.learned_usual_variance.sqrt(), 3),
                fixed(r.sqrt(), 3),
                fixed(self.seeing_px(), 3)
            );
            self.note(PredictiveNoteKind::Noise, message);
        }

        self.learned_usual_variance = usual;
    }

    // the median σ of the newest usual_sigma_window frames, 0 while there are fewer than
    // MIN_SCORE_WEIGHT
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        clippy::manual_midpoint,
        reason = "C# int/double comparisons, a positive window and the median `0.5 * (a + b)`"
    )]
    fn median_sigma(&mut self) -> f64 {
        if (self.sigma_count as f64) < MIN_SCORE_WEIGHT {
            return 0.0;
        }

        let n = self.sigma_count.min(self.usual_sigma_window() as usize);
        let len = self.sigmas.len();
        for k in 0..n {
            self.sorted_sigmas[k] = self.sigmas[(self.sigma_next + len - 1 - k) % len];
        }

        self.sorted_sigmas[..n].sort_by(f64::total_cmp);
        let m = n / 2;
        if n % 2 == 1 {
            self.sorted_sigmas[m]
        } else {
            0.5 * (self.sorted_sigmas[m - 1] + self.sorted_sigmas[m])
        }
    }

    // frames trusted less, for the debug log: a note when a stretch of them starts (at most one
    // per SUMMARY_FRAMES frames), one when it ends after it was noted, and a count in the
    // summaries
    fn note_noise(&mut self, noise: f64, r: f64) {
        self.frames_since_noise_note += 1;
        if noise >= NOISY_FACTOR {
            self.noisy_since_summary += 1;
            self.noisy_max_since_summary = self.noisy_max_since_summary.max(noise);
            if !self.noisy {
                self.noisy = true;
                self.noisy_frames = 0;
                self.noisy_stretch = 0;
                self.noisy_max = 0.0;
                self.noisy_noted = self.frames_since_noise_note >= Self::SUMMARY_FRAMES;
                if self.noisy_noted {
                    self.frames_since_noise_note = 0;
                    let message = format!(
                        "frames trusted less: centroid σ {} px, usually {} px, measurement variance ×{} of the learned level (seeing σ {} px)",
                        fixed(self.frame_sigma, 3),
                        fixed(self.usual_sigma, 3),
                        fixed(noise, 1),
                        fixed(r.sqrt(), 3)
                    );
                    self.note(PredictiveNoteKind::Noise, message);
                }
            }

            self.noisy_frames += 1;
            self.noisy_max = self.noisy_max.max(noise);
            self.calm_frames = 0;
        }

        if self.noisy {
            self.noisy_stretch += 1;
            if noise < NOISY_FACTOR {
                self.calm_frames += 1;
                if self.calm_frames >= CALM_FRAMES {
                    self.noisy = false;
                    if self.noisy_noted {
                        let message = format!(
                            "measurement noise back to normal: {} of the last {} frames trusted less, variance up to ×{}",
                            self.noisy_frames,
                            self.noisy_stretch,
                            fixed(self.noisy_max, 1)
                        );
                        self.note(PredictiveNoteKind::Noise, message);
                    }
                }
            }
        }
    }

    // drift uncertainty (units of r / s²) when the position (re)starts: about a tenth of the
    // seeing per frame interval
    fn drift_prior(&self) -> f64 {
        let t = if self.interval_sec > 0.0 {
            self.interval_sec
        } else {
            1.0
        };
        1.0 / (100.0 * t * t)
    }

    fn periodic_px(&self, seconds: f64, context: &PeriodicErrorContext) -> f64 {
        self.periodic
            .as_ref()
            .map_or(0.0, |p| p.predict_px(seconds, context))
    }

    // the RA axis one frame interval later (it turns with the sidereal rate while tracking)
    fn next_context(&self, context: PeriodicErrorContext) -> PeriodicErrorContext {
        match context.axis_hours {
            Some(h) => PeriodicErrorContext {
                axis_hours: Some(h + self.interval_sec / sidereal::HOUR_SECONDS),
                ..context
            },
            None => context,
        }
    }

    fn take_periodic_notes(&mut self) {
        let Some(periodic) = self.periodic.as_mut() else {
            return;
        };

        for text in periodic.take_notes() {
            self.note(PredictiveNoteKind::PeriodicError, text);
        }
    }

    // applies the periodic-error prediction while the curve is significant (and stable) and the
    // bank predicts better with it than the same models without it (the same frames, so the same
    // seeing and mount)
    fn update_gate(&mut self, context: Option<&PeriodicErrorContext>) {
        let Some(periodic) = self.periodic.as_ref() else {
            return;
        };

        let with = &self.bank[self.selected];
        let without = &self.reference[self.reference_selected];
        let (with_score, without_score) = (with.score(), without.score());
        let usable = self.periodic_enabled && context.is_some() && periodic.is_significant();
        let scored =
            with.score_weight >= MIN_SCORE_WEIGHT && without.score_weight >= MIN_SCORE_WEIGHT;
        if !self.gate_on && usable && scored && with_score < GATE_ON * without_score {
            self.gate_on = true;
            self.periodic_store_due = true;
            self.frames_since_store = 0;
            let message = format!(
                "periodic error prediction on: prediction error {} px² with it, {} px² without ({} % less); {}",
                g3(with_score),
                g3(without_score),
                fixed((1.0 - with_score / without_score) * 100.0, 0),
                periodic.describe()
            );
            self.note(PredictiveNoteKind::PeriodicError, message);
        } else if self.gate_on && (!usable || (scored && with_score > GATE_OFF * without_score)) {
            self.gate_on = false;
            let why = if usable {
                format!(
                    "prediction error {} px² with it, {} px² without",
                    g3(with_score),
                    g3(without_score)
                )
            } else if periodic.is_significant() {
                "switched off or no axis information".to_owned()
            } else if periodic.is_stable() {
                "curve not significant".to_owned()
            } else {
                "curve not stable".to_owned()
            };
            let message = format!(
                "periodic error prediction off ({why}); {}",
                periodic.describe()
            );
            self.note(PredictiveNoteKind::PeriodicError, message);
        }

        self.periodic_weight = if self.gate_on {
            1.0_f64.min(self.periodic_weight + 1.0 / f64::from(FADE_IN_FRAMES))
        } else {
            0.0_f64.max(self.periodic_weight - 1.0 / f64::from(FADE_OUT_FRAMES))
        };
        if self.gate_on {
            self.frames_since_store += 1;
            if self.frames_since_store >= STORE_EVERY_FRAMES {
                self.frames_since_store = 0;
                self.periodic_store_due = true;
            }
        }
    }

    fn select_reference(&mut self) {
        let current_score = self.reference[self.reference_selected].score();
        if self.reference[self.reference_selected].score_weight < MIN_SCORE_WEIGHT {
            return;
        }

        let mut best = self.reference_selected;
        for i in 0..self.reference.len() {
            if self.reference[i].score() < self.reference[best].score() {
                best = i;
            }
        }

        if best != self.reference_selected
            && self.reference[best].score() < SWITCH_MARGIN * current_score
        {
            self.reference_selected = best;
        }
    }

    fn select(&mut self) {
        let current = &self.bank[self.selected];
        if current.score_weight < MIN_SCORE_WEIGHT {
            return;
        }

        let mut best = self.selected;
        let mut best_score = current.score();
        for (i, f) in self.bank.iter().enumerate() {
            if f.score() < best_score {
                best = i;
                best_score = f.score();
            }
        }

        if best != self.selected && best_score < SWITCH_MARGIN * current.score() {
            let next = &self.bank[best];
            let grid_steps = next
                .wander_index
                .abs_diff(current.wander_index)
                .max(next.drift_index.abs_diff(current.drift_index));
            let takeovers = self.takeovers + 1;
            let message = format!(
                "model {} -> {} ({grid_steps} grid step{}): prediction error {} -> {} px² ({} % less), gain {} -> {}, frame {}, takeover {takeovers}",
                model(current),
                model(next),
                if grid_steps == 1 { "" } else { "s" },
                g3(current.score()),
                g3(next.score()),
                fixed((1.0 - next.score() / current.score()) * 100.0, 0),
                fixed(current.last_gain, 2),
                fixed(next.last_gain, 2),
                self.learned_frames
            );
            self.takeovers = takeovers;
            self.frames_since_takeover = Some(0);
            self.note(PredictiveNoteKind::Takeover, message);
            self.selected = best;
        }
    }

    // Did the conditions change? The recent prediction error of the model in use against its
    // long-run one: a change detector on the innovation variance, for the debug log (see
    // CHANGED_ABOVE).
    fn check_fit(&mut self) {
        let fit = match self.bank[self.selected].fit() {
            Some(fit) if self.learned() => fit,
            _ => {
                self.misfit = false;
                return;
            }
        };

        if !self.misfit && (fit > CHANGED_ABOVE || fit < CHANGED_BELOW) {
            self.misfit = true;
            self.misfit_frames = 0;
            let message = format!(
                "prediction error {}× its long-run level ({}); {}",
                fixed(fit, 2),
                if fit > 1.0 {
                    "seeing worse, the mount moves more, periodic error or backlash"
                } else {
                    "seeing better or calmer mount"
                },
                self.describe()
            );
            self.note(PredictiveNoteKind::Fit, message);
        } else if self.misfit && fit > STEADY_ABOVE && fit < STEADY_BELOW {
            self.misfit = false;
            let message = format!(
                "prediction error back at its long-run level after {} frames (fit {}); {}",
                self.misfit_frames,
                fixed(fit, 2),
                self.describe()
            );
            self.note(PredictiveNoteKind::Fit, message);
        } else if self.misfit {
            self.misfit_frames += 1;
        }
    }

    fn describe(&self) -> String {
        let f = &self.bank[self.selected];
        let mut second: Option<&Filter> = None;
        for (i, other) in self.bank.iter().enumerate() {
            if i != self.selected && second.is_none_or(|s| other.score() < s.score()) {
                second = Some(other);
            }
        }

        let centroid = if self.usual_sigma > 0.0 {
            format!(" (centroid σ {} px)", fixed(self.usual_sigma, 3))
        } else {
            String::new()
        };
        let runner_up = match second {
            Some(s) if s.score_weight > 0.0 => {
                format!(", next best {} {} px²", model(s), g3(s.score()))
            }
            _ => String::new(),
        };
        let score = if f.score_weight > 0.0 {
            format!("{} px²", g3(f.score()))
        } else {
            "none yet".to_owned()
        };
        let periodic_text = match self.periodic.as_ref() {
            Some(p) if self.periodic_enabled => format!(
                "; periodic error {}, prediction {} (weight {}), without it {} px²",
                p.describe(),
                if self.gate_on { "on" } else { "off" },
                fixed(self.periodic_weight, 2),
                g3(self.reference[self.reference_selected].score())
            ),
            _ => String::new(),
        };
        let learning_frames = self.learning_frames();
        format!(
            "model {}, gain {}, seeing σ {} px{centroid}, wander σ {} px, drift {} px/s, frame {} s, prediction error {score}{runner_up}, fit {}, learned {}/{learning_frames} frames, {} takeovers{periodic_text}",
            model(f),
            fixed(f.last_gain, 2),
            fixed(self.seeing_px(), 3),
            fixed(self.wander_px(), 3),
            fixed(f.d, 4),
            fixed(self.interval_sec, 1),
            f.fit().map_or_else(|| "-".to_owned(), |fit| fixed(fit, 2)),
            self.learned_frames.min(learning_frames),
            self.takeovers
        )
    }

    fn note(&mut self, kind: PredictiveNoteKind, message: String) {
        if self.notes.len() >= MAX_NOTES {
            self.notes.remove(0);
        }

        self.notes.push(PredictiveNote { kind, message });
    }

    fn update_state(&mut self) {
        let f = &self.bank[self.selected];
        let phase = if self.learned() {
            PredictivePhase::Adapted
        } else {
            PredictivePhase::Learning
        };
        let frames = f64::from(self.learned_frames) / f64::from(Self::SCORE_WINDOW_FRAMES);
        let progress = 1.0_f64.min(if self.time_windows {
            frames.min(self.learned_seconds / Self::SCORE_WINDOW_SECONDS)
        } else {
            frames
        });
        let periodic_error = self.periodic.as_ref().map(|p| {
            let phase = if !self.periodic_enabled {
                PeriodicErrorPhase::Off
            } else if self.periodic_weight > 0.0 {
                PeriodicErrorPhase::Predicting
            } else if p.is_negligible() {
                PeriodicErrorPhase::Negligible
            } else if p.is_significant() {
                PeriodicErrorPhase::Ready
            } else {
                PeriodicErrorPhase::Learning
            };
            p.state(phase, self.periodic_weight, self.periodic_context.as_ref())
        });
        self.state = PredictiveState {
            phase,
            frames_learned: self.learned_frames,
            progress,
            gain: f.last_gain,
            seeing_px: self.seeing_px(),
            wander_px: self.wander_px(),
            drift_px_per_sec: f.d,
            wander_ratio: f.wander_ratio,
            drift_ratio: f.drift_ratio,
            fit: f.fit(),
            takeovers: self.takeovers,
            frames_since_takeover: self.frames_since_takeover,
            periodic_error,
        };
    }
}

impl GuideAlgorithm for PredictiveAlgorithm {
    fn name(&self) -> &'static str {
        "Predictive"
    }

    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::Predictive
    }

    /// Dead band of the predicted error (px); −1 (none, PHD2 convention) unless set with the
    /// "minMove" parameter. The filtered estimate needs none.
    fn min_move(&self) -> f64 {
        if self.min_move > 0.0 {
            self.min_move
        } else {
            -1.0
        }
    }

    fn set_min_move(&mut self, v: f64) {
        self.min_move = 0.0_f64.max(v);
    }

    fn result(&mut self, input: f64) -> f64 {
        let time = match self.last_time {
            Some(t) => add_seconds(
                t,
                if self.interval_sec > 0.0 {
                    self.interval_sec
                } else {
                    1.0
                },
            ),
            None => Time::UNIX_EPOCH,
        };
        self.result_at_time(input, time)
    }

    fn result_at(&mut self, input: f64, t: Time) -> f64 {
        self.result_at_time(input, t)
    }

    /// The correction that went out after the last [`result_at`](GuideAlgorithm::result_at).
    fn correction_applied(&mut self, amount: f64) {
        if amount.is_finite() {
            self.pending_correction += amount;
            if let Some(periodic) = self.periodic.as_mut() {
                periodic.correction_applied(amount);
            }
        }
    }

    /// Forgets everything, including what was learned about the mount and the seeing.
    fn reset(&mut self) {
        if self.learned_frames > 0 {
            let message = format!(
                "reset after {} frames: everything learned is forgotten",
                self.learned_frames
            );
            self.note(PredictiveNoteKind::Reset, message);
        }

        for f in self.bank.iter_mut().chain(self.reference.iter_mut()) {
            f.clear();
        }

        self.selected = self.default_index;
        self.reference_selected = self.default_index;
        self.gate_on = false;
        self.periodic_weight = 0.0;
        self.previous_seconds = None;
        if let Some(periodic) = self.periodic.as_mut() {
            periodic.start_segment();
        }
        self.tracking = false;
        self.pending_correction = 0.0;
        self.last_time = None;
        self.interval_sec = 0.0;
        self.seeing_sum = 0.0;
        self.seeing_weight = 0.0;
        self.learned_frames = 0;
        self.learned_seconds = 0.0;
        self.takeovers = 0;
        self.frames_since_takeover = None;
        self.misfit = false;
        self.misfit_frames = 0;
        self.frames_since_summary = 0;
        self.restart_reason = None;
        self.sigma_count = 0;
        self.sigma_next = 0;
        self.usual_sigma = 0.0;
        self.learned_usual_variance = 0.0;
        self.noise_factor = 1.0;
        self.noisy = false;
        self.frames_since_noise_note = i32::MAX / 2;
        self.noisy_since_summary = 0;
        self.noisy_max_since_summary = 0.0;
        self.update_state();
    }

    // A new guiding session, a dither, a resume or re-enabled output: the position starts over
    // from the next measurement; what was learned about the mount and the seeing stays.
    fn guiding_started(&mut self) {
        self.restart_position("guiding started");
        if let Some(periodic) = self.periodic.as_mut() {
            periodic.start_segment();
        }
    }

    fn guiding_stopped(&mut self) {
        self.restart_position("guiding stopped, drift forgotten");
        for f in self.bank.iter_mut().chain(self.reference.iter_mut()) {
            f.forget_drift();
        }

        self.last_time = None;
        self.previous_seconds = None;
        self.periodic_store_due |= self.gate_on;
        self.update_state();
    }

    fn guiding_enabled(&mut self) {
        self.restart_position("guiding output enabled");
    }

    fn guiding_resumed(&mut self) {
        self.restart_position("resumed");
    }

    fn guiding_dithered(&mut self, amount: f64) {
        self.restart_position("dither");
        if let Some(periodic) = self.periodic.as_mut() {
            periodic.dithered(amount);
        }
    }

    fn param_names(&self) -> &[&'static str] {
        if self.periodic.is_none() {
            &NAMES
        } else {
            &PERIODIC_NAMES
        }
    }

    fn try_get_param(&self, name: &str) -> Option<f64> {
        let periodic = self.periodic.is_some();
        match name {
            "minMove" => Some(self.min_move),
            "pace" => Some(self.pace),
            "wormTeeth" if periodic => Some(f64::from(self.worm_teeth)),
            "wormPeriod" if periodic => Some(self.worm_period),
            "periodicError" if periodic => Some(if self.periodic_enabled { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::float_cmp,
        reason = "C# `(int)Math.Round(value)` within 1 … MaxTeeth, and `value == 0`"
    )]
    fn try_set_param(&mut self, name: &str, value: f64) -> bool {
        let periodic = self.periodic.is_some();
        match name {
            "minMove" => {
                self.min_move = 0.0_f64.max(value);
                value >= 0.0
            }
            "pace" => {
                let valid = (Self::MIN_PACE..=Self::MAX_PACE).contains(&value);
                self.pace = if valid { value } else { Self::DEFAULT_PACE };
                valid
            }
            "wormTeeth" if periodic => {
                self.worm_teeth = if value >= 1.0 && value <= f64::from(MAX_TEETH) {
                    value.round_ties_even() as i32
                } else {
                    0
                };
                if !self.changing_parameters {
                    self.apply_worm();
                }

                value >= 0.0
            }
            "wormPeriod" if periodic => {
                let in_range = (MIN_PERIOD_SECONDS..=MAX_PERIOD_SECONDS).contains(&value);
                self.worm_period = if in_range { value } else { 0.0 };
                if !self.changing_parameters {
                    self.apply_worm();
                }

                in_range || value == 0.0
            }
            "periodicError" if periodic => {
                self.periodic_enabled = value != 0.0;
                if !self.periodic_enabled {
                    self.gate_on = false;
                    self.periodic_weight = 0.0;
                }

                true
            }
            _ => false,
        }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl GuideAlgorithmBase for PredictiveAlgorithm {
    fn settings_summary(&self) -> String {
        let text = if self.min_move > 0.0 {
            format!(
                "Correction pace = {}, Minimum move = {}",
                fixed(self.pace, 2),
                fixed(self.min_move, 3)
            )
        } else {
            format!(
                "Correction pace = {}, Minimum move = none",
                fixed(self.pace, 2)
            )
        };
        if self.periodic.is_none() {
            return text;
        }

        let worm = if self.worm_teeth > 0 {
            format!("teeth = {}", self.worm_teeth)
        } else if self.worm_period > 0.0 {
            format!("period = {} s", fixed(self.worm_period, 1))
        } else {
            "teeth = detect".to_owned()
        };
        format!(
            "{text}, Periodic error prediction = {}, Worm {worm}",
            if self.periodic_enabled { "on" } else { "off" }
        )
    }

    // the tooth count and the period only reach the estimator through try_set_param or
    // change_parameters, so that restoring the defaults in between does not forget the curve
    fn restore_defaults(&mut self) {
        self.min_move = Self::DEFAULT_MIN_MOVE;
        self.pace = Self::DEFAULT_PACE;
        self.worm_teeth = 0;
        self.worm_period = 0.0;
        self.periodic_enabled = true;
    }
}

#[allow(clippy::float_cmp, reason = "C# compares the grid constants exactly")]
fn create_bank() -> (Vec<Filter>, usize) {
    let mut default_index = 0;
    let mut filters = Vec::with_capacity(WANDER_RATIOS.len() * DRIFT_RATIOS.len());
    for (wi, &wander) in WANDER_RATIOS.iter().enumerate() {
        for (di, &drift) in DRIFT_RATIOS.iter().enumerate() {
            if wander == DEFAULT_WANDER_RATIO && drift == DEFAULT_DRIFT_RATIO {
                default_index = filters.len();
            }

            filters.push(Filter::new(wander, drift, wi, di));
        }
    }

    (filters, default_index)
}

// the usual σ² band of a frame up to which it counts as usual: the frame-to-frame scatter of σ,
// and a change too small to matter next to the seeing
fn usual_band(usual: f64, r: f64) -> f64 {
    (USUAL_SIGMA_SPREAD * USUAL_SIGMA_SPREAD * usual).max(usual + USUAL_VARIANCE_SHARE * r)
}

// exponential forgetting for a sample of weight w: it forgets as much as w samples of weight 1
// would
#[allow(clippy::float_cmp, reason = "C# `w == 1`")]
fn keep(lambda: f64, w: f64) -> f64 {
    if w == 1.0 { lambda } else { lambda.powf(w) }
}

fn model(f: &Filter) -> String {
    format!("wander {}/drift {}", g3(f.wander_ratio), g3(f.drift_ratio))
}

/// `(later - earlier).TotalSeconds` with .NET's 100 ns ticks.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
fn seconds_between(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000_000.0
}

/// `t + TimeSpan.FromSeconds(seconds)` (.NET truncates to whole ticks).
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# `(long)(seconds * TicksPerSecond)`"
)]
fn add_seconds(t: Time, seconds: f64) -> Time {
    let ticks = (seconds * 10_000_000.0) as i64;
    Time::from_nanosecond(t.as_nanosecond() + i128::from(ticks) * 100).unwrap_or(t)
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

/// .NET `ToString("G3", InvariantCulture)`: three significant digits, scientific notation for
/// exponents from −5 down or from 3 up.
#[allow(
    clippy::cast_sign_loss,
    reason = "the exponent is checked to be at most 2"
)]
fn g3(x: f64) -> String {
    if !x.is_finite() {
        return fixed(x, 0);
    }
    if x == 0.0 {
        return "0".to_owned();
    }

    let sci = format!("{x:.2e}");
    let Some((mantissa, exponent)) = sci.split_once('e') else {
        return sci;
    };
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if !(-4..3).contains(&exponent) {
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!(
            "{}E{sign}{:02}",
            trim_zeros(mantissa),
            exponent.unsigned_abs()
        );
    }

    trim_zeros(&fixed(x, (2 - exponent) as usize))
}

fn trim_zeros(s: &str) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s.to_owned()
    }
}

/// One Kalman filter of the bank; covariances in units of the measurement noise r.
#[derive(Debug, Clone)]
struct Filter {
    score_sum: f64,
    recent_sum: f64,
    recent_weight: f64,
    wander_ratio: f64,
    drift_ratio: f64,
    // position in the grid of WANDER_RATIOS
    wander_index: usize,
    // position in the grid of DRIFT_RATIOS
    drift_index: usize,
    e: f64,
    d: f64,
    p11: f64,
    last_gain: f64,
    score_weight: f64,
    p12: f64,
    p22: f64,
}

impl Filter {
    fn new(wander_ratio: f64, drift_ratio: f64, wander_index: usize, drift_index: usize) -> Self {
        Self {
            score_sum: 0.0,
            recent_sum: 0.0,
            recent_weight: 0.0,
            wander_ratio,
            drift_ratio,
            wander_index,
            drift_index,
            e: 0.0,
            d: 0.0,
            p11: 0.0,
            last_gain: 0.0,
            score_weight: 0.0,
            p12: 0.0,
            p22: 0.0,
        }
    }

    // weighted mean squared innovation (px²)
    fn score(&self) -> f64 {
        if self.score_weight > 0.0 {
            self.score_sum / self.score_weight
        } else {
            f64::MAX
        }
    }

    // recent mean squared innovation relative to score, None without enough data
    fn fit(&self) -> Option<f64> {
        (self.recent_weight >= MIN_SCORE_WEIGHT && self.score_sum > 0.0)
            .then(|| self.recent_sum / self.recent_weight / self.score())
    }

    fn clear(&mut self) {
        self.e = 0.0;
        self.d = 0.0;
        self.p11 = 0.0;
        self.p12 = 0.0;
        self.p22 = 0.0;
        self.last_gain = 0.0;
        self.score_sum = 0.0;
        self.score_weight = 0.0;
        self.recent_sum = 0.0;
        self.recent_weight = 0.0;
    }

    fn forget_drift(&mut self) {
        self.d = 0.0;
        self.p22 = 0.0;
    }

    fn start(&mut self, z: f64, drift_prior: f64) {
        self.e = z;
        self.p11 = 1.0;
        self.p12 = 0.0;
        self.p22 = self.p22.max(drift_prior);
        self.last_gain = 1.0;
    }

    fn predict(&mut self, dt: f64, correction: f64, scale: f64, interval: f64) {
        self.e += self.d * dt - correction;
        self.p11 += 2.0 * dt * self.p12 + dt * dt * self.p22 + self.wander_ratio * scale;
        self.p12 += dt * self.p22;
        self.p22 += self.drift_ratio / (interval * interval) * scale;
    }

    // measurement update with the measurement variance `noise` (units of r, 1 = a usual frame);
    // without `learn` no score and the drift held. The score forgets by `lambda` per frame.
    fn update(&mut self, z: f64, jump: bool, r: f64, learn: bool, noise: f64, lambda: f64) {
        let nu = z - self.e;
        if jump {
            // follow a real jump at once; it says nothing about which model predicts best
            self.p11 += if r > 0.0 { nu * nu / r } else { 0.0 };
        } else if learn {
            // a noisier frame counts less in the scores
            let w = 1.0 / noise;
            let keep_all = keep(lambda, w);
            let keep_recent = keep(FIT_LAMBDA, w);
            self.score_sum = keep_all * self.score_sum + w * nu * nu;
            self.score_weight = keep_all * self.score_weight + w;
            self.recent_sum = keep_recent * self.recent_sum + w * nu * nu;
            self.recent_weight = keep_recent * self.recent_weight + w;
        }

        let s = self.p11 + noise;
        let k1 = self.p11 / s;
        self.e += k1 * nu;
        if learn {
            let k2 = self.p12 / s;
            self.d += k2 * nu;
            self.p22 = (self.p22 - k2 * self.p12).max(0.0);
        }

        // held drift: a Schmidt ("consider") update with no gain for it, which keeps P22 and
        // scales P12 like P11
        self.p12 *= 1.0 - k1;
        self.p11 *= 1.0 - k1;
        self.last_gain = k1;
    }
}

/// The algorithm as a [`PredictiveAlgorithm`], `None` for any other algorithm.
#[must_use]
pub fn as_predictive(a: &dyn GuideAlgorithm) -> Option<&PredictiveAlgorithm> {
    a.as_any().downcast_ref::<PredictiveAlgorithm>()
}

/// The algorithm as a mutable [`PredictiveAlgorithm`], `None` for any other algorithm.
#[must_use]
pub fn as_predictive_mut(a: &mut dyn GuideAlgorithm) -> Option<&mut PredictiveAlgorithm> {
    a.as_any_mut().downcast_mut::<PredictiveAlgorithm>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithms::identity::IdentityAlgorithm;

    #[test]
    fn other_algorithms_are_not_predictive() {
        let mut a: Box<dyn GuideAlgorithm> = Box::new(IdentityAlgorithm::new());
        assert!(as_predictive(a.as_ref()).is_none());
        assert!(as_predictive_mut(a.as_mut()).is_none());
        let mut p: Box<dyn GuideAlgorithm> = Box::new(PredictiveAlgorithm::new(false));
        assert!(as_predictive(p.as_ref()).is_some());
        assert!(as_predictive_mut(p.as_mut()).is_some());
    }

    #[test]
    fn formats_like_dotnet() {
        assert_eq!(fixed(0.125, 2), "0.13");
        assert_eq!(fixed(-2.5, 0), "-3");
        assert_eq!(fixed(9.95, 1), "9.9"); // 9.95 is below the tie in binary
        assert_eq!(fixed(0.3, 3), "0.300");
        assert_eq!(g3(0.001), "0.001");
        assert_eq!(g3(1e-5), "1E-05");
        assert_eq!(g3(30.0), "30");
        assert_eq!(g3(0.1), "0.1");
        assert_eq!(g3(1234.0), "1.23E+03");
        assert_eq!(g3(f64::MAX), "1.8E+308");
        assert_eq!(g3(0.012_345), "0.0123");
        assert_eq!(g3(1e-4), "0.0001");
    }
}
