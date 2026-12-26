// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.DecDirection.cs

//! Open-loop declination drift and the direction allowed by Drift mode.

use super::{Guider, GuiderInner};
use crate::algorithms::dec_direction_policy::{
    DecDirectionNoteKind, DecDirectionPolicy, DecDirectionState,
};
use crate::algorithms::dec_drift_estimator::{DecDriftEstimator, DriftEstimate};
use crate::algorithms::i_backlash_compensation::BacklashCompensation;
use crate::algorithms::pulse_limiter::SharedPulseLimiter;
use crate::core::clock::Time;
use crate::core::directions::{DecGuideDirection, DecGuideMode};
use crate::guiding::events::GuiderEvent;
use crate::guiding::guide_errors::GuideErrorCode;

/// The Dec-direction state of the guider (fields of `Guider.DecDirection.cs`).
#[derive(Debug, Default)]
pub(crate) struct DecDirectionSeam {
    pub(crate) dec_drift: DecDriftEstimator,
    policy: DecDirectionPolicy,
    state: Option<DecDirectionState>,
}

impl Guider {
    /// Latest direction and drift estimate while Drift mode is selected.
    #[must_use]
    pub fn dec_direction(&self) -> Option<DecDirectionState> {
        self.read(|inner| inner.dec_direction.state)
    }

    /// Direction the corrector currently allows, or either direction while settling.
    #[must_use]
    pub fn drift_dec_direction_now(&self) -> Option<crate::core::GuideDirection> {
        self.read(|inner| inner.corrector.drift_dec_direction())
    }

    /// The open-loop Dec drift estimate (C# `OpenLoopDecDrift`, for tests and benchmarks).
    #[must_use]
    pub fn open_loop_dec_drift(&self) -> Option<DriftEstimate> {
        self.read(|inner| inner.dec_direction.dec_drift.estimate())
    }

    /// The Dec wander rate of the open-loop position, px²/s (C# `DecWanderRate`: no noise
    /// variance subtracted).
    #[must_use]
    pub fn dec_wander_rate(&self) -> f64 {
        self.read(|inner| inner.dec_direction.dec_drift.wander_rate(0.0))
    }

    /// The Dec dead band the drift estimate measured, px (C# `DecBacklashPx`).
    #[must_use]
    pub fn dec_backlash_px(&self) -> f64 {
        self.read(|inner| inner.dec_direction.dec_drift.backlash_px())
    }

    /// Runs `f` with the corrector's Dec backlash compensation and pulse limiter in use (C#
    /// `BacklashNow`, `LimiterNow`). `f` must not call other methods of this guider.
    pub fn with_backlash_and_limiter<R>(
        &self,
        f: impl FnOnce(&dyn BacklashCompensation, &SharedPulseLimiter) -> R,
    ) -> R {
        self.read(|inner| f(inner.corrector.backlash(), &inner.corrector.limiter))
    }
}

impl GuiderInner {
    /// Guiding (re)started, a meridian flip, the Dec axis reversed, other pixels: drift and
    /// direction are learned anew.
    pub(super) fn reset_dec_direction(&mut self, reason: &str) {
        self.dec_direction.dec_drift.reset();
        self.reset_direction_policy(false, self.settings.dec_guide_mode, reason);
    }

    /// The Dec guide mode changed.
    pub(super) fn dec_guide_mode_changed(&mut self, was: DecGuideMode, now: DecGuideMode) {
        if was == now {
            return;
        }

        // also while paused (e.g. for a flip or dither) or after a lost star: resuming and
        // reacquiring go on with the same calibration without BeginGuiding's check
        if now != DecGuideMode::Off
            && self.state.is_guiding_active()
            && self
                .calibration
                .as_ref()
                .is_some_and(|c| !c.has_dec_calibration())
        {
            // the corrector gives every Dec pulse 0 ms without a Dec rate; the next start
            // calibrates again (BeginGuiding)
            self.alert(
                GuideErrorCode::NotCalibrated,
                Some(
                    "Dec guiding was switched on, but the calibration was made with Dec guiding off: Dec is not guided until guiding is started again, which calibrates"
                        .to_owned(),
                ),
            );
        }

        self.reset_direction_policy(true, now, "Dec guide mode Drift");
    }

    fn reset_direction_policy(&mut self, keep_hold: bool, mode: DecGuideMode, reason: &str) {
        let direction = &mut self.dec_direction;
        direction.policy.reset(keep_hold);
        direction.policy.take_notes();
        self.corrector.set_drift_dec_direction(None);
        direction.state = (mode == DecGuideMode::Drift).then(|| direction.policy.state(None));
        if direction.state.is_some() {
            direction.policy.note_reset(reason);
            self.emit_dec_direction_notes(self.now());
        }
    }

    /// One guide frame with a measured offset, before its correction is computed: the open-loop
    /// Dec position gets the sample (not while settling). Outside Drift mode the corrector
    /// guides both directions.
    pub(super) fn update_dec_direction(&mut self, now: Time, dec_offset_px: f64, settling: bool) {
        let drift = self.settings.dec_guide_mode == DecGuideMode::Drift;
        let direction = &mut self.dec_direction;
        let one_way = direction.policy.direction() != DecGuideDirection::Both;
        direction.dec_drift.set_guard_reversals(drift && one_way);
        direction
            .dec_drift
            .set_doubt_backlash(drift && !one_way && direction.policy.faded());
        if !settling {
            direction.dec_drift.add(now, dec_offset_px);
        }
        let estimate = direction.dec_drift.estimate();
        if !drift {
            direction.policy.observe(now, estimate);
            self.corrector.set_drift_dec_direction(None);
            return;
        }
        direction
            .policy
            .update(now, estimate, dec_offset_px, settling, self.pixel_scale);
        direction
            .dec_drift
            .set_guard_reversals(direction.policy.direction() != DecGuideDirection::Both);
        self.corrector.set_drift_dec_direction(if settling {
            None
        } else {
            direction.policy.allowed()
        });
        direction.state = Some(direction.policy.state(estimate));
        self.emit_dec_direction_notes(now);
    }

    fn emit_dec_direction_notes(&mut self, now: Time) {
        let notes = self.dec_direction.policy.take_notes();
        for note in notes {
            let mut message = note.message;
            if note.kind == DecDirectionNoteKind::Summary {
                use std::fmt::Write as _;
                let drift = &self.dec_direction.dec_drift;
                let jumps = drift.jumps();
                let suffix = if jumps == 1 { "" } else { "s" };
                let _ = write!(
                    message,
                    ", Dec dead band {:.1} px, {jumps} jump{suffix} left out",
                    drift.backlash_px()
                );
            }
            self.emit(GuiderEvent::DecDirectionNote {
                t: now,
                kind: note.kind,
                direction: self.dec_direction.policy.direction(),
                message,
            });
        }
    }
}
