// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Calibration/DecPlayProbe.cs

//! Port of `Calibration/DecPlayProbe.cs`: measures the Dec play again with a kept calibration,
//! e.g. after a slew moved the gear to an unknown side of its play and changed the load on it.
//!
//! The calibration's Dec leg in short: North pulses until the star follows [`ENGAGED_MOVES`] of
//! them in a row (PHD2's backlash clearing), then South pulses back to the start, whose pulse
//! time and motion since the reversal are the take-up curve of the play, as the calibration's
//! South return (`CalibrationData::dec_take_up`). The star ends near where it started, the gear
//! engaged South. The Dec rate is measured again on the engaged North steps
//! ([`DecPlayProbe::rate_px_per_ms`]): the take-up is read against it, and a rate that changed
//! since the calibration (pier side, declination, load) would otherwise bend the curve.

use super::calibration_data::DecTakeUpPoint;
use crate::core::directions::GuideDirection;
use crate::core::pulse_command::PulseCommand;

/// Pulses in a row the star has to follow before the gear counts as engaged (PHD2
/// `BL_BACKLASH_MIN_COUNT`).
pub const ENGAGED_MOVES: i32 = 3;

/// Share of the previous step's motion the last step has to reach for the gear to count as
/// engaged (PHD2: 0.6 of the calibrated motion). Relative to the motion seen rather than to the
/// calibration: after a slew the Dec rate may be half or double the calibrated one.
pub const MOVE_FRACTION: f64 = 0.6;

/// Share of a step's calibrated motion a pulse has to move the star to count as followed at all:
/// the lowest Dec rate, relative to the calibration, the probe still measures.
pub const MIN_MOVE_FRACTION: f64 = 0.25;

/// Star motion one step makes with the gear engaged (px): the resolution of the take-up curve.
pub const STEP_PX: f64 = 1.5;

/// Shortest pulse sent (ms).
pub const MIN_STEP_MS: i32 = 50;

/// Phase of a [`DecPlayProbe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecPlayProbePhase {
    /// North pulses until the star follows them: the gear is then engaged North.
    EngageNorth,
    /// South pulses back to the start: the take-up of the play from a gear engaged North.
    ReturnSouth,
    /// Done: [`DecPlayProbe::take_up`] holds the return, the gear is engaged South.
    Measured,
    /// Given up ([`DecPlayProbe::failure_reason`]): the gear's position is not known.
    Failed,
}

/// The calibrated Dec rate given to [`DecPlayProbe::new`] was not a positive finite number.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error("Dec rate must be positive and finite, got {0}")]
pub struct InvalidDecRate(pub f64);

/// Measures the Dec play with a kept calibration (see the module documentation).
#[derive(Debug, Clone)]
pub struct DecPlayProbe {
    max_play_ms: f64,
    north_steps: Vec<f64>,
    y_rate: f64,
    take_up: Vec<DecTakeUpPoint>,
    started: bool,
    last_px: f64,
    reversal_px: f64,
    followed: i32,
    max_south_ms: f64,
    phase: DecPlayProbePhase,
    step_ms: i32,
    north_ms: i32,
    south_ms: i32,
    rate_measured: bool,
    failure_reason: Option<String>,
    dec_reversed: bool,
}

impl DecPlayProbe {
    /// Creates a probe. `y_rate_px_per_ms` is the calibrated Dec rate, `max_step_ms` the longest
    /// pulse allowed (the max Dec pulse) and `max_play_ms` the largest play to expect (ms of
    /// motor time); beyond it the probe gives up.
    ///
    /// # Errors
    /// [`InvalidDecRate`] when the rate is not positive and finite.
    pub fn new(
        y_rate_px_per_ms: f64,
        max_step_ms: i32,
        max_play_ms: f64,
    ) -> Result<Self, InvalidDecRate> {
        if y_rate_px_per_ms.is_nan() || y_rate_px_per_ms <= 0.0 || !y_rate_px_per_ms.is_finite() {
            return Err(InvalidDecRate(y_rate_px_per_ms));
        }

        let lo = f64::from(MIN_STEP_MS);
        let hi = f64::from(i32::max(MIN_STEP_MS, max_step_ms));
        #[allow(clippy::cast_possible_truncation, reason = "C# `(int)Math.Clamp(...)`")]
        let step_ms = (STEP_PX / y_rate_px_per_ms).round_ties_even().clamp(lo, hi) as i32;
        Ok(Self {
            max_play_ms,
            north_steps: Vec::new(),
            y_rate: y_rate_px_per_ms,
            take_up: Vec::new(),
            started: false,
            last_px: 0.0,
            reversal_px: 0.0,
            followed: 0,
            max_south_ms: 0.0,
            phase: DecPlayProbePhase::EngageNorth,
            step_ms,
            north_ms: 0,
            south_ms: 0,
            rate_measured: false,
            failure_reason: None,
            dec_reversed: false,
        })
    }

    /// Current phase.
    #[must_use]
    pub fn phase(&self) -> DecPlayProbePhase {
        self.phase
    }

    /// Pulse length of the North steps and the longest South step (ms).
    #[must_use]
    pub fn step_ms(&self) -> i32 {
        self.step_ms
    }

    /// North pulse time sent (ms).
    #[must_use]
    pub fn north_ms(&self) -> i32 {
        self.north_ms
    }

    /// South pulse time sent since the reversal (ms).
    #[must_use]
    pub fn south_ms(&self) -> i32 {
        self.south_ms
    }

    /// Dec rate (px/ms) the take-up is read against: measured on the engaged North steps once the
    /// gear engaged, the calibrated rate until then.
    #[must_use]
    pub fn rate_px_per_ms(&self) -> f64 {
        self.y_rate
    }

    /// True when [`DecPlayProbe::rate_px_per_ms`] was measured on the North steps rather than
    /// taken from the calibration.
    #[must_use]
    pub fn rate_measured(&self) -> bool {
        self.rate_measured
    }

    /// The return: South pulse time since the reversal and the star's motion South since then
    /// (px).
    #[must_use]
    pub fn take_up(&self) -> &[DecTakeUpPoint] {
        &self.take_up
    }

    /// Why the probe failed, when it did.
    #[must_use]
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_reason.as_deref()
    }

    /// True when the probe failed because its North pulses moved the star South by several
    /// steps: the calibration's Dec direction does not fit the mount (a wrong Dec-flip setting
    /// after a meridian flip, or a stale calibration).
    #[must_use]
    pub fn dec_reversed(&self) -> bool {
        self.dec_reversed
    }

    /// What the probe is doing, for the status line.
    #[must_use]
    pub fn status(&self) -> String {
        match self.phase {
            DecPlayProbePhase::EngageNorth => format!("Dec play: North {} ms", self.north_ms),
            DecPlayProbePhase::ReturnSouth => format!("Dec play: South {} ms", self.south_ms),
            DecPlayProbePhase::Measured => "Dec play measured".to_string(),
            DecPlayProbePhase::Failed => format!(
                "Dec play not measured: {}",
                self.failure_reason.as_deref().unwrap_or("")
            ),
        }
    }

    /// Rough progress (0..1).
    #[must_use]
    pub fn progress(&self) -> f64 {
        match self.phase {
            DecPlayProbePhase::EngageNorth => {
                0.4 * f64::min(1.0, f64::from(self.followed) / f64::from(ENGAGED_MOVES))
            }
            DecPlayProbePhase::ReturnSouth => {
                0.4 + 0.6
                    * (f64::from(self.south_ms) / f64::max(1.0, self.max_south_ms)).clamp(0.0, 1.0)
            }
            _ => 1.0,
        }
    }

    /// The next frame: the star's Dec position in mount coordinates since the start (px, North
    /// positive), measured after the pulses so far; NaN when the star was not measured. Returns
    /// the next pulse, `None` for none (the probe ended, or nothing was measured).
    pub fn update(&mut self, dec_px: f64) -> Option<PulseCommand> {
        if matches!(
            self.phase,
            DecPlayProbePhase::Measured | DecPlayProbePhase::Failed
        ) || !dec_px.is_finite()
        {
            return None;
        }

        if self.phase == DecPlayProbePhase::EngageNorth {
            self.engage_north(dec_px)
        } else {
            self.return_south(dec_px)
        }
    }

    /// A pulse did not go out as asked: the motion no longer tells the play.
    pub fn abort(&mut self, reason: &str) {
        if !matches!(
            self.phase,
            DecPlayProbePhase::Measured | DecPlayProbePhase::Failed
        ) {
            self.fail(reason);
        }
    }

    fn engage_north(&mut self, dec_px: f64) -> Option<PulseCommand> {
        let expected = f64::from(self.step_ms) * self.y_rate;
        if !self.started {
            self.started = true;
            self.last_px = dec_px;
            return Some(self.north());
        }

        let step = dec_px - self.last_px;
        self.last_px = dec_px;
        self.followed = if step >= MIN_MOVE_FRACTION * expected {
            self.followed + 1
        } else {
            0
        };
        self.north_steps.push(step);

        if dec_px <= -f64::from(ENGAGED_MOVES) * expected {
            // North pulses moving the star South: the calibration does not fit this pointing
            self.dec_reversed = true;
            return self.fail("North pulses moved the star South");
        }

        // engaged once the star followed several pulses in a row and the one before the last
        // already moved it about as far as the last: while the play is still being taken up the
        // motion per pulse grows
        if self.followed >= ENGAGED_MOVES
            && self.north_steps[self.north_steps.len() - 2] >= MOVE_FRACTION * step
        {
            self.measure_rate();
            self.phase = DecPlayProbePhase::ReturnSouth;
            self.reversal_px = dec_px;

            // the play twice over and the way back: a return that takes longer did not happen as
            // measured
            self.max_south_ms =
                self.max_play_ms + 2.0 * dec_px / self.y_rate + 2.0 * f64::from(self.step_ms);
            return self.return_south(dec_px);
        }

        if f64::from(self.north_ms)
            >= self.max_play_ms + f64::from((ENGAGED_MOVES + 2) * self.step_ms)
        {
            let reason = format!(
                "the star did not follow {} ms of North pulses",
                self.north_ms
            );
            return self.fail(&reason);
        }

        Some(self.north())
    }

    fn return_south(&mut self, dec_px: f64) -> Option<PulseCommand> {
        let expected = f64::from(self.step_ms) * self.y_rate;
        if self.south_ms > 0 {
            self.take_up.push(DecTakeUpPoint {
                pulse_ms: f64::from(self.south_ms),
                moved_px: self.reversal_px - dec_px,
            });
        }

        // back at the start (within half a step): done
        if dec_px <= 0.5 * expected {
            self.phase = DecPlayProbePhase::Measured;
            return None;
        }

        if f64::from(self.south_ms) >= self.max_south_ms {
            if self.take_up.last().is_some_and(|p| p.moved_px >= expected) {
                self.phase = DecPlayProbePhase::Measured;
                return None;
            }

            let reason = format!(
                "the star did not follow {} ms of South pulses",
                self.south_ms
            );
            return self.fail(&reason);
        }

        // full steps while the play is taken up, shorter ones to end near the start
        #[allow(clippy::cast_possible_truncation, reason = "C# `(int)Math.Clamp(...)`")]
        let ms = (dec_px / self.y_rate)
            .round_ties_even()
            .clamp(f64::from(MIN_STEP_MS), f64::from(self.step_ms)) as i32;
        self.south_ms += ms;
        Some(PulseCommand::new(GuideDirection::South, ms))
    }

    // the rate from the followed North steps but the first, which may still have taken up the end
    // of the play
    fn measure_rate(&mut self) {
        let n = (ENGAGED_MOVES - 1) as usize;
        let moved: f64 = self.north_steps[self.north_steps.len() - n..].iter().sum();
        let rate = moved / (f64::from(ENGAGED_MOVES - 1) * f64::from(self.step_ms));
        if rate > 0.0 && rate.is_finite() {
            self.y_rate = rate;
            self.rate_measured = true;
        }
    }

    fn north(&mut self) -> PulseCommand {
        self.north_ms += self.step_ms;
        PulseCommand::new(GuideDirection::North, self.step_ms)
    }

    fn fail(&mut self, reason: &str) -> Option<PulseCommand> {
        self.phase = DecPlayProbePhase::Failed;
        self.failure_reason = Some(reason.to_string());
        None
    }
}
