// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/ContinuousPolarErrorEstimator.cs

//! The TPPA forward model and two-parameter continuous residual estimate.

mod projection;

use ferrosky_astrometry::Atmosphere;
use ferrosky_core::{
    coords::{Equatorial, Horizontal, Site},
    units::Angle,
};
use jiff::Timestamp;
pub use projection::ImageProjection;

use super::{
    determination::{PolarError, PolarErrorDetermination},
    position::{ReferenceFrame, equatorial_from_horizontal},
    vector3::Vector3,
};

const DERIVATIVE_STEP_DEG: f64 = 1.0 / 720.0;
const MAX_ITERATIONS: usize = 20;
const MIN_EIGENVALUE: f64 = 1e-12;
const MAX_CONDITION_NUMBER: f64 = 1e6;
const UPDATE_THRESHOLD_DEG: f64 = 1.0 / 360_000.0;

/// The fit and its geometric diagnostics.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EstimationResult {
    /// Both axes were observable and the fit was sufficiently well conditioned.
    pub success: bool,
    /// Best residual polar error, or the last available iterate for a failed fit.
    pub error: PolarError,
    /// Largest eigenvalue of the normal matrix divided by the smallest.
    pub condition_number: f64,
    /// Angular fit residual in arcseconds.
    pub residual_arcsec: f64,
}

/// Site, atmosphere and time used consistently for a reference and its prediction.
#[derive(Clone, Copy, Debug)]
pub struct ObservationContext {
    /// Observatory site.
    pub site: Site,
    /// The timestamp of the current plate solve.
    pub at: Timestamp,
    /// UT1 minus UTC in seconds.
    pub dut1_s: f64,
    /// Atmosphere used for the observed coordinate transforms.
    pub atmosphere: Atmosphere,
}

impl ObservationContext {
    fn horizontal(self, coordinates: Equatorial) -> Horizontal {
        ReferenceFrame {
            coordinates,
            at: self.at,
            dut1_s: self.dut1_s,
        }
        .to_horizontal(&self.site, self.atmosphere)
    }
}

/// Keep the original reference field fixed and solve for the remaining polar error.
///
/// Both fields are evaluated at the current exposure timestamp.
#[must_use]
pub fn estimate(
    determination: &PolarErrorDetermination,
    observation: ReferenceFrame,
    atmosphere: Atmosphere,
    seed: PolarError,
) -> EstimationResult {
    let context = ObservationContext {
        site: determination.site,
        at: observation.at,
        dut1_s: observation.dut1_s,
        atmosphere,
    };
    estimate_topocentric(
        context.horizontal(determination.reference_frame.coordinates),
        context.horizontal(observation.coordinates),
        determination.initial,
        seed,
    )
}

/// Predict the apparent field center after the mount moves from its initial error to a residual
/// error. All horizontal coordinates use north as zero azimuth and increase toward east.
#[must_use]
pub fn topocentric_for_residual(
    reference: Horizontal,
    initial: PolarError,
    residual: PolarError,
) -> Horizontal {
    predict(
        Vector3::from_horizontal(reference),
        initial.azimuth - residual.azimuth,
        initial.altitude - residual.altitude,
    )
}

/// Predict an equatorial field center in J2000 at the current observation time.
#[must_use]
pub fn equatorial_for_residual(
    reference: Equatorial,
    initial: PolarError,
    residual: PolarError,
    context: ObservationContext,
) -> Equatorial {
    let horizontal = topocentric_for_residual(context.horizontal(reference), initial, residual);
    equatorial_from_horizontal(
        horizontal,
        &context.site,
        context.at,
        context.dut1_s,
        context.atmosphere,
    )
}

/// Project the predicted field center through a plate-solved image's stereographic convention.
#[must_use]
pub fn project_for_residual(
    reference: Equatorial,
    initial: PolarError,
    residual: PolarError,
    context: ObservationContext,
    image: ImageProjection,
) -> Option<[f64; 2]> {
    image.project(equatorial_for_residual(
        reference, initial, residual, context,
    ))
}

fn predict(reference: Vector3, delta_az: Angle, delta_alt: Angle) -> Horizontal {
    let vertical = Vector3::new(0.0, 0.0, 1.0);
    let azimuth_adjusted = reference.rotate(vertical, delta_az);
    let altitude_axis = Vector3::new(0.0, 1.0, 0.0).rotate(vertical, delta_az);
    azimuth_adjusted
        .rotate(altitude_axis, delta_alt)
        .to_horizontal()
}

/// Fit the residual error from two already-transformed field centers at the same timestamp.
///
/// The reference field describes the position before physical adjustments, while the observed
/// field describes the current position. The starting polar error and seed use TPPA axis signs.
#[must_use]
pub fn estimate_topocentric(
    reference: Horizontal,
    observed: Horizontal,
    initial: PolarError,
    seed: PolarError,
) -> EstimationResult {
    let model = Model {
        reference: Vector3::from_horizontal(reference),
        observed,
        initial: [initial.azimuth.deg(), initial.altitude.deg()],
    };
    let mut state = [seed.azimuth.deg(), seed.altitude.deg()];
    let mut lambda = 1e-3;
    let mut cost = model.cost(state);

    for _ in 0..MAX_ITERATIONS {
        let equations = model.normal_equations(state);
        let Some(update) = equations.update(lambda) else {
            return equations.result(state, false);
        };
        if update[0].abs().max(update[1].abs()) < UPDATE_THRESHOLD_DEG {
            break;
        }

        let mut improved = false;
        let mut scale = 1.0;
        while scale >= 0.0625 {
            let candidate = [state[0] + scale * update[0], state[1] + scale * update[1]];
            let next_cost = model.cost(candidate);
            if next_cost < cost {
                state = candidate;
                cost = next_cost;
                lambda = (lambda * 0.5).max(1e-6);
                improved = true;
                break;
            }
            scale *= 0.5;
        }
        if !improved {
            lambda *= 8.0;
            if lambda > 1e6 {
                break;
            }
        }
    }

    let equations = model.normal_equations(state);
    equations.result(state, equations.condition_number <= MAX_CONDITION_NUMBER)
}

struct Model {
    reference: Vector3,
    observed: Horizontal,
    initial: [f64; 2],
}

impl Model {
    fn residual(&self, state: [f64; 2]) -> [f64; 2] {
        let predicted = predict(
            self.reference,
            Angle::from_deg(self.initial[0] - state[0]),
            Angle::from_deg(self.initial[1] - state[1]),
        );
        let mean_altitude = predicted.alt.rad().midpoint(self.observed.alt.rad());
        [
            (predicted.az - self.observed.az).wrap_pm180().deg() * mean_altitude.cos(),
            predicted.alt.deg() - self.observed.alt.deg(),
        ]
    }

    fn cost(&self, state: [f64; 2]) -> f64 {
        let residual = self.residual(state);
        let cost = 0.5 * dot(residual, residual);
        if cost.is_finite() {
            cost
        } else {
            f64::INFINITY
        }
    }

    fn differentiate(&self, state: [f64; 2], axis: usize) -> [f64; 2] {
        let mut positive = state;
        let mut negative = state;
        positive[axis] += DERIVATIVE_STEP_DEG;
        negative[axis] -= DERIVATIVE_STEP_DEG;
        let positive = self.residual(positive);
        let negative = self.residual(negative);
        [
            (positive[0] - negative[0]) / (2.0 * DERIVATIVE_STEP_DEG),
            (positive[1] - negative[1]) / (2.0 * DERIVATIVE_STEP_DEG),
        ]
    }

    fn normal_equations(&self, state: [f64; 2]) -> NormalEquations {
        let residual = self.residual(state);
        let residual_arcsec = dot(residual, residual).sqrt() * 3600.0;
        if !residual_arcsec.is_finite() {
            return NormalEquations {
                matrix: [0.0; 3],
                gradient: [0.0; 2],
                condition_number: f64::INFINITY,
                residual_arcsec: f64::INFINITY,
            };
        }

        let azimuth = self.differentiate(state, 0);
        let altitude = self.differentiate(state, 1);
        let a00 = dot(azimuth, azimuth);
        let a01 = dot(azimuth, altitude);
        let a11 = dot(altitude, altitude);
        let trace = a00 + a11;
        let discriminant = ((a00 - a11).powi(2) + 4.0 * a01 * a01).max(0.0).sqrt();
        let eigen_max = trace.midpoint(discriminant);
        let eigen_min = trace.midpoint(-discriminant);
        let condition_number = if eigen_min > MIN_EIGENVALUE && eigen_max.is_finite() {
            eigen_max / eigen_min
        } else {
            f64::INFINITY
        };
        NormalEquations {
            matrix: [a00, a01, a11],
            gradient: [dot(azimuth, residual), dot(altitude, residual)],
            condition_number,
            residual_arcsec,
        }
    }
}

fn dot(left: [f64; 2], right: [f64; 2]) -> f64 {
    left[0] * right[0] + left[1] * right[1]
}

struct NormalEquations {
    matrix: [f64; 3],
    gradient: [f64; 2],
    condition_number: f64,
    residual_arcsec: f64,
}

impl NormalEquations {
    fn update(&self, lambda: f64) -> Option<[f64; 2]> {
        if !self.condition_number.is_finite() {
            return None;
        }
        let [a00, a01, a11] = self.matrix;
        let (a00, a11) = (a00 + lambda, a11 + lambda);
        let determinant = a00 * a11 - a01 * a01;
        if !determinant.is_finite() || determinant.abs() <= MIN_EIGENVALUE {
            return None;
        }
        let [g0, g1] = self.gradient.map(|gradient| -gradient);
        let result = [
            (a11 * g0 - a01 * g1) / determinant,
            (a00 * g1 - a01 * g0) / determinant,
        ];
        result.into_iter().all(f64::is_finite).then_some(result)
    }

    fn result(&self, state: [f64; 2], success: bool) -> EstimationResult {
        EstimationResult {
            success,
            error: PolarError {
                azimuth: Angle::from_deg(state[0]),
                altitude: Angle::from_deg(state[1]),
            },
            condition_number: self.condition_number,
            residual_arcsec: self.residual_arcsec,
        }
    }
}
