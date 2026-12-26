// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.Backlash.cs

//! The Dec backlash pulse the adaptive compensation learned (port of `Guider.Backlash.cs`; PHD2
//! keeps it in its profile). It survives a settings change (the compensation is updated in place)
//! and, through the host, the session, as long as the configured pulse is the one it was learned
//! from. The adaptive range stays that of the configured pulse, so a learned pulse never widens
//! it.

use std::any::Any;

use super::{Guider, GuiderInner};
use crate::algorithms::backlash_compensation::{BacklashCompensation, BacklashState};
use crate::algorithms::i_backlash_compensation::BacklashCompensation as _;
use crate::algorithms::pulse_limiter::SharedPulseLimiter;
use crate::core::clock::Time;
use crate::guiding::events::GuiderEvent;
use crate::guiding::settings::BacklashSettings;

/// The backlash memory of the guider (fields of `Guider.Backlash.cs`).
#[derive(Debug, Default)]
pub(crate) struct BacklashMemory {
    stored: Option<BacklashState>,
    // the pulse the compensation used after the last guide step (a change is a learned pulse)
    pulse_seen: i32,
    // the pulse in use, for the host's status: 0 while the compensation is off
    pulse_ms: i32,
}

impl Guider {
    /// The Dec backlash compensation pulse in use (ms), `None` while the compensation is off.
    #[must_use]
    pub fn dec_backlash_pulse_ms(&self) -> Option<i32> {
        self.read(|g| (g.backlash.pulse_ms > 0).then_some(g.backlash.pulse_ms))
    }

    /// Restores a pulse learned in an earlier session (stored by the host from
    /// `GuiderEvent::BacklashPulseLearned`): used while the configured pulse is the one it was
    /// learned from. `None` forgets it.
    pub fn restore_backlash(&self, s: Option<BacklashState>) {
        self.post(move |g| {
            g.backlash.stored = s;
            let settings = g.settings.backlash.clone();
            let pulse = g.backlash_pulse(&settings);
            let ceiling = backlash_ceiling(&settings);
            if let Some(fixed) = g.fixed_backlash_mut() {
                fixed.set_pulse_width(pulse, settings.floor_ms, ceiling);
            }

            g.backlash_pulse_in_use();
        });
    }
}

// the ceiling of the adaptive range: the setting, or 1.5 × the pulse
fn backlash_ceiling(s: &BacklashSettings) -> i32 {
    if s.ceiling_ms > 0 {
        s.ceiling_ms
    } else {
        BacklashCompensation::default_ceiling(s.pulse_ms)
    }
}

impl GuiderInner {
    /// The fixed compensation in use, mutable (`None` while the play model compensates, M7).
    pub(super) fn fixed_backlash_mut(&mut self) -> Option<&mut BacklashCompensation> {
        let any: &mut dyn Any = self.corrector.backlash_mut();
        any.downcast_mut::<BacklashCompensation>()
    }

    /// Whether the fixed compensation is on, and its pulse.
    pub(super) fn fixed_backlash(&self) -> Option<(bool, i32)> {
        self.corrector
            .backlash()
            .as_any()
            .downcast_ref::<BacklashCompensation>()
            .map(|b| (b.is_enabled(), b.pulse_width_ms()))
    }

    pub(super) fn create_fixed_backlash(
        &mut self,
        s: &BacklashSettings,
        limiter: SharedPulseLimiter,
    ) -> BacklashCompensation {
        let backlash = BacklashCompensation::new(
            self.backlash_pulse(s),
            s.floor_ms,
            backlash_ceiling(s),
            s.enabled,
            Some(limiter),
        );
        self.backlash.pulse_seen = backlash.pulse_width_ms();
        self.backlash.pulse_ms = if backlash.is_enabled() {
            backlash.pulse_width_ms()
        } else {
            0
        };
        backlash
    }

    /// The compensation in use takes the settings and keeps its last direction and history
    /// (`set_pulse_width` leaves equal values alone and clears the history only on a change of
    /// more than 100 ms, as in PHD2).
    pub(super) fn update_fixed_backlash(&mut self, s: &BacklashSettings) {
        let pulse = self.backlash_pulse(s);
        let Some(backlash) = self.fixed_backlash_mut() else {
            return;
        };
        backlash.set_pulse_width(pulse, s.floor_ms, backlash_ceiling(s));

        // off at a 0 ms pulse, as the constructor does
        let enable = s.enabled && backlash.pulse_width_ms() > 0;
        backlash.enable(enable);

        // the pulse set from the settings is not one the compensation learned
        let (width, enabled) = (backlash.pulse_width_ms(), backlash.is_enabled());
        self.backlash.pulse_seen = width;
        self.backlash.pulse_ms = if enabled { width } else { 0 };
    }

    /// The learned pulse while the setting is the one it was learned from (within the setting's
    /// range), else the setting.
    fn backlash_pulse(&self, s: &BacklashSettings) -> i32 {
        match self.backlash.stored {
            Some(learned) if learned.set_pulse_ms == s.pulse_ms => learned.pulse_ms.clamp(
                s.floor_ms.min(s.pulse_ms),
                backlash_ceiling(s).max(s.pulse_ms),
            ),
            _ => s.pulse_ms,
        }
    }

    /// After a guide step: the adaptive compensation may have changed its pulse.
    pub(super) fn backlash_step_done(&mut self, now: Time) {
        let Some(pulse) = self.backlash_pulse_in_use() else {
            return;
        };

        let state = BacklashState {
            set_pulse_ms: self.settings.backlash.pulse_ms,
            pulse_ms: pulse,
        };
        self.backlash.stored = Some(state);
        self.emit(GuiderEvent::BacklashPulseLearned { t: now, state });
    }

    /// Publishes the pulse in use; returns it when it changed since the last call. Only the
    /// fixed compensation learns a pulse.
    fn backlash_pulse_in_use(&mut self) -> Option<i32> {
        let Some((enabled, width)) = self.fixed_backlash() else {
            self.backlash.pulse_ms = 0;
            return None;
        };

        self.backlash.pulse_ms = if enabled { width } else { 0 };
        if width == self.backlash.pulse_seen {
            return None;
        }

        self.backlash.pulse_seen = width;
        Some(width)
    }
}
