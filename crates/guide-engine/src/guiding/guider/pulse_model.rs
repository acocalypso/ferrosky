// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.PulseModel.cs

//! Learn the response to real guide pulses during dithers.

use super::{Guider, GuiderInner};
use crate::algorithms::pulse_model::PulseModel;
use crate::algorithms::pulse_model::{PulseModelState, PulseModelValues};
use crate::calibration::mount_transform::MountTransform;
use crate::core::{clock::Time, pulse_command::PulseCommand};
use crate::guiding::events::GuiderEvent;

/// The pulse model and the calibration rates for the current frame.
#[derive(Debug, Default)]
pub(crate) struct PulseModelSeam {
    model: PulseModel,
    stored: Option<PulseModelState>,
    pub(crate) frame: bool,
    pub(crate) rates: (f64, f64),
}

impl PulseModelSeam {
    pub(crate) fn interrupt(&mut self, mount_moved: bool) {
        self.model.interrupt(mount_moved);
    }

    pub(crate) fn dither_started(&mut self, ra_px: f64, dec_px: f64) {
        self.model.dither_started(ra_px, dec_px);
    }
}

impl Guider {
    /// Restore a host-stored pulse response for the next matching calibration.
    pub fn restore_pulse_model(&self, state: Option<PulseModelState>) {
        self.post(move |inner| inner.pulse_model.stored = state);
    }

    /// Pulse response values currently applied to corrections.
    #[must_use]
    pub fn pulse_model_in_use(&self) -> PulseModelValues {
        self.read(GuiderInner::pulse_model_values)
    }

    /// Most recent learned pulse response, including while disabled.
    #[must_use]
    pub fn pulse_model_learned(&self) -> PulseModelValues {
        self.read(|inner| inner.pulse_model.model.values())
    }
}

impl GuiderInner {
    fn pulse_model_values(&self) -> PulseModelValues {
        if self.settings.pulse_model {
            self.pulse_model.model.values()
        } else {
            PulseModelValues::NEUTRAL
        }
    }

    /// Effective RA and Dec rates for sizing corrections.
    pub(super) fn pulse_rates(&self, transform: &MountTransform) -> (f64, f64) {
        let values = self.pulse_model_values();
        (
            transform.x_rate * values.ra_effect,
            transform.y_rate * values.dec_effect,
        )
    }

    /// Begin learning relative to the calibration currently in use.
    pub(super) fn start_pulse_model(&mut self) {
        let pulse = &mut self.pulse_model;
        pulse.interrupt(true);
        if let Some(calibration) = &self.calibration {
            pulse
                .model
                .use_calibration(calibration.timestamp, pulse.stored.as_ref());
        }
    }

    /// Update the pulse response given a measured mount offset.
    pub(super) fn pulse_model_frame_measured(&mut self, ra_px: f64, dec_px: f64, now: Time) {
        let pulse = &mut self.pulse_model;
        let (learned, changed) = pulse.model.frame_measured(ra_px, dec_px, now);
        if !learned {
            return;
        }
        if let Some(state) = pulse.model.state(now) {
            pulse.stored = Some(state.clone());
            self.emit(GuiderEvent::PulseModelLearned { t: now, state });
        }
        if changed {
            self.emit_pulse_model_in_use(now);
        }
    }

    /// Observe only the pulses that were successfully sent.
    pub(super) fn pulse_model_pulses_sent(&mut self, pulses: &[PulseCommand]) {
        if self.pulse_model.frame {
            let (x, y) = self.pulse_model.rates;
            self.pulse_model.model.pulses_sent(pulses, x, y);
        }
    }

    /// Publish values while the pulse model is active.
    pub(super) fn emit_pulse_model_in_use(&mut self, now: Time) {
        if self.settings.pulse_model {
            self.emit(GuiderEvent::PulseModelUpdated {
                t: now,
                values: self.pulse_model.model.values(),
            });
        }
    }
}
