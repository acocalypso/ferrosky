// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PeriodicError.cs

//! Periodic error of the RA drive: the stored model, the frame context, the status snapshot and
//! the estimator that detects the worm period and fits its curve.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::needless_range_loop,
    clippy::manual_midpoint,
    reason = "faithful port of the C# numerics: its integer conversions, exact comparisons, index loops and names"
)]

use std::cell::Cell;
use std::f64::consts::PI;

use jiff::Timestamp;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::core::directions::PierSide;
use crate::core::sidereal::{DAY_SECONDS, HOUR_SECONDS};

/// Harmonic orders used by the periodic-error curve.
pub const HARMONICS: usize = 3;
/// Shortest searched worm period in seconds.
pub const MIN_PERIOD_SECONDS: f64 = 180.0;
/// Longest searched worm period in seconds.
pub const MAX_PERIOD_SECONDS: f64 = 1200.0;
/// Highest supported worm wheel tooth count.
pub const MAX_TEETH: i32 = 2000;
/// Maximum magnitude of one restored coefficient, in RA-axis arcseconds.
pub const MAX_STORED_AMPLITUDE_ARCSEC: f64 = 300.0;

/// Learned RA drive error against the worm angle, in RA-axis arcseconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PeriodicErrorModel {
    /// Number of worm wheel teeth, when established.
    pub teeth: Option<i32>,
    /// Worm period in seconds of tracking.
    #[serde(with = "wire_number")]
    pub period_seconds: f64,
    /// Sine coefficients in ascending harmonic order.
    #[serde(with = "wire_number::list")]
    pub sin: Vec<f64>,
    /// Cosine coefficients in ascending harmonic order.
    #[serde(with = "wire_number::list")]
    pub cos: Vec<f64>,
    /// Worm cycles in the learning run.
    #[serde(with = "wire_number")]
    pub cycles: f64,
    /// Time the curve was learned.
    pub learned_at: Timestamp,
}

impl Default for PeriodicErrorModel {
    fn default() -> Self {
        Self {
            teeth: None,
            period_seconds: 0.0,
            sin: Vec::new(),
            cos: Vec::new(),
            cycles: 0.0,
            // The zero-initialized DateTimeOffset used in the original document.
            learned_at: Timestamp::from_second(-62_135_596_800).unwrap_or(Timestamp::UNIX_EPOCH),
        }
    }
}

impl PeriodicErrorModel {
    /// Semi-amplitude of the fundamental in RA-axis arcseconds.
    #[must_use]
    pub fn amplitude_arcsec(&self) -> f64 {
        self.sin
            .first()
            .zip(self.cos.first())
            .map_or(0.0, |(&sin, &cos)| (sin * sin + cos * cos).sqrt())
    }

    /// Explain why a model cannot be restored, or return none when it is usable.
    #[must_use]
    pub fn invalid_reason(&self) -> Option<String> {
        let count = self.sin.len().min(self.cos.len());
        if count < HARMONICS {
            return Some(format!("{count} harmonics instead of {HARMONICS}"));
        }
        let mut coefficients = self.sin.iter().chain(&self.cos);
        if !self.period_seconds.is_finite()
            || !self.cycles.is_finite()
            || coefficients.clone().any(|value| !value.is_finite())
        {
            return Some("not a number".to_owned());
        }
        let worm_in_range = self.teeth.map_or_else(
            || (MIN_PERIOD_SECONDS..=MAX_PERIOD_SECONDS).contains(&self.period_seconds),
            |teeth| (1..=MAX_TEETH).contains(&teeth),
        );
        if !worm_in_range {
            let teeth = self
                .teeth
                .map_or_else(|| "no".to_owned(), |teeth| teeth.to_string());
            return Some(format!(
                "period {:.1} s, {teeth} teeth out of range",
                self.period_seconds
            ));
        }
        coefficients
            .any(|value| value.abs() > MAX_STORED_AMPLITUDE_ARCSEC)
            .then(|| format!("a coefficient beyond ±{MAX_STORED_AMPLITUDE_ARCSEC:.0}″"))
    }
}

/// Mount and camera information for a guide frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PeriodicErrorContext {
    /// Continuous hour angle plus 12 hours on the west pier side. Absent uses elapsed time.
    pub axis_hours: Option<f64>,
    /// Telescope declination in degrees, when available.
    pub declination_deg: Option<f64>,
    /// Camera guiding scale in arcseconds per pixel, or zero when unknown.
    pub pixel_scale: f64,
    /// Reported side of the pier.
    pub pier_side: PierSide,
}

/// Current use of a periodic-error prediction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PeriodicErrorPhase {
    /// Disabled or applied to an axis without a worm error.
    #[default]
    Off,
    /// Detecting the period, fitting the curve, or testing its stability.
    Learning,
    /// The curve is stable and significant, but the prediction has yet to help.
    Ready,
    /// Applying the prediction.
    Predicting,
    /// The error is too small to matter at the current cadence and seeing.
    Negligible,
}

/// Snapshot of a guide axis's periodic-error prediction.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PeriodicErrorState {
    /// Current phase.
    pub phase: PeriodicErrorPhase,
    /// Progress of learning in the current run, from zero to one.
    pub progress: f64,
    /// Worm period in seconds, when known.
    pub period_seconds: Option<f64>,
    /// Set or detected worm wheel tooth count.
    pub teeth: Option<i32>,
    /// Fundamental semi-amplitude on the sky, in arcseconds or guide pixels.
    pub amplitude: Option<f64>,
    /// True for an amplitude in arcseconds.
    pub amplitude_in_arcsec: bool,
    /// Current share of the prediction in the correction, from zero to one.
    pub weight: f64,
    /// Whether the curve has passed the stability check.
    pub stable: bool,
}

/// Fit result for a three-harmonic trial frequency.
#[derive(Clone, Debug, PartialEq)]
pub struct HarmonicFit {
    /// Amplitude of each harmonic, in order.
    pub amplitudes: [f64; HARMONICS],
    /// Standard deviation of the residual.
    pub sigma: f64,
    /// Samples with all three fitted harmonics subtracted.
    pub residual: Vec<f64>,
}

/// Sum the periodogram power over three harmonics of a trial frequency in cycles per second.
///
/// Times and motion are finite paired samples. Returns none for an empty or mismatched series
/// or a nonpositive or nonfinite frequency.
#[must_use]
pub fn harmonic_power(times: &[f64], motion: &[f64], frequency: f64) -> Option<f64> {
    sample_count(times, motion, frequency)?;
    Some(harmonic_power_of(times, motion, frequency))
}

/// Fit each of three harmonics independently at a trial frequency in cycles per second.
///
/// Times and motion are finite paired samples. A singular harmonic has zero coefficients.
/// Returns none for an empty or mismatched series or a nonpositive or nonfinite frequency.
#[must_use]
pub fn fit_harmonics(times: &[f64], motion: &[f64], frequency: f64) -> Option<HarmonicFit> {
    sample_count(times, motion, frequency)?;
    Some(fit_harmonics_of(times, motion, frequency))
}

fn sample_count(times: &[f64], motion: &[f64], frequency: f64) -> Option<f64> {
    (!times.is_empty() && times.len() == motion.len() && frequency.is_finite() && frequency > 0.0)
        .then_some(times.len() as f64)
}

/// A stored curve is taken along with a discarded detected period
/// ([`PeriodicErrorEstimator::take_discarded_period`]) when the periods differ by at most this
/// share; a weak period is dropped only for another one farther away.
pub const DISCARD_DIFFERENCE: f64 = 0.02;

/// A stored curve is restored with a period set in seconds when the two periods differ by at
/// most this many worm turns per turn of the RA axis: over a full axis turn its phase then moves
/// by at most 18°.
pub const SAME_PERIOD_TURNS: f64 = 0.05;

// the period is Sidereal.DaySeconds / teeth, exactly: one worm turn moves the gear by one tooth
const PARAMETERS: usize = 2 + 2 * HARMONICS;

// a typical worm period (180 teeth: 478.7 s): the progress of a detection that has no period yet
const TYPICAL_PERIOD_SECONDS: f64 = 480.0;

// a restored curve counts as known to a quarter of its amplitude, and at least to this (RA-axis
// arcsec per coefficient), so that the live fit can still move a small or zero curve
const RESTORED_UNCERTAINTY_SHARE: f64 = 0.25;
const MIN_RESTORED_UNCERTAINTY_ARCSEC: f64 = 0.1;

// detection: cycles of data needed, how often it runs, and when the tooth count is unambiguous
const DETECT_CYCLES: f64 = 2.0;
const DETECT_EVERY_SECONDS: f64 = 60.0;
const REFINE_EVERY_SECONDS: f64 = 300.0;
const SNAP_SIGMA_TEETH: f64 = 0.12;

// the tooth count also needs the last refinements (5 min apart) all this close to the same whole
// number: the σ is too optimistic on the reconstructed open-loop motion, whose estimates can stay
// 0.3 teeth off for an hour
const SNAP_AGREEMENT: usize = 3;
const SNAP_TOLERANCE: f64 = 0.2;

// the samples: at most MAX_SAMPLES; frames closer than MIN_SAMPLE_SECONDS are averaged into one,
// so that the store holds more than ACCEPT_PARTS cycles of the longest period at any frame rate
const MAX_SAMPLES: usize = 6000;
const MIN_SAMPLE_SECONDS: f64 = (ACCEPT_PARTS + 1) as f64 * MAX_PERIOD_SECONDS / MAX_SAMPLES as f64;

// samples of the full period search (the refinement near a held period uses the whole stability
// run): about an hour of guiding, and at least two and a half cycles of the longest period
const SEARCH_SAMPLES: usize = 1500;
const MIN_SEARCH_SECONDS: f64 = 2.5 * MAX_PERIOD_SECONDS;

// significance of the fitted fundamental (in standard deviations) and the data it needs
const SIGNIFICANCE_SIGMAS: f64 = 3.0;

// a periodogram peak this far above the median of the searched range is a candidate, the
// strongest few are tried
const PEAK_FACTOR: f64 = 8.0;
const MAX_CANDIDATES: usize = 5;

// Stability test (see the C# source for the reasoning): parts of one cycle each, 2 to 6.
const PART_SIGMAS: f64 = 2.5;
const MAX_PARTS: i32 = 6;
const MIN_PART_CYCLES: f64 = 1.0;
const ACCEPT_PARTS: i32 = 5;
const PART_AMPLITUDE_RATIO: f64 = 2.0;
const PART_PHASE_DEGREES: f64 = 45.0;
const PART_DIFFERENCE_SIGMAS: f64 = 3.0;

// a held period: kept while its parts stay above 2 standard errors, dropped after two failed
// checks in a row
const KEEP_PART_SIGMAS: f64 = 2.0;
const DROP_AFTER_FAILURES: i32 = 2;

// Euler–Mascheroni constant: E[ln P] of a periodogram ordinate of noise lies this far below the
// ln of its level (P/level ~ χ²₂/2)
#[allow(
    clippy::approx_constant,
    reason = "retain the pinned estimator's precise literal"
)]
const EULER_GAMMA: f64 = 0.577_215_664_901_532_9;

// keep searching: the full range again this often while a detected period is held; another
// stable period takes over when its harmonic power is at least this much larger
const SEARCH_EVERY_SECONDS: f64 = 600.0;
const SWITCH_POWER: f64 = 1.5;

// a stability run ends at an axis jump beyond the time that passed, or at a flip; frames more
// than LONG_GAP_SECONDS apart start a new level
const AXIS_JUMP_SECONDS: f64 = 10.0;
const LONG_GAP_SECONDS: f64 = 60.0;

// too small to matter (is_negligible)
const NEGLIGIBLE_STEP: f64 = 0.15;
const NEGLIGIBLE_LEAVE: f64 = 1.5;
const NEGLIGIBLE_SEEING_FRAMES: usize = 100;

// most the level and the drift of the fit may wander per frame, relative to the seeing variance
const LEVEL_NOISE_CAP: f64 = 0.01;
const DRIFT_NOISE_CAP: f64 = 1e-10;

thread_local! {
    // sample × frequency evaluations of the detection on this thread (for the tests)
    static EVALUATIONS: Cell<i64> = const { Cell::new(0) };
}

fn add_evaluations(n: i64) {
    EVALUATIONS.with(|e| e.set(e.get() + n));
}

/// Periodic error of the RA drive learned from the open-loop RA motion (C#
/// `PeriodicErrorEstimator`): the worm period (from the tooth count, or detected), and a fit of
/// fundamental + 2 harmonics against the worm angle.
///
/// The C# drives its period search and stability tests through an `IEnumerator<bool>` coroutine;
/// here it is a resumable state machine with the same yield points, one step per
/// [`observe`](Self::observe), so a period is adopted on the same frame as in C#.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "phase detection, fit validity and restore tracking are independent states"
)]
pub struct PeriodicErrorEstimator {
    samples: Vec<Sample>,
    x: [f64; PARAMETERS],
    p: [[f64; PARAMETERS]; PARAMETERS],
    notes: Vec<String>,
    recent_teeth: Vec<f64>,
    configured_teeth: Option<i32>,
    configured_period: Option<f64>,
    period: Option<f64>,
    teeth: Option<i32>,
    period_sigma: f64,
    fit_active: bool,
    stable: bool,
    verified: bool,
    unstable_noted: bool,
    fit_significant: bool,
    restored: bool,
    cycles: f64,
    restored_cycles: f64,
    last_phase: Option<f64>,
    segment_start: bool,
    guiding_run_start: bool,
    segment_origin: f64,
    segment: i32,
    run: i32,
    run_start: usize,
    run_covered: f64,
    last_time: Option<f64>,
    last_tau: f64,
    open_loop_px: f64,
    time_origin: Option<f64>,
    hour_angle_mode: Option<bool>,
    last_pier_side: PierSide,
    next_detect: f64,
    next_search: f64,
    next_size_check: f64,
    next_rejection_note: f64,
    failed_checks: i32,
    discarded_period: Option<f64>,
    weak_period: Option<f64>,
    job: Option<Box<DetectJob>>,
    last_scale: f64,
    axis_units: bool,
    is_significant: bool,
    is_negligible: bool,
    size_ratio: f64,
}

impl PeriodicErrorEstimator {
    /// A new estimator; `teeth` is the worm's tooth count when known (`None` or 0 = detect).
    #[must_use]
    pub fn new(teeth: Option<i32>) -> Self {
        let mut estimator = Self {
            samples: Vec::new(),
            x: [0.0; PARAMETERS],
            p: [[0.0; PARAMETERS]; PARAMETERS],
            notes: Vec::new(),
            recent_teeth: Vec::new(),
            configured_teeth: None,
            configured_period: None,
            period: None,
            teeth: None,
            period_sigma: f64::INFINITY,
            fit_active: false,
            stable: false,
            verified: false,
            unstable_noted: false,
            fit_significant: false,
            restored: false,
            cycles: 0.0,
            restored_cycles: 0.0,
            last_phase: None,
            segment_start: true,
            guiding_run_start: false,
            segment_origin: 0.0,
            segment: 0,
            run: 0,
            run_start: 0,
            run_covered: 0.0,
            last_time: None,
            last_tau: 0.0,
            open_loop_px: 0.0,
            time_origin: None,
            hour_angle_mode: None,
            last_pier_side: PierSide::Unknown,
            next_detect: f64::NEG_INFINITY,
            next_search: f64::NEG_INFINITY,
            next_size_check: f64::NEG_INFINITY,
            next_rejection_note: f64::NEG_INFINITY,
            failed_checks: 0,
            discarded_period: None,
            weak_period: None,
            job: None,
            last_scale: 1.0,
            axis_units: false,
            is_significant: false,
            is_negligible: false,
            size_ratio: f64::NAN,
        };
        estimator.set_teeth(teeth);
        estimator
    }

    /// Why a stored model can't be used, `None` when it can (C# static `Invalid`).
    #[must_use]
    pub fn invalid(model: &PeriodicErrorModel) -> Option<String> {
        model.invalid_reason()
    }

    /// Worm tooth count, `None` while not known exactly (C# `Teeth`; addition to the contract).
    #[must_use]
    pub fn teeth(&self) -> Option<i32> {
        self.teeth
    }

    /// True when the period is the worm's and not detected: from a tooth count (set, snapped or
    /// restored with it) or set in seconds (C# `PeriodFixed`; addition to the contract).
    #[must_use]
    pub fn period_fixed(&self) -> bool {
        self.teeth.is_some() || self.configured_period.is_some()
    }

    /// True while the curve is stable like a mechanical periodic error (C# internal `IsStable`;
    /// addition to the contract).
    #[must_use]
    pub fn is_stable(&self) -> bool {
        self.stable
    }

    /// The last size check's steepest change of the curve per frame over the seeing σ (NaN
    /// before one; C# internal `SizeRatio`; addition to the contract).
    #[must_use]
    pub fn size_ratio(&self) -> f64 {
        self.size_ratio
    }

    /// Sample × frequency evaluations of the detection on this thread so far (C# internal static
    /// `Evaluations`; addition to the contract).
    #[must_use]
    pub fn evaluations() -> i64 {
        EVALUATIONS.with(Cell::get)
    }

    /// Semi-amplitude of the fundamental in the fit's units, RA-axis arcsec or px (C#
    /// `Amplitude`; addition to the contract).
    #[must_use]
    pub fn amplitude(&self) -> f64 {
        (self.x[2] * self.x[2] + self.x[3] * self.x[3]).sqrt()
    }

    /// True while the fit works in RA-axis arcseconds (C# `AxisUnits`; addition).
    #[must_use]
    pub fn axis_units(&self) -> bool {
        self.axis_units
    }

    /// Axis arcsec per guide pixel of the last frame, 1 without scale (C# `Scale`; addition).
    #[must_use]
    pub fn scale(&self) -> f64 {
        self.last_scale
    }

    /// Worm cycles of data behind the fit, including a restored model's (C# `Cycles`; addition).
    #[must_use]
    pub fn cycles(&self) -> f64 {
        self.cycles + self.restored_cycles
    }

    /// Learning progress 0 … 1 from the data of the current stability run (C# `Progress`;
    /// addition).
    #[must_use]
    pub fn progress(&self) -> f64 {
        if self.is_significant {
            return 1.0;
        }
        if let Some(per) = self.period
            && self.fit_active
        {
            // a curve not (yet) stable: the two cycles of its stability test; then the first
            // cycle of the fit
            return clamp(
                if self.stable {
                    self.cycles() / MIN_PART_CYCLES
                } else {
                    self.run_covered / (2.0 * MIN_PART_CYCLES * per)
                },
                0.0,
                0.99,
            );
        }
        // the data a detected period needs in this stability run, for a worm of a typical period
        clamp(
            self.run_covered / (f64::from(ACCEPT_PARTS) * MIN_PART_CYCLES * TYPICAL_PERIOD_SECONDS),
            0.0,
            0.99,
        )
    }

    /// The tooth count of the setting (`None` or 0 = detect). A different one forgets everything
    /// learned (C# `SetTeeth`; addition).
    pub fn set_teeth(&mut self, teeth: Option<i32>) {
        self.set_worm(teeth, None);
    }

    /// The worm of the setting: its tooth count, else its period in seconds
    /// ([`MIN_PERIOD_SECONDS`] … [`MAX_PERIOD_SECONDS`]); neither = detect. A different one
    /// forgets everything learned.
    pub fn set_worm(&mut self, teeth: Option<i32>, period_s: Option<f64>) {
        let value = teeth.filter(|&n| n > 0);
        let seconds = if value.is_none() {
            period_s.filter(|&s| (MIN_PERIOD_SECONDS..=MAX_PERIOD_SECONDS).contains(&s))
        } else {
            None
        };
        if value == self.configured_teeth
            && seconds == self.configured_period
            && (self.period.is_some() || (value.is_none() && seconds.is_none()))
        {
            return;
        }
        self.configured_teeth = value;
        self.configured_period = seconds;
        self.forget();
    }

    /// Forgets the period (unless set) and the fitted curve.
    pub fn forget(&mut self) {
        self.clear_samples();
        self.teeth = self.configured_teeth;
        self.period = match self.configured_teeth {
            Some(n) => Some(DAY_SECONDS / f64::from(n)),
            None => self.configured_period,
        };
        self.period_sigma = if self.period.is_none() {
            f64::INFINITY
        } else {
            0.0
        };
        self.fit_active = self.period.is_some();
        self.stable = false;
        self.verified = false;
        self.unstable_noted = false;
        self.restored = false;
        self.restored_cycles = 0.0;
        self.cycles = 0.0;
        self.fit_significant = false;
        self.is_significant = false;
        self.is_negligible = false;
        self.last_phase = None;
        self.next_detect = f64::NEG_INFINITY;
        self.next_search = f64::NEG_INFINITY;
        self.next_size_check = f64::NEG_INFINITY;
        self.next_rejection_note = f64::NEG_INFINITY;
        self.failed_checks = 0;
        self.discarded_period = None;
        self.weak_period = None;
        self.size_ratio = f64::NAN;
        self.recent_teeth.clear();
        self.reset_fit();
    }

    /// Starts from a stored model (ignored when the tooth count or the period of the setting
    /// differs). The curve counts as known, with an uncertainty of a quarter of its amplitude.
    pub fn restore(&mut self, m: &PeriodicErrorModel) -> bool {
        if let Some(why) = Self::invalid(m) {
            self.note(format!("stored periodic error model discarded: {why}"));
            return false;
        }

        // a curve stored with the period in seconds also fits the tooth count of that period
        if let Some(n) = self.configured_teeth
            && m.teeth != Some(n)
            && (m.teeth.is_some()
                || (f64::from(n) - DAY_SECONDS / m.period_seconds).abs() > SAME_PERIOD_TURNS)
        {
            return false;
        }

        // the curve's phase is against the worm angle, which a different period turns
        // differently over the sky
        if let Some(set) = self.configured_period
            && (DAY_SECONDS / set - DAY_SECONDS / m.period_seconds).abs() > SAME_PERIOD_TURNS
        {
            return false;
        }

        self.forget();
        // a set worm keeps its own tooth count and period
        if self.configured_teeth.is_none() && self.configured_period.is_none() {
            self.teeth = m.teeth;
            let period = match m.teeth {
                Some(t) => DAY_SECONDS / f64::from(t),
                None => m.period_seconds,
            };
            self.period = Some(period);
            self.period_sigma = if m.teeth.is_none() {
                period * 1e-3
            } else {
                0.0
            };
        }

        self.fit_active = true;
        self.reset_fit();
        let prior = max(
            RESTORED_UNCERTAINTY_SHARE * m.amplitude_arcsec(),
            MIN_RESTORED_UNCERTAINTY_ARCSEC,
        );
        for k in 0..HARMONICS {
            self.x[2 + 2 * k] = m.sin[k];
            self.x[3 + 2 * k] = m.cos[k];
            self.p[2 + 2 * k][2 + 2 * k] = prior * prior;
            self.p[3 + 2 * k][3 + 2 * k] = prior * prior;
        }

        self.restored = true;
        self.stable = true;
        self.restored_cycles = m.cycles;
        self.axis_units = true;
        self.update_significance();
        let text = format!(
            "periodic error model restored: {} from {} cycles learned {}",
            self.describe(),
            fmt(m.cycles, 1),
            m.learned_at.strftime("%Y-%m-%d")
        );
        self.note(text);
        true
    }

    /// The model to store: only a significant fit in RA-axis arcseconds against the hour angle
    /// that passed the stability test on this session's data.
    #[must_use]
    pub fn model_for_storage(&self, now: Timestamp) -> Option<PeriodicErrorModel> {
        if !self.is_significant
            || !self.verified
            || !self.axis_units
            || self.hour_angle_mode != Some(true)
        {
            return None;
        }
        let per = self.period?;
        Some(PeriodicErrorModel {
            teeth: self.teeth,
            period_seconds: per,
            sin: (0..HARMONICS)
                .map(|k| round_digits(self.x[2 + 2 * k], 4))
                .collect(),
            cos: (0..HARMONICS)
                .map(|k| round_digits(self.x[3 + 2 * k], 4))
                .collect(),
            cycles: round_digits(self.cycles(), 1),
            learned_at: now,
        })
    }

    /// The period (s) of a detected curve that no longer holds since the last call, else `None`:
    /// a stored model with that period is to be discarded. Never a known tooth count.
    pub fn take_discarded_period(&mut self) -> Option<f64> {
        self.discarded_period.take()
    }

    /// A new guiding run (new lock position): level and drift start over, the curve stays.
    pub fn start_segment(&mut self) {
        self.segment_start = true;
        self.guiding_run_start = true;
    }

    /// The lock position moved by `px` (dither): the open-loop motion stays continuous.
    pub fn dithered(&mut self, px: f64) {
        if px.is_finite() {
            self.open_loop_px += px;
        }
    }

    /// A correction that went out (px, the amount by which a positive offset is reduced).
    pub fn correction_applied(&mut self, px: f64) {
        if px.is_finite() {
            self.open_loop_px += px;
        }
    }

    /// One measured offset (px); advances the state machine by one step. `learn` false
    /// (settling, a jump) only keeps the open-loop motion continuous. The variances (px²) come
    /// from the filter bank; `noise_factor` (C# default 1) is this frame's extra measurement
    /// noise.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "keeps the per-observation state transitions and their pinned order together"
    )]
    pub fn observe(
        &mut self,
        time: f64,
        offset_px: f64,
        ctx: &PeriodicErrorContext,
        learn: bool,
        seeing_px2: f64,
        wander_px2: f64,
        drift_px2: f64,
        noise_factor: f64,
    ) {
        let hour_angle = ctx.axis_hours.is_some();
        if let Some(mode) = self.hour_angle_mode
            && mode != hour_angle
        {
            // the phase reference changed (mount connected or lost): the fitted phase no longer
            // applies
            self.note(
                if hour_angle {
                    "periodic error phase now from the hour angle: curve re-learned"
                } else {
                    "periodic error phase now from the time (no mount information): curve re-learned"
                }
                .to_owned(),
            );
            self.re_estimate_phase();
            self.clear_samples();
        }

        if self.restored && !hour_angle {
            // a stored curve is phased against the hour angle: without mount information only
            // its period holds
            self.note(
                "stored periodic error curve not usable without mount information: phase re-learned from the time"
                    .to_owned(),
            );
            self.re_estimate_phase();
        }

        self.hour_angle_mode = Some(hour_angle);
        if ctx.pier_side != self.last_pier_side
            && self.last_pier_side != PierSide::Unknown
            && ctx.pier_side != PierSide::Unknown
        {
            self.on_flip();
        }

        if ctx.pier_side != PierSide::Unknown {
            self.last_pier_side = ctx.pier_side;
        }

        let (scale, units) = axis_scale(ctx);
        if units != self.axis_units && (self.fit_active || !self.samples.is_empty()) {
            // px ↔ arcsec: start the fit and the samples over in the new units
            self.clear_samples();
            if self.restored {
                self.note(
                    "stored periodic error curve not usable without pixel scale and declination: learned anew"
                        .to_owned(),
                );
                self.forget();
            } else {
                self.reset_fit();
                self.stable &= !self.period_fixed();
                self.verified &= !self.period_fixed();
            }
        }

        self.axis_units = units;
        self.last_scale = scale;
        if self.time_origin.is_none() {
            self.time_origin = Some(time);
        }
        let tau = self.tau(time, ctx);
        let u = (offset_px + self.open_loop_px) * scale;
        self.next_run(time, tau, hour_angle);
        if self.segment_start {
            self.segment_start = false;
            self.segment += 1;
            self.segment_origin = tau;
            self.start_level(u, tau);
        }

        if !learn {
            return;
        }

        let r = max(seeing_px2 * noise_factor, 1e-4) * scale * scale;
        if let Some(per) = self.period
            && self.fit_active
        {
            let phase = 2.0 * PI * tau / per;
            if let Some(lp) = self.last_phase
                && phase > lp
            {
                self.cycles += min(phase - lp, 1.0) / (2.0 * PI);
            }

            self.last_phase = Some(phase);
            let frame_seconds = self.frame_seconds();
            self.fit_step(
                tau,
                u,
                r,
                min(wander_px2 * scale * scale, LEVEL_NOISE_CAP * r),
                min(drift_px2 * scale * scale, DRIFT_NOISE_CAP * r),
                per,
                frame_seconds,
            );
            self.update_significance();
        }

        self.store(
            tau,
            u,
            r,
            max(seeing_px2, 1e-4) * scale * scale,
            ctx.pier_side,
        );

        // a detected period is refined, checked and searched on; the curve of a known tooth
        // count (set, snapped or restored with it) or of a period set in seconds only checked.
        // One step per frame. The C# `CheckCurve` coroutine never yields: it runs to its end in
        // its first step.
        let mut started_check = false;
        if self.job.is_none() && tau >= self.next_detect {
            if self.period_fixed() {
                started_check = true;
            } else {
                self.job = Some(Box::new(DetectJob::new(tau)));
            }
        }

        if started_check {
            self.check_curve(tau);
        } else if let Some(mut job) = self.job.take()
            && job.step(self)
        {
            self.job = Some(job);
        }

        self.update_negligible(tau);
    }

    /// Periodic error in px at `time` (0 without a period).
    #[must_use]
    pub fn predict_px(&self, time: f64, ctx: &PeriodicErrorContext) -> f64 {
        let Some(per) = self.period else {
            return 0.0;
        };
        if !self.fit_active {
            return 0.0;
        }
        let (scale, _) = axis_scale(ctx);
        let tau = self.tau(time, ctx);
        self.curve(2.0 * PI * tau / per) / scale
    }

    /// Snapshot for the UI (amplitude on the sky at the declination of `ctx`).
    #[must_use]
    pub fn state(
        &self,
        phase: PeriodicErrorPhase,
        weight: f64,
        ctx: Option<&PeriodicErrorContext>,
    ) -> PeriodicErrorState {
        let mut amplitude = None;
        let mut arcsec = false;
        if self.fit_active && self.amplitude() > 0.0 {
            if self.axis_units
                && let Some(dec) = ctx.and_then(|c| c.declination_deg)
            {
                amplitude = Some(self.amplitude() * (dec * PI / 180.0).cos());
                arcsec = true;
            } else {
                amplitude = Some(if self.axis_units {
                    self.amplitude() / self.last_scale
                } else {
                    self.amplitude()
                });
            }
        }

        PeriodicErrorState {
            phase,
            progress: self.progress(),
            period_seconds: self.period,
            teeth: self.teeth,
            amplitude,
            amplitude_in_arcsec: arcsec,
            weight,
            stable: self.stable,
        }
    }

    /// True when the fitted curve can be trusted: its fundamental stands out from its
    /// uncertainty, and the curve passed the stability test (a restored one until it fails it).
    #[must_use]
    pub fn is_significant(&self) -> bool {
        self.is_significant
    }

    /// True when the curve is too small to matter at this frame rate and seeing.
    #[must_use]
    pub fn is_negligible(&self) -> bool {
        self.is_negligible
    }

    /// Worm period in seconds of tracking, `None` while unknown.
    #[must_use]
    pub fn period_seconds(&self) -> Option<f64> {
        self.period
    }

    /// Short description for the log.
    #[must_use]
    pub fn describe(&self) -> String {
        let Some(per) = self.period else {
            return "no period yet".to_owned();
        };

        // a tooth count only for a worm: set, or snapped from a stable period
        let unit = if self.axis_units {
            "″ (RA axis)"
        } else {
            " px"
        };
        let t = match self.teeth {
            Some(n) => format!("{n} teeth"),
            None => format!("{} min", fmt(per / 60.0, 1)),
        };
        let a: Vec<f64> = (0..HARMONICS)
            .map(|k| {
                (self.x[2 + 2 * k] * self.x[2 + 2 * k] + self.x[3 + 2 * k] * self.x[3 + 2 * k])
                    .sqrt()
            })
            .collect();
        let significance = if self.is_significant {
            "significant"
        } else if self.fit_significant {
            "not stable"
        } else {
            "not significant"
        };
        format!(
            "period {} s ({t}), ±{}/{}/{}{unit}, {} cycles, {significance}{}",
            fmt(per, 1),
            fmt(a[0], 2),
            fmt(a[1], 2),
            fmt(a[2], 2),
            fmt(self.cycles(), 1),
            if self.is_negligible {
                ", small against the seeing"
            } else {
                ""
            }
        )
    }

    /// Notes since the last call.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    // phase variable in tracking seconds: the RA axis angle, or the time since the first frame
    fn tau(&self, time: f64, ctx: &PeriodicErrorContext) -> f64 {
        match ctx.axis_hours {
            Some(h) => h * HOUR_SECONDS,
            None => time - self.time_origin.unwrap_or(time),
        }
    }

    fn curve(&self, phase: f64) -> f64 {
        let mut v = 0.0;
        for k in 0..HARMONICS {
            let a = (k + 1) as f64 * phase;
            v += self.x[2 + 2 * k] * a.sin() + self.x[3 + 2 * k] * a.cos();
        }
        v
    }

    fn reset_fit(&mut self) {
        self.x = [0.0; PARAMETERS];
        self.p = [[0.0; PARAMETERS]; PARAMETERS];
        self.p[0][0] = 1e6;
        self.p[1][1] = 1e-2;

        // about ±15 px of periodic error before any data (in the fit's units)
        for i in 2..PARAMETERS {
            self.p[i][i] = 225.0 * self.last_scale * self.last_scale;
        }

        self.cycles = 0.0;
        self.last_phase = None;
        self.fit_significant = false;
        self.is_significant = false;
        self.segment_start = true;
    }

    // no samples: a stability run starts with the next one, a search in progress is abandoned
    fn clear_samples(&mut self) {
        self.samples.clear();
        self.job = None;
        self.last_time = None;
        self.start_run();
    }

    // a new stability run (and guiding run for the fit's level): nothing of it yet
    fn start_run(&mut self) {
        self.run += 1;
        self.run_covered = 0.0;
        self.segment_start = true;
    }

    // A slew or a sync or, without the axis angle, a new guiding run starts a new stability run;
    // a long gap only a new level
    fn next_run(&mut self, time: f64, tau: f64, hour_angle: bool) {
        if let Some(previous) = self.last_time {
            let dt = time - previous;
            let jump = if hour_angle {
                (tau - self.last_tau - dt).abs() > AXIS_JUMP_SECONDS
            } else {
                self.guiding_run_start
            };
            if jump {
                self.start_run();
            } else if dt > LONG_GAP_SECONDS {
                self.segment_start = true;
            }
        }

        self.guiding_run_start = false;
        self.last_time = Some(time);
        self.last_tau = tau;
    }

    // A learning frame into the samples: averaged into the last one while closer than
    // MIN_SAMPLE_SECONDS to its first frame (same guiding run), else a new one
    fn store(&mut self, tau: f64, u: f64, r: f64, seeing: f64, side: PierSide) {
        if let Some(last) = self.samples.last_mut()
            && last.run == self.run
            && last.segment == self.segment
            && tau > last.start
            && tau - last.start < MIN_SAMPLE_SECONDS
        {
            let n = last.frames;
            let nf = f64::from(n);
            let n1 = f64::from(n + 1);
            last.tau = (last.tau * nf + tau) / n1;
            last.u = (last.u * nf + u) / n1;
            last.r = (last.r * nf + r) / n1;
            last.seeing = (last.seeing * nf + seeing) / n1;
            last.frames = n + 1;
            return;
        }

        match self.samples.last() {
            Some(last) if last.run == self.run => {
                let dt = tau - last.tau;
                if last.segment == self.segment && dt > 0.0 && dt <= LONG_GAP_SECONDS {
                    self.run_covered += dt;
                }
            }
            _ => self.run_start = self.samples.len(),
        }

        self.samples.push(Sample {
            tau,
            u,
            r,
            seeing,
            start: tau,
            frames: 1,
            segment: self.segment,
            run: self.run,
            side,
        });
        if self.samples.len() > MAX_SAMPLES {
            let k = self.samples.len() - MAX_SAMPLES;
            self.samples.drain(0..k);
            self.run_start = self.run_start.saturating_sub(k);
        }
    }

    // a new level (and drift) for a new guiding run: uncorrelated with the curve, which stays
    fn start_level(&mut self, u: f64, tau: f64) {
        let curve = match self.period {
            Some(per) if self.fit_active => self.curve(2.0 * PI * tau / per),
            _ => 0.0,
        };
        for i in 0..PARAMETERS {
            self.p[0][i] = 0.0;
            self.p[i][0] = 0.0;
            self.p[1][i] = 0.0;
            self.p[i][1] = 0.0;
        }

        self.x[0] = u - curve;
        self.x[1] = 0.0;
        self.p[0][0] = 1e6;
        self.p[1][1] = 1e-2;
    }

    // one Kalman step of the parameters: level and drift follow the mount's wander, the
    // harmonics wander slowly
    #[allow(
        clippy::too_many_arguments,
        reason = "mirrors the C# FitStep signature"
    )]
    fn fit_step(
        &mut self,
        tau: f64,
        u: f64,
        r: f64,
        q_level: f64,
        q_drift: f64,
        per: f64,
        step_seconds: f64,
    ) {
        let frames_per_cycle = max(per / max(step_seconds, 0.5), 10.0);
        let scale_ref = max(self.amplitude(), r.sqrt());
        let q_curve = 0.01 * scale_ref * scale_ref / frames_per_cycle;
        self.p[0][0] += max(q_level, 1e-8);
        self.p[1][1] += max(q_drift, 1e-12);
        for i in 2..PARAMETERS {
            self.p[i][i] += q_curve;
        }

        let mut h = [0.0; PARAMETERS];
        let mut ph = [0.0; PARAMETERS];
        h[0] = 1.0;
        h[1] = tau - self.segment_origin;
        phasors(&mut h, 2, 1.0 / per, tau);
        for i in 0..PARAMETERS {
            let mut v = 0.0;
            for j in 0..PARAMETERS {
                v += self.p[i][j] * h[j];
            }
            ph[i] = v;
        }

        let mut s = r;
        let mut predicted = 0.0;
        for i in 0..PARAMETERS {
            s += h[i] * ph[i];
            predicted += h[i] * self.x[i];
        }

        let nu = u - predicted;
        for i in 0..PARAMETERS {
            self.x[i] += ph[i] / s * nu;
        }

        for i in 0..PARAMETERS {
            for j in 0..PARAMETERS {
                self.p[i][j] -= ph[i] * ph[j] / s;
            }
        }
    }

    // typical time between frames (tracking seconds): over the last samples
    fn frame_seconds(&self) -> f64 {
        let n = self.samples.len();
        if n < 2 {
            return 2.0;
        }

        let k = (n - 1).min(20);
        let mut frames = 0;
        for i in n - k..n {
            frames += self.samples[i].frames;
        }

        let dt = (self.samples[n - 1].tau - self.samples[n - 1 - k].tau) / f64::from(frames);
        if dt > 0.0 { dt } else { 2.0 }
    }

    fn update_significance(&mut self) {
        let a1 = (self.x[2] * self.x[2] + self.x[3] * self.x[3]).sqrt();
        if a1 <= 0.0 || !self.fit_active {
            self.fit_significant = false;
            self.is_significant = false;
            return;
        }

        let var = (self.x[2] * self.x[2] * self.p[2][2]
            + self.x[3] * self.x[3] * self.p[3][3]
            + 2.0 * self.x[2] * self.x[3] * self.p[2][3])
            / (a1 * a1);
        let covered = self.restored || self.cycles() >= 1.0;
        self.fit_significant = covered && a1 > SIGNIFICANCE_SIGMAS * max(var, 0.0).sqrt();
        self.is_significant = self.fit_significant && self.stable;
    }

    // a flip turns the axis by 180°: exact with a known tooth count, else the phase is learned
    // anew; either way a new stability run
    fn on_flip(&mut self) {
        self.start_run();
        if self.teeth.is_some() {
            self.note(
                "meridian flip: periodic error phase follows from the tooth count".to_owned(),
            );
            return;
        }

        self.note(
            "meridian flip without a known tooth count: periodic error phase re-learned, prediction paused"
                .to_owned(),
        );
        self.re_estimate_phase();
    }

    // keeps the period and the size of the curve, but not its phase
    fn re_estimate_phase(&mut self) {
        let a = max(self.amplitude(), 0.5 * self.last_scale);
        for i in 2..PARAMETERS {
            for j in 0..PARAMETERS {
                self.p[i][j] = 0.0;
                self.p[j][i] = 0.0;
            }
            self.p[i][i] = a * a;
        }

        self.restored = false;
        self.restored_cycles = 0.0;
        self.cycles = 0.0;
        self.last_phase = None;
        self.fit_significant = false;
        self.is_significant = false;

        // a detected period stays held; the curve of a set or known period is checked again
        if self.period_fixed() {
            self.stable = false;
            self.verified = false;
            self.unstable_noted = false;
        }
    }

    // the samples of the full search: with an uncertain tooth count only those of the current
    // pier side
    fn current_side(&self) -> Vec<Sample> {
        if self.teeth.is_none() && self.last_pier_side != PierSide::Unknown {
            self.samples
                .iter()
                .filter(|s| s.side == self.last_pier_side || s.side == PierSide::Unknown)
                .copied()
                .collect()
        } else {
            self.samples.clone()
        }
    }

    // the samples of the current stability run
    fn current_run(&self) -> Vec<Sample> {
        match self.samples.last() {
            Some(last) if last.run == self.run => self.samples[self.run_start..].to_vec(),
            _ => Vec::new(),
        }
    }

    // the curve of a known tooth count (set, snapped, restored) or of a period set in seconds:
    // counts only once it passes the stability test on the stability run (C# `CheckCurve`, a
    // coroutine without a yield)
    fn check_curve(&mut self, tau: f64) {
        self.next_detect = tau + DETECT_EVERY_SECONDS;
        let data = self.current_run();
        let Some(per) = self.period else {
            return;
        };
        if data.len() < 100 {
            return;
        }

        let check = self.stability(
            &prepare(&data),
            1.0 / per,
            if self.stable {
                KEEP_PART_SIGMAS
            } else {
                PART_SIGMAS
            },
            2,
        );
        if check.verdict == StabilityVerdict::Undecided {
            return;
        }

        self.next_detect = tau + REFINE_EVERY_SECONDS;
        let was_stable = self.stable;
        if check.verdict == StabilityVerdict::Stable {
            self.failed_checks = 0;
            self.stable = true;
            self.verified = true;
            self.unstable_noted = false;
        } else if !self.stable {
            self.failed_checks = 0;
            self.stable = false;
        } else {
            // `++failedChecks >= DropAfterFailures`, evaluated only for a stable curve
            self.failed_checks += 1;
            if self.failed_checks >= DROP_AFTER_FAILURES {
                self.failed_checks = 0;
                self.stable = false;
            }
        }

        self.update_significance();
        if self.stable && !was_stable {
            self.note(format!("periodic error curve stable: {}", check.text));
        } else if !self.stable && !self.unstable_noted {
            self.unstable_noted = true;
            let text = format!(
                "periodic error curve {} stable ({}): not applied; {}",
                if was_stable { "no longer" } else { "not" },
                check.text,
                self.describe()
            );
            self.note(text);
        }
    }

    // the refinement near the held period over the stability run, none when it has no peak
    // there that stands out
    fn refine(&self, data: &Series, held: f64) -> Option<DetectedPeriod> {
        let (t, y) = (&data.t, &data.y);
        let span = data.span();
        let f0 = 1.0 / held;
        let width = self.refine_width(held);
        let f_min = max(
            1.0 / min(MAX_PERIOD_SECONDS, span / DETECT_CYCLES),
            f0 - width,
        );
        let f_max = min(1.0 / MIN_PERIOD_SECONDS, f0 + width);
        if t.len() < 100 || span <= 0.0 || f_max <= f_min {
            return None;
        }

        let df = 1.0 / (6.0 * span);
        let count = ((f_max - f_min) / df).floor() as i32 + 1;
        let power = powers(t, y, f_min, df, count, HARMONICS);
        let best = index_of_max(&power);

        // highest at the edge of the window: the held one has no peak here
        if power[best] <= 0.0 || best == 0 || best == power.len() - 1 {
            return None;
        }

        let mut best_f = f_min + best as f64 * df;
        (best_f, _) = refine_peak(t, y, best_f - df, best_f + df);
        let fit = fit_harmonics_of(t, y, best_f);
        if fit.amplitudes[0] + fit.amplitudes[1] < 4.0 * fit.sigma * (2.0 / t.len() as f64).sqrt()
            || 1.0 / best_f > span / DETECT_CYCLES
        {
            return None;
        }

        Some(candidate(t, best_f, span, &fit))
    }

    // the refined period; a whole tooth count only when it is unambiguous and the period stable
    fn adopt(&mut self, refined: DetectedPeriod, stable: bool) {
        let previous = self.period;
        self.period = Some(refined.period);
        self.period_sigma = refined.sigma;
        let rounded = refined.teeth.round_ties_even() as i32;
        self.recent_teeth.push(refined.teeth);
        if self.recent_teeth.len() > SNAP_AGREEMENT {
            self.recent_teeth.remove(0);
        }

        let agreed = self.recent_teeth.len() == SNAP_AGREEMENT
            && self
                .recent_teeth
                .iter()
                .all(|e| (e - f64::from(rounded)).abs() <= SNAP_TOLERANCE);
        if stable && refined.sigma_teeth < SNAP_SIGMA_TEETH && agreed && rounded > 0 {
            self.teeth = Some(rounded);
            let period = DAY_SECONDS / f64::from(rounded);
            self.period = Some(period);
            self.period_sigma = 0.0;
            self.note(format!(
                "worm: {rounded} teeth (period {} s; {} ± {} teeth from {} min)",
                fmt(period, 1),
                fmt(refined.teeth, 2),
                fmt(refined.sigma_teeth, 2),
                fmt(refined.span / 60.0, 0)
            ));
        }

        let period = self.period.unwrap_or(refined.period);
        if previous.is_none_or(|prev| (period - prev).abs() > 1e-4 * prev) {
            self.fit_active = true;
            self.replay();
        }
    }

    // half-width (frequency) of the refinement around a held period: 3 σ, at least 2 %
    fn refine_width(&self, held: f64) -> f64 {
        max(3.0 * self.period_sigma / (held * held), 0.02 / held)
    }

    // a period found by the search: detected, or taking over from the held one
    fn accept(
        &mut self,
        candidate: DetectedPeriod,
        held: Option<f64>,
        power_ratio: f64,
        span: f64,
        tau: f64,
        why: &str,
    ) {
        if let Some(old) = held {
            self.note(format!(
                "periodic error period {} s replaced by {} ± {} s ({} min), {}× its harmonic power over the last {} min; stable: {why}",
                fmt(old, 1),
                fmt(candidate.period, 1),
                fmt(candidate.sigma, 1),
                fmt(candidate.period / 60.0, 1),
                fmt(power_ratio, 1),
                fmt(span / 60.0, 0)
            ));
            self.discarded_period = Some(old);
            self.teeth = None;
            self.restored = false;
            self.restored_cycles = 0.0;
            self.recent_teeth.clear();
        } else {
            self.note(format!(
                "periodic error period {} ± {} s ({} min) detected from {} min; stable: {why}",
                fmt(candidate.period, 1),
                fmt(candidate.sigma, 1),
                fmt(candidate.period / 60.0, 1),
                fmt(candidate.span / 60.0, 0)
            ));
            if let Some(weak) = self.weak_period
                && (candidate.period - weak).abs() > DISCARD_DIFFERENCE * weak
            {
                self.note(format!(
                    "periodic error period {} s, dropped earlier, gives way: its stored curve discarded",
                    fmt(weak, 1)
                ));
                self.discarded_period = Some(weak);
            }
        }

        self.weak_period = None;
        self.period = Some(candidate.period);
        self.period_sigma = candidate.sigma;
        self.stable = true;
        self.verified = true;
        self.recent_teeth.push(candidate.teeth);
        self.next_search = tau + SEARCH_EVERY_SECONDS;
        self.next_size_check = f64::NEG_INFINITY;
        self.failed_checks = 0;
        self.fit_active = true;
        self.replay();
    }

    // The held detected period stopped being stable: forgotten with its curve, the search
    // starts over
    fn drop_period(&mut self, held: f64, check: &StabilityResult, tau: f64) {
        let stored = if check.contradicted {
            "with a stored curve"
        } else {
            "(a stored curve is kept until another period is found)"
        };
        self.note(format!(
            "periodic error period {} s no longer stable ({}): forgotten {stored}, searching again",
            fmt(held, 1),
            check.text
        ));
        if check.contradicted {
            self.discarded_period = Some(held);
            self.weak_period = None;
        } else {
            self.weak_period = Some(held);
        }

        self.period = None;
        self.teeth = None;
        self.period_sigma = f64::INFINITY;
        self.fit_active = false;
        self.stable = false;
        self.verified = false;
        self.restored = false;
        self.restored_cycles = 0.0;
        self.recent_teeth.clear();
        self.reset_fit();

        // the samples stay one guiding run: no new level at the next frame
        self.segment_start = false;
        self.is_negligible = false;
        self.next_detect = tau + DETECT_EVERY_SECONDS;
        self.next_search = f64::NEG_INFINITY;
        self.next_size_check = f64::NEG_INFINITY;
        self.failed_checks = 0;
    }

    // Stability test of a period (1/f) on the detrended data: is it a mechanical periodic error,
    // which keeps its amplitude and its phase against the RA axis, or a wobble that comes and
    // goes?
    fn stability(
        &self,
        data: &Series,
        f: f64,
        part_sigmas: f64,
        min_parts: i32,
    ) -> StabilityResult {
        let t = &data.t;
        let span = data.span();
        let mut count = ((span * f / MIN_PART_CYCLES) as i32).min(MAX_PARTS);
        if count < min_parts || t.len() < 100 {
            return StabilityResult::new(StabilityVerdict::Undecided, "too little data", false);
        }

        // A check of a held curve takes fewer, longer parts when that keeps them from spanning
        // a pause
        let mut cuts = part_cuts(data, f, count);
        let mut fewer = count - 1;
        while min_parts < ACCEPT_PARTS && fewer >= min_parts && straddles(data, f, &cuts) {
            let other = part_cuts(data, f, fewer);
            if !straddles(data, f, &other) {
                (cuts, count) = (other, fewer);
            }
            fewer -= 1;
        }

        let y = unlevelled(data, f);
        let residual = fit_harmonics_of(t, &y, f).residual;
        let Some(noise) = noise_levels(t, &residual, f, span, span / f64::from(count)) else {
            return StabilityResult::new(StabilityVerdict::Undecided, "noise unknown", false);
        };

        let mut parts = Vec::new();
        for k in 0..count as usize {
            let Some(part) = fit_part(t, &y, &data.covered, cuts[k], cuts[k + 1], f, &noise) else {
                return StabilityResult::new(StabilityVerdict::Undecided, "parts too short", false);
            };
            parts.push(part);
        }

        let unit = if self.axis_units { "″" } else { " px" };
        let join =
            |g: &dyn Fn(&PartFit) -> String| parts.iter().map(g).collect::<Vec<_>>().join("/");
        let text = format!(
            "{count} parts ±{}{unit} (noise ±{}) at {}°",
            join(&|q| fmt(q.amplitude, 2)),
            join(&|q| fmt(q.amplitude_sigma, 2)),
            join(&|q| fmt(((q.phase * 180.0 / PI) % 360.0 + 360.0) % 360.0, 0)),
        );
        let mut why: Vec<&str> = Vec::new();
        if parts
            .iter()
            .any(|q| q.amplitude < part_sigmas * q.amplitude_sigma)
        {
            why.push("not significant in every part");
        }

        let mut contradicted = false;
        for i in 0..parts.len() {
            for j in i + 1..parts.len() {
                let (a, b) = (parts[i], parts[j]);
                let mut changes = false;
                let ratio = max(a.total, b.total) / max(min(a.total, b.total), 1e-12);
                if ratio > PART_AMPLITUDE_RATIO
                    && (a.total - b.total).abs()
                        > PART_DIFFERENCE_SIGMAS
                            * (a.total_sigma * a.total_sigma + b.total_sigma * b.total_sigma).sqrt()
                {
                    why.push("amplitude changes");
                    changes = true;
                }

                let d_phase = ieee_remainder(a.phase - b.phase, 2.0 * PI).abs();
                let tolerance = max(
                    PART_PHASE_DEGREES * PI / 180.0,
                    PART_DIFFERENCE_SIGMAS
                        * (a.phase_sigma * a.phase_sigma + b.phase_sigma * b.phase_sigma).sqrt(),
                );
                if d_phase > tolerance {
                    why.push("phase changes");
                    changes = true;
                }

                contradicted |= changes
                    && a.amplitude >= part_sigmas * a.amplitude_sigma
                    && b.amplitude >= part_sigmas * b.amplitude_sigma;
            }
        }

        if why.is_empty() {
            StabilityResult {
                verdict: StabilityVerdict::Stable,
                text,
                contradicted: false,
            }
        } else {
            let mut distinct: Vec<&str> = Vec::new();
            for w in why {
                if !distinct.contains(&w) {
                    distinct.push(w);
                }
            }
            StabilityResult {
                verdict: StabilityVerdict::Unstable,
                text: distinct.join(", ") + ": " + &text,
                contradicted,
            }
        }
    }

    // Too small to predict (see NEGLIGIBLE_STEP), judged on the recent data rather than on the
    // live fit
    fn update_negligible(&mut self, tau: f64) {
        let Some(per) = self.period.filter(|_| self.fit_active) else {
            self.is_negligible = false;
            self.size_ratio = f64::NAN;
            return;
        };

        if tau < self.next_size_check {
            return;
        }

        self.next_size_check = tau + REFINE_EVERY_SECONDS;
        let run = self.current_run();
        let data = recent(&run);
        if data.len() < 2 * PARAMETERS {
            return;
        }

        let series = prepare(data);
        let (t, y) = (&series.t, unlevelled(&series, 1.0 / per));
        let span = series.span();
        if span < per {
            // less than a cycle of this stability run: the last verdict stands
            return;
        }
        let Some((sol, cov)) = least_squares(t, &y, 0, t.len(), 1.0 / per) else {
            return;
        };

        let noise = noise_levels(
            t,
            &fit_harmonics_of(t, &y, 1.0 / per).residual,
            1.0 / per,
            span,
            span,
        );
        let mut curve = [0.0; 2 * HARMONICS];
        for k in 0..HARMONICS {
            let (s, c) = (2 + 2 * k, 3 + 2 * k);
            let a2 = sol[s] * sol[s] + sol[c] * sol[c];
            let noise2 = noise
                .as_ref()
                .map_or(0.0, |levels| (cov[s][s] + cov[c][c]) * levels[k]);
            let keep = if a2 > 0.0 {
                (max(a2 - noise2, 0.0) / a2).sqrt()
            } else {
                0.0
            };
            curve[2 * k] = keep * sol[s];
            curve[2 * k + 1] = keep * sol[c];
        }

        let n = data.len().min(NEGLIGIBLE_SEEING_FRAMES);
        let mut frames = 0;
        let mut r = 0.0;
        for sample in &data[data.len() - n..] {
            r += sample.seeing;
        }

        for sample in data {
            frames += sample.frames;
        }

        let sigma = (r / n as f64).sqrt();
        let frame = median_interval(t) * data.len() as f64 / f64::from(frames);
        let step = steepest_slope(&curve, per) * frame;
        let ratio = if sigma > 0.0 {
            step / sigma
        } else {
            f64::INFINITY
        };
        self.size_ratio = ratio;
        let negligible = ratio
            < if self.is_negligible {
                NEGLIGIBLE_LEAVE * NEGLIGIBLE_STEP
            } else {
                NEGLIGIBLE_STEP
            };
        if negligible == self.is_negligible {
            return;
        }

        self.is_negligible = negligible;
        let unit = if self.axis_units { "″" } else { " px" };
        let text = if negligible {
            format!(
                "periodic error small against the seeing (too small to predict unless it measurably helps): over the last {} min the curve changes by at most {}{unit} between frames ({} s), {} × the seeing σ {}{unit}; {}",
                fmt(span / 60.0, 0),
                fmt(step, 3),
                fmt(frame, 1),
                fmt(ratio, 2),
                fmt(sigma, 3),
                self.describe()
            )
        } else {
            format!(
                "periodic error no longer small against the seeing: {}{unit} between frames, {} × the seeing σ; {}",
                fmt(step, 3),
                fmt(ratio, 2),
                self.describe()
            )
        };
        self.note(text);
    }

    // fits the curve anew over all samples with the current period
    fn replay(&mut self) {
        let Some(period) = self.period else {
            return;
        };
        self.reset_fit();
        let mut last_segment = -1;
        let mut last_ph = f64::NAN;
        let frame = self.frame_seconds();
        self.cycles = 0.0;
        for i in 0..self.samples.len() {
            let s = self.samples[i];
            if s.segment != last_segment {
                last_segment = s.segment;
                self.segment_origin = s.tau;
                self.start_level(s.u, s.tau);
            }

            let phase = 2.0 * PI * s.tau / period;
            if !last_ph.is_nan() && phase > last_ph {
                self.cycles += min(phase - last_ph, 1.0) / (2.0 * PI);
            }

            last_ph = phase;
            let frames = f64::from(s.frames);
            self.fit_step(
                s.tau,
                s.u,
                s.r / frames,
                frames * LEVEL_NOISE_CAP * s.r,
                frames * DRIFT_NOISE_CAP * s.r,
                period,
                frames * frame,
            );
        }

        add_evaluations((PARAMETERS * self.samples.len()) as i64);
        self.last_phase = if last_ph.is_nan() {
            None
        } else {
            Some(last_ph)
        };
        self.segment_start = false;
        if let Some(last) = self.samples.last() {
            let segment = last.segment;
            if let Some(first) = self.samples.iter().find(|s| s.segment == segment) {
                self.segment_origin = first.tau;
            }
        }

        self.update_significance();
        let text = format!("periodic error fitted: {}", self.describe());
        self.note(text);
    }

    fn note(&mut self, text: String) {
        if self.notes.len() < 50 {
            self.notes.push(text);
        }
    }
}

/// The C# `Detect` coroutine: one [`step`](Self::step) per frame, yielding where the C# yields.
#[derive(Debug, Clone)]
struct DetectJob {
    tau: f64,
    recent: Series,
    run: Series,
    state: DetectState,
}

#[derive(Debug, Clone)]
enum DetectState {
    // before the first MoveNext
    Start,
    // after `yield return true` following the refinement
    Refined {
        held: f64,
        refined: Option<DetectedPeriod>,
    },
    // after `yield return true` before adopting the refined period
    Checked {
        refined: DetectedPeriod,
        stable: bool,
    },
    // inside the nested `Search`
    Search(Box<SearchJob>),
}

impl DetectJob {
    fn new(tau: f64) -> Self {
        Self {
            tau,
            recent: Series::default(),
            run: Series::default(),
            state: DetectState::Start,
        }
    }

    // C# `MoveNext`: true at a yield, false at the end
    fn step(&mut self, est: &mut PeriodicErrorEstimator) -> bool {
        let tau = self.tau;
        loop {
            match &mut self.state {
                DetectState::Start => {
                    est.next_detect = tau
                        + if est.period.is_none() {
                            DETECT_EVERY_SECONDS
                        } else {
                            REFINE_EVERY_SECONDS
                        };
                    let side = est.current_side();
                    if side.len() < 100 {
                        return false;
                    }

                    self.recent = prepare(recent(&side));
                    self.run = prepare(&est.current_run());
                    let Some(held) = est.period else {
                        self.state = DetectState::Search(Box::new(SearchJob::new(
                            std::mem::take(&mut self.recent),
                            None,
                            tau,
                            std::mem::take(&mut self.run),
                        )));
                        continue;
                    };

                    let refined = est.refine(&self.run, held);
                    self.state = DetectState::Refined { held, refined };
                    return true;
                }
                DetectState::Refined { held, refined } => {
                    let (held, refined) = (*held, *refined);
                    let check = est.stability(
                        &self.run,
                        1.0 / refined.map_or(held, |r| r.period),
                        KEEP_PART_SIGMAS,
                        2,
                    );
                    est.failed_checks = if check.verdict == StabilityVerdict::Unstable {
                        est.failed_checks + 1
                    } else {
                        0
                    };
                    est.verified |= check.verdict == StabilityVerdict::Stable;
                    if est.failed_checks >= DROP_AFTER_FAILURES {
                        est.drop_period(held, &check, tau);
                        return false;
                    }

                    if let Some(r) = refined {
                        // the tooth count only from a period that passed the stability test here
                        self.state = DetectState::Checked {
                            refined: r,
                            stable: check.verdict == StabilityVerdict::Stable,
                        };
                        return true;
                    }

                    if !self.start_search(est) {
                        return false;
                    }
                }
                DetectState::Checked { refined, stable } => {
                    let (refined, stable) = (*refined, *stable);
                    est.adopt(refined, stable);
                    if !self.start_search(est) {
                        return false;
                    }
                }
                DetectState::Search(search) => return search.step(est),
            }
        }
    }

    // `if (teeth is null && tau >= nextSearch)`: the nested search, else the end
    fn start_search(&mut self, est: &mut PeriodicErrorEstimator) -> bool {
        if est.teeth.is_none() && self.tau >= est.next_search {
            est.next_search = self.tau + SEARCH_EVERY_SECONDS;
            self.state = DetectState::Search(Box::new(SearchJob::new(
                std::mem::take(&mut self.recent),
                est.period,
                self.tau,
                std::mem::take(&mut self.run),
            )));
            true
        } else {
            false
        }
    }
}

/// The C# `Search` coroutine: the periodogram, then per candidate its peak on the recent data,
/// on the run, and the test; one step per frame.
#[derive(Debug, Clone)]
struct SearchJob {
    recent: Series,
    run: Series,
    held: Option<f64>,
    tau: f64,
    f_min: f64,
    f_max: f64,
    df: f64,
    span: f64,
    median: f64,
    peaks: Vec<usize>,
    held_power: f64,
    tried: Vec<f64>,
    tested: Vec<f64>,
    rejected: Vec<String>,
    state: SearchState,
}

#[derive(Debug, Clone)]
enum SearchState {
    // before the periodogram
    Init,
    // at the `yield return true` at the top of the loop over the peaks
    Top(usize),
    // after the yield before the peak on the stability run
    Fitted { k: usize, f: f64, pw: f64 },
    // after the yield before its refinement
    Near { k: usize, pw: f64, near: f64 },
    // after the yield before the stability test
    Refined { k: usize, pw: f64, fr: f64 },
    // after the yield before accepting it
    Tested { pw: f64, fr: f64, text: String },
}

impl SearchJob {
    fn new(recent: Series, held: Option<f64>, tau: f64, run: Series) -> Self {
        Self {
            recent,
            run,
            held,
            tau,
            f_min: 0.0,
            f_max: 0.0,
            df: 0.0,
            span: 0.0,
            median: 0.0,
            peaks: Vec::new(),
            held_power: 0.0,
            tried: Vec::new(),
            tested: Vec::new(),
            rejected: Vec::new(),
            state: SearchState::Init,
        }
    }

    // C# `MoveNext`: true at a yield, false at the end
    #[allow(clippy::too_many_lines, reason = "one arm per C# yield point")]
    fn step(&mut self, est: &mut PeriodicErrorEstimator) -> bool {
        match std::mem::replace(&mut self.state, SearchState::Init) {
            SearchState::Init => {
                let (t, y) = (&self.recent.t, &self.recent.y);
                let span = self.recent.span();
                self.span = span;
                if t.len() < 100 || span < DETECT_CYCLES * MIN_PERIOD_SECONDS {
                    return false;
                }

                self.f_min = 1.0 / min(MAX_PERIOD_SECONDS, span / DETECT_CYCLES);
                self.f_max = 1.0 / MIN_PERIOD_SECONDS;
                self.df = 1.0 / (6.0 * span);
                let count = if self.f_max > self.f_min {
                    ((self.f_max - self.f_min) / self.df).floor() as i32 + 1
                } else {
                    0
                };
                if count < 3 {
                    return false;
                }

                let power = powers(t, y, self.f_min, self.df, count, HARMONICS);
                let mut sorted = power.clone();
                sorted.sort_by(f64::total_cmp);
                self.median = sorted[(count / 2) as usize];
                let mut peaks: Vec<usize> = (1..=(count - 2) as usize)
                    .filter(|&i| power[i] >= power[i - 1] && power[i] >= power[i + 1])
                    .collect();
                peaks.sort_by(|&a, &b| {
                    power[b]
                        .partial_cmp(&power[a])
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                peaks.truncate(MAX_CANDIDATES);
                self.peaks = peaks;
                self.held_power = self
                    .held
                    .map_or(0.0, |hp| harmonic_power_of(t, y, 1.0 / hp));
                self.next_peak(est, 0)
            }
            SearchState::Top(k) => {
                let (t, y) = (&self.recent.t, &self.recent.y);
                let span = self.span;

                // the peak itself by golden-section search
                let g = self.f_min + self.peaks[k] as f64 * self.df;
                let (f, pw) = refine_peak(t, y, g - self.df, g + self.df);
                if pw <= PEAK_FACTOR * self.median
                    || f < self.f_min
                    || f > self.f_max
                    || self.tried.iter().any(|v| (v - f).abs() < 0.5 / span)
                {
                    return self.next_peak(est, k + 1);
                }

                self.tried.push(f);
                if let Some(h) = self.held
                    && ((f - 1.0 / h).abs() <= est.refine_width(h)
                        || pw < SWITCH_POWER * self.held_power)
                {
                    // the held period itself, or not clearly stronger
                    return self.next_peak(est, k + 1);
                }

                let fit = fit_harmonics_of(t, y, f);
                if fit.amplitudes[0] + fit.amplitudes[1]
                    < 4.0 * fit.sigma * (2.0 / t.len() as f64).sqrt()
                {
                    return self.next_peak(est, k + 1);
                }

                // the peak again on the data of the stability run, which the test judges
                self.state = SearchState::Fitted { k, f, pw };
                true
            }
            SearchState::Fitted { k, f, pw } => {
                let Some(near) = peak_on(&self.run, f, 1.0 / self.span) else {
                    return self.next_peak(est, k + 1);
                };
                self.state = SearchState::Near { k, pw, near };
                true
            }
            SearchState::Near { k, pw, near } => {
                let run_span = self.run.span();
                let fr = refine_peak(
                    &self.run.t,
                    &self.run.y,
                    near - 1.0 / (6.0 * run_span),
                    near + 1.0 / (6.0 * run_span),
                )
                .0;
                if fr < self.f_min
                    || fr > self.f_max
                    || self.tested.iter().any(|v| (v - fr).abs() < 0.5 / self.span)
                {
                    return self.next_peak(est, k + 1);
                }

                self.tested.push(fr);
                self.state = SearchState::Refined { k, pw, fr };
                true
            }
            SearchState::Refined { k, pw, fr } => {
                let check = est.stability(&self.run, fr, PART_SIGMAS, ACCEPT_PARTS);
                if check.verdict == StabilityVerdict::Unstable {
                    self.rejected
                        .push(format!("{} s ({})", fmt(1.0 / fr, 1), check.text));
                }

                if check.verdict != StabilityVerdict::Stable {
                    return self.next_peak(est, k + 1);
                }

                self.state = SearchState::Tested {
                    pw,
                    fr,
                    text: check.text,
                };
                true
            }
            SearchState::Tested { pw, fr, text } => {
                let run_span = self.run.span();
                let found = candidate(
                    &self.run.t,
                    fr,
                    run_span,
                    &fit_harmonics_of(&self.run.t, &self.run.y, fr),
                );
                est.accept(
                    found,
                    self.held,
                    pw / max(self.held_power, 1e-12),
                    self.span,
                    self.tau,
                    &text,
                );
                false
            }
        }
    }

    // the next candidate: the loop's `yield return true`, or past the last one the rejection
    // note and the end
    fn next_peak(&mut self, est: &mut PeriodicErrorEstimator, k: usize) -> bool {
        if k < self.peaks.len() {
            self.state = SearchState::Top(k);
            return true;
        }

        if !self.rejected.is_empty() && self.tau >= est.next_rejection_note {
            // at most one such note per search interval
            est.next_rejection_note = self.tau + SEARCH_EVERY_SECONDS;
            est.note(format!(
                "periodic error candidates not stable, not taken: {}",
                self.rejected.join("; ")
            ));
        }
        false
    }
}

// RA-axis arcsec per px (pixel scale / cos dec), or 1 (px units) when either is unknown
fn axis_scale(ctx: &PeriodicErrorContext) -> (f64, bool) {
    if ctx.pixel_scale > 0.0
        && let Some(dec) = ctx.declination_deg
        && dec.abs() < 89.0
    {
        return (ctx.pixel_scale / (dec * PI / 180.0).cos(), true);
    }
    (1.0, false)
}

// tracking seconds between sample i − 1 and i when they are of the same guiding run and no
// long gap apart, else 0
fn interval(data: &[Sample], i: usize) -> f64 {
    let dt = data[i].tau - data[i - 1].tau;
    if data[i].segment == data[i - 1].segment && dt > 0.0 && dt <= LONG_GAP_SECONDS {
        dt
    } else {
        0.0
    }
}

// the last SEARCH_SAMPLES of the data, more while they cover less than MIN_SEARCH_SECONDS
fn recent(data: &[Sample]) -> &[Sample] {
    let mut from = data.len().saturating_sub(SEARCH_SAMPLES);
    let mut covered = 0.0;
    for i in from + 1..data.len() {
        covered += interval(data, i);
    }

    while from > 0 && covered < MIN_SEARCH_SECONDS {
        covered += interval(data, from);
        from -= 1;
    }

    &data[from..]
}

// the data as the search and the tests use them: detrended (each guiding run on its own), each
// sample's guiding run, and the tracking seconds covered up to it
fn prepare(data: &[Sample]) -> Series {
    let (t, y) = detrend(data);
    let mut piece = vec![0; data.len()];
    let mut covered = vec![0.0; data.len()];
    for i in 0..data.len() {
        piece[i] = data[i].segment;
        covered[i] = if i == 0 {
            0.0
        } else {
            covered[i - 1] + interval(data, i)
        };
    }

    Series {
        t,
        y,
        piece,
        covered,
    }
}

// each guiding run (C# `GroupBy(s => s.Segment)`, in order of first appearance) less its own
// least-squares line
fn detrend(data: &[Sample]) -> (Vec<f64>, Vec<f64>) {
    let mut groups: Vec<(i32, Vec<usize>)> = Vec::new();
    for (i, s) in data.iter().enumerate() {
        match groups.iter_mut().find(|(segment, _)| *segment == s.segment) {
            Some((_, members)) => members.push(i),
            None => groups.push((s.segment, vec![i])),
        }
    }

    let mut t = vec![0.0; data.len()];
    let mut y = vec![0.0; data.len()];
    let mut i = 0;
    for (_, members) in &groups {
        let count = members.len() as f64;
        let mut mt = 0.0;
        let mut mu = 0.0;
        for &m in members {
            mt += data[m].tau;
        }
        mt /= count;
        for &m in members {
            mu += data[m].u;
        }
        mu /= count;
        let mut stt = 0.0;
        for &m in members {
            stt += (data[m].tau - mt) * (data[m].tau - mt);
        }
        let slope = if stt > 0.0 {
            let mut sty = 0.0;
            for &m in members {
                sty += (data[m].tau - mt) * (data[m].u - mu);
            }
            sty / stt
        } else {
            0.0
        };
        for &m in members {
            t[i] = data[m].tau;
            y[i] = data[m].u - mu - slope * (data[m].tau - mt);
            i += 1;
        }
    }

    (t, y)
}

// the highest harmonic power of the data within ± half_width of f on a grid of a sixth of its
// resolution; none when the highest is at the edge
fn peak_on(data: &Series, f: f64, half_width: f64) -> Option<f64> {
    let span = data.span();
    if data.t.len() < 100 || span <= 0.0 {
        return None;
    }

    let df = 1.0 / (6.0 * span);
    let count = (2.0 * half_width / df).floor() as i32 + 1;
    if count < 3 {
        return None;
    }

    let power = powers(&data.t, &data.y, f - half_width, df, count, HARMONICS);
    let best = index_of_max(&power);
    if best == 0 || best == power.len() - 1 {
        return None;
    }

    Some(f - half_width + best as f64 * df)
}

// first index of the maximum (C# `Array.IndexOf(power, power.Max())`: NaN when any is NaN,
// which `Equals` finds)
fn index_of_max(power: &[f64]) -> usize {
    let mut best = f64::NEG_INFINITY;
    for &v in power {
        if v.is_nan() {
            best = v;
            break;
        }
        if v > best {
            best = v;
        }
    }
    power
        .iter()
        .position(|&v| v == best || (v.is_nan() && best.is_nan()))
        .unwrap_or(0)
}

// Cramér–Rao bound of a harmonic signal's frequency with the effective number of independent
// samples
fn candidate(t: &[f64], f: f64, span: f64, fit: &HarmonicFit) -> DetectedPeriod {
    let mut amplitude_weight = 0.0;
    for (k, &a) in fit.amplitudes.iter().enumerate() {
        amplitude_weight += ((k + 1) * (k + 1)) as f64 * a * a;
    }
    let amplitude_weight = amplitude_weight.sqrt();
    let sigma_f = (6.0 / effective_samples(t, &fit.residual)).sqrt() * fit.sigma
        / (PI * max(amplitude_weight, 1e-9) * span);
    let p = 1.0 / f;
    DetectedPeriod {
        period: p,
        sigma: sigma_f * p * p,
        teeth: DAY_SECONDS / p,
        sigma_teeth: DAY_SECONDS * sigma_f,
        span,
    }
}

// Where the parts of the stability test start (and the last one ends)
fn part_cuts(data: &Series, f: f64, count: i32) -> Vec<usize> {
    let (covered, piece) = (&data.covered, &data.piece);
    let span = data.span();
    let min_part = 0.9 * MIN_PART_CYCLES / f;
    let parts = count as usize;
    let mut cuts = vec![0; parts + 1];
    cuts[parts] = covered.len();
    for k in 1..parts {
        let from = covered[cuts[k - 1]];
        let share = (span - from) / f64::from(count - k as i32 + 1);
        let target = from + share;
        let mut reach = 0.5 * share;
        let mut cut = cuts[k - 1] + 1;
        while cut < covered.len() && covered[cut] < target {
            cut += 1;
        }

        let mut i = cuts[k - 1] + 1;
        while i < covered.len()
            && covered[i] - target <= reach
            && span - covered[i] >= f64::from(count - k as i32) * min_part
        {
            if piece[i] != piece[i - 1]
                && covered[i] - from >= min_part
                && (covered[i] - target).abs() <= reach
            {
                reach = (covered[i] - target).abs();
                cut = i;
            }
            i += 1;
        }

        cuts[k] = cut;
    }

    cuts
}

// true when a part spans a pause with a quarter of a cycle of data or more on either side
fn straddles(data: &Series, f: f64, cuts: &[usize]) -> bool {
    let quarter = 0.25 * MIN_PART_CYCLES / f;
    for k in 0..cuts.len() - 1 {
        for i in cuts[k] + 1..cuts[k + 1] {
            if data.piece[i] != data.piece[i - 1]
                && data.covered[i] - data.covered[cuts[k]] >= quarter
                && data.covered[cuts[k + 1] - 1] - data.covered[i] >= quarter
            {
                return true;
            }
        }
    }
    false
}

// Noise level at each harmonic k·f for fits over parts of part_span from what the harmonics
// leave of all data (log-periodogram power law, or the Fejér-weighted ordinates when higher)
fn noise_levels(
    t: &[f64],
    residual: &[f64],
    f: f64,
    span: f64,
    part_span: f64,
) -> Option<[f64; HARMONICS]> {
    let window = 4.0 / part_span;
    let j0 = 1.max((min(f / 3.0, f - window) * span).ceil() as i32);
    let j1 = ((HARMONICS as f64 * f + window) * span).floor() as i32;
    if j1 < j0 {
        return None;
    }

    let ordinates = powers(
        t,
        residual,
        f64::from(j0) / span,
        1.0 / span,
        j1 - j0 + 1,
        1,
    );
    let mut lx = Vec::new();
    let mut ly = Vec::new();
    let mut sum = [0.0; HARMONICS];
    let mut weight = [0.0; HARMONICS];
    for j in j0..=j1 {
        let g = f64::from(j) / span;
        let mut near_harmonic = false;
        for k in 1..=HARMONICS {
            near_harmonic |= (g - k as f64 * f).abs() < 0.75 / span;
        }

        let pw = if near_harmonic {
            0.0
        } else {
            ordinates[(j - j0) as usize]
        };
        if pw <= 0.0 {
            continue;
        }

        if g >= f / 3.0 && g <= HARMONICS as f64 * f {
            lx.push(g.ln());
            ly.push(pw.ln());
        }

        for k in 0..HARMONICS {
            let u = PI * (g - (k + 1) as f64 * f) * part_span;
            if (g - (k + 1) as f64 * f).abs() <= window {
                let w = if u.abs() < 1e-9 {
                    1.0
                } else {
                    u.sin() * u.sin() / (u * u)
                };
                sum[k] += w * pw;
                weight[k] += w;
            }
        }
    }

    if lx.is_empty() {
        return None;
    }

    let mx = average(&lx);
    let my = average(&ly);
    let mut sxx = 0.0;
    for v in &lx {
        sxx += (v - mx) * (v - mx);
    }
    let slope = if lx.len() >= 3 && sxx > 0.0 {
        let mut sxy = 0.0;
        for (a, b) in lx.iter().zip(&ly) {
            sxy += (a - mx) * (b - my);
        }
        sxy / sxx
    } else {
        0.0
    };
    let intercept = my - slope * mx + EULER_GAMMA;
    let mut levels = [0.0; HARMONICS];
    for (k, level) in levels.iter_mut().enumerate() {
        *level = max(
            (intercept + slope * ((k + 1) as f64 * f).ln()).exp(),
            if weight[k] > 0.0 {
                sum[k] / weight[k]
            } else {
                0.0
            },
        );
    }
    Some(levels)
}

// one part's least squares of level, drift and the harmonics; none when the part covers less
// than a cycle
fn fit_part(
    t: &[f64],
    y: &[f64],
    covered: &[f64],
    from: usize,
    to: usize,
    f: f64,
    noise: &[f64; HARMONICS],
) -> Option<PartFit> {
    if to - from < 2 * PARAMETERS || (covered[to - 1] - covered[from]) * f < 0.9 * MIN_PART_CYCLES {
        return None;
    }
    let (sol, cov) = least_squares(t, y, from, to, f)?;

    // per harmonic: amplitude and its variance by the delta method
    let mut total2 = 0.0;
    let mut total_var = 0.0;
    let mut amplitude = 0.0;
    let mut amplitude_sigma = 0.0;
    let mut phase = 0.0;
    let mut phase_sigma = 0.0;
    for k in 0..HARMONICS {
        let (s, c) = (2 + 2 * k, 3 + 2 * k);
        let level = noise[k];
        let (vs, vc, vsc) = (cov[s][s] * level, cov[c][c] * level, cov[s][c] * level);
        let a2 = sol[s] * sol[s] + sol[c] * sol[c];
        total2 += a2;
        total_var += sol[s] * sol[s] * vs + sol[c] * sol[c] * vc + 2.0 * sol[s] * sol[c] * vsc;
        if k == 0 {
            amplitude = a2.sqrt();
            let a = max(amplitude, 1e-12);
            amplitude_sigma = max(
                sol[s] * sol[s] * vs + sol[c] * sol[c] * vc + 2.0 * sol[s] * sol[c] * vsc,
                0.0,
            )
            .sqrt()
                / a;
            phase = sol[c].atan2(sol[s]);
            phase_sigma = max(
                sol[c] * sol[c] * vs + sol[s] * sol[s] * vc - 2.0 * sol[s] * sol[c] * vsc,
                0.0,
            )
            .sqrt()
                / (a * a);
        }
    }

    let total = total2.sqrt();
    Some(PartFit {
        amplitude,
        amplitude_sigma,
        phase,
        phase_sigma,
        total,
        total_sigma: max(total_var, 0.0).sqrt() / max(total, 1e-12),
    })
}

type Matrix = [[f64; PARAMETERS]; PARAMETERS];

// least squares of samples [from, to) as level + drift + the harmonics at f: the solution and
// (AᵀA)⁻¹, none when singular
fn least_squares(
    t: &[f64],
    y: &[f64],
    from: usize,
    to: usize,
    f: f64,
) -> Option<([f64; PARAMETERS], Matrix)> {
    let (t0, t1) = (t[from], t[to - 1]);
    let mid = 0.5 * (t0 + t1);
    let half = max(0.5 * (t1 - t0).abs(), 1e-9);
    let mut ata = vec![0.0; PARAMETERS * PARAMETERS];
    let mut aty = [0.0; PARAMETERS];
    let mut h = [0.0; PARAMETERS];
    for i in from..to {
        h[0] = 1.0;
        h[1] = (t[i] - mid) / half;
        phasors(&mut h, 2, f, t[i]);

        for r in 0..PARAMETERS {
            aty[r] += h[r] * y[i];
            for c in 0..PARAMETERS {
                ata[r * PARAMETERS + c] += h[r] * h[c];
            }
        }
    }

    add_evaluations((HARMONICS * (to - from)) as i64);
    if !invert(&mut ata, PARAMETERS) {
        return None;
    }

    let mut sol = [0.0; PARAMETERS];
    let mut cov = [[0.0; PARAMETERS]; PARAMETERS];
    for r in 0..PARAMETERS {
        for c in 0..PARAMETERS {
            sol[r] += ata[r * PARAMETERS + c] * aty[c];
            cov[r][c] = ata[r * PARAMETERS + c];
        }
    }

    Some((sol, cov))
}

// The data less each guiding run's level and drift, fitted together with the harmonics at f;
// the data as they are for a single run
fn unlevelled(data: &Series, f: f64) -> Vec<f64> {
    let (t, y, piece) = (&data.t, &data.y, &data.piece);
    let mut starts = vec![0];
    for i in 1..t.len() {
        if piece[i] != piece[i - 1] {
            starts.push(i);
        }
    }

    let runs = starts.len();
    let n = 2 * HARMONICS + 2 * runs;
    if runs == 1 {
        return y.clone();
    }

    // columns: the harmonics, then level and drift of each run
    let mut mid = vec![0.0; runs];
    let mut half = vec![0.0; runs];
    for r in 0..runs {
        let s0 = starts[r];
        let s1 = if r + 1 < runs { starts[r + 1] } else { t.len() };
        mid[r] = 0.5 * (t[s0] + t[s1 - 1]);
        half[r] = 0.5 * (t[s1 - 1] - t[s0]);
    }

    let mut ata = vec![0.0; n * n];
    let mut aty = vec![0.0; n];
    let mut h = [0.0; 2 * HARMONICS + 2];
    let mut index = [0usize; 2 * HARMONICS + 2];
    for (k, slot) in index.iter_mut().enumerate().take(2 * HARMONICS) {
        *slot = k;
    }

    let last = h.len() - 1;
    let mut run = 0;
    for i in 0..t.len() {
        run += usize::from(i > 0 && piece[i] != piece[i - 1]);
        phasors(&mut h, 0, f, t[i]);

        index[last - 1] = 2 * HARMONICS + 2 * run;
        index[last] = index[last - 1] + 1;
        h[last - 1] = 1.0;
        h[last] = if half[run] > 0.0 {
            (t[i] - mid[run]) / half[run]
        } else {
            0.0
        };
        for a in 0..h.len() {
            aty[index[a]] += h[a] * y[i];
            for b in 0..h.len() {
                ata[index[a] * n + index[b]] += h[a] * h[b];
            }
        }
    }

    add_evaluations((HARMONICS * t.len()) as i64);

    // a run of a single frame has no drift: its column decoupled (solution 0)
    for c in 0..n {
        if ata[c * n + c] == 0.0 {
            ata[c * n + c] = 1.0;
        }
    }

    if !invert(&mut ata, n) {
        return y.clone();
    }

    let mut sol = vec![0.0; n];
    for r in 0..n {
        for c in 0..n {
            sol[r] += ata[r * n + c] * aty[c];
        }
    }

    let mut result = vec![0.0; t.len()];
    let mut run = 0;
    for i in 0..t.len() {
        run += usize::from(i > 0 && piece[i] != piece[i - 1]);
        let c = 2 * HARMONICS + 2 * run;
        result[i] = y[i]
            - sol[c]
            - if half[run] > 0.0 {
                sol[c + 1] * (t[i] - mid[run]) / half[run]
            } else {
                0.0
            };
    }

    result
}

// sin and cos of the harmonics at time t into h from index `at` on, by multiplying the
// fundamental's
fn phasors(h: &mut [f64], at: usize, f: f64, t: f64) {
    let (s1, c1) = (2.0 * PI * f * t).sin_cos();
    let (mut s, mut c) = (s1, c1);
    for k in 0..HARMONICS {
        h[at + 2 * k] = s;
        h[at + 2 * k + 1] = c;
        (c, s) = (c * c1 - s * s1, s * c1 + c * s1);
    }
}

// in-place inverse of a small symmetric positive n×n matrix (Gauss–Jordan with partial
// pivoting); false when singular
fn invert(m: &mut [f64], n: usize) -> bool {
    let mut inv = vec![0.0; n * n];
    for i in 0..n {
        inv[i * n + i] = 1.0;
    }

    for col in 0..n {
        let mut pivot = col;
        for r in col + 1..n {
            if m[r * n + col].abs() > m[pivot * n + col].abs() {
                pivot = r;
            }
        }

        if m[pivot * n + col].abs() < 1e-12 {
            return false;
        }

        for c in 0..n {
            m.swap(col * n + c, pivot * n + c);
            inv.swap(col * n + c, pivot * n + c);
        }

        let d = m[col * n + col];
        for c in 0..n {
            m[col * n + c] /= d;
            inv[col * n + c] /= d;
        }

        for r in 0..n {
            let factor = m[r * n + col];
            if r == col || factor == 0.0 {
                continue;
            }

            for c in 0..n {
                m[r * n + c] -= factor * m[col * n + c];
                inv[r * n + c] -= factor * inv[col * n + c];
            }
        }
    }

    m.copy_from_slice(&inv);
    true
}

// steepest slope of a curve (sin, cos per harmonic; units per tracking second), from its
// derivative every 5° of phase
fn steepest_slope(curve: &[f64; 2 * HARMONICS], per: f64) -> f64 {
    let mut best = 0.0;
    for i in 0..72 {
        let phase = f64::from(i) * PI / 36.0;
        let mut d = 0.0;
        for k in 0..HARMONICS {
            let a = (k + 1) as f64 * phase;
            d += (k + 1) as f64 * (curve[2 * k] * a.cos() - curve[2 * k + 1] * a.sin());
        }

        best = max(best, d.abs());
    }

    best * 2.0 * PI / per
}

// median time between consecutive samples (gaps and settling left out by the median)
fn median_interval(t: &[f64]) -> f64 {
    let mut d = Vec::with_capacity(t.len());
    for i in 1..t.len() {
        if t[i] > t[i - 1] {
            d.push(t[i] - t[i - 1]);
        }
    }

    if d.is_empty() {
        return 2.0;
    }

    d.sort_by(f64::total_cmp);
    d[d.len() / 2]
}

// golden-section search for the maximum of the harmonic power in [lo, hi], to a thousandth of
// the interval
fn refine_peak(t: &[f64], y: &[f64], lo: f64, hi: f64) -> (f64, f64) {
    const G: f64 = 0.618_033_988_749_894_9;
    let (mut a, mut b) = (lo, hi);
    let mut c = b - G * (b - a);
    let mut d = a + G * (b - a);
    let mut pc = harmonic_power_of(t, y, c);
    let mut pd = harmonic_power_of(t, y, d);
    let mut i = 0;
    while i < 40 && b - a > 1e-3 * (hi - lo) {
        if pc > pd {
            b = d;
            d = c;
            pd = pc;
            c = b - G * (b - a);
            pc = harmonic_power_of(t, y, c);
        } else {
            a = c;
            c = d;
            pc = pd;
            d = a + G * (b - a);
            pd = harmonic_power_of(t, y, d);
        }
        i += 1;
    }

    if pc > pd { (c, pc) } else { (d, pd) }
}

// one sin/cos pair per sample; the harmonics by multiplying the phasor
fn harmonic_power_of(t: &[f64], y: &[f64], f: f64) -> f64 {
    let mut c = [0.0; HARMONICS];
    let mut s = [0.0; HARMONICS];
    let w = 2.0 * PI * f;
    for i in 0..t.len() {
        let (s1, c1) = (w * t[i]).sin_cos();
        let (mut ck, mut sk) = (c1, s1);
        for k in 0..HARMONICS {
            c[k] += y[i] * ck;
            s[k] += y[i] * sk;
            let cn = ck * c1 - sk * s1;
            sk = sk * c1 + ck * s1;
            ck = cn;
        }
    }

    add_evaluations(t.len() as i64);
    let mut power = 0.0;
    for k in 0..HARMONICS {
        power += (c[k] * c[k] + s[k] * s[k]) / t.len() as f64;
    }

    power
}

// the harmonic power (over the first `harmonics` orders) at f0 + j·df, j = 0 … count − 1
fn powers(t: &[f64], y: &[f64], f0: f64, df: f64, count: i32, harmonics: usize) -> Vec<f64> {
    let count = usize::try_from(count).unwrap_or(0);
    let mut c = vec![0.0; count * harmonics];
    let mut s = vec![0.0; count * harmonics];
    for i in 0..t.len() {
        let w0 = 2.0 * PI * f0 * t[i];
        let dw = 2.0 * PI * df * t[i];
        let (mut zs, mut zc) = w0.sin_cos();
        let (rs, rc) = dw.sin_cos();
        if harmonics == 1 {
            // the periodogram ordinates: the plain loop
            for j in 0..count {
                c[j] += y[i] * zc;
                s[j] += y[i] * zs;
                let zn = zc * rc - zs * rs;
                zs = zs * rc + zc * rs;
                zc = zn;
            }

            continue;
        }

        let mut o = 0;
        for _ in 0..count {
            let (mut ck, mut sk) = (zc, zs);
            for k in 0..harmonics {
                c[o + k] += y[i] * ck;
                s[o + k] += y[i] * sk;
                let cn = ck * zc - sk * zs;
                sk = sk * zc + ck * zs;
                ck = cn;
            }

            let zn = zc * rc - zs * rs;
            zs = zs * rc + zc * rs;
            zc = zn;
            o += harmonics;
        }
    }

    add_evaluations((t.len() * count) as i64);
    let mut power = vec![0.0; count];
    for j in 0..count {
        for k in 0..harmonics {
            let o = j * harmonics + k;
            power[j] += (c[o] * c[o] + s[o] * s[o]) / t.len() as f64;
        }
    }

    power
}

// N (1 − ρ) / (1 + ρ) with ρ the lag-1 autocorrelation of the residual, at least 10
fn effective_samples(t: &[f64], residual: &[f64]) -> f64 {
    let (mut c0, mut c1) = (0.0, 0.0);
    for i in 0..residual.len() {
        c0 += residual[i] * residual[i];
        if i > 0 && t[i] > t[i - 1] {
            c1 += residual[i] * residual[i - 1];
        }
    }

    let rho = if c0 > 0.0 {
        clamp(c1 / c0, 0.0, 0.99)
    } else {
        0.0
    };
    max(10.0, residual.len() as f64 * (1.0 - rho) / (1.0 + rho))
}

// least squares of each harmonic at frequency f on its own: amplitudes, the residual standard
// deviation and the residual
fn fit_harmonics_of(t: &[f64], y: &[f64], f: f64) -> HarmonicFit {
    // per harmonic Σcos², Σsin², Σcos·sin, Σy·cos, Σy·sin
    let mut sums = [0.0; 5 * HARMONICS];
    let w = 2.0 * PI * f;
    for i in 0..t.len() {
        let (s1, c1) = (w * t[i]).sin_cos();
        let (mut c, mut s) = (c1, s1);
        let mut o = 0;
        while o < sums.len() {
            sums[o] += c * c;
            sums[o + 1] += s * s;
            sums[o + 2] += c * s;
            sums[o + 3] += y[i] * c;
            sums[o + 4] += y[i] * s;
            (c, s) = (c * c1 - s * s1, s * c1 + c * s1);
            o += 5;
        }
    }

    let mut amplitudes = [0.0; HARMONICS];
    let mut a = [0.0; HARMONICS];
    let mut b = [0.0; HARMONICS];
    for k in 0..HARMONICS {
        let (cc, ss, cs, yc, ys) = (
            sums[5 * k],
            sums[5 * k + 1],
            sums[5 * k + 2],
            sums[5 * k + 3],
            sums[5 * k + 4],
        );
        let det = cc * ss - cs * cs;
        if det.abs() >= 1e-12 {
            a[k] = (yc * ss - ys * cs) / det;
            b[k] = (ys * cc - yc * cs) / det;
            amplitudes[k] = (a[k] * a[k] + b[k] * b[k]).sqrt();
        }
    }

    let mut residual = y.to_vec();
    for i in 0..t.len() {
        let (s1, c1) = (w * t[i]).sin_cos();
        let (mut c, mut s) = (c1, s1);
        for k in 0..HARMONICS {
            residual[i] -= a[k] * c + b[k] * s;
            (c, s) = (c * c1 - s * s1, s * c1 + c * s1);
        }
    }

    add_evaluations((2 * HARMONICS * t.len()) as i64);
    let mut sum = 0.0;
    for v in &residual {
        sum += v * v;
    }
    let dof = (t.len() as i64 - 2 * HARMONICS as i64).max(1) as f64;
    HarmonicFit {
        amplitudes,
        sigma: (sum / dof).sqrt(),
        residual,
    }
}

fn average(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    for v in values {
        sum += v;
    }
    sum / values.len() as f64
}

// .NET `Math.Max(double, double)`: NaN propagates, +0 over −0
fn max(a: f64, b: f64) -> f64 {
    if a > b || a.is_nan() {
        return a;
    }
    if a == b {
        return if b.is_sign_negative() { a } else { b };
    }
    b
}

// .NET `Math.Min(double, double)`: NaN propagates, −0 over +0
fn min(a: f64, b: f64) -> f64 {
    if a < b || a.is_nan() {
        return a;
    }
    if a == b {
        return if a.is_sign_negative() { a } else { b };
    }
    b
}

// .NET `Math.Clamp(double, double, double)`
fn clamp(value: f64, lo: f64, hi: f64) -> f64 {
    if value < lo {
        lo
    } else if value > hi {
        hi
    } else {
        value
    }
}

// .NET `Math.Round(value, digits)` (to even)
fn round_digits(value: f64, digits: i32) -> f64 {
    if value.abs() < 1e16 {
        let power10 = 10f64.powi(digits);
        (value * power10).round_ties_even() / power10
    } else {
        value
    }
}

// .NET `Math.IEEERemainder`
fn ieee_remainder(x: f64, y: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if y.is_nan() {
        return y;
    }
    let regular_mod = x % y;
    if regular_mod.is_nan() {
        return f64::NAN;
    }
    if regular_mod == 0.0 && x.is_sign_negative() {
        return -0.0;
    }
    // `Math.Sign(x)` is an int: 0 for a zero
    let sign = if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    };
    let alternative = regular_mod - y.abs() * sign;
    if alternative.abs() == regular_mod.abs() {
        let division = x / y;
        let rounded = division.round_ties_even();
        if rounded.abs() > division.abs() {
            return alternative;
        }
        return regular_mod;
    }
    if alternative.abs() < regular_mod.abs() {
        alternative
    } else {
        regular_mod
    }
}

// .NET `ToString("F<digits>", InvariantCulture)`
fn fmt(value: f64, digits: usize) -> String {
    if value.is_nan() {
        "NaN".to_owned()
    } else if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned()
    } else {
        format!("{value:.digits$}")
    }
}

// a stored sample: the mean of `frames` frames from the one at `start` (tracking seconds), their
// mean measurement variance `r` and the seeing variance, of guiding run `segment` and stability
// run `run`
#[derive(Debug, Clone, Copy)]
struct Sample {
    tau: f64,
    u: f64,
    r: f64,
    seeing: f64,
    start: f64,
    frames: i32,
    segment: i32,
    run: i32,
    side: PierSide,
}

// a detected or refined period (s) with its σ, and the same as a tooth count, from data of this
// span (s)
#[derive(Debug, Clone, Copy)]
struct DetectedPeriod {
    period: f64,
    sigma: f64,
    teeth: f64,
    sigma_teeth: f64,
    span: f64,
}

// one part of the stability test
#[derive(Debug, Clone, Copy)]
struct PartFit {
    amplitude: f64,
    amplitude_sigma: f64,
    phase: f64,
    phase_sigma: f64,
    total: f64,
    total_sigma: f64,
}

// the detrended samples, each one's guiding run, and the tracking seconds covered up to it
#[derive(Debug, Clone, Default)]
struct Series {
    t: Vec<f64>,
    y: Vec<f64>,
    piece: Vec<i32>,
    covered: Vec<f64>,
}

impl Series {
    fn span(&self) -> f64 {
        self.covered.last().copied().unwrap_or(0.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StabilityVerdict {
    Undecided,
    Stable,
    Unstable,
}

// the verdict; contradicted when two significant parts disagree
#[derive(Debug, Clone)]
struct StabilityResult {
    verdict: StabilityVerdict,
    text: String,
    contradicted: bool,
}

impl StabilityResult {
    fn new(verdict: StabilityVerdict, text: &str, contradicted: bool) -> Self {
        Self {
            verdict,
            text: text.to_owned(),
            contradicted,
        }
    }
}

mod wire_number {
    use super::{Deserialize, Deserializer, Serialize, Serializer};

    struct Number(f64);

    impl Serialize for Number {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            if self.0.is_nan() {
                serializer.serialize_str("NaN")
            } else if self.0.is_infinite() {
                serializer.serialize_str(if self.0.is_sign_negative() {
                    "-Infinity"
                } else {
                    "Infinity"
                })
            } else {
                serializer.serialize_f64(self.0)
            }
        }
    }

    impl<'de> Deserialize<'de> for Number {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            #[derive(Deserialize)]
            #[serde(untagged)]
            enum Wire {
                Numeric(f64),
                Named(String),
            }

            let number = match Wire::deserialize(deserializer)? {
                Wire::Numeric(value) => value,
                Wire::Named(value) => match value.as_str() {
                    "NaN" => f64::NAN,
                    "Infinity" => f64::INFINITY,
                    "-Infinity" => f64::NEG_INFINITY,
                    _ => {
                        return Err(serde::de::Error::custom(
                            "invalid named floating-point value",
                        ));
                    }
                },
            };
            Ok(Self(number))
        }
    }

    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde field serializers accept a reference"
    )]
    pub(super) fn serialize<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
        Number(*value).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
        Number::deserialize(deserializer).map(|value| value.0)
    }

    pub(super) mod list {
        use super::{Deserialize, Deserializer, Number, Serializer};

        pub(in crate::algorithms::periodic_error) fn serialize<S: Serializer>(
            list: &[f64],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(list.iter().copied().map(Number))
        }

        pub(in crate::algorithms::periodic_error) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<f64>, D::Error> {
            Vec::<Number>::deserialize(deserializer)
                .map(|list| list.into_iter().map(|value| value.0).collect())
        }
    }
}
