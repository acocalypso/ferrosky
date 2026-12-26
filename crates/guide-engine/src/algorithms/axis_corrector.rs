// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/AxisCorrector.cs (PHD2 src/mount.cpp, src/scope.cpp a6c02722)

//! Port of `Algorithms/AxisCorrector.cs` (PHD2 `Mount::MoveOffset`, `Scope::MoveAxis`):
//! the correction pipeline for a mount (non-AO) guider: guide algorithms, minimum pulse, Dec
//! backlash compensation (in Auto), Dec guide mode, max-duration clamp and limit alerts,
//! following PHD2's `MoveOffset` + `MoveAxis` order (the minimum pulse is not in PHD2). It
//! computes pulses only; issuing them is up to the caller.
//!
//! Direction convention (identical to PHD2): inputs are the star's offset from the lock
//! position transformed to mount axes (PHD2 `mountOfs`, px). A positive RA distance is
//! corrected with a **West** pulse and a negative one with East; a positive Dec distance with
//! **South** and a negative one with North. A zero distance reports East/North with duration 0.
//! Durations are `ROUND(|distance / rate|)` with `ROUND(x) = floor(x + 0.5)` and rates in px/ms.
//!
//! The play model reports how much of the submitted pulse actually moves the star. A pulse
//! discarded by the caller invalidates the gear position.

use super::backlash_compensation::BacklashCompensation;
use super::dec_guide_mode_filter;
use super::factory::{DEFAULT_DEC_ALGORITHM, DEFAULT_RA_ALGORITHM};
use super::hysteresis::HysteresisAlgorithm;
use super::i_backlash_compensation as ibc;
use super::i_guide_algorithm::GuideAlgorithm;
use super::move_options::MoveOptions;
use super::play_model_backlash::PlayModelBacklash;
use super::pulse_limiter::{
    LimitedPulse, MIN_MAX_DURATION_MS, PulseLimitAlert, SharedPulseLimiter,
};
use super::resist_switch::ResistSwitchAlgorithm;
use crate::core::clock::Time;
use crate::core::directions::{DecGuideMode, GuideAxis, GuideDirection};
use crate::core::pulse_command::PulseCommand;

/// Shortest guide pulse sent by default, ms (C# `AxisCorrector.DefaultMinPulseMs`).
pub const DEFAULT_MIN_PULSE_MS: i32 = 20;

/// Upper bound of the minimum pulse: the smallest allowed max duration.
pub const MAX_MIN_PULSE_MS: i32 = MIN_MAX_DURATION_MS;

/// Result of one correction computation, carrying PHD2's `GuideStepInfo` move fields.
#[allow(
    clippy::struct_excessive_bools,
    reason = "mirrors the C# GuideCorrection record"
)]
#[derive(Debug, Clone, PartialEq, Default)]
pub struct GuideCorrection {
    /// Options of the move.
    pub options: MoveOptions,
    /// Mount-axis RA offset fed in (px); for deduced moves the deduced amount.
    pub ra_distance_raw: f64,
    /// Mount-axis Dec offset fed in (px); for deduced moves the deduced amount.
    pub dec_distance_raw: f64,
    /// RA distance after the guide algorithm (px).
    pub ra_distance_guide: f64,
    /// Dec distance after the guide algorithm (px).
    pub dec_distance_guide: f64,
    /// RA pulse actually issued (ms, after clamp). 0 = no pulse.
    pub ra_duration: i32,
    /// RA direction: West when `ra_distance_guide` > 0, else East.
    pub ra_direction: GuideDirection,
    /// Dec pulse actually issued (ms, incl. backlash comp, after mode filter and clamp).
    pub dec_duration: i32,
    /// Dec direction: South when `dec_distance_guide` > 0, else North.
    pub dec_direction: GuideDirection,
    /// The RA pulse was clamped to the max duration.
    pub ra_limited: bool,
    /// The Dec pulse was clamped to the max duration.
    pub dec_limited: bool,
    /// Backlash compensation added to the requested Dec pulse (ms; Dec guide mode Auto only),
    /// before mode filter/clamp.
    pub backlash_comp_ms: i32,
    /// True when the Dec guide mode suppressed a non-zero Dec request.
    pub dec_suppressed_by_mode: bool,
    /// True when the backlash play model held back a Dec pulse that would only have taken up
    /// play (no Dec pulse).
    pub dec_held_by_backlash: bool,
    /// Pulses to issue in order (RA first, then Dec); zero-duration axes omitted. Durations
    /// are the final clamped values.
    pub pulses: Vec<PulseCommand>,
    /// Limit-reached alerts raised by this step (0..2).
    pub alerts: Vec<PulseLimitAlert>,
    /// Estimated RA correction applied (px) with the sign of `ra_distance_guide`:
    /// `±ra_duration · xRate`.
    pub ra_correction_px: f64,
    /// Estimated Dec correction applied (px): `±max(0, dec_duration − backlash_comp_ms) · yRate`.
    pub dec_correction_px: f64,
}

/// Correction pipeline for a mount (non-AO) guider.
pub struct AxisCorrector {
    /// RA guide algorithm.
    pub ra_algorithm: Box<dyn GuideAlgorithm>,
    /// Dec guide algorithm.
    pub dec_algorithm: Box<dyn GuideAlgorithm>,
    /// The pulse limiter (shared with the fixed backlash compensation).
    pub limiter: SharedPulseLimiter,
    backlash: Box<dyn ibc::BacklashCompensation>,
    dec_guide_mode: DecGuideMode,
    drift_dec_direction: Option<GuideDirection>,
    min_pulse_ms: i32,
    guiding_enabled: bool,
}

impl std::fmt::Debug for AxisCorrector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AxisCorrector")
            .field("ra_algorithm", &self.ra_algorithm.name())
            .field("dec_algorithm", &self.dec_algorithm.name())
            .field("dec_guide_mode", &self.dec_guide_mode)
            .field("min_pulse_ms", &self.min_pulse_ms)
            .field("guiding_enabled", &self.guiding_enabled)
            .finish_non_exhaustive()
    }
}

fn valid_rate(rate: f64) -> bool {
    rate > 0.0 && rate.is_finite()
}

/// Calls the C# `GuidingEnabled` on an algorithm: the PHD2 ports reset (base-class default),
/// anything else is reset too (the trait default); the Predictive algorithm overrides it.
fn notify_enabled(a: &mut dyn GuideAlgorithm) {
    a.guiding_enabled();
}

/// Calls the C# `GuidingDisabled` on an algorithm: a no-op unless the algorithm overrides it.
fn notify_disabled(a: &mut dyn GuideAlgorithm) {
    a.guiding_disabled();
}

impl AxisCorrector {
    /// Default of `min_pulse_ms` for the guider (the corrector itself defaults to 0, like
    /// PHD2).
    pub const DEFAULT_MIN_PULSE_MS: i32 = DEFAULT_MIN_PULSE_MS;

    /// Creates a corrector. `limiter` defaults to a new one; `backlash` to a disabled fixed
    /// compensation sharing the limiter.
    #[must_use]
    pub fn new(
        ra_algorithm: Box<dyn GuideAlgorithm>,
        dec_algorithm: Box<dyn GuideAlgorithm>,
        limiter: Option<SharedPulseLimiter>,
        backlash: Option<Box<dyn ibc::BacklashCompensation>>,
    ) -> Self {
        let limiter = limiter.unwrap_or_default();
        let backlash = backlash
            .unwrap_or_else(|| Box::new(BacklashCompensation::disabled(Some(limiter.clone()))));
        Self {
            ra_algorithm,
            dec_algorithm,
            limiter,
            backlash,
            dec_guide_mode: DecGuideMode::Auto,
            drift_dec_direction: None,
            min_pulse_ms: 0,
            guiding_enabled: true,
        }
    }

    /// Creates a corrector with PHD2 defaults (Hysteresis RA, `ResistSwitch` Dec) and the given
    /// min-move.
    #[must_use]
    pub fn create_default(min_move: f64) -> Self {
        debug_assert_eq!(DEFAULT_RA_ALGORITHM, super::GuideAlgorithmKind::Hysteresis);
        debug_assert_eq!(
            DEFAULT_DEC_ALGORITHM,
            super::GuideAlgorithmKind::ResistSwitch
        );
        let mut ra = HysteresisAlgorithm::new();
        ra.set_min_move(min_move);
        let mut dec = ResistSwitchAlgorithm::new();
        dec.set_min_move(min_move);
        Self::new(Box::new(ra), Box::new(dec), None, None)
    }

    /// The Dec backlash compensation.
    #[must_use]
    pub fn backlash(&self) -> &dyn ibc::BacklashCompensation {
        self.backlash.as_ref()
    }

    /// The Dec backlash compensation, mutable.
    pub fn backlash_mut(&mut self) -> &mut dyn ibc::BacklashCompensation {
        self.backlash.as_mut()
    }

    /// Swaps the Dec backlash compensation (the guider switching between the fixed one and the
    /// play model); the corrector itself, with its Dec mode, drift direction and limiter, stays.
    pub fn use_backlash(&mut self, backlash: Box<dyn ibc::BacklashCompensation>) {
        self.backlash = backlash;
    }

    /// Replaces the compensation so the caller can retain an inactive play model.
    pub(crate) fn replace_backlash(
        &mut self,
        backlash: Box<dyn ibc::BacklashCompensation>,
    ) -> Box<dyn ibc::BacklashCompensation> {
        std::mem::replace(&mut self.backlash, backlash)
    }

    /// Dec guide mode. PHD2's mount default is Auto.
    #[must_use]
    pub fn dec_guide_mode(&self) -> DecGuideMode {
        self.dec_guide_mode
    }

    /// Sets the Dec guide mode.
    pub fn set_dec_guide_mode(&mut self, mode: DecGuideMode) {
        let was = self.effective_dec_guide_mode();
        self.dec_guide_mode = mode;
        self.effective_dec_guide_mode_changed(was);
    }

    /// Shortest pulse of an algorithm or deduced move (ms); 0 sends any length (PHD2).
    #[must_use]
    pub fn min_pulse_ms(&self) -> i32 {
        self.min_pulse_ms
    }

    /// Sets the shortest pulse, clamped to `0..=MAX_MIN_PULSE_MS`. A shorter pulse is rounded
    /// to 0 or to the minimum, whichever is nearer, and the step reports what is sent. The
    /// rounding comes before the Dec backlash compensation: a request rounded to nothing is no
    /// reversal for it.
    pub fn set_min_pulse_ms(&mut self, ms: i32) {
        self.min_pulse_ms = ms.clamp(0, MAX_MIN_PULSE_MS);
    }

    /// With [`DecGuideMode::Drift`]: the only Dec direction algorithm and deduced moves may
    /// use, `None` for both (set by the guider before each step). Ignored in the other modes.
    #[must_use]
    pub fn drift_dec_direction(&self) -> Option<GuideDirection> {
        self.drift_dec_direction
    }

    /// Sets the drift Dec direction.
    pub fn set_drift_dec_direction(&mut self, d: Option<GuideDirection>) {
        let was = self.effective_dec_guide_mode();
        self.drift_dec_direction = d;
        self.effective_dec_guide_mode_changed(was);
    }

    /// The PHD2 mode the Dec moves are filtered with: Drift narrowed to its direction, the
    /// others as set. The Dec backlash compensation works in Auto only.
    #[must_use]
    pub fn effective_dec_guide_mode(&self) -> DecGuideMode {
        if self.dec_guide_mode != DecGuideMode::Drift {
            return self.dec_guide_mode;
        }
        match self.drift_dec_direction {
            Some(GuideDirection::North) => DecGuideMode::North,
            Some(GuideDirection::South) => DecGuideMode::South,
            _ => DecGuideMode::Auto,
        }
    }

    // PHD2 Scope::SetDecGuideMode: the backlash compensation is off while one direction is
    // guided ("there's no recovery from over-shoots") and starts over with the next mode, as
    // when it is enabled again (ResetBLCState)
    fn effective_dec_guide_mode_changed(&mut self, was: DecGuideMode) {
        if self.effective_dec_guide_mode() != was {
            self.backlash.reset_state();
        }
    }

    /// False when non-manual moves produce no pulses (algorithms still run and see the
    /// offsets), like PHD2's "guiding output disabled".
    #[must_use]
    pub fn guiding_enabled(&self) -> bool {
        self.guiding_enabled
    }

    /// Enables/disables guide output (PHD2 `Mount::SetGuidingEnabled`).
    pub fn set_guiding_enabled(&mut self, enabled: bool, now: Time) {
        if enabled == self.guiding_enabled {
            return;
        }
        self.guiding_enabled = enabled;
        if enabled {
            notify_enabled(self.ra_algorithm.as_mut());
            notify_enabled(self.dec_algorithm.as_mut());

            // avoid sending false positive alerts after guiding is re-enabled
            self.limiter.lock().defer_alert_check(now);
        } else {
            notify_disabled(self.ra_algorithm.as_mut());
            notify_disabled(self.dec_algorithm.as_mut());
        }
    }

    /// Normal guide step: offsets go through the guide algorithms.
    pub fn guide_step(
        &mut self,
        ra_distance_px: f64,
        dec_distance_px: f64,
        x_rate: f64,
        y_rate: f64,
        now: Time,
    ) -> GuideCorrection {
        self.move_offset(
            ra_distance_px,
            dec_distance_px,
            x_rate,
            y_rate,
            MoveOptions::GUIDE_STEP,
            now,
        )
        .unwrap_or_default() // a non-deduced move always produces a correction
    }

    /// Dead-reckoning move from `deduce_result` (star lost / paused). Returns `None` when both
    /// algorithms deduce 0, as PHD2 then issues no move and logs no step.
    pub fn deduced_step(&mut self, x_rate: f64, y_rate: f64, now: Time) -> Option<GuideCorrection> {
        self.move_offset(0.0, 0.0, x_rate, y_rate, MoveOptions::DEDUCED_MOVE, now)
    }

    /// General move (PHD2 `MoveOffset` with explicit options), e.g.
    /// [`MoveOptions::RECOVERY_MOVE`] for fast recenter. Returns `None` only for deduced moves
    /// with nothing to do.
    #[allow(clippy::too_many_lines, clippy::similar_names)]
    pub fn move_offset(
        &mut self,
        ra_distance_px: f64,
        dec_distance_px: f64,
        x_rate: f64,
        y_rate: f64,
        options: MoveOptions,
        now: Time,
    ) -> Option<GuideCorrection> {
        let mut x_distance;
        let mut y_distance;
        let raw_x;
        let raw_y;

        if options.intersects(MoveOptions::ALGO_DEDUCE) {
            x_distance = self.ra_algorithm.deduce_result();
            y_distance = self.dec_algorithm.deduce_result();
            if x_distance == 0.0 && y_distance == 0.0 {
                return None;
            }
            raw_x = x_distance;
            raw_y = y_distance;
        } else {
            x_distance = ra_distance_px;
            raw_x = x_distance;
            y_distance = dec_distance_px;
            raw_y = y_distance;

            // Let BLC track the raw offsets in Dec
            let dec_min_move = self.dec_algorithm.min_move();
            self.backlash
                .track_results(options, y_distance, dec_min_move, y_rate, now);

            if options.intersects(MoveOptions::ALGO_RESULT) {
                // Feed the raw distances to the guide algorithms
                x_distance = self.ra_algorithm.result_at(x_distance, now);
                y_distance = self.dec_algorithm.result_at(y_distance, now);
            }
        }

        // Figure out the guide directions based on the (possibly) updated distances
        let x_direction = if x_distance > 0.0 {
            GuideDirection::West
        } else {
            GuideDirection::East
        };
        let y_direction = if y_distance > 0.0 {
            GuideDirection::South
        } else {
            GuideDirection::North
        };

        let mut alerts = Vec::with_capacity(2);

        let requested_x_amount =
            self.minimum_pulse(Self::duration_for(x_distance, x_rate), options);
        let (x, _) = self.move_axis(x_direction, requested_x_amount, options, now, &mut alerts);

        // Deviation from PHD2: the minimum pulse comes before the backlash compensation, and a
        // request it rounds to nothing is no reversal. Rounded after it, a short reversal
        // could be dropped whole, compensation included, after the compensation had counted
        // it, and the next pulse that way went out without compensation. As in PHD2 the
        // compensation works in Auto only (see effective_dec_guide_mode_changed).
        // The play model holds back a pulse that would only take up play the offset does not
        // need (Auto only, as the compensation).
        let auto = self.effective_dec_guide_mode() == DecGuideMode::Auto;
        let dec_held =
            auto && y_distance != 0.0 && self.backlash.hold_move(options, y_distance, y_rate, now);
        let mut requested_y_amount = if dec_held {
            0
        } else {
            self.minimum_pulse(Self::duration_for(y_distance, y_rate), options)
        };
        let blc = if !dec_held && auto && (requested_y_amount > 0 || self.min_pulse_ms == 0) {
            self.backlash
                .apply(options, y_distance, &mut requested_y_amount, now)
        } else {
            0
        };
        let (y, dec_suppressed) =
            self.move_axis(y_direction, requested_y_amount, options, now, &mut alerts);

        // the gear moves with every Dec pulse; a recovery pulse is clamped to the max
        // duration by the caller
        let algo_or_deduce =
            options.intersects(MoveOptions::ALGO_RESULT | MoveOptions::ALGO_DEDUCE);
        let dec_sent_ms = if algo_or_deduce {
            y.duration_ms
        } else {
            y.duration_ms.min(self.limiter.lock().max_dec_duration_ms())
        };
        let dec_effective_ms = if y.duration_ms > 0 {
            self.backlash.effective_ms(y_direction, y.duration_ms, blc)
        } else {
            0.0
        };
        if dec_sent_ms > 0 {
            self.backlash.pulse_sent(y_direction, dec_sent_ms);
        }

        let mut pulses = Vec::with_capacity(2);
        if x.duration_ms > 0 {
            pulses.push(PulseCommand::new(x_direction, x.duration_ms));
        }
        if y.duration_ms > 0 {
            pulses.push(PulseCommand::new(y_direction, y.duration_ms));
        }

        let ra_sign = if x_direction == GuideDirection::West {
            1.0
        } else {
            -1.0
        };
        let dec_sign = if y_direction == GuideDirection::South {
            1.0
        } else {
            -1.0
        };
        let ra_corr = if valid_rate(x_rate) {
            ra_sign * f64::from(x.duration_ms) * x_rate
        } else {
            0.0
        };
        let dec_corr = if valid_rate(y_rate) {
            dec_sign * dec_effective_ms * y_rate
        } else {
            0.0
        };

        Some(GuideCorrection {
            options,
            ra_distance_raw: raw_x,
            dec_distance_raw: raw_y,
            ra_distance_guide: x_distance,
            dec_distance_guide: y_distance,
            ra_duration: x.duration_ms,
            ra_direction: x_direction,
            dec_duration: y.duration_ms,
            dec_direction: y_direction,
            ra_limited: x.limited,
            dec_limited: y.limited,
            backlash_comp_ms: blc,
            dec_suppressed_by_mode: dec_suppressed,
            dec_held_by_backlash: dec_held,
            pulses,
            alerts,
            // `x == 0.0 ? 0.0 : x` normalises negative zero
            ra_correction_px: if ra_corr == 0.0 { 0.0 } else { ra_corr },
            dec_correction_px: if dec_corr == 0.0 { 0.0 } else { dec_corr },
        })
    }

    // Port of Scope::MoveAxis duration logic (without issuing the pulse). Returns the limited
    // pulse and whether the Dec mode suppressed a non-zero request.
    fn move_axis(
        &mut self,
        direction: GuideDirection,
        duration: i32,
        options: MoveOptions,
        now: Time,
        alerts: &mut Vec<PulseLimitAlert>,
    ) -> (LimitedPulse, bool) {
        let mut duration = duration;
        let mut suppressed_by_mode = false;
        if !self.guiding_enabled && !options.intersects(MoveOptions::MANUAL) {
            // PHD2 throws "Guiding disabled" before any limit handling; the move reports 0 /
            // not limited.
            return (
                LimitedPulse {
                    direction,
                    duration_ms: 0,
                    limited: false,
                    alert: None,
                },
                false,
            );
        }

        let algo_or_deduce =
            options.intersects(MoveOptions::ALGO_RESULT | MoveOptions::ALGO_DEDUCE);
        if !algo_or_deduce {
            return (
                LimitedPulse {
                    direction,
                    duration_ms: duration,
                    limited: false,
                    alert: None,
                },
                false,
            );
        }

        if direction.axis() == GuideAxis::Dec {
            let filtered = dec_guide_mode_filter::apply(
                self.effective_dec_guide_mode(),
                direction,
                duration,
                true,
            );
            suppressed_by_mode = filtered == 0 && duration > 0;
            duration = filtered;
        }

        let limited = self.limiter.lock().limit(direction, duration, now, true);
        if let Some(a) = &limited.alert {
            alerts.push(a.clone());
        }
        (limited, suppressed_by_mode)
    }

    // Deviation from PHD2: an algorithm or deduced pulse shorter than the minimum is rounded to
    // 0 or to the minimum, whichever is nearer (PHD2 sends any length).
    fn minimum_pulse(&self, duration: i32, options: MoveOptions) -> i32 {
        let algo_or_deduce =
            options.intersects(MoveOptions::ALGO_RESULT | MoveOptions::ALGO_DEDUCE);
        if !algo_or_deduce || duration <= 0 || duration >= self.min_pulse_ms {
            return duration;
        }
        if duration * 2 >= self.min_pulse_ms {
            self.min_pulse_ms
        } else {
            0
        }
    }

    /// `ROUND(|distance / rate|)`; 0 for invalid rates and non-finite distances.
    #[must_use]
    pub fn duration_for(distance_px: f64, rate_px_per_ms: f64) -> i32 {
        // Deviation from PHD2: an invalid (0/NaN/negative) rate or a non-finite distance
        // yields 0 instead of undefined behaviour, and durations saturate at i32::MAX.
        if !valid_rate(rate_px_per_ms) || !distance_px.is_finite() {
            return 0;
        }
        let v = (distance_px / rate_px_per_ms).abs() + 0.5;
        let v = v.floor();
        if v >= f64::from(i32::MAX) {
            i32::MAX
        } else {
            v as i32
        }
    }

    /// PHD2 `NotifyGuidingStarted`.
    pub fn guiding_started(&mut self) {
        self.ra_algorithm.guiding_started();
        self.dec_algorithm.guiding_started();
    }

    /// PHD2 `NotifyGuidingStopped`: algorithms reset and backlash state cleared.
    pub fn guiding_stopped(&mut self) {
        self.ra_algorithm.guiding_stopped();
        self.dec_algorithm.guiding_stopped();
        self.backlash.reset_state();
    }

    /// Guiding paused.
    pub fn guiding_paused(&mut self) {
        self.ra_algorithm.guiding_paused();
        self.dec_algorithm.guiding_paused();
    }

    /// Guiding resumed.
    pub fn guiding_resumed(&mut self) {
        self.ra_algorithm.guiding_resumed();
        self.dec_algorithm.guiding_resumed();
    }

    /// PHD2 `NotifyGuidingDithered` with the dither in mount coordinates (px). Also starts the
    /// limit-alert grace period.
    pub fn guiding_dithered(&mut self, ra_px: f64, dec_px: f64, now: Time) {
        self.ra_algorithm.guiding_dithered(ra_px);
        self.dec_algorithm.guiding_dithered(dec_px);

        // Deviation from PHD2: PHD2 only defers limit alerts when guiding output is
        // re-enabled; the engine also defers them after a dither (fast-recenter/settle can
        // legitimately saturate).
        self.limiter.lock().defer_alert_check(now);
    }

    /// Settling after a dither finished.
    pub fn guiding_dither_settle_done(&mut self, success: bool) {
        self.ra_algorithm.guiding_dither_settle_done(success);
        self.dec_algorithm.guiding_dither_settle_done(success);
    }

    /// PHD2 `NotifyDirectMove` (mount px).
    pub fn direct_move_applied(&mut self, ra_px: f64, dec_px: f64) {
        self.ra_algorithm.direct_move_applied(ra_px);
        self.dec_algorithm.direct_move_applied(dec_px);
    }

    /// The corrections that actually went out for the last step, per axis (mount px, the
    /// amount by which a positive offset is reduced).
    pub fn corrections_applied(&mut self, ra_px: f64, dec_px: f64) {
        self.ra_algorithm.correction_applied(ra_px);
        self.dec_algorithm.correction_applied(dec_px);
    }

    /// The correction the `pulses` of a step apply (mount px, same sign as
    /// `ra_correction_px`); the backlash compensation of a Dec pulse only takes up slack.
    #[must_use]
    pub fn correction_of(
        pulses: &[PulseCommand],
        x_rate: f64,
        y_rate: f64,
        backlash_comp_ms: i32,
    ) -> (f64, f64) {
        let mut ra = 0.0;
        let mut dec = 0.0;
        for p in pulses {
            match p.direction {
                GuideDirection::West => ra += f64::from(p.duration_ms) * x_rate,
                GuideDirection::East => ra -= f64::from(p.duration_ms) * x_rate,
                GuideDirection::South => {
                    dec += f64::from((p.duration_ms - backlash_comp_ms).max(0)) * y_rate;
                }
                GuideDirection::North => {
                    dec -= f64::from((p.duration_ms - backlash_comp_ms).max(0)) * y_rate;
                }
            }
        }

        (
            if valid_rate(x_rate) { ra } else { 0.0 },
            if valid_rate(y_rate) { dec } else { 0.0 },
        )
    }

    /// The correction the `pulses` of `corr` apply as the caller sends them (after its own
    /// clamps or removals). A matching Dec pulse uses the play model's predicted effective
    /// motion. If a planned Dec move was discarded, the model forgets its gear position.
    #[must_use]
    pub fn correction_of_step(
        &mut self,
        corr: &GuideCorrection,
        pulses: &[PulseCommand],
        x_rate: f64,
        y_rate: f64,
    ) -> (f64, f64) {
        let fixed = Self::correction_of(pulses, x_rate, y_rate, corr.backlash_comp_ms);
        if !self.backlash.as_any().is::<PlayModelBacklash>() {
            return fixed;
        }
        let mut dec_pulses = pulses
            .iter()
            .filter(|pulse| pulse.direction.axis() == GuideAxis::Dec);
        let Some(pulse) = dec_pulses.next() else {
            if corr.dec_duration > 0 {
                self.backlash.reset_state();
            }
            return (fixed.0, 0.0);
        };
        if dec_pulses.next().is_none()
            && pulse.direction == corr.dec_direction
            && pulse.duration_ms == corr.dec_duration
        {
            (fixed.0, corr.dec_correction_px)
        } else {
            fixed
        }
    }
}

#[cfg(test)]
mod play_model_tests {
    use super::*;
    use crate::algorithms::i_backlash_compensation::BacklashCompensation as _;
    use crate::algorithms::identity::IdentityAlgorithm;

    #[test]
    fn submitted_dec_pulse_uses_its_predicted_motion_and_dropped_pulse_resets_gear() {
        let mut play = PlayModelBacklash::with_prior(900.0);
        play.gear_engaged(GuideDirection::North);
        let mut corrector = AxisCorrector::new(
            Box::new(IdentityAlgorithm::new()),
            Box::new(IdentityAlgorithm::new()),
            None,
            Some(Box::new(play)),
        );
        let rate = 0.003;
        let correction = corrector.guide_step(0.0, 1.0, rate, rate, Time::UNIX_EPOCH);
        assert!(correction.dec_duration > 0);
        let actual = corrector.correction_of_step(&correction, &correction.pulses, rate, rate);
        assert_eq!(actual.1.to_bits(), correction.dec_correction_px.to_bits());

        let dropped = corrector.correction_of_step(&correction, &[], rate, rate);
        assert_eq!(dropped.1.to_bits(), 0.0_f64.to_bits());
        let play = corrector
            .backlash()
            .as_any()
            .downcast_ref::<PlayModelBacklash>()
            .unwrap();
        assert!(!play.values().state_known);
    }
}
