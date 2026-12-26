// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/AutomatedAdjustmentController.cs

//! Learns how the axes act on the measured error and chooses bounded correction moves.
//!
//! The local model is `delta_error = A * command`, with the error `[azimuth, altitude]` in degrees
//! and the command `[azimuth, altitude]` in units of the axes.

use std::collections::VecDeque;

/// Probes identify the response; azimuth reacts much more coarsely than altitude.
const PROBES: [f64; 2] = [10.0, 1.0];
/// Smaller commands are likely lost in play or slop.
const MINIMUM_MOVE: f64 = 0.05;
/// Large errors are corrected over several cycles.
const MAXIMUM_MOVE: f64 = 5.0;
const DAMPING: f64 = 1e-6;
/// Relative, so that small gains are not rejected.
const RELATIVE_DETERMINANT_TOLERANCE: f64 = 1e-12;
/// A correction that makes the error worse than this discards the model.
const WORSENING_FACTOR: f64 = 1.05;
const MAX_CONDITION: f64 = 1e6;
const MAX_SAMPLES: usize = 12;

type Vector = [f64; 2];

/// A move to make, or none with the reason.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutomatedAdjustmentPlan {
    /// Azimuth command.
    pub azimuth: f64,
    /// Altitude command.
    pub altitude: f64,
    /// The move only identifies the response of an axis.
    pub probe: bool,
    /// Why the plan was chosen.
    pub reason: &'static str,
}

impl AutomatedAdjustmentPlan {
    /// The plan moves an axis.
    #[must_use]
    pub fn has_movement(&self) -> bool {
        self.azimuth.abs() > 0.0 || self.altitude.abs() > 0.0
    }

    fn hold(reason: &'static str) -> Self {
        Self::correction([0.0, 0.0], reason)
    }

    fn correction([azimuth, altitude]: Vector, reason: &'static str) -> Self {
        Self {
            azimuth,
            altitude,
            probe: false,
            reason,
        }
    }

    fn command(&self) -> Vector {
        [self.azimuth, self.altitude]
    }
}

struct Sample {
    command: Vector,
    delta: Vector,
}

/// Response of the error to one unit of each axis.
struct Model {
    azimuth: Vector,
    altitude: Vector,
}

/// The correction controller of an adjuster without one of its own.
///
/// Feed a measurement, take a plan, report how it went, repeat.
#[derive(Default)]
pub struct AutomatedAdjustmentController {
    samples: VecDeque<Sample>,
    observation: Option<Vector>,
    /// The executed plan and the error before it.
    pending: Option<(AutomatedAdjustmentPlan, Vector)>,
}

impl AutomatedAdjustmentController {
    /// Samples in the model.
    #[must_use]
    pub fn sample_count(&self) -> usize {
        self.samples.len()
    }

    /// The samples determine the response of both axes.
    #[must_use]
    pub fn has_response_model(&self) -> bool {
        self.model().is_some()
    }

    /// Forget everything learned.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Take the latest residual error in degrees. After an executed plan the change since then
    /// becomes a sample.
    pub fn update_observation(&mut self, azimuth_deg: f64, altitude_deg: f64) {
        let latest = [azimuth_deg, altitude_deg];
        if let Some((plan, before)) = self.pending.take() {
            self.samples.push_back(Sample {
                command: plan.command(),
                delta: [latest[0] - before[0], latest[1] - before[1]],
            });
            if self.samples.len() > MAX_SAMPLES {
                self.samples.pop_front();
            }
            if !plan.probe && norm(latest) > norm(before) * WORSENING_FACTOR {
                self.samples.clear();
            }
        }
        self.observation = Some(latest);
    }

    /// The next move: a probe until the response is known, then a correction that improves the
    /// predicted error, or none.
    #[must_use]
    pub fn create_plan(&self) -> AutomatedAdjustmentPlan {
        let Some(error) = self.observation else {
            return AutomatedAdjustmentPlan::hold(
                "No continuous error measurement is available yet.",
            );
        };
        let Some(model) = self.model() else {
            return self.probe([true, true]);
        };
        let plan = corrective_plan(&model, error);
        #[allow(
            clippy::float_cmp,
            reason = "an axis without any response gives exact zeros"
        )]
        let silent = [model.azimuth, model.altitude].map(|response| response == [0.0, 0.0]);
        if plan.has_movement() || silent == [false, false] {
            plan
        } else {
            self.probe(silent)
        }
    }

    /// The plan was executed; the next measurement shows its effect.
    pub fn note_success(&mut self, plan: AutomatedAdjustmentPlan) {
        if let Some(before) = self.observation
            && plan.has_movement()
        {
            self.pending = Some((plan, before));
        }
    }

    /// The plan failed: nothing may be learned from it.
    pub fn note_failure(&mut self) {
        self.pending = None;
    }

    /// Probe the less observed of the eligible axes, measured in probe sizes.
    fn probe(&self, eligible: [bool; 2]) -> AutomatedAdjustmentPlan {
        let excitation = |axis: usize| -> f64 {
            self.samples
                .iter()
                .map(|sample| sample.command[axis].abs() / PROBES[axis])
                .sum()
        };
        let (command, reason) = if eligible[0] && (!eligible[1] || excitation(0) <= excitation(1)) {
            ([PROBES[0], 0.0], "Probing azimuth response")
        } else {
            ([0.0, PROBES[1]], "Probing altitude response")
        };
        AutomatedAdjustmentPlan {
            probe: true,
            ..AutomatedAdjustmentPlan::correction(command, reason)
        }
    }

    /// Least-squares fit of the samples, unless they are too few or too one-sided.
    fn model(&self) -> Option<Model> {
        if self.samples.len() < 2 {
            return None;
        }
        let sum = |term: &dyn Fn(&Sample) -> f64| -> f64 { self.samples.iter().map(term).sum() };
        let s00 = sum(&|s| s.command[0] * s.command[0]);
        let s01 = sum(&|s| s.command[0] * s.command[1]);
        let s11 = sum(&|s| s.command[1] * s.command[1]);
        let determinant = s00 * s11 - s01 * s01;
        if determinant <= DAMPING {
            return None;
        }
        let trace = s00 + s11;
        let discriminant = (trace * trace - 4.0 * determinant).max(0.0).sqrt();
        let largest = f64::midpoint(trace, discriminant);
        let smallest = f64::midpoint(trace, -discriminant);
        if smallest <= DAMPING || largest / smallest > MAX_CONDITION {
            return None;
        }
        let fit = |component: usize| -> Vector {
            let b0 = sum(&|s| s.command[0] * s.delta[component]);
            let b1 = sum(&|s| s.command[1] * s.delta[component]);
            [
                s11 / determinant * b0 - s01 / determinant * b1,
                -s01 / determinant * b0 + s00 / determinant * b1,
            ]
        };
        let (azimuth_error, altitude_error) = (fit(0), fit(1));
        Some(Model {
            azimuth: [azimuth_error[0], altitude_error[0]],
            altitude: [azimuth_error[1], altitude_error[1]],
        })
    }
}

/// The candidate with the smallest predicted error, if one improves it.
fn corrective_plan(model: &Model, error: Vector) -> AutomatedAdjustmentPlan {
    const TWO_AXIS: &str = "Adaptive two-axis correction";
    let mut candidates = Vec::with_capacity(6);
    if let Some(raw) = least_squares(model, error) {
        let scaled = |scale: f64| {
            AutomatedAdjustmentPlan::correction(raw.map(|value| bounded(value * scale)), TWO_AXIS)
        };
        let damped = scaled(0.5);
        candidates.extend([damped, scaled(0.25), scaled(0.125)]);
        if !damped.has_movement() {
            candidates.push(scaled(1.0));
        }
    }
    if let Some(command) = single_axis(model.azimuth, error) {
        candidates.push(AutomatedAdjustmentPlan::correction(
            [command, 0.0],
            "Adaptive azimuth correction",
        ));
    }
    if let Some(command) = single_axis(model.altitude, error) {
        candidates.push(AutomatedAdjustmentPlan::correction(
            [0.0, command],
            "Adaptive altitude correction",
        ));
    }
    let mut best = AutomatedAdjustmentPlan::hold(
        "The learned automation model does not yet predict a safe improvement.",
    );
    let mut best_norm = norm(error);
    for candidate in candidates
        .into_iter()
        .filter(AutomatedAdjustmentPlan::has_movement)
    {
        let predicted = predicted_norm(model, error, candidate.command());
        if predicted < best_norm {
            best_norm = predicted;
            best = candidate;
        }
    }
    best
}

fn predicted_norm(model: &Model, error: Vector, command: Vector) -> f64 {
    norm([0, 1].map(|component| {
        error[component]
            + model.azimuth[component] * command[0]
            + model.altitude[component] * command[1]
    }))
}

/// Half the step that projects the error onto one axis.
fn single_axis(response: Vector, error: Vector) -> Option<f64> {
    let leverage = dot(response, response);
    if leverage <= DAMPING {
        return None;
    }
    let command = bounded(-dot(response, error) / leverage * 0.5);
    (command.abs() >= MINIMUM_MOVE).then_some(command)
}

/// Damped normal equations of `min |error + A u|`.
fn least_squares(model: &Model, error: Vector) -> Option<Vector> {
    let m00 = dot(model.azimuth, model.azimuth) + DAMPING;
    let m01 = dot(model.azimuth, model.altitude);
    let m11 = dot(model.altitude, model.altitude) + DAMPING;
    let rhs0 = -dot(model.azimuth, error);
    let rhs1 = -dot(model.altitude, error);
    let determinant = m00 * m11 - m01 * m01;
    if !determinant.is_finite() || determinant <= m00 * m11 * RELATIVE_DETERMINANT_TOLERANCE {
        return None;
    }
    Some([
        (rhs0 * m11 - rhs1 * m01) / determinant,
        (m00 * rhs1 - m01 * rhs0) / determinant,
    ])
}

/// Deadband and move limit.
fn bounded(magnitude: f64) -> f64 {
    // The comparison also turns a value that is not a number into no move.
    if magnitude.abs() >= MINIMUM_MOVE {
        magnitude.clamp(-MAXIMUM_MOVE, MAXIMUM_MOVE)
    } else {
        0.0
    }
}

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1]
}

fn norm(v: Vector) -> f64 {
    dot(v, v).sqrt()
}

#[cfg(test)]
#[path = "controller_tests.rs"]
mod tests;
