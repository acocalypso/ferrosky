// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Instructions/PolarAlignment.cs (continuous measurement and completion)

//! Live measurements, correction overlays and consecutive confirmation.

use std::{sync::Arc, time::Duration};

use ferrosky_core::coords::Equatorial;
use ferrosky_imaging::CapturedImage;
use jiff::Timestamp;

use super::{
    PaEstimation, PaEvent, PaMeasurement, PaMeasurementStatus, PaOutcome, PaStep, axis::Axis,
    sweep::SessionContext,
};
use crate::{
    math::{
        determination::{CorrectionField, DECLINATION_SPREAD_LARGE_ARCSEC, PolarError},
        error_detail::ErrorDetail,
        estimator::{ObservationContext, equatorial_for_residual, estimate},
    },
    workflow::{
        acquisition::SolvedObservation,
        auto_finish::AutoFinishGate,
        reference_star::{ReferenceFrame as ImageProjection, ReferenceStarTracker},
        seams::{PaAdjusterSample, PaError, PaStars},
    },
};

const RETRY_DELAY: Duration = Duration::from_millis(200);

struct Adjusting {
    axis: Axis,
    sample_index: u64,
    seed: PolarError,
    pointing: Equatorial,
    gate: AutoFinishGate,
    star: ReferenceStarTracker,
    last_frame: Option<TrackingImage>,
    step: PaStep,
}

struct TrackingImage {
    projection: ImageProjection,
    at: Timestamp,
    image: Arc<CapturedImage>,
}

impl TrackingImage {
    async fn closest(&self, stars: Option<&dyn PaStars>, near: (f64, f64)) -> Option<(f64, f64)> {
        let stars = stars?;
        stars.closest_star(&self.image, near).await
    }

    async fn select(
        &self,
        tracker: &mut ReferenceStarTracker,
        stars: Option<&dyn PaStars>,
        [x, y]: [f64; 2],
    ) {
        let near = (x, y);
        if self.projection.contains(near) {
            let detected = self
                .closest(stars, near)
                .await
                .filter(|pixel| self.projection.contains(*pixel))
                .unwrap_or(near);
            tracker.lock(self.projection, self.at, detected);
        }
    }
}

pub(super) async fn adjust<F: FnMut(PaEvent) + Send>(
    context: &mut SessionContext<'_, F>,
    axis: Axis,
) -> Result<PaOutcome, PaError> {
    let mut state = Adjusting {
        axis,
        sample_index: 0,
        seed: axis.initial(),
        pointing: axis.field(),
        gate: AutoFinishGate::new(context.options.required_consecutive.max(1)),
        star: ReferenceStarTracker::default(),
        last_frame: None,
        step: PaStep::Adjusting,
    };
    context.step(PaStep::Adjusting, 4);
    context.progress("adjusting", None);
    let field = match &axis {
        Axis::ThreePoint(determination) => {
            axis.correction_field(determination.reference_frame, context.weather())
        }
        Axis::Pole(_) => None,
    };
    let initial = state.measurement(
        context,
        Some(axis.initial()),
        field,
        axis.first_estimation(),
        PaMeasurementStatus::Valid,
        false,
    );
    (context.emit)(PaEvent::Measurement(initial));
    context.begin_motors(0).await;
    loop {
        context.ready().await?;
        if let Some(last_frame) = &state.last_frame
            && let Some(selection) = context.control.take_reference()
        {
            last_frame
                .select(&mut state.star, context.devices.stars, selection)
                .await;
        }
        state.sample_index = state.sample_index.saturating_add(1);
        let solved = context.capture(Some(state.pointing)).await;
        let mut measurement = match solved {
            Ok(observation) => state.update(context, observation).await?,
            Err(error) if error.is_cancelled() => return Err(PaError::Cancelled),
            Err(_) => state.failed(context),
        };
        context.control.check()?;
        if measurement.auto_finish_met && !context.finish_motors(state.sample_index).await {
            state.gate.register(false);
            measurement.auto_finish_met = false;
            measurement.consecutive_below_tolerance = 0;
        }
        (context.emit)(PaEvent::Measurement(measurement));
        if measurement.auto_finish_met {
            context.step(PaStep::Finished, 6);
            context.progress("finished", Some(1.0));
            return Ok(PaOutcome {
                achieved: true,
                final_measurement: Some(measurement),
            });
        }
        state.update_step(context);
        let error = measurement.error.unwrap_or_default();
        context
            .drive_motors(
                state.sample_index,
                PaAdjusterSample {
                    sample_index: state.sample_index,
                    azimuth: error.azimuth,
                    altitude: error.altitude,
                    tolerance: context.options.tolerance,
                    stable: measurement.error.is_some(),
                    near_east_west: measurement.near_east_west,
                },
            )
            .await;
        context.control.check()?;
        let delay = if measurement.status == PaMeasurementStatus::CaptureFailed {
            context.options.wait_between.max(RETRY_DELAY)
        } else {
            context.options.wait_between
        };
        context.control.delay(delay).await?;
    }
}

impl Adjusting {
    async fn update<F: FnMut(PaEvent) + Send>(
        &mut self,
        context: &mut SessionContext<'_, F>,
        observation: SolvedObservation,
    ) -> Result<PaMeasurement, PaError> {
        let frame = context.reference_frame(&observation);
        self.pointing = frame.coordinates;
        let refraction = context.weather();
        let field = self.axis.correction_field(frame, refraction);
        let estimated = match &self.axis {
            Axis::ThreePoint(determination) => {
                let result = estimate(determination, frame, refraction.atmosphere(), self.seed);
                result.success.then_some(result.error)
            }
            Axis::Pole(sweep) => {
                let now = context.attitude(&observation);
                Some(sweep.axis.error(&now, refraction))
            }
        };
        let error = estimated.filter(|error| error.total().rad().is_finite());
        let stable = error.is_some();
        if let Some(error) = error {
            self.seed = error;
        }
        let below =
            error.is_some_and(|error| error.total().rad() <= context.options.tolerance.rad());
        let met = self.gate.register(below) && context.options.auto_finish;
        let status = if stable {
            PaMeasurementStatus::Valid
        } else {
            PaMeasurementStatus::Unstable
        };
        let observation_context = ObservationContext {
            site: context.options.site,
            at: frame.at,
            dut1_s: frame.dut1_s,
            atmosphere: refraction.atmosphere(),
        };
        self.publish_frame(context, observation, observation_context, error)
            .await?;
        Ok(self.measurement(
            context,
            error,
            field,
            self.axis.live_estimation(),
            status,
            met,
        ))
    }

    async fn publish_frame<F: FnMut(PaEvent) + Send>(
        &mut self,
        context: &mut SessionContext<'_, F>,
        observation: SolvedObservation,
        frame: ObservationContext,
        error: Option<PolarError>,
    ) -> Result<(), PaError> {
        let image = observation.image;
        let projection = ImageProjection::from_solution(
            &observation.solution,
            image.frame.width,
            image.frame.height,
        );
        let tracked = TrackingImage {
            image,
            projection,
            at: frame.at,
        };
        if self.last_frame.is_none()
            && let Some(selection) = context.control.take_reference()
        {
            tracked
                .select(&mut self.star, context.devices.stars, selection)
                .await;
        }
        let (x, y) = self
            .star
            .update_async(projection, frame.at, |near| {
                tracked.closest(context.devices.stars, near)
            })
            .await;
        context.control.check()?;
        let reference_star = [x, y];
        let correction = error.and_then(|error| {
            // The pole method keeps no field from before the adjustment: the present one stands
            // where it is with the present error.
            let (field, field_error) = match &self.axis {
                Axis::ThreePoint(determination) => (
                    determination.reference_frame.coordinates,
                    determination.initial,
                ),
                Axis::Pole(_) => (projection.sky_center, error),
            };
            projected_correction(
                (field, field_error),
                error,
                frame,
                projection,
                reference_star,
            )
        });
        (context.emit)(PaEvent::Frame {
            image: tracked.image.clone(),
            reference_star: Some(reference_star),
            correction,
            scale_arcsec_per_px: Some(projection.scale_arcsec_per_px.iter().sum::<f64>() / 2.0),
        });
        self.last_frame = Some(tracked);
        Ok(())
    }

    fn failed<F: FnMut(PaEvent) + Send>(
        &mut self,
        context: &mut SessionContext<'_, F>,
    ) -> PaMeasurement {
        self.gate.register(false);
        context.progress("captureFailed", None);
        self.measurement(
            context,
            None,
            None,
            self.axis.live_estimation(),
            PaMeasurementStatus::CaptureFailed,
            false,
        )
    }

    fn update_step<F: FnMut(PaEvent) + Send>(&mut self, context: &mut SessionContext<'_, F>) {
        let verifying = context.options.auto_finish && self.gate.consecutive() > 0;
        let desired = if verifying {
            PaStep::Verifying
        } else {
            PaStep::Adjusting
        };
        if desired != self.step {
            self.step = desired;
            if verifying {
                context.step(PaStep::Verifying, 5);
                context.progress("verifying", None);
            } else {
                context.step(PaStep::Adjusting, 4);
                context.progress("adjusting", None);
            }
        }
    }

    fn measurement<F>(
        &self,
        context: &SessionContext<'_, F>,
        error: Option<PolarError>,
        field: Option<CorrectionField>,
        estimation: PaEstimation,
        status: PaMeasurementStatus,
        met: bool,
    ) -> PaMeasurement {
        let initial = self.axis.initial();
        let spread = self.axis.declination_spread_arcsec();
        PaMeasurement {
            sample_index: self.sample_index,
            error,
            initial,
            initial_error_large: initial.is_large(),
            initial_error_huge: initial.is_huge(),
            declination_spread_large: spread > DECLINATION_SPREAD_LARGE_ARCSEC,
            declination_spread_arcsec: spread,
            turn_mismatch: self.axis.turn_mismatch(),
            near_east_west: field.is_some_and(CorrectionField::near_east_west),
            distance_to_east_west_deg: field.map(|field| field.distance_to_east_west_deg),
            tolerance: context.options.tolerance,
            consecutive_below_tolerance: self.gate.consecutive(),
            auto_finish_met: met,
            northern: context.options.site.latitude.rad() > 0.0,
            estimation,
            status,
        }
    }
}

/// Where the reference star goes with each correction. `field` stood where it was solved with
/// the error `field_error`.
fn projected_correction(
    (field, field_error): (Equatorial, PolarError),
    residual: PolarError,
    observation: ObservationContext,
    frame: ImageProjection,
    reference_star: [f64; 2],
) -> Option<ErrorDetail> {
    let project = |error| {
        let sky = equatorial_for_residual(field, field_error, error, observation);
        frame.project(sky).map(|(x, y)| [x, y])
    };
    let origin = project(residual)?;
    let mut overlay = ErrorDetail {
        origin,
        altitude: project(PolarError {
            azimuth: residual.azimuth,
            ..PolarError::default()
        })?,
        azimuth: project(PolarError {
            altitude: residual.altitude,
            ..PolarError::default()
        })?,
        total: project(PolarError::default())?,
    };
    overlay.shift([reference_star[0] - origin[0], reference_star[1] - origin[1]]);
    Some(overlay)
}
