// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded focus curve regression on an observed focuser sweep.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// One measured value at a focuser step.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FocusPoint {
    /// Absolute focuser position.
    pub position: i32,
    /// Measured focus metric.
    pub value: f64,
}

/// A curve's suggested focus and fit quality.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FocusFit {
    /// Estimated best focus, in focuser steps before hardware rounding.
    pub position: f64,
    /// Estimated metric at the selected focus.
    pub value: f64,
    /// Coefficient of determination of the fitted predictions.
    pub r_squared: f64,
}

/// Shape used to estimate best focus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum FitMethod {
    /// Intersection of the two fitted defocus trends.
    TrendLines,
    /// Vertex of a quadratic regression.
    Quadratic,
    /// Mean of the trend intersection and quadratic vertex.
    TrendQuadratic,
    /// Vertex of a hyperbolic regression.
    Hyperbolic,
    /// Mean of the trend intersection and hyperbolic vertex.
    TrendHyperbolic,
    /// Extremum of a Gaussian with a fitted baseline.
    Gaussian,
}

/// Direction in which the focus metric improves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Goal {
    /// Minimize a metric such as stellar half-flux radius.
    Minimize,
    /// Maximize a metric such as image contrast.
    Maximize,
}

impl Goal {
    fn direction(self) -> f64 {
        match self {
            Self::Minimize => 1.0,
            Self::Maximize => -1.0,
        }
    }

    fn trend_exclusion(self) -> f64 {
        match self {
            Self::Minimize => 0.1,
            Self::Maximize => 0.01,
        }
    }
}

/// A focus sweep could not provide a usable fit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FitError {
    /// At least one measured value is non-finite.
    #[error("non-finite focus metric at position {position}")]
    NonFinite {
        /// Position of the invalid sample.
        position: i32,
    },
    /// The observed curve has too few distinct positions for the model.
    #[error("the fit needs {required} distinct positions and received {actual}")]
    InsufficientPoints {
        /// Minimum distinct positions for this model.
        required: usize,
        /// Distinct positions measured.
        actual: usize,
    },
    /// The observations contain no measurable variation.
    #[error("the measured focus curve is flat")]
    Flat,
    /// The observed optimum or the fitted extremum is outside the sweep interior.
    #[error("the focus sweep does not bracket an extremum")]
    Unbracketed,
    /// The selected model cannot represent the measured shape.
    #[error("the focus samples have no usable fit for this curve")]
    Degenerate,
}

/// Fit an autofocus sweep. Repeated positions are averaged before regression.
///
/// The returned position lies strictly between the sampled endpoints. In combined
/// methods it is the mean of the two individual optima, with the combined curve
/// prediction used for the metric and R².
///
/// # Errors
/// Returns an error for invalid measurements or a sweep that cannot determine an
/// interior extremum with the requested model.
pub fn fit(points: &[FocusPoint], method: FitMethod, goal: Goal) -> Result<FocusFit, FitError> {
    fit_with_curve(points, method, goal).map(|(fit, _)| fit)
}

/// Number of samples in a [`FitCurve`].
pub const CURVE_SAMPLES: usize = 64;

/// The fitted curve sampled evenly over the measured focuser range, for plotting.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FitCurve {
    /// `[position, value]` pairs in ascending position order, at most 64.
    pub samples: Vec<[f64; 2]>,
}

/// Like [`fit`], and also sample the fitted curve at 64 evenly spaced positions.
///
/// # Errors
/// The same conditions as [`fit`].
pub fn fit_with_curve(
    points: &[FocusPoint],
    method: FitMethod,
    goal: Goal,
) -> Result<(FocusFit, FitCurve), FitError> {
    let required = match method {
        FitMethod::Quadratic | FitMethod::Hyperbolic => 3,
        _ => 5,
    };
    let sweep = Sweep::new(points, required, goal)?;
    let (primary, secondary) = match method {
        FitMethod::TrendLines => (sweep.trends()?, None),
        FitMethod::Quadratic => (sweep.quadratic()?, None),
        FitMethod::Hyperbolic => (sweep.nonlinear(sweep.hyperbola())?, None),
        FitMethod::Gaussian => (sweep.nonlinear(Shape::Gaussian)?, None),
        FitMethod::TrendQuadratic => (sweep.trends()?, Some(sweep.quadratic()?)),
        FitMethod::TrendHyperbolic => (sweep.trends()?, Some(sweep.nonlinear(sweep.hyperbola())?)),
    };
    let predict = |x| {
        let value = primary.predict(x);
        secondary.map_or(value, |curve| f64::midpoint(value, curve.predict(x)))
    };
    let optimum = secondary.map_or(primary.center, |curve| {
        f64::midpoint(primary.center, curve.center)
    });
    let position = optimum.mul_add(sweep.x_half_span, sweep.x_center);
    if position <= sweep.x_center - sweep.x_half_span
        || position >= sweep.x_center + sweep.x_half_span
    {
        return Err(FitError::Unbracketed);
    }
    let mut value =
        predict(optimum).mul_add(sweep.y_span, sweep.y_start) * sweep.y_unit * goal.direction();
    if value < 0.0 && points.iter().all(|point| point.value >= 0.0) {
        if value < -sweep.y_unit * f64::EPSILON * 16.0 {
            return Err(FitError::Degenerate);
        }
        value = 0.0;
    }
    let average = sweep.samples.iter().map(|sample| sample.y).sum::<f64>() / count(&sweep.samples);
    let measured = sweep
        .samples
        .iter()
        .map(|sample| (sample.y - average).powi(2))
        .sum::<f64>();
    let residual = sweep
        .samples
        .iter()
        .map(|sample| (sample.y - predict(sample.x)).powi(2))
        .sum::<f64>();
    let r_squared = 1.0 - residual / measured;
    if !value.is_finite() || !r_squared.is_finite() {
        return Err(FitError::Degenerate);
    }
    #[expect(clippy::cast_precision_loss, reason = "the sample index is at most 63")]
    let samples = (0..CURVE_SAMPLES)
        .filter_map(|index| {
            let t = (index as f64).mul_add(2.0 / (CURVE_SAMPLES - 1) as f64, -1.0);
            let y =
                predict(t).mul_add(sweep.y_span, sweep.y_start) * sweep.y_unit * goal.direction();
            let x = t.mul_add(sweep.x_half_span, sweep.x_center);
            (x.is_finite() && y.is_finite()).then_some([x, y])
        })
        .collect();
    Ok((
        FocusFit {
            position,
            value,
            r_squared,
        },
        FitCurve { samples },
    ))
}

#[derive(Clone, Copy)]
struct Sample {
    x: f64,
    y: f64,
}

struct Sweep {
    samples: Vec<Sample>,
    best: usize,
    x_center: f64,
    x_half_span: f64,
    y_start: f64,
    y_span: f64,
    y_unit: f64,
    goal: Goal,
}

fn count<T>(values: &[T]) -> f64 {
    // Sample slices approaching 2^53 elements cannot fit in memory.
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample count is practically always exact"
    )]
    let count = values.len() as f64;
    count
}

impl Sweep {
    fn new(points: &[FocusPoint], required: usize, goal: Goal) -> Result<Self, FitError> {
        let mut points = points.to_vec();
        if let Some(point) = points.iter().find(|point| !point.value.is_finite()) {
            return Err(FitError::NonFinite {
                position: point.position,
            });
        }
        points.sort_unstable_by_key(|point| point.position);
        let Some((first, last)) = points.first().zip(points.last()) else {
            return Err(FitError::InsufficientPoints {
                required,
                actual: 0,
            });
        };
        let x_min = f64::from(first.position);
        let x_max = f64::from(last.position);
        let x_center = f64::midpoint(x_min, x_max);
        let x_half_span = (x_max - x_min) / 2.0;
        if x_half_span < 0.5 {
            return Err(FitError::InsufficientPoints {
                required,
                actual: 1,
            });
        }
        let y_unit = points
            .iter()
            .map(|point| point.value.abs())
            .fold(0.0, f64::max);
        let unit = y_unit.max(f64::MIN_POSITIVE);
        let mut samples: Vec<Sample> = points
            .chunk_by(|a, b| a.position == b.position)
            .map(|group| {
                let x = (f64::from(group[0].position) - x_center) / x_half_span;
                let y = group.iter().map(|point| point.value / unit).sum::<f64>() / count(group);
                Sample {
                    x,
                    y: y * goal.direction(),
                }
            })
            .collect();
        if samples.len() < required {
            return Err(FitError::InsufficientPoints {
                required,
                actual: samples.len(),
            });
        }
        let (best, sample) = samples
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                a.y.total_cmp(&b.y)
                    .then_with(|| a.x.abs().total_cmp(&b.x.abs()))
            })
            .ok_or(FitError::Flat)?;
        let y_start = sample.y;
        let y_span = samples.iter().map(|point| point.y).fold(y_start, f64::max) - y_start;
        if y_span <= f64::EPSILON * 16.0 {
            return Err(FitError::Flat);
        }
        if best == 0 || best + 1 == samples.len() {
            return Err(FitError::Unbracketed);
        }
        for sample in &mut samples {
            sample.y = (sample.y - y_start) / y_span;
        }
        Ok(Self {
            samples,
            best,
            x_center,
            x_half_span,
            y_start,
            y_span,
            y_unit: unit,
            goal,
        })
    }

    fn trends(&self) -> Result<Curve, FitError> {
        let center = self.samples[self.best].y;
        let exclude = self.goal.trend_exclusion() / self.y_unit / self.y_span;
        let flank = |points: &[Sample]| {
            line(
                points
                    .iter()
                    .copied()
                    .filter(|sample| sample.y > center + exclude),
            )
            .or_else(|| line(points.iter().copied()))
            .ok_or(FitError::Degenerate)
        };
        let left = flank(&self.samples[..self.best])?;
        let right = flank(&self.samples[self.best + 1..])?;
        if left.slope >= 0.0 || right.slope <= 0.0 {
            return Err(FitError::Degenerate);
        }
        let x = (right.offset - left.offset) / (left.slope - right.slope);
        let y = left.slope.mul_add(x, left.offset);
        Curve::new(
            x,
            y,
            Profile::Trend {
                left: left.slope,
                right: right.slope,
            },
        )
    }

    fn quadratic(&self) -> Result<Curve, FitError> {
        let mut equations = [[0.0; 4]; 3];
        for sample in &self.samples {
            let terms = [1.0, sample.x, sample.x * sample.x];
            for (row, &factor) in equations.iter_mut().zip(&terms) {
                for (cell, &term) in row.iter_mut().zip(&terms) {
                    *cell += factor * term;
                }
                row[3] += factor * sample.y;
            }
        }
        let [a, b, c] = solve(equations).ok_or(FitError::Degenerate)?;
        if c <= f64::EPSILON {
            return Err(FitError::Degenerate);
        }
        let x = -b / (2.0 * c);
        Curve::new(
            x,
            b.mul_add(x / 2.0, a),
            Profile::Quadratic { curvature: c },
        )
    }

    fn hyperbola(&self) -> Shape {
        // The conventional HFR hyperbola has its datum at zero measured radius.
        // A contrast peak (or a signed generic metric) fits an independent offset.
        let baseline = (self.goal == Goal::Minimize && self.y_start >= 0.0)
            .then_some(-self.y_start / self.y_span);
        Shape::Hyperbola(baseline)
    }
}

#[derive(Clone, Copy)]
struct Curve {
    center: f64,
    value: f64,
    profile: Profile,
}

#[derive(Clone, Copy)]
enum Profile {
    Trend {
        left: f64,
        right: f64,
    },
    Quadratic {
        curvature: f64,
    },
    Nonlinear {
        shape: Shape,
        width: f64,
        amplitude: f64,
    },
}

impl Curve {
    fn new(center: f64, value: f64, profile: Profile) -> Result<Self, FitError> {
        if center.is_finite() && center.abs() < 1.0 {
            Ok(Self {
                center,
                value,
                profile,
            })
        } else {
            Err(FitError::Unbracketed)
        }
    }

    fn predict(self, x: f64) -> f64 {
        let distance = x - self.center;
        let change = match self.profile {
            Profile::Trend { left, right } => distance * if distance < 0.0 { left } else { right },
            Profile::Quadratic { curvature } => curvature * distance * distance,
            Profile::Nonlinear {
                shape,
                width,
                amplitude,
            } => amplitude * shape.rise(distance / width),
        };
        self.value + change
    }
}

#[derive(Default)]
struct Line {
    offset: f64,
    slope: f64,
}

fn line(samples: impl Iterator<Item = Sample>) -> Option<Line> {
    let mut moments = Moments::default();
    for sample in samples {
        moments.push(sample.x, sample.y);
    }
    moments.regression()
}

#[derive(Default)]
struct Moments {
    n: f64,
    sum_x: f64,
    sum_y: f64,
    sum_xx: f64,
    sum_xy: f64,
}

impl Moments {
    fn push(&mut self, x: f64, y: f64) {
        self.n += 1.0;
        self.sum_x += x;
        self.sum_y += y;
        self.sum_xx += x * x;
        self.sum_xy += x * y;
    }

    fn regression(&self) -> Option<Line> {
        let variance = self.sum_xx - self.sum_x * self.sum_x / self.n;
        if self.n < 2.0 || variance <= f64::EPSILON * self.sum_xx {
            return None;
        }
        let slope = (self.sum_xy - self.sum_x * self.sum_y / self.n) / variance;
        Some(Line {
            offset: (self.sum_y - slope * self.sum_x) / self.n,
            slope,
        })
    }
}

fn solve(mut system: [[f64; 4]; 3]) -> Option<[f64; 3]> {
    for column in 0..3 {
        let pivot = (column..3)
            .max_by(|&a, &b| system[a][column].abs().total_cmp(&system[b][column].abs()))?;
        let divisor = system[pivot][column];
        if divisor.abs() <= f64::EPSILON * 16.0 {
            return None;
        }
        system.swap(column, pivot);
        for value in &mut system[column][column..] {
            *value /= divisor;
        }
        let pivot_row = system[column];
        for (index, row) in system.iter_mut().enumerate() {
            if index != column {
                let factor = row[column];
                for (value, element) in row[column..].iter_mut().zip(&pivot_row[column..]) {
                    *value -= factor * element;
                }
            }
        }
    }
    Some(system.map(|row| row[3]))
}

#[derive(Clone, Copy)]
enum Shape {
    Gaussian,
    Hyperbola(Option<f64>),
}

impl Shape {
    fn rise(self, ratio: f64) -> f64 {
        let square = ratio * ratio;
        match self {
            Self::Gaussian => -(-square / 2.0).exp_m1(),
            Self::Hyperbola(_) => square / (1.0 + ratio.hypot(1.0)),
        }
    }

    fn regression(self, samples: &[Sample], center: f64, log_width: f64) -> Option<Curve> {
        let width = log_width.exp();
        let (value, amplitude) = if let Self::Hyperbola(Some(datum)) = self {
            let mut product = 0.0;
            let mut norm = 0.0;
            for sample in samples {
                let basis = 1.0 + self.rise((sample.x - center) / width);
                product += basis * (sample.y - datum);
                norm += basis * basis;
            }
            let amplitude = product / norm;
            (datum + amplitude, amplitude)
        } else {
            let mut moments = Moments::default();
            for sample in samples {
                moments.push(self.rise((sample.x - center) / width), sample.y);
            }
            let fit = moments.regression()?;
            (fit.offset, fit.slope)
        };
        (amplitude.is_finite() && amplitude > 0.0 && value.is_finite()).then_some(Curve {
            center,
            value,
            profile: Profile::Nonlinear {
                shape: self,
                width,
                amplitude,
            },
        })
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    curve: Curve,
    log_width: f64,
    error: f64,
}

struct Search<'a> {
    samples: &'a [Sample],
    shape: Shape,
    min_log_width: f64,
    max_log_width: f64,
}

impl Sweep {
    fn nonlinear(&self, shape: Shape) -> Result<Curve, FitError> {
        let spacing = self
            .samples
            .windows(2)
            .map(|pair| pair[1].x - pair[0].x)
            .fold(2.0, f64::min);
        let search = Search {
            samples: &self.samples,
            shape,
            min_log_width: (spacing / 8.0).clamp(1e-6, 0.25).ln(),
            max_log_width: 16.0_f64.ln(),
        };
        let mut best: Option<Candidate> = None;
        let centers = (-4..=4)
            .map(|step| f64::from(step) / 4.0)
            .chain(std::iter::once(self.samples[self.best].x));
        for center in centers {
            for step in 0..=10 {
                let ratio = f64::from(step) / 10.0;
                let log_width = ratio.mul_add(
                    search.max_log_width - search.min_log_width,
                    search.min_log_width,
                );
                if let Some(candidate) = search.candidate(center, log_width)
                    && best.is_none_or(|previous| candidate.error < previous.error)
                {
                    best = Some(candidate);
                }
            }
        }
        let best = search.refine(best.ok_or(FitError::Degenerate)?).curve;
        Curve::new(best.center, best.value, best.profile)
    }
}

impl Search<'_> {
    fn candidate(&self, center: f64, log_width: f64) -> Option<Candidate> {
        let curve = self.shape.regression(self.samples, center, log_width)?;
        let error = self
            .samples
            .iter()
            .map(|sample| (curve.predict(sample.x) - sample.y).powi(2))
            .sum();
        Some(Candidate {
            curve,
            log_width,
            error,
        })
    }

    // The width and center are the only nonlinear parameters. Refit the
    // linear coefficients at each trial to keep the normal equations small.
    fn refine(&self, mut best: Candidate) -> Candidate {
        let mut damping = 1e-3;
        for _ in 0..48 {
            if best.error <= 1e-25 {
                break;
            }
            let center = best.curve.center;
            let Some([dc, dw]) = self.step(best, damping) else {
                break;
            };
            let next_center = (center + dc.clamp(-0.25, 0.25)).clamp(-1.0, 1.0);
            let next_width = (best.log_width + dw.clamp(-1.0, 1.0))
                .clamp(self.min_log_width, self.max_log_width);
            if let Some(candidate) = self.candidate(next_center, next_width)
                && candidate.error < best.error
            {
                let improved = best.error - candidate.error;
                best = candidate;
                if improved <= best.error * 1e-12 {
                    break;
                }
                damping = (damping / 3.0_f64).max(1e-12);
            } else {
                damping *= 8.0;
                if damping > 1e12 {
                    break;
                }
            }
        }
        best
    }

    fn step(&self, best: Candidate, damping: f64) -> Option<[f64; 2]> {
        const EPS: f64 = 1e-5;
        let center = best.curve.center;
        let curve = |c, width| self.shape.regression(self.samples, c, width);
        let c_minus = curve(center - EPS, best.log_width)?;
        let c_plus = curve(center + EPS, best.log_width)?;
        let w_minus = curve(center, best.log_width - EPS)?;
        let w_plus = curve(center, best.log_width + EPS)?;
        let (mut h00, mut h01, mut h11, mut b0, mut b1) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for sample in self.samples {
            let dc = (c_plus.predict(sample.x) - c_minus.predict(sample.x)) / (2.0 * EPS);
            let dw = (w_plus.predict(sample.x) - w_minus.predict(sample.x)) / (2.0 * EPS);
            let residual = sample.y - best.curve.predict(sample.x);
            h00 += dc * dc;
            h01 += dc * dw;
            h11 += dw * dw;
            b0 += dc * residual;
            b1 += dw * residual;
        }
        h00 += damping * h00.max(1e-12);
        h11 += damping * h11.max(1e-12);
        let determinant = h00 * h11 - h01 * h01;
        if determinant <= 0.0 || !determinant.is_finite() {
            return None;
        }
        Some([
            (b0 * h11 - b1 * h01) / determinant,
            (b1 * h00 - b0 * h01) / determinant,
        ])
    }
}
