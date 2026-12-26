// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.cs (Predictive and periodic-error integration)

//! Supply Predictive algorithms with frame context and publish their learned models.

use super::{Guider, GuiderInner};
use crate::algorithms::i_guide_algorithm::GuideAlgorithm;
use crate::algorithms::periodic_error::{
    DISCARD_DIFFERENCE, PeriodicErrorContext, PeriodicErrorEstimator, PeriodicErrorModel,
};
use crate::algorithms::predictive::{PredictiveNoteKind, as_predictive, as_predictive_mut};
use crate::core::{GuideAxis, PierSide, Time, hardware::MountSnapshot};
use crate::guiding::{GuiderEvent, settings::AlgorithmSettings};

#[derive(Default, Debug)]
pub(super) struct PredictiveSession {
    stored: Option<PeriodicErrorModel>,
    last_axis_hours: Option<f64>,
}

impl Guider {
    /// Restore a validated RA periodic-error model for use by Predictive.
    pub fn restore_periodic_error(&self, model: Option<PeriodicErrorModel>) {
        self.post(move |inner| inner.restore_periodic_error(model));
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }
    }

    /// Forget the RA periodic error. The host removes any persisted copy separately.
    pub fn forget_periodic_error(&self) {
        self.post(|inner| {
            inner.predictive.stored = None;
            if let Some(algorithm) = as_predictive_mut(inner.corrector.ra_algorithm.as_mut()) {
                algorithm.forget_periodic_error();
            }
        });
        if !self.is_loop_running() {
            self.shared.drain_commands_now();
        }
    }
}

impl GuiderInner {
    fn restore_periodic_error(&mut self, mut model: Option<PeriodicErrorModel>) {
        if let Some(candidate) = &model
            && let Some(reason) = PeriodicErrorEstimator::invalid(candidate)
        {
            let now = self.now();
            self.emit(GuiderEvent::AlgorithmNote {
                t: now,
                axis: GuideAxis::Ra,
                kind: PredictiveNoteKind::PeriodicError,
                message: format!("stored periodic error model discarded: {reason}"),
            });
            if let Some(model) = model.take() {
                self.emit(GuiderEvent::PeriodicErrorModelDiscarded { t: now, model });
            }
        }
        if let Some(candidate) = &model
            && let Some(algorithm) = as_predictive_mut(self.corrector.ra_algorithm.as_mut())
        {
            algorithm.restore_periodic_error(candidate);
        }
        self.predictive.stored = model;
    }

    pub(super) fn restore_configured_periodic_error(
        &mut self,
        replacement: Option<&mut (dyn GuideAlgorithm + 'static)>,
        old: &AlgorithmSettings,
        next: &AlgorithmSettings,
    ) {
        let Some(stored) = &self.predictive.stored else {
            return;
        };
        if let Some(replacement) = replacement {
            if let Some(algorithm) = as_predictive_mut(replacement) {
                algorithm.restore_periodic_error(stored);
            }
        } else if !same_worm(old, next)
            && let Some(algorithm) = as_predictive_mut(self.corrector.ra_algorithm.as_mut())
        {
            algorithm.restore_periodic_error(stored);
        }
    }

    pub(super) fn prepare_algorithms(
        &mut self,
        settling: bool,
        snapshot: &MountSnapshot,
        measurement_sigma_px: Option<f64>,
    ) {
        let has_predictive_ra = as_predictive(self.corrector.ra_algorithm.as_ref()).is_some();
        let context = has_predictive_ra.then(|| self.periodic_context(snapshot));
        if let Some(predictive) = as_predictive_mut(self.corrector.ra_algorithm.as_mut()) {
            predictive.set_settling(settling);
            predictive.set_measurement_sigma_px(measurement_sigma_px);
            predictive.set_periodic_context(context);
        }
        if let Some(predictive) = as_predictive_mut(self.corrector.dec_algorithm.as_mut()) {
            predictive.set_settling(settling);
            predictive.set_measurement_sigma_px(measurement_sigma_px);
        }
    }

    fn periodic_context(&mut self, snapshot: &MountSnapshot) -> PeriodicErrorContext {
        let mut axis_hours = None;
        if snapshot.is_connected
            && let (Some(lst), Some(ra)) =
                (snapshot.sidereal_time_hours, snapshot.right_ascension_hours)
        {
            let west = if snapshot.pier_side == PierSide::West {
                12.0
            } else {
                0.0
            };
            let hours = lst - ra + west;
            let continuous = match self.predictive.last_axis_hours {
                Some(last) => hours + 24.0 * ((last - hours) / 24.0).round_ties_even(),
                None => hours - 24.0 * ((hours + 12.0) / 24.0).floor(),
            };
            axis_hours = Some(continuous);
            self.predictive.last_axis_hours = axis_hours;
        }
        PeriodicErrorContext {
            axis_hours,
            declination_deg: snapshot
                .is_connected
                .then_some(snapshot.declination_deg)
                .flatten(),
            pixel_scale: self.pixel_scale,
            pier_side: if snapshot.is_connected {
                snapshot.pier_side
            } else {
                PierSide::Unknown
            },
        }
    }

    pub(super) fn emit_algorithm_notes(&mut self, now: Time) {
        self.emit_periodic_error_model(now);
        for axis in [GuideAxis::Ra, GuideAxis::Dec] {
            let algorithm = match axis {
                GuideAxis::Ra => self.corrector.ra_algorithm.as_mut(),
                GuideAxis::Dec => self.corrector.dec_algorithm.as_mut(),
            };
            if let Some(predictive) = as_predictive_mut(algorithm) {
                for note in predictive.take_notes() {
                    self.emit(GuiderEvent::AlgorithmNote {
                        t: now,
                        axis,
                        kind: note.kind,
                        message: note.message,
                    });
                }
            }
        }
    }

    fn emit_periodic_error_model(&mut self, now: Time) {
        let Some(predictive) = as_predictive_mut(self.corrector.ra_algorithm.as_mut()) else {
            return;
        };
        let discarded = predictive.take_discarded_periodic_error();
        let learned = predictive.take_periodic_error_model(now);
        if let Some(period) = discarded
            && let Some(model) = self.predictive.stored.take_if(|model| {
                (model.period_seconds - period).abs() <= DISCARD_DIFFERENCE * period
            })
        {
            self.emit(GuiderEvent::PeriodicErrorModelDiscarded { t: now, model });
        }
        if let Some(model) = learned {
            self.predictive.stored = Some(model.clone());
            self.emit(GuiderEvent::PeriodicErrorModel { t: now, model });
        }
    }
}

fn same_worm(old: &AlgorithmSettings, next: &AlgorithmSettings) -> bool {
    let parameter = |algorithm: &AlgorithmSettings, name: &str| {
        algorithm
            .parameters
            .as_ref()
            .and_then(|parameters| parameters.get(name))
            .copied()
            .unwrap_or_default()
    };
    ["wormTeeth", "wormPeriod"].into_iter().all(|name| {
        parameter(old, name).partial_cmp(&parameter(next, name)) == Some(std::cmp::Ordering::Equal)
    })
}
