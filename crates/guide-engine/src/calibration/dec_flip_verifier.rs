// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/DecFlipVerifier.cs

//! Port of `Calibration/DecFlipVerifier.cs`: the post-flip Dec self-check.
//!
//! After a flipped calibration is applied, feed each guide frame's Dec error and the Dec
//! correction issued for it. When the Dec error repeatedly grows in the direction opposite to the
//! corrections (the corrections have the wrong sign), the verdict becomes
//! [`DecFlipVerdict::InvertDec`]. Small or noisy errors, backlash (no movement) and correct-sign
//! corrections never trigger.

use crate::core::directions::GuideDirection;
use crate::core::pulse_command::PulseCommand;

/// Tuning of [`DecFlipVerifier`]. Defaults are deliberately conservative.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecFlipVerifierOptions {
    /// Number of Dec corrections evaluated after the flip.
    pub window_corrections: i32,
    /// Maximum guide frames observed (frames without a Dec correction give no evidence).
    pub max_frames: i32,
    /// Wrong-sign corrections needed to invert.
    pub min_wrong_corrections: i32,
    /// Corrections whose expected move (pulse × yRate) is below this are ignored as noise, px.
    pub min_expected_move_px: f64,
    /// A correction counts as wrong (or right) only when the error moved against (or with) the
    /// expected direction by at least this fraction of the expected move, and |error| grew (or
    /// shrank) by the same amount.
    pub move_fraction: f64,
    /// Absolute floor for the move/growth thresholds, px.
    pub min_move_px: f64,
    /// Minimum growth of |Dec error| from the first to the last evaluated frame, px.
    pub min_total_growth_px: f64,
}

impl Default for DecFlipVerifierOptions {
    fn default() -> Self {
        Self {
            window_corrections: 5,
            max_frames: 8,
            min_wrong_corrections: 3,
            min_expected_move_px: 0.5,
            move_fraction: 0.5,
            min_move_px: 0.3,
            min_total_growth_px: 1.0,
        }
    }
}

/// State/verdict of the Dec self-check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DecFlipVerdict {
    /// Not started or finished.
    #[default]
    Inactive,
    /// Collecting evidence.
    Observing,
    /// The window ended without clear evidence of inverted Dec corrections.
    DecOk,
    /// Dec corrections clearly have the wrong sign: flip `y_angle`, alert and persist the
    /// per-mount Dec-flip setting.
    InvertDec,
}

/// Evidence gathered so far.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecFlipCheckResult {
    /// Current verdict.
    pub verdict: DecFlipVerdict,
    /// Frames observed since [`DecFlipVerifier::start`].
    pub frames_observed: i32,
    /// Significant corrections whose effect has been measured.
    pub corrections_evaluated: i32,
    /// Corrections after which the error grew in the direction opposite to the correction.
    pub wrong_sign: i32,
    /// Corrections that moved the star as expected.
    pub right_sign: i32,
    /// |error| at the last evaluated frame minus |error| before the first evaluated correction.
    pub total_growth_px: f64,
}

/// Post-meridian-flip Dec self-check (see the module documentation).
#[derive(Debug, Clone)]
pub struct DecFlipVerifier {
    options: DecFlipVerifierOptions,
    pending_error: Option<f64>,
    pending_expected: f64,
    first_error: Option<f64>,
    last_evaluated_error: f64,
    frames: i32,
    evaluated: i32,
    wrong: i32,
    right: i32,
    wrong_expected_sum: f64,
    verdict: DecFlipVerdict,
}

impl Default for DecFlipVerifier {
    fn default() -> Self {
        Self::new(None)
    }
}

impl DecFlipVerifier {
    /// Creates an inactive verifier; `None` uses the default options.
    #[must_use]
    pub fn new(options: Option<DecFlipVerifierOptions>) -> Self {
        Self {
            options: options.unwrap_or_default(),
            pending_error: None,
            pending_expected: 0.0,
            first_error: None,
            last_evaluated_error: 0.0,
            frames: 0,
            evaluated: 0,
            wrong: 0,
            right: 0,
            wrong_expected_sum: 0.0,
            verdict: DecFlipVerdict::Inactive,
        }
    }

    /// Current verdict.
    #[must_use]
    pub fn verdict(&self) -> DecFlipVerdict {
        self.verdict
    }

    /// True while collecting evidence.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.verdict == DecFlipVerdict::Observing
    }

    /// Starts observing (call when guiding starts with a calibration flipped for the other pier
    /// side).
    pub fn start(&mut self) {
        self.pending_error = None;
        self.first_error = None;
        self.frames = 0;
        self.evaluated = 0;
        self.wrong = 0;
        self.right = 0;
        self.wrong_expected_sum = 0.0;
        self.last_evaluated_error = 0.0;
        self.verdict = DecFlipVerdict::Observing;
    }

    /// Stops observing without a verdict.
    pub fn reset(&mut self) {
        self.pending_error = None;
        self.verdict = DecFlipVerdict::Inactive;
    }

    /// Observes one guide frame.
    ///
    /// `dec_error_px` is the Dec error of this frame in mount coordinates (mount Y of star -
    /// lock, px), NaN when the star was lost; `dec_correction` the Dec pulse issued in response
    /// to this frame (`None` or 0 ms when none); `y_rate_px_per_ms` the Dec calibration rate.
    pub fn observe(
        &mut self,
        dec_error_px: f64,
        dec_correction: Option<PulseCommand>,
        y_rate_px_per_ms: f64,
    ) -> DecFlipCheckResult {
        if self.verdict != DecFlipVerdict::Observing {
            return self.snapshot();
        }

        self.frames += 1;

        if dec_error_px.is_nan() {
            // star lost: the effect of a pending correction can't be measured any more
            self.pending_error = None;
        } else {
            if let Some(prev) = self.pending_error {
                self.evaluate(prev, self.pending_expected, dec_error_px);
                self.pending_error = None;
            }

            let expected = Self::expected_move(dec_correction, y_rate_px_per_ms);
            if expected.abs() >= self.options.min_expected_move_px {
                self.pending_error = Some(dec_error_px);
                self.pending_expected = expected;
            }
        }

        let growth = self
            .first_error
            .map_or(0.0, |f| self.last_evaluated_error.abs() - f.abs());
        if self.is_inverted(growth, false) {
            self.verdict = DecFlipVerdict::InvertDec;
        } else if self.evaluated >= self.options.window_corrections
            || self.frames >= self.options.max_frames
        {
            self.verdict = if self.is_inverted(growth, true) {
                DecFlipVerdict::InvertDec
            } else {
                DecFlipVerdict::DecOk
            };
        }

        self.snapshot()
    }

    /// Expected change of the mount-Y error for a Dec pulse: a South pulse reduces mount Y, a
    /// North pulse increases it (PHD2 `MoveOffset`: yDistance > 0 → SOUTH).
    #[must_use]
    pub fn expected_move(pulse: Option<PulseCommand>, y_rate_px_per_ms: f64) -> f64 {
        let Some(p) = pulse.filter(|p| p.duration_ms > 0) else {
            return 0.0;
        };
        // C# `!(yRate > 0)`
        if y_rate_px_per_ms.is_nan() || y_rate_px_per_ms <= 0.0 {
            return 0.0;
        }

        let amount = f64::from(p.duration_ms) * y_rate_px_per_ms;
        match p.direction {
            GuideDirection::South => -amount,
            GuideDirection::North => amount,
            _ => 0.0,
        }
    }

    fn evaluate(&mut self, before: f64, expected: f64, after: f64) {
        if self.first_error.is_none() {
            self.first_error = Some(before);
        }
        self.last_evaluated_error = after;
        self.evaluated += 1;

        let actual = after - before;
        let threshold = f64::max(
            self.options.move_fraction * expected.abs(),
            self.options.min_move_px,
        );
        let growth = after.abs() - before.abs();

        if actual * expected < 0.0 && actual.abs() >= threshold && growth >= threshold {
            self.wrong += 1;
            self.wrong_expected_sum += expected.abs();
        } else if actual * expected > 0.0 && actual.abs() >= threshold {
            self.right += 1;
        }
    }

    fn is_inverted(&self, total_growth: f64, final_check: bool) -> bool {
        if self.wrong < self.options.min_wrong_corrections {
            return false;
        }

        // Early decision only with unanimous evidence; at the end of the window a clear majority
        // is required.
        let evidence = if final_check {
            self.right * 2 < self.wrong
        } else {
            self.right == 0
        };
        let growth_needed = f64::max(
            self.options.min_total_growth_px,
            0.5 * self.wrong_expected_sum,
        );
        evidence && total_growth >= growth_needed
    }

    fn snapshot(&self) -> DecFlipCheckResult {
        let growth = self
            .first_error
            .map_or(0.0, |f| self.last_evaluated_error.abs() - f.abs());
        DecFlipCheckResult {
            verdict: self.verdict,
            frames_observed: self.frames,
            corrections_evaluated: self.evaluated,
            wrong_sign: self.wrong,
            right_sign: self.right,
            total_growth_px: growth,
        }
    }
}
