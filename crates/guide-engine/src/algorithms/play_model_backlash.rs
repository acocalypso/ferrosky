// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PlayModelBacklash.cs

//! Dec backlash as a hysteresis state: the gear's position inside its play is tracked over every
//! pulse, a pulse that first has to take up play is made only when the offset clearly needs it
//! ([`ReversalGate`]), and it is lengthened by the play that is left on that side.
//! See `docs/notes/PLAY-MODEL-BACKLASH.md` of PINS.

use std::any::Any;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

use super::i_backlash_compensation as ibc;
use super::move_options::MoveOptions;
use super::pulse_limiter::SharedPulseLimiter;
use super::pulse_model::float_list;
use super::reversal_gate::ReversalGate;
use crate::calibration::calibration_data::DecTakeUpPoint;
use crate::core::clock::Time;
use crate::core::directions::{GuideAxis, GuideDirection};

/// What the play model knows now, for status and log.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct PlayModelValues {
    /// Play a reversal from a fully engaged gear takes up (ms), posterior mean.
    pub full_reversal_ms: f64,
    /// Play left before a North pulse moves the star (ms), posterior mean; NaN while unknown.
    pub slack_north_ms: f64,
    /// Play left before a South pulse moves the star (ms), posterior mean; NaN while unknown.
    pub slack_south_ms: f64,
    /// Direction the gear rests against, `None` while it floats inside the play or is unknown.
    pub engaged: Option<GuideDirection>,
    /// False until a pulse or a calibration gave the gear a position.
    pub state_known: bool,
    /// Most probable shape of the play: None, Hard, Medium, Soft or Calibrated.
    pub shape: String,
    /// Frame-to-frame noise σ of the Dec offset the gate uses (px).
    pub noise_sigma_px: f64,
    /// Dec reversals made.
    pub reversals: i32,
    /// Pulses the gate held back because they would only take up play the offset did not need.
    pub held_moves: i32,
    /// Take-up windows learned from (older ones count less).
    pub learned_windows: f64,
    /// Compensation added to the last Dec pulse (ms).
    pub last_compensation_ms: i32,
    /// True when a calibration measured a shape of the play.
    pub shape_from_calibration: bool,
}

/// What a play model learned, for the host to store between sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayModelState {
    /// When it was learned.
    pub learned_at: Time,
    /// Weights of [`PlayModelBacklash::BASE_WIDTHS_MS`] a calibration measured; `None` when none
    /// did.
    #[serde(default, with = "float_list_opt")]
    pub calibrated_weights: Option<Vec<f64>>,
    /// Log posterior over the model's hypotheses (relative; the maximum is 0), in the model's
    /// order.
    #[serde(default, with = "float_list")]
    pub log_posterior: Vec<f64>,
    /// Take-up windows behind the posterior.
    #[serde(default)]
    pub learned_windows: f64,
}

/// Number of base widths ([`PlayModelBacklash::BASE_WIDTHS_MS`]).
const WIDTHS: usize = 12;

/// Number of sizes ([`PlayModelBacklash::sizes_ms`]).
const SIZES: usize = 29;

// states stored before the 6000 and 8000 ms widths have weights for the first ten
const STORED_WEIGHTS_BEFORE_6000_MS: usize = 10;

// the widest operator a calibration's or a probe's fit always uses (the widest one before 6000
// and 8000 ms were added)
const FIT_WIDTH_MS: f64 = 4000.0;

static SIZES_MS: LazyLock<[f64; SIZES]> = LazyLock::new(|| {
    let mut sizes = [0.0; SIZES];
    for (k, s) in (0u32..).zip(sizes.iter_mut()) {
        *s = 62.5 * 2f64.powf(f64::from(k) / 4.0);
    }
    sizes
});

/// Dec backlash play model (C# `PlayModelBacklash`). See the module documentation.
///
/// **Model.** The motion of the star for a motor travel u (ms at the guide rate) is a
/// Prandtl-Ishlinskii superposition of play operators, y = Σ wᵢ·Fᵣᵢ\[u\] with Σ wᵢ = 1 (Brokate &
/// Sprekels 1996, "Hysteresis and Phase Transitions", §2.3; inversion as in Kuhnen 2003, IEE Proc.
/// Control Theory Appl. 150(5)). A narrow operator follows the motor almost at once, a wide one
/// only after it crossed its play.
///
/// **Uncertainty.** The model keeps a grid of hypotheses: no play, and every combination of a
/// shape (hard, medium, soft, the shape a calibration measured) with a size (the full reversal,
/// 62 ms … 8 s). Each hypothesis tracks its own play state; a posterior over them is updated from
/// what the star did after each take-up of play (a window) and tempered by
/// [`FORGETTING`](Self::FORGETTING) towards the prior.
///
/// **Decisions.** The compensation added is the [`caution`](Self::caution) quantile of the
/// needed compensation over the posterior; a pulse that has to take up play is gated by
/// [`ReversalGate`].
#[derive(Debug)]
pub struct PlayModelBacklash {
    gate: ReversalGate,
    hypotheses: Vec<Hypothesis>,
    log_prior: Vec<f64>,
    log_posterior: Vec<f64>,
    above_limit: Vec<bool>,
    calibrated_weights: Option<Vec<f64>>,
    state_known: bool,
    last_direction: Option<GuideDirection>,
    last_raw_offset: f64,
    y_rate_px_per_ms: f64,
    expected_correction_px: f64,
    window: Option<Window>,
    is_enabled: bool,
    limiter: Option<SharedPulseLimiter>,
    learn_count: i32,
    prior_full_reversal_ms: f64,
    reversals: i32,
    held_moves: i32,
    learned_windows: f64,
    last_compensation_ms: i32,
    caution: f64,
    gate_enabled: bool,
}

impl PlayModelBacklash {
    /// Widths of the play operators the shapes are made of (ms, before scaling to a size). A
    /// calibration's or a probe's fit is a mix of them, so the widest one bounds the size it can
    /// measure. A stored state with fewer weights (the first ten) gets zeros for the wider ones.
    pub const BASE_WIDTHS_MS: [f64; WIDTHS] = [
        0.0, 100.0, 200.0, 400.0, 700.0, 1000.0, 1500.0, 2000.0, 3000.0, 4000.0, 6000.0, 8000.0,
    ];

    /// The shapes every size is tried with (weights of [`BASE_WIDTHS_MS`](Self::BASE_WIDTHS_MS)).
    pub const SHAPES: [(&'static str, [f64; WIDTHS]); 3] = [
        (
            "Hard",
            [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        ),
        (
            "Medium",
            [
                0.0,
                0.0,
                0.0,
                0.0,
                1.0 / 3.0,
                1.0 / 3.0,
                1.0 / 3.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
        ),
        (
            "Soft",
            [
                0.0,
                1.0 / 7.0,
                1.0 / 7.0,
                1.0 / 7.0,
                1.0 / 7.0,
                1.0 / 7.0,
                1.0 / 7.0,
                1.0 / 7.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
        ),
    ];

    /// Prior probability of the no-play hypothesis.
    pub const NO_PLAY_PRIOR: f64 = 0.1;
    /// Prior share of the shape a calibration measured (the built-in shapes share the rest).
    pub const CALIBRATED_SHAPE_PRIOR: f64 = 0.6;
    /// Default of [`caution`](Self::caution).
    pub const CAUTION_QUANTILE: f64 = 0.3;
    /// Weight the evidence of older take-up windows keeps per new window (a memory of about 20
    /// take-ups).
    pub const FORGETTING: f64 = 0.95;
    /// Frames after a take-up over which the star's motion is measured.
    pub const WINDOW_FRAMES: i32 = 6;
    /// Width σ of the prior over the size (natural log).
    pub const PRIOR_LOG_SIGMA: f64 = 0.9;
    /// Width σ of the prior over the size around a calibration-measured size (natural log).
    pub const PRIOR_LOG_SIGMA_CALIBRATED: f64 = 0.5;
    /// Drift and wander allowance of a take-up window per frame (px), added to the measurement
    /// noise.
    pub const WANDER_PX_PER_FRAME: f64 = 0.03;
    /// Below this much play left (ms) in its direction a pulse is not gated: the gear is engaged
    /// that way.
    pub const GATE_MIN_SLACK_MS: f64 = 60.0;
    /// Weight of a window opened at a reversal where the model expected no play (a full window
    /// weighs 1).
    pub const PROBE_WINDOW_WEIGHT: f64 = 0.1;
    /// Largest compensation added to one pulse (ms); the rest is taken up by the next pulses.
    pub const MAX_COMPENSATION_MS: i32 = 8000;
    /// How far above a measured size (a calibration's or a probe's) the learned size may go,
    /// about one step of [`sizes_ms`](Self::sizes_ms) ([`size_limit_ms`](Self::size_limit_ms)).
    pub const MAX_GROWTH_OVER_MEASURED: f64 = 1.2;

    /// Sizes of the full reversal the hypotheses span (ms): 62.5 … 8000 in steps of 2^(1/4).
    #[must_use]
    pub fn sizes_ms() -> &'static [f64] {
        &SIZES_MS[..]
    }

    /// A play model. `prior_full_reversal_ms` is the prior guess of the play a full reversal
    /// takes up (ms), ≤ 0 for a guess of 500 ms; `limiter` keeps a compensation within the Dec
    /// max duration; `gate` defaults to a new [`ReversalGate`].
    #[must_use]
    pub fn new(
        prior_full_reversal_ms: f64,
        enabled: bool,
        limiter: Option<SharedPulseLimiter>,
        gate: Option<ReversalGate>,
    ) -> Self {
        let mut play = Self {
            gate: gate.unwrap_or_default(),
            hypotheses: Vec::new(),
            log_prior: Vec::new(),
            log_posterior: Vec::new(),
            above_limit: Vec::new(),
            calibrated_weights: None,
            state_known: false,
            last_direction: None,
            last_raw_offset: f64::NAN,
            y_rate_px_per_ms: f64::NAN,
            expected_correction_px: 0.0,
            window: None,
            is_enabled: enabled,
            limiter,
            learn_count: 0,
            prior_full_reversal_ms: if prior_full_reversal_ms > 0.0 {
                prior_full_reversal_ms
            } else {
                500.0
            },
            reversals: 0,
            held_moves: 0,
            learned_windows: 0.0,
            last_compensation_ms: 0,
            caution: Self::CAUTION_QUANTILE,
            gate_enabled: true,
        };
        play.build(None);
        play.log_posterior.copy_from_slice(&play.log_prior);
        play
    }

    /// C# `new PlayModelBacklash(prior)` with the other defaults (enabled, no limiter, a new
    /// gate).
    #[must_use]
    pub fn with_prior(prior_full_reversal_ms: f64) -> Self {
        Self::new(prior_full_reversal_ms, true, None, None)
    }

    /// Optional limiter: a compensation never makes a pulse exceed its Dec max duration.
    #[must_use]
    pub fn limiter(&self) -> Option<&SharedPulseLimiter> {
        self.limiter.as_ref()
    }

    /// Sets the limiter (C# `Limiter` setter).
    pub fn set_limiter(&mut self, limiter: Option<SharedPulseLimiter>) {
        self.limiter = limiter;
    }

    /// Take-up windows learned from since construction (each changes [`state`](Self::state)).
    #[must_use]
    pub fn learn_count(&self) -> i32 {
        self.learn_count
    }

    /// Prior guess of the full reversal's play (ms).
    #[must_use]
    pub fn prior_full_reversal_ms(&self) -> f64 {
        self.prior_full_reversal_ms
    }

    /// True when a calibration measured a shape of the play
    /// ([`seed_from_calibration`](Self::seed_from_calibration)).
    #[must_use]
    pub fn shape_from_calibration(&self) -> bool {
        self.calibrated_weights.is_some()
    }

    /// Largest size the posterior may learn (ms): the size of the grid nearest to
    /// [`MAX_GROWTH_OVER_MEASURED`](Self::MAX_GROWTH_OVER_MEASURED) × a measured size, else no
    /// limit.
    #[must_use]
    pub fn size_limit_ms(&self) -> f64 {
        if self.shape_from_calibration() {
            Self::limit_above(self.prior_full_reversal_ms)
        } else {
            f64::INFINITY
        }
    }

    /// Dec reversals made since construction.
    #[must_use]
    pub fn reversals(&self) -> i32 {
        self.reversals
    }

    /// Pulses held back by the gate since construction.
    #[must_use]
    pub fn held_moves(&self) -> i32 {
        self.held_moves
    }

    /// Take-up windows behind the posterior, each weighted by the forgetting since.
    #[must_use]
    pub fn learned_windows(&self) -> f64 {
        self.learned_windows
    }

    /// Compensation added to the last Dec pulse (ms).
    #[must_use]
    pub fn last_compensation_ms(&self) -> i32 {
        self.last_compensation_ms
    }

    /// Quantile of the needed compensation over the posterior that is added (below the median:
    /// undershoot).
    #[must_use]
    pub fn caution(&self) -> f64 {
        self.caution
    }

    /// Sets [`caution`](Self::caution) (C# `init`).
    #[must_use]
    pub fn with_caution(mut self, caution: f64) -> Self {
        self.caution = caution;
        self
    }

    /// When false, no pulse is held back: the play is tracked and compensated only.
    #[must_use]
    pub fn gate_enabled(&self) -> bool {
        self.gate_enabled
    }

    /// Sets [`gate_enabled`](Self::gate_enabled).
    pub fn set_gate_enabled(&mut self, on: bool) {
        self.gate_enabled = on;
    }

    /// Number of hypotheses (the length of [`PlayModelState::log_posterior`]).
    #[must_use]
    pub fn hypothesis_count(&self) -> usize {
        self.hypotheses.len()
    }

    /// Switches the compensation on or off. The gear is tracked while it is off too
    /// (`pulse_sent` and `track_results` run either way), so switching it on keeps the gear's
    /// position; a host that did not feed the model in between calls `reset_state`.
    pub fn enable(&mut self, on: bool) {
        self.is_enabled = on;
    }

    /// A new prior guess of the full reversal (e.g. the setting changed); what was learned is
    /// kept.
    pub fn set_prior_full_reversal(&mut self, ms: f64) {
        if ms > 0.0
            && (ms - self.prior_full_reversal_ms).abs() > 0.5
            && !self.shape_from_calibration()
        {
            self.prior_full_reversal_ms = ms;
            let evidence = self.evidence();
            let calibrated = self.calibrated_weights.clone();
            self.build(calibrated);
            self.apply_evidence(&evidence);
        }
    }

    /// The model's values now.
    #[must_use]
    pub fn values(&self) -> PlayModelValues {
        let p = self.posterior();
        let north = if self.state_known {
            self.mean(&p, |h| h.slack(GuideDirection::North))
        } else {
            f64::NAN
        };
        let south = if self.state_known {
            self.mean(&p, |h| h.slack(GuideDirection::South))
        } else {
            f64::NAN
        };
        let full = self.mean(&p, |h| h.size_ms);
        let mut engaged = None;
        if self.state_known
            && let Some(d) = self.last_direction
            && self.mean(&p, |h| h.slack(d)) < dotnet_max(Self::GATE_MIN_SLACK_MS, 0.05 * full)
        {
            engaged = Some(d);
        }

        // a Dictionary in insertion order; MaxBy keeps the first maximum
        let mut shape_probability: Vec<(&'static str, f64)> = Vec::new();
        for (k, h) in self.hypotheses.iter().enumerate() {
            if let Some(entry) = shape_probability.iter_mut().find(|e| e.0 == h.shape) {
                entry.1 += p[k];
            } else {
                shape_probability.push((h.shape, 0.0 + p[k]));
            }
        }

        let mut shape = "";
        let mut best = f64::NAN;
        for (i, (name, value)) in shape_probability.iter().enumerate() {
            if i == 0 || dotnet_compare(*value, best) == Ordering::Greater {
                shape = *name;
                best = *value;
            }
        }

        PlayModelValues {
            full_reversal_ms: full,
            slack_north_ms: north,
            slack_south_ms: south,
            engaged,
            state_known: self.state_known,
            shape: shape.to_owned(),
            noise_sigma_px: self.gate.noise_sigma_px(),
            reversals: self.reversals,
            held_moves: self.held_moves,
            learned_windows: self.learned_windows,
            last_compensation_ms: self.last_compensation_ms,
            shape_from_calibration: self.shape_from_calibration(),
        }
    }

    /// What was learned, for the host to store.
    #[must_use]
    pub fn state(&self, now: Time) -> PlayModelState {
        let max = max_of(&self.log_posterior);
        PlayModelState {
            learned_at: now,
            calibrated_weights: self.calibrated_weights.clone(),
            log_posterior: self.log_posterior.iter().map(|v| v - max).collect(),
            learned_windows: self.learned_windows,
        }
    }

    /// Restores what a previous session learned; an invalid state is ignored. The gear's
    /// position is not restored.
    pub fn restore(&mut self, s: Option<&PlayModelState>) -> bool {
        let Some(stored) = s else {
            return false;
        };
        if !valid_weights(stored.calibrated_weights.as_deref(), true) {
            return false;
        }

        let weights = stored
            .calibrated_weights
            .as_deref()
            .map(|w| normalised(&padded(w)));
        let expected = 1 + SIZES * (Self::SHAPES.len() + usize::from(weights.is_some()));
        if stored.log_posterior.len() != expected
            || stored.log_posterior.iter().any(|v| v.is_nan())
            || !stored.log_posterior.iter().any(|v| v.is_finite())
        {
            return false;
        }

        if let Some(w) = &weights {
            // the size a calibration measured is the calibrated shape's mean width
            // (seed_from_calibration)
            let mut sum = 0.0;
            for (i, wi) in w.iter().enumerate() {
                sum += wi * Self::BASE_WIDTHS_MS[i];
            }
            self.prior_full_reversal_ms = dotnet_max(1.0, sum);
        }

        self.build(weights);
        for k in 0..self.log_posterior.len() {
            self.log_posterior[k] = if stored.log_posterior[k].is_finite() {
                stored.log_posterior[k]
            } else {
                -1e6
            };
        }

        self.exclude_above_limit();
        self.learned_windows = dotnet_max(0.0, stored.learned_windows);
        ibc::BacklashCompensation::reset_state(self);
        true
    }

    /// Measures the shape of the play from a calibration's Dec return: the points after the
    /// North leg (gear engaged North) as South pulse time and star motion since the reversal.
    /// The weights are fitted by least squares on the simplex (projected gradient; Duchi et al.
    /// 2008) and become a shape of their own with most of the prior, centred on the fitted size;
    /// what was learned before is forgotten. Returns false when the points do not tell (fewer
    /// than three, no motion, invalid rate).
    #[allow(
        clippy::neg_cmp_op_on_partial_ord,
        reason = "C# `!(x > 0)` also rejects NaN"
    )]
    pub fn seed_from_calibration(&mut self, pts: &[DecTakeUpPoint], y_rate_px_per_ms: f64) -> bool {
        if !(y_rate_px_per_ms > 0.0) || !y_rate_px_per_ms.is_finite() {
            return false;
        }

        let mut usable: Vec<DecTakeUpPoint> = pts
            .iter()
            .filter(|p| p.pulse_ms > 0.0 && p.pulse_ms.is_finite() && p.moved_px.is_finite())
            .copied()
            .collect();
        usable.sort_by(|a, b| dotnet_compare(a.pulse_ms, b.pulse_ms));
        let Some(last) = usable.last().copied() else {
            return false;
        };
        if usable.len() < 3 || last.moved_px <= 0.0 {
            return false;
        }

        // from a gear engaged the other way the play of operator i is its whole width. A width
        // the longest pulse did not get past moves nothing in the points and would only stand
        // in for a lower rate: the fit takes the widths up to FIT_WIDTH_MS and the wider ones
        // the return got past
        let longest = last.pulse_ms;
        let n = Self::BASE_WIDTHS_MS
            .iter()
            .filter(|&&r| r <= FIT_WIDTH_MS || r < longest)
            .count();
        let a: Vec<Vec<f64>> = usable
            .iter()
            .map(|p| {
                Self::BASE_WIDTHS_MS[..n]
                    .iter()
                    .map(|&r| dotnet_max(0.0, p.pulse_ms - r))
                    .collect()
            })
            .collect();
        let y: Vec<f64> = usable
            .iter()
            .map(|p| p.moved_px / y_rate_px_per_ms)
            .collect();
        let Some(fitted) = fit_on_simplex(&a, &y, n) else {
            return false;
        };

        let w = padded(&fitted);

        let mut size = 0.0;
        for (i, wi) in w.iter().enumerate() {
            size += wi * Self::BASE_WIDTHS_MS[i];
        }
        self.prior_full_reversal_ms = dotnet_max(1.0, size);
        self.build(if size > 1.0 { Some(w) } else { None });
        self.log_posterior.copy_from_slice(&self.log_prior);
        self.learned_windows = 0.0;
        ibc::BacklashCompensation::reset_state(self);
        true
    }

    /// Forgets what was learned: the posterior goes back to the prior, which keeps a
    /// calibration's shape and size. For a play that may differ by far now, e.g. on the other
    /// pier side.
    pub fn forget_learned(&mut self) {
        self.log_posterior.copy_from_slice(&self.log_prior);
        self.learned_windows = 0.0;
        self.learn_count += 1;
    }

    /// The gate for pulses that take up play (noise estimate and evidence).
    #[must_use]
    pub fn gate(&self) -> &ReversalGate {
        &self.gate
    }

    // what the model expects the pulse to move the star by, also while the compensation is off
    fn expected_ms(
        &self,
        direction: GuideDirection,
        duration_ms: i32,
        compensation_ms: i32,
    ) -> f64 {
        if duration_ms <= 0 {
            return 0.0;
        }

        if !self.state_known {
            // nothing known about the gear: the compensation is assumed to take up slack, as
            // with the fixed pulse
            return f64::from((duration_ms - compensation_ms).max(0));
        }

        let duration = f64::from(duration_ms);
        self.mean(&self.posterior(), |h| h.forward(direction, duration))
    }

    // ---- hypotheses and prior ----

    fn build(&mut self, calibrated: Option<Vec<f64>>) {
        let shape_prior = (if calibrated.is_none() {
            1.0
        } else {
            1.0 - Self::CALIBRATED_SHAPE_PRIOR
        }) / Self::SHAPES.len() as f64;
        let mut shapes: Vec<(&'static str, Vec<f64>, f64)> = Self::SHAPES
            .iter()
            .map(|(name, weights)| (*name, weights.to_vec(), shape_prior))
            .collect();
        if let Some(c) = &calibrated {
            shapes.push(("Calibrated", c.clone(), Self::CALIBRATED_SHAPE_PRIOR));
        }

        let log_sigma = if calibrated.is_none() {
            Self::PRIOR_LOG_SIGMA
        } else {
            Self::PRIOR_LOG_SIGMA_CALIBRATED
        };
        let sizes = Self::sizes_ms();
        let size_density: Vec<f64> = sizes
            .iter()
            .map(|s| {
                (-0.5 * ((s.ln() - self.prior_full_reversal_ms.ln()) / log_sigma).powf(2.0)).exp()
            })
            .collect();
        let size_sum = sum_of(&size_density);

        let mut list = vec![Hypothesis::no_play()];
        let mut prior = vec![Self::NO_PLAY_PRIOR];
        for (name, weights, shape_prior) in &shapes {
            for (k, &size) in sizes.iter().enumerate() {
                list.push(Hypothesis::new(name, weights, size));
                prior.push((1.0 - Self::NO_PLAY_PRIOR) * shape_prior * size_density[k] / size_sum);
            }
        }

        self.calibrated_weights = calibrated;
        self.hypotheses = list;
        let limit = if self.calibrated_weights.is_none() {
            f64::INFINITY
        } else {
            Self::limit_above(self.prior_full_reversal_ms)
        };
        self.above_limit = self
            .hypotheses
            .iter()
            .map(|h| h.size_ms > limit * (1.0 + 1e-9))
            .collect();
        self.log_prior = prior.iter().map(|&p| dotnet_max(p, 1e-300).ln()).collect();
        self.log_posterior = self.log_prior.clone();
        self.exclude_above_limit();
        self.state_known = false;
        self.last_direction = None;
        self.window = None;
    }

    // the evidence of the windows learned so far, per (shape, size) key: posterior minus prior
    fn evidence(&self) -> HashMap<(&'static str, u64), f64> {
        let mut evidence = HashMap::new();
        for (k, h) in self.hypotheses.iter().enumerate() {
            evidence.insert(
                (h.shape, h.size_ms.to_bits()),
                self.log_posterior[k] - self.log_prior[k],
            );
        }

        evidence
    }

    fn apply_evidence(&mut self, evidence: &HashMap<(&'static str, u64), f64>) {
        for k in 0..self.hypotheses.len() {
            let h = &self.hypotheses[k];
            let e = evidence
                .get(&(h.shape, h.size_ms.to_bits()))
                .copied()
                .unwrap_or(0.0);
            self.log_posterior[k] = self.log_prior[k] + e;
        }

        self.exclude_above_limit();
    }

    // the grid's steps are 19 %: a limit of exactly 1.2 × the measured size could leave no size
    // above the measured one
    fn limit_above(measured_ms: f64) -> f64 {
        let target = (Self::MAX_GROWTH_OVER_MEASURED * measured_ms).ln();
        // MinBy keeps the first minimum
        let sizes = Self::sizes_ms();
        let mut best = sizes[0];
        let mut best_key = (best.ln() - target).abs();
        for &s in &sizes[1..] {
            let key = (s.ln() - target).abs();
            if dotnet_compare(key, best_key) == Ordering::Less {
                best = s;
                best_key = key;
            }
        }
        best
    }

    // the sizes above size_limit_ms keep no weight, whatever the evidence: a small prior alone
    // would be outgrown by a few windows that fit a wider play better
    fn exclude_above_limit(&mut self) {
        for k in 0..self.log_posterior.len() {
            if self.above_limit[k] {
                self.log_posterior[k] = -1e6;
            }
        }
    }

    fn posterior(&self) -> Vec<f64> {
        let max = max_of(&self.log_posterior);
        let mut p: Vec<f64> = self.log_posterior.iter().map(|v| (v - max).exp()).collect();
        let sum = sum_of(&p);
        for v in &mut p {
            *v /= sum;
        }

        p
    }

    fn mean(&self, probabilities: &[f64], value: impl Fn(&Hypothesis) -> f64) -> f64 {
        let mut sum = 0.0;
        for (k, &p) in probabilities.iter().enumerate() {
            if p > 1e-9 {
                sum += p * value(&self.hypotheses[k]);
            }
        }

        sum
    }

    // ---- learning ----

    // Every frame of the window is a measurement of the motion since its start: rⱼ = observedⱼ −
    // predictedⱼ, with the covariance of white noise and wander below; log L = −½ rᵀ C⁻¹ r
    // (Cholesky). The frames in between tell a soft take-up from a hard one, which the total
    // alone cannot.
    #[allow(
        clippy::cast_precision_loss,
        reason = "frame indices of a window (at most WINDOW_FRAMES)"
    )]
    fn learn(&mut self, w: &Window) {
        let n = w.points.len();
        if n < 1 || !self.y_rate_px_per_ms.is_finite() {
            return;
        }

        let sign = if w.direction == GuideDirection::South {
            1
        } else {
            -1
        };
        let observed: Vec<f64> = w
            .points
            .iter()
            .map(|p| f64::from(sign) * (w.start_offset - p.0) / self.y_rate_px_per_ms)
            .collect();

        // covariance of the residuals (ms²): the white noise of each frame with the start's
        // common to all, σ_w²(I + 11ᵀ), and the wander since the start, a random walk
        // q·min(i, j)
        let (white, wander) = self.gate.noise_components();
        let white = if white > 0.0 { white } else { 0.01 };
        let wander = dotnet_max(
            wander,
            Self::WANDER_PX_PER_FRAME * Self::WANDER_PX_PER_FRAME,
        );
        let scale = 1.0 / (self.y_rate_px_per_ms * self.y_rate_px_per_ms);
        let mut covariance = vec![vec![0.0; n]; n];
        for (i, row) in covariance.iter_mut().enumerate() {
            for (j, c) in row.iter_mut().enumerate() {
                let identity = i32::from(i == j);
                *c = scale * (white * f64::from(identity + 1) + wander * ((i.min(j) + 1) as f64));
            }
        }

        if !cholesky(&mut covariance, n) {
            return;
        }

        // a window of weight w counts as that share of a window: its likelihood tempered by w,
        // the older evidence forgotten by FORGETTING^w
        let forgetting = Self::FORGETTING.powf(w.weight);
        let mut residuals = vec![0.0; n];
        for k in 0..self.hypotheses.len() {
            let h = &self.hypotheses[k];
            let mut state = w.start[k].clone();
            let mut predicted = 0.0;
            let mut sent = 0;
            for j in 0..n {
                while sent < w.points[j].1 {
                    let (s, ms) = w.pulses[sent];
                    predicted += f64::from(s * sign) * h.forward_from(&state, s, f64::from(ms));
                    h.move_state(&mut state, f64::from(s) * f64::from(ms));
                    sent += 1;
                }

                residuals[j] = observed[j] - predicted;
            }

            let log_likelihood = -0.5 * mahalanobis_squared(&covariance, &residuals, n);
            self.log_posterior[k] = self.log_prior[k]
                + forgetting * (self.log_posterior[k] - self.log_prior[k])
                + w.weight * log_likelihood;
        }

        self.exclude_above_limit();
        self.learned_windows = forgetting * self.learned_windows + w.weight;
        self.learn_count += 1;
        let max = max_of(&self.log_posterior);
        for v in &mut self.log_posterior {
            *v -= max;
        }
    }
}

impl ibc::BacklashCompensation for PlayModelBacklash {
    fn is_enabled(&self) -> bool {
        self.is_enabled
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "C# (int)Math.Round of a slack in ms"
    )]
    fn pulse_width_ms(&self) -> i32 {
        let p = self.posterior();
        let slack = match self.last_direction {
            Some(d) if self.state_known => self.mean(&p, |h| h.slack(d.opposite())),
            _ => self.mean(&p, |h| h.size_ms),
        };
        slack.round_ties_even() as i32
    }

    fn last_direction(&self) -> Option<GuideDirection> {
        self.last_direction
    }

    fn track_results(
        &mut self,
        o: MoveOptions,
        y_raw_offset: f64,
        _dec_min_move: f64,
        y_rate: f64,
        _now: Time,
    ) {
        if y_rate.is_finite() && y_rate > 0.0 {
            self.y_rate_px_per_ms = y_rate;
        }

        if !y_raw_offset.is_finite() {
            return;
        }

        self.gate.observe(y_raw_offset, self.expected_correction_px);
        self.expected_correction_px = 0.0;
        self.last_raw_offset = y_raw_offset;

        if let Some(mut w) = self.window.take() {
            if (o & MoveOptions::ALGO_RESULT) == MoveOptions::NONE {
                // a recovery or deduced move: the lock position or the star may have jumped
            } else {
                w.points.push((y_raw_offset, w.pulses.len()));
                if i32::try_from(w.points.len()).unwrap_or(i32::MAX) >= Self::WINDOW_FRAMES {
                    self.learn(&w);
                } else {
                    self.window = Some(w);
                }
            }
        }
    }

    fn hold_move(
        &mut self,
        o: MoveOptions,
        y_guide_distance: f64,
        _y_rate: f64,
        _now: Time,
    ) -> bool {
        // also while the gear's position is unknown (after a stop, a Dec guide mode change or a
        // pulse not sent): the play is then assumed centred, and the first pulse either way
        // would get half of it on a noise offset
        if !self.is_enabled
            || !self.gate_enabled
            || (o & MoveOptions::ALGO_RESULT) == MoveOptions::NONE
            || y_guide_distance == 0.0
            || !y_guide_distance.is_finite()
        {
            return false;
        }

        // a pulse the gear follows at once is guiding as usual; one that first has to take up
        // play (a reversal, or the gear floating inside the play) is made only when the offset
        // needs it
        let direction = if y_guide_distance > 0.0 {
            GuideDirection::South
        } else {
            GuideDirection::North
        };
        if self.mean(&self.posterior(), |h| h.slack(direction)) < Self::GATE_MIN_SLACK_MS
            || self.gate.allows(if direction == GuideDirection::South {
                1
            } else {
                -1
            })
        {
            return false;
        }

        self.held_moves += 1;
        true
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "C# (int)Math.Clamp(Math.Floor(comp + 0.5), 0, max)"
    )]
    fn apply(
        &mut self,
        o: MoveOptions,
        y_guide_distance: f64,
        y_amount_ms: &mut i32,
        _now: Time,
    ) -> i32 {
        self.last_compensation_ms = 0;
        if !self.is_enabled
            || (o & MoveOptions::USE_BLC) == MoveOptions::NONE
            || *y_amount_ms <= 0
            || y_guide_distance == 0.0
        {
            return 0;
        }

        let direction = if y_guide_distance > 0.0 {
            GuideDirection::South
        } else {
            GuideDirection::North
        };
        let requested = *y_amount_ms;
        let requested_ms = f64::from(requested);
        let needed: Vec<f64> = self
            .hypotheses
            .iter()
            .map(|h| h.inverse(direction, requested_ms) - requested_ms)
            .collect();
        let comp = weighted_quantile(&needed, &self.posterior(), self.caution);
        let mut max = Self::MAX_COMPENSATION_MS;
        if let Some(limiter) = &self.limiter {
            max = max.min((limiter.lock().max_dec_duration_ms() - requested).max(0));
        }

        let added = dotnet_clamp((comp + 0.5).floor(), 0.0, f64::from(max)) as i32;
        *y_amount_ms += added;
        self.last_compensation_ms = added;
        added
    }

    /// What the pulse moves the star by, as told to the guide algorithm. While the compensation
    /// is off this is the pulse as sent, as with the fixed compensation switched off: the model
    /// still tracks the gear, but does not change the guiding.
    fn effective_ms(&self, d: GuideDirection, duration_ms: i32, comp_ms: i32) -> f64 {
        if self.is_enabled {
            self.expected_ms(d, duration_ms, comp_ms)
        } else {
            f64::from((duration_ms - comp_ms).max(0))
        }
    }

    fn pulse_sent(&mut self, d: GuideDirection, ms: i32) {
        if d.axis() != GuideAxis::Dec || ms <= 0 {
            return;
        }

        let sign = if d == GuideDirection::South { 1 } else { -1 };
        if self.y_rate_px_per_ms.is_finite() {
            self.expected_correction_px += f64::from(sign)
                * self.expected_ms(d, ms, self.last_compensation_ms)
                * self.y_rate_px_per_ms;
        }

        let reversal = self.last_direction.is_some_and(|last| last != d);
        if reversal {
            self.reversals += 1;
        }

        if let Some(open) = self.window.take_if(|w| w.direction != d) {
            // a reversal before the window completed: learn from what it saw up to the last
            // frame
            self.learn(&open);
        }

        // a pulse that takes up play opens a window: what the star does next tells how much
        // play there was. Every reversal does, also when the model expects no play there: else
        // a model sure of no play never measures a play that appears. Such a window weighs
        // PROBE_WINDOW_WEIGHT
        if self.window.is_none()
            && self.last_raw_offset.is_finite()
            && self.y_rate_px_per_ms.is_finite()
        {
            let expects_play =
                self.mean(&self.posterior(), |h| h.slack(d)) >= Self::GATE_MIN_SLACK_MS;
            if expects_play || reversal {
                let start = self.hypotheses.iter().map(|h| h.play.clone()).collect();
                self.window = Some(Window {
                    direction: d,
                    weight: if expects_play {
                        1.0
                    } else {
                        Self::PROBE_WINDOW_WEIGHT
                    },
                    start_offset: self.last_raw_offset,
                    start,
                    pulses: Vec::new(),
                    points: Vec::new(),
                });
            }
        }

        if let Some(w) = &mut self.window {
            w.pulses.push((sign, ms));
        }
        let motor = f64::from(sign) * f64::from(ms);
        for h in &mut self.hypotheses {
            h.move_by(motor);
        }

        self.state_known = true;
        self.last_direction = Some(d);
    }

    fn gear_engaged(&mut self, d: GuideDirection) {
        if d.axis() != GuideAxis::Dec {
            return;
        }

        let sign = if d == GuideDirection::South { 1 } else { -1 };
        for h in &mut self.hypotheses {
            h.engage(sign);
        }

        self.state_known = true;
        self.last_direction = Some(d);
        self.window = None;
        self.gate.reset_evidence();
    }

    fn reset_state(&mut self) {
        for h in &mut self.hypotheses {
            h.centre();
        }

        self.state_known = false;
        self.last_direction = None;
        self.window = None;
        self.expected_correction_px = 0.0;
        self.last_raw_offset = f64::NAN;
        self.gate.reset_evidence();
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

// ---- helpers ----

// .NET double.CompareTo: NaN is smaller than every number and equal to itself
fn dotnet_compare(a: f64, b: f64) -> Ordering {
    match a.partial_cmp(&b) {
        Some(o) => o,
        None => match (a.is_nan(), b.is_nan()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            _ => Ordering::Greater,
        },
    }
}

// .NET Math.Max(double, double): NaN propagates
fn dotnet_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

// .NET Math.Clamp(double, double, double)
fn dotnet_clamp(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

// LINQ Sum over doubles: sequential
fn sum_of(values: &[f64]) -> f64 {
    let mut sum = 0.0;
    for v in values {
        sum += v;
    }
    sum
}

// LINQ Max over doubles: NaN wins, otherwise the largest
fn max_of(values: &[f64]) -> f64 {
    let mut max = values.first().copied().unwrap_or(f64::NAN);
    for &v in values.iter().skip(1) {
        if v > max || v.is_nan() {
            max = v;
        }
    }
    max
}

// in place: the lower triangle becomes L with A = L·Lᵀ; false when A is not positive definite
#[allow(
    clippy::neg_cmp_op_on_partial_ord,
    clippy::needless_range_loop,
    reason = "C# `!(x > 0)` also rejects NaN; index loops as in C#"
)]
fn cholesky(a: &mut [Vec<f64>], n: usize) -> bool {
    for j in 0..n {
        let mut d = a[j][j];
        for k in 0..j {
            d -= a[j][k] * a[j][k];
        }

        if !(d > 0.0) {
            return false;
        }

        a[j][j] = d.sqrt();
        for i in j + 1..n {
            let mut s = a[i][j];
            for k in 0..j {
                s -= a[i][k] * a[j][k];
            }

            a[i][j] = s / a[j][j];
        }
    }

    true
}

// rᵀ A⁻¹ r with A = L·Lᵀ from cholesky: |L⁻¹ r|²
fn mahalanobis_squared(l: &[Vec<f64>], r: &[f64], n: usize) -> f64 {
    let mut z = vec![0.0; n];
    let mut sum = 0.0;
    for i in 0..n {
        let mut s = r[i];
        for k in 0..i {
            s -= l[i][k] * z[k];
        }

        z[i] = s / l[i][i];
        sum += z[i] * z[i];
    }

    sum
}

fn weighted_quantile(values: &[f64], weights: &[f64], q: f64) -> f64 {
    // OrderBy is a stable sort
    let mut order: Vec<usize> = (0..values.len()).collect();
    order.sort_by(|&a, &b| dotnet_compare(values[a], values[b]));
    let mut cumulative = 0.0;
    for &i in &order {
        cumulative += weights[i];
        if cumulative >= q {
            return values[i];
        }
    }

    order.last().map_or(f64::NAN, |&i| values[i])
}

fn valid_weights(w: Option<&[f64]>, allow_null: bool) -> bool {
    match w {
        None => allow_null,
        Some(w) => {
            w.len() >= STORED_WEIGHTS_BEFORE_6000_MS
                && w.len() <= WIDTHS
                && w.iter().all(|&v| v >= 0.0 && v.is_finite())
                && sum_of(w) > 0.5
        }
    }
}

fn padded(w: &[f64]) -> Vec<f64> {
    let mut p = w.to_vec();
    p.resize(WIDTHS.max(w.len()), 0.0);
    p
}

fn normalised(w: &[f64]) -> Vec<f64> {
    let sum = sum_of(w);
    w.iter().map(|v| v / sum).collect()
}

// least squares min ‖A·w − y‖² over the simplex (w ≥ 0, Σ w = 1) by projected gradient with a
// fixed step 1/L
#[allow(
    clippy::cast_precision_loss,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "n ≤ 12; C# `!(x > 0)` also rejects NaN"
)]
fn fit_on_simplex(a: &[Vec<f64>], y: &[f64], n: usize) -> Option<Vec<f64>> {
    let mut lipschitz = 0.0;
    for row in a {
        let mut row_sum = 0.0;
        for v in row {
            row_sum += v * v;
        }
        lipschitz += row_sum;
    }

    if !(lipschitz > 0.0) || !f64::is_finite(lipschitz) {
        return None;
    }

    let mut w = vec![1.0 / n as f64; n];
    let mut grad = vec![0.0; n];
    for _ in 0..5000 {
        grad.fill(0.0);
        for (r, row) in a.iter().enumerate() {
            let mut residual = -y[r];
            for i in 0..n {
                residual += row[i] * w[i];
            }

            for i in 0..n {
                grad[i] += 2.0 * row[i] * residual;
            }
        }

        for i in 0..n {
            w[i] -= grad[i] / (2.0 * lipschitz);
        }

        project_on_simplex(&mut w);
    }

    if w.iter().all(|v| v.is_finite()) {
        Some(w)
    } else {
        None
    }
}

// Euclidean projection onto { w ≥ 0, Σ w = 1 } (Duchi et al. 2008, Fig. 1)
#[allow(clippy::cast_precision_loss, reason = "j < 12")]
fn project_on_simplex(w: &mut [f64]) {
    let mut sorted = w.to_vec();
    sorted.sort_by(|a, b| dotnet_compare(*b, *a));
    let mut cumulative = 0.0;
    let mut theta = 0.0;
    for (j, &v) in sorted.iter().enumerate() {
        cumulative += v;
        let t = (cumulative - 1.0) / (j + 1) as f64;
        if v - t > 0.0 {
            theta = t;
        }
    }

    for v in w.iter_mut() {
        *v = dotnet_max(0.0, *v - theta);
    }
}

/// One play hypothesis: a shape scaled to a size, with its own gear position.
#[derive(Debug, Clone)]
struct Hypothesis {
    shape: &'static str,
    size_ms: f64,
    weights: Vec<f64>,
    widths: Vec<f64>,
    // motor position relative to each operator's centre, ±width/2
    play: Vec<f64>,
}

impl Hypothesis {
    fn new(shape: &'static str, shape_weights: &[f64], size_ms: f64) -> Self {
        let mut mean = 0.0;
        for (i, w) in shape_weights.iter().enumerate() {
            mean += w * PlayModelBacklash::BASE_WIDTHS_MS[i];
        }

        // the widths are scaled so that the full reversal (the weighted mean width) is size_ms
        let scale = if mean > 0.0 { size_ms / mean } else { 0.0 };
        let widths: Vec<f64> = PlayModelBacklash::BASE_WIDTHS_MS
            .iter()
            .map(|r| r * scale)
            .collect();
        Self {
            shape,
            size_ms,
            weights: shape_weights.to_vec(),
            play: vec![0.0; widths.len()],
            widths,
        }
    }

    fn no_play() -> Self {
        let mut weights = [0.0; WIDTHS];
        weights[0] = 1.0;
        Self::new("None", &weights, 0.0)
    }

    fn centre(&mut self) {
        self.play.fill(0.0);
    }

    fn engage(&mut self, sign: i32) {
        for (p, w) in self.play.iter_mut().zip(&self.widths) {
            *p = f64::from(sign) * w / 2.0;
        }
    }

    /// Weighted play left before the star follows a pulse in `direction` fully (ms).
    fn slack(&self, direction: GuideDirection) -> f64 {
        let sign = f64::from(if direction == GuideDirection::South {
            1
        } else {
            -1
        });
        let mut sum = 0.0;
        for i in 0..self.weights.len() {
            sum += self.weights[i] * (self.widths[i] / 2.0 - sign * self.play[i]);
        }

        sum
    }

    /// Star motion (engaged-equivalent ms) of a motor travel in a direction from the current
    /// position.
    fn forward(&self, direction: GuideDirection, motor_ms: f64) -> f64 {
        self.forward_from(
            &self.play,
            if direction == GuideDirection::South {
                1
            } else {
                -1
            },
            motor_ms,
        )
    }

    fn forward_from(&self, state: &[f64], sign: i32, motor_ms: f64) -> f64 {
        let sign = f64::from(sign);
        let mut sum = 0.0;
        for i in 0..self.weights.len() {
            let slack = self.widths[i] / 2.0 - sign * state[i];
            sum += self.weights[i] * dotnet_max(0.0, motor_ms - slack);
        }

        sum
    }

    /// Motor time whose motion is `target_ms` (the piecewise linear inverse of
    /// [`forward`](Self::forward)).
    fn inverse(&self, direction: GuideDirection, target_ms: f64) -> f64 {
        let sign = f64::from(if direction == GuideDirection::South {
            1
        } else {
            -1
        });
        let mut slacks: Vec<(f64, f64)> = (0..self.weights.len())
            .map(|i| {
                (
                    dotnet_max(0.0, self.widths[i] / 2.0 - sign * self.play[i]),
                    self.weights[i],
                )
            })
            .collect();

        // .NET Array.Sort of ≤ 16 elements is an insertion sort: stable
        slacks.sort_by(|a, b| dotnet_compare(a.0, b.0));

        // between consecutive slacks the motion grows with the summed weight of the operators
        // already engaged
        let mut motion = 0.0;
        let mut slope = 0.0;
        let mut u = 0.0;
        for (slack, weight) in slacks {
            if slope > 0.0 && motion + slope * (slack - u) >= target_ms {
                return u + (target_ms - motion) / slope;
            }

            motion += slope * (slack - u);
            u = slack;
            slope += weight;
        }

        if slope > 0.0 {
            u + (target_ms - motion) / slope
        } else {
            u + target_ms
        }
    }

    fn move_by(&mut self, motor_ms: f64) {
        let widths = &self.widths;
        Self::move_with(widths, &mut self.play, motor_ms);
    }

    fn move_state(&self, state: &mut [f64], motor_ms: f64) {
        Self::move_with(&self.widths, state, motor_ms);
    }

    fn move_with(widths: &[f64], state: &mut [f64], motor_ms: f64) {
        for (s, w) in state.iter_mut().zip(widths) {
            let half = w / 2.0;
            *s = dotnet_clamp(*s + motor_ms, -half, half);
        }
    }
}

/// A take-up window: the pulses since a take-up and the frames measured since.
#[derive(Debug, Clone)]
struct Window {
    direction: GuideDirection,
    /// How much the window counts: 1, or [`PlayModelBacklash::PROBE_WINDOW_WEIGHT`].
    weight: f64,
    start_offset: f64,
    /// Play state of every hypothesis before the take-up pulse.
    start: Vec<Vec<f64>>,
    pulses: Vec<(i32, i32)>,
    /// The frames measured since: their offset and how many of `pulses` went out before them.
    points: Vec<(f64, usize)>,
}

/// Serde for an optional `f64` list whose values may be NaN or infinite.
mod float_list_opt {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::float_list;

    #[derive(Serialize, Deserialize)]
    struct List(#[serde(with = "float_list")] Vec<f64>);

    #[allow(
        clippy::ref_option,
        reason = "serde `with` passes the field by reference"
    )]
    pub fn serialize<S: Serializer>(v: &Option<Vec<f64>>, s: S) -> Result<S::Ok, S::Error> {
        match v {
            Some(values) => s.serialize_some(&List(values.clone())),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<f64>>, D::Error> {
        Ok(Option::<List>::deserialize(d)?.map(|l| l.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_named_literals() {
        let state = PlayModelState {
            learned_at: Time::constant(1_768_507_200, 0),
            calibrated_weights: Some(vec![0.0, 1.0]),
            log_posterior: vec![0.0, f64::NEG_INFINITY, -1.5],
            learned_windows: 2.5,
        };
        let json = serde_json::to_string(&state).unwrap();
        assert!(json.contains("\"-Infinity\""), "{json}");
        assert!(json.contains("\"calibratedWeights\""), "{json}");
        let back: PlayModelState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, state);
    }
}
