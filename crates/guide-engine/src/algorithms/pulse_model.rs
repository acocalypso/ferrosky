// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PulseModel.cs

//! Dither-based estimates of guide-pulse effectiveness.
//!
//! Dither offsets are exogenous instruments for the two-stage least-squares fit. The Dec
//! regressors account for reversal loss and initial backlash. The guide correction uses
//! only the fitted effect, with its upper uncertainty bound and limits.

use serde::{Deserialize, Serialize};

use crate::calibration::calibration_data::float_literals;
use crate::core::{clock::Time, directions::GuideDirection, pulse_command::PulseCommand};

/// Estimated pulse response for one axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PulseResponseEstimate {
    /// Fraction of a calibrated pulse that moves the star.
    pub effect: f64,
    /// Standard error of the effect estimate.
    pub effect_sigma: f64,
    /// Estimated motion lost at a Dec reversal, in pixels.
    pub reversal_loss_px: Option<f64>,
    /// Standard error of reversal loss, in pixels.
    pub reversal_loss_sigma_px: Option<f64>,
    /// Effective number of dither windows in the estimate.
    pub windows: f64,
}

/// Effects in use and the estimates behind them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PulseModelValues {
    /// Factor multiplying the calibrated RA rate.
    pub ra_effect: f64,
    /// Factor multiplying the calibrated Dec rate.
    pub dec_effect: f64,
    /// RA estimate, once available.
    pub ra: Option<PulseResponseEstimate>,
    /// Dec estimate, once available.
    pub dec: Option<PulseResponseEstimate>,
}

impl PulseModelValues {
    /// Use the calibrated rates and start without estimates.
    pub const NEUTRAL: Self = Self {
        ra_effect: 1.0,
        dec_effect: 1.0,
        ra: None,
        dec: None,
    };

    /// Whether both axes are currently using their calibrated rate.
    #[must_use]
    pub const fn is_neutral(&self) -> bool {
        self.ra_effect.to_bits() == 1.0_f64.to_bits()
            && self.dec_effect.to_bits() == 1.0_f64.to_bits()
    }
}

/// Learned two-stage least-squares sums. Matrices are row-major and have two regressors
/// on RA and four on Dec.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PulseResponseSums {
    /// Instrument and regressor cross-products.
    #[serde(with = "float_list")]
    pub zx: Vec<f64>,
    /// Instrument cross-products.
    #[serde(with = "float_list")]
    pub zz: Vec<f64>,
    /// Instrument and observation cross-products.
    #[serde(with = "float_list")]
    pub zy: Vec<f64>,
    /// Regressor cross-products.
    #[serde(with = "float_list")]
    pub xx: Vec<f64>,
    /// Regressor and observation cross-products.
    #[serde(with = "float_list")]
    pub xy: Vec<f64>,
    /// Sum of squared observations.
    #[serde(with = "float_literals")]
    pub yy: f64,
    /// Dither-window weight after forgetting older windows.
    #[serde(with = "float_literals")]
    pub weight: f64,
}

pub(crate) mod float_list {
    use super::float_literals;
    use serde::ser::SerializeSeq;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[derive(Serialize, Deserialize)]
    struct Float(#[serde(with = "float_literals")] f64);

    pub fn serialize<S: Serializer>(values: &[f64], serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for value in values {
            seq.serialize_element(&Float(*value))?;
        }
        seq.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
        Ok(Vec::<Float>::deserialize(deserializer)?
            .into_iter()
            .map(|item| item.0)
            .collect())
    }
}

/// Learned pulse response persisted against the calibration from which the rates came.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PulseModelState {
    /// Calibration timestamp.
    pub calibration_timestamp: Time,
    /// Time the state was captured.
    pub learned_at: Time,
    /// Learned RA sums.
    pub ra: Option<PulseResponseSums>,
    /// Learned Dec sums.
    pub dec: Option<PulseResponseSums>,
}

/// Learn guide-pulse effectiveness from the motion after dithers.
#[derive(Clone, Debug)]
pub struct PulseModel {
    ra: AxisLearner,
    dec: AxisLearner,
    last_dec_direction: i32,
    calibration_timestamp: Option<Time>,
    values: PulseModelValues,
}

impl Default for PulseModel {
    fn default() -> Self {
        Self {
            ra: AxisLearner::new(false),
            dec: AxisLearner::new(true),
            last_dec_direction: 0,
            calibration_timestamp: None,
            values: PulseModelValues::NEUTRAL,
        }
    }
}

impl PulseModel {
    /// Observations after the first measured frame of a dither.
    pub const WINDOW_FRAMES: u8 = 8;
    /// Weight left to previous windows when a new window is added.
    pub const FORGETTING: f64 = 0.98;
    /// Minimum effective number of windows for using an estimate.
    pub const MIN_WINDOWS: f64 = 10.0;
    /// Largest standard error for using an estimate.
    pub const MAX_EFFECT_SIGMA: f64 = 0.1;
    /// Smallest allowed rate multiplier.
    pub const MIN_EFFECT: f64 = 1.0 / 1.5;
    /// Largest allowed rate multiplier.
    pub const MAX_EFFECT: f64 = 1.5;
    /// Minimum change in the rate multiplier before it is applied.
    pub const EFFECT_STEP: f64 = 0.02;

    /// A new model, sized from the calibrated rates until it learns a response.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the active calibration. Return whether the model started over.
    ///
    /// The model resumes stored estimates only when their calibration matches within one second.
    pub fn use_calibration(&mut self, calibration: Time, stored: Option<&PulseModelState>) -> bool {
        if self
            .calibration_timestamp
            .is_some_and(|current| same_calibration(current, calibration))
        {
            return false;
        }
        *self = Self {
            calibration_timestamp: Some(calibration),
            ..Self::default()
        };
        if let Some(stored) =
            stored.filter(|state| same_calibration(state.calibration_timestamp, calibration))
        {
            self.ra.load(stored.ra.as_ref());
            self.dec.load(stored.dec.as_ref());
        }
        self.update_values();
        true
    }

    /// Calibration to which the rate multipliers are relative.
    #[must_use]
    pub const fn calibration_timestamp(&self) -> Option<Time> {
        self.calibration_timestamp
    }

    /// The effects currently in use and the fitted responses.
    #[must_use]
    pub const fn values(&self) -> PulseModelValues {
        self.values
    }

    /// Open a window on each axis moved by a dither.
    ///
    /// Offsets are in mount pixels with the sign that subsequent measurements will observe.
    pub fn dither_started(&mut self, ra_offset_px: f64, dec_offset_px: f64) {
        if self.calibration_timestamp.is_some() {
            self.ra.open(ra_offset_px, 0);
            self.dec.open(dec_offset_px, self.last_dec_direction);
        }
    }

    /// Observe a guiding frame. Return whether a window completed and the effects changed.
    pub fn frame_measured(&mut self, ra_px: f64, dec_px: f64, now: Time) -> (bool, bool) {
        let learned = self.ra.measured(ra_px, now) | self.dec.measured(dec_px, now);
        (learned, learned && self.update_values())
    }

    /// Record pulses that followed the last measured frame using the calibrated rates (px/ms).
    pub fn pulses_sent(&mut self, pulses: &[PulseCommand], x_rate: f64, y_rate: f64) {
        for pulse in pulses {
            if pulse.duration_ms <= 0 {
                continue;
            }
            let duration = f64::from(pulse.duration_ms);
            match pulse.direction {
                GuideDirection::West => self.ra.pulse(1, duration * x_rate),
                GuideDirection::East => self.ra.pulse(-1, duration * x_rate),
                GuideDirection::South => {
                    self.dec.pulse(1, duration * y_rate);
                    self.last_dec_direction = 1;
                }
                GuideDirection::North => {
                    self.dec.pulse(-1, duration * y_rate);
                    self.last_dec_direction = -1;
                }
            }
        }
    }

    /// Discard open windows after an untracked move. Forget Dec direction if the mount moved.
    pub fn interrupt(&mut self, mount_moved: bool) {
        self.ra.window = None;
        self.dec.window = None;
        if mount_moved {
            self.last_dec_direction = 0;
        }
    }

    /// Snapshot of learned state for storage, once a calibration is active.
    #[must_use]
    pub fn state(&self, now: Time) -> Option<PulseModelState> {
        Some(PulseModelState {
            calibration_timestamp: self.calibration_timestamp?,
            learned_at: now,
            ra: Some(self.ra.sums()),
            dec: Some(self.dec.sums()),
        })
    }

    fn update_values(&mut self) -> bool {
        let ra = self.ra.estimate();
        let dec = self.dec.estimate();
        let ra_effect = next_effect(self.values.ra_effect, ra);
        let dec_effect = next_effect(self.values.dec_effect, dec);
        let changed = (ra_effect, dec_effect) != (self.values.ra_effect, self.values.dec_effect);
        self.values = PulseModelValues {
            ra_effect,
            dec_effect,
            ra,
            dec,
        };
        changed
    }
}

fn same_calibration(a: Time, b: Time) -> bool {
    a.duration_since(b).as_secs_f64().abs() < 1.0
}

fn next_effect(current: f64, estimate: Option<PulseResponseEstimate>) -> f64 {
    let target = estimate
        .filter(|estimate| {
            estimate.windows >= PulseModel::MIN_WINDOWS
                && estimate.effect_sigma <= PulseModel::MAX_EFFECT_SIGMA
                && estimate.effect.is_finite()
        })
        .map_or(1.0, |estimate| {
            (estimate.effect + estimate.effect_sigma)
                .clamp(PulseModel::MIN_EFFECT, PulseModel::MAX_EFFECT)
        });
    if target.to_bits() == 1.0_f64.to_bits() || (target - current).abs() >= PulseModel::EFFECT_STEP
    {
        target
    } else {
        current
    }
}

#[derive(Clone, Debug)]
struct AxisLearner {
    // Four is the maximum dimension. RA uses the first two rows and columns of each matrix.
    dimension: u8,
    zx: [[f64; 4]; 4],
    zz: [[f64; 4]; 4],
    zy: [f64; 4],
    xx: [[f64; 4]; 4],
    xy: [f64; 4],
    yy: f64,
    weight: f64,
    window: Option<Window>,
}

#[derive(Clone, Debug)]
struct Window {
    offset: f64,
    first_reversal: f64,
    direction: i32,
    first_frame: Option<(f64, Time)>,
    frames: u8,
    commanded: f64,
    reversals: f64,
}

impl AxisLearner {
    fn new(with_reversals: bool) -> Self {
        Self {
            dimension: if with_reversals { 4 } else { 2 },
            zx: [[0.0; 4]; 4],
            zz: [[0.0; 4]; 4],
            zy: [0.0; 4],
            xx: [[0.0; 4]; 4],
            xy: [0.0; 4],
            yy: 0.0,
            weight: 0.0,
            window: None,
        }
    }

    fn load(&mut self, stored: Option<&PulseResponseSums>) {
        let Some(stored) = stored else {
            return;
        };
        let k = usize::from(self.dimension);
        let matrices = [&stored.zx, &stored.zz, &stored.xx];
        let vectors = [&stored.zy, &stored.xy];
        if !stored.weight.is_finite()
            || stored.weight <= 0.0
            || !stored.yy.is_finite()
            || matrices.iter().any(|m| m.len() != k * k)
            || vectors.iter().any(|v| v.len() != k)
            || matrices
                .into_iter()
                .chain(vectors)
                .flatten()
                .any(|v| !v.is_finite())
        {
            return;
        }

        for (out, source) in [
            (&mut self.zx, &stored.zx),
            (&mut self.zz, &stored.zz),
            (&mut self.xx, &stored.xx),
        ] {
            for (row, values) in out.iter_mut().zip(source.chunks_exact(k)) {
                row[..k].copy_from_slice(values);
            }
        }
        self.zy[..k].copy_from_slice(&stored.zy);
        self.xy[..k].copy_from_slice(&stored.xy);
        self.yy = stored.yy;
        self.weight = stored.weight;
    }

    fn sums(&self) -> PulseResponseSums {
        let k = usize::from(self.dimension);
        let matrix = |values: &[[f64; 4]; 4]| {
            values[..k]
                .iter()
                .flat_map(|row| row[..k].iter().copied())
                .collect()
        };
        PulseResponseSums {
            zx: matrix(&self.zx),
            zz: matrix(&self.zz),
            zy: self.zy[..k].to_vec(),
            xx: matrix(&self.xx),
            xy: self.xy[..k].to_vec(),
            yy: self.yy,
            weight: self.weight,
        }
    }

    fn open(&mut self, offset: f64, last_direction: i32) {
        if !offset.is_finite() || offset == 0.0 {
            self.window = None;
            return;
        }
        let previous = f64::from(last_direction);
        let first = offset.signum();
        self.window = Some(Window {
            offset,
            first_reversal: if last_direction != 0 && first.to_bits() != previous.to_bits() {
                first
            } else {
                0.0
            },
            direction: last_direction,
            first_frame: None,
            frames: 0,
            commanded: 0.0,
            reversals: 0.0,
        });
    }

    fn pulse(&mut self, direction: i32, calibrated_px: f64) {
        if let Some(window) = &mut self.window
            && window.first_frame.is_some()
        {
            window.commanded += f64::from(direction) * calibrated_px;
            if window.direction != 0 && direction != window.direction {
                window.reversals += f64::from(direction);
            }
            window.direction = direction;
        }
    }

    fn measured(&mut self, z: f64, now: Time) -> bool {
        if !z.is_finite() {
            self.window = None;
            return false;
        }
        let Some(window) = &mut self.window else {
            return false;
        };
        let Some((z0, t0)) = window.first_frame else {
            window.first_frame = Some((z, now));
            return false;
        };
        window.frames += 1;
        if window.frames < PulseModel::WINDOW_FRAMES {
            return false;
        }
        let Some(window) = self.window.take() else {
            return false;
        };
        let dt = now.duration_since(t0).as_secs_f64();
        if dt <= 0.0 {
            return false;
        }
        let start = window.offset.signum();
        if self.dimension == 4 {
            self.add(
                &[window.commanded, window.reversals, start, dt],
                &[window.offset, window.first_reversal, start, dt],
                z0 - z,
            );
        } else {
            self.add(&[window.commanded, dt], &[window.offset, dt], z0 - z);
        }
        true
    }

    fn add(&mut self, x: &[f64], z: &[f64], y: f64) {
        let f = PulseModel::FORGETTING;
        for (i, (&xi, &zi)) in x.iter().zip(z).enumerate() {
            for (j, (&xj, &zj)) in x.iter().zip(z).enumerate() {
                self.zx[i][j] = f * self.zx[i][j] + zi * xj;
                self.zz[i][j] = f * self.zz[i][j] + zi * zj;
                self.xx[i][j] = f * self.xx[i][j] + xi * xj;
            }
            self.zy[i] = f * self.zy[i] + zi * y;
            self.xy[i] = f * self.xy[i] + xi * y;
        }
        self.yy = f * self.yy + y * y;
        self.weight = f * self.weight + 1.0;
    }

    fn estimate(&self) -> Option<PulseResponseEstimate> {
        let (fit, reversals) = if self.dimension == 2 {
            (self.fit(&[0, 1])?, false)
        } else if let Some(fit) = self.fit(&[0, 1, 2, 3]) {
            (fit, true)
        } else {
            (self.fit(&[0, 2, 3])?, false)
        };
        Some(PulseResponseEstimate {
            effect: fit.beta[0],
            effect_sigma: fit.sigma[0],
            reversal_loss_px: reversals.then_some(-fit.beta[1]),
            reversal_loss_sigma_px: reversals.then_some(fit.sigma[1]),
            windows: self.weight,
        })
    }

    // Exactly identified two-stage least squares on the selected regressors and instruments.
    fn fit(&self, indices: &[usize]) -> Option<Fit> {
        let n = indices.len();
        let dimension = f64::from(u8::try_from(n).ok()?);
        if self.weight <= dimension {
            return None;
        }

        let mut zx = [[0.0; 4]; 4];
        for (i, &row) in indices.iter().enumerate() {
            for (j, &col) in indices.iter().enumerate() {
                zx[i][j] = self.zx[row][col];
            }
        }
        let inverse = invert(zx, n)?;
        let mut beta = [0.0; 4];
        for (i, value) in beta.iter_mut().enumerate().take(n) {
            for (j, &index) in indices.iter().enumerate() {
                *value += inverse[i][j] * self.zy[index];
            }
        }

        let mut rss = self.yy;
        for (i, &row) in indices.iter().enumerate() {
            rss -= 2.0 * beta[i] * self.xy[row];
            for (j, &col) in indices.iter().enumerate() {
                rss += beta[i] * self.xx[row][col] * beta[j];
            }
        }
        let s2 = rss.max(0.0) / (self.weight - dimension);
        let mut sigma = [0.0; 4];
        for (r, sigma_r) in sigma.iter_mut().enumerate().take(n) {
            let mut variance = 0.0;
            for (i, &row) in indices.iter().enumerate() {
                for (j, &col) in indices.iter().enumerate() {
                    variance += inverse[r][i] * self.zz[row][col] * inverse[r][j];
                }
            }
            *sigma_r = (s2 * variance).max(0.0).sqrt();
        }
        beta.iter()
            .chain(&sigma)
            .all(|value| value.is_finite())
            .then_some(Fit { beta, sigma })
    }
}

struct Fit {
    beta: [f64; 4],
    sigma: [f64; 4],
}

// Gauss–Jordan inversion with partial pivoting. A singular fit provides no estimate.
fn invert(mut a: [[f64; 4]; 4], n: usize) -> Option<[[f64; 4]; 4]> {
    let mut inv = [[0.0; 4]; 4];
    for (i, row) in inv.iter_mut().enumerate().take(n) {
        row[i] = 1.0;
    }
    let scale = a[..n]
        .iter()
        .flat_map(|row| row[..n].iter())
        .map(|entry| entry.abs())
        .fold(0.0, f64::max);
    if scale <= 0.0 || !scale.is_finite() {
        return None;
    }

    for col in 0..n {
        let mut pivot = col;
        for row in col + 1..n {
            if a[row][col].abs() > a[pivot][col].abs() {
                pivot = row;
            }
        }
        if a[pivot][col].abs() < 1e-10 * scale {
            return None;
        }
        a.swap(col, pivot);
        inv.swap(col, pivot);
        let divisor = a[col][col];
        for (a_elem, inv_elem) in a[col][..n].iter_mut().zip(&mut inv[col][..n]) {
            *a_elem /= divisor;
            *inv_elem /= divisor;
        }
        let pivot_a = a[col];
        let pivot_inv = inv[col];
        for (r, (a_row, inv_row)) in a.iter_mut().zip(&mut inv).enumerate().take(n) {
            if r == col {
                continue;
            }
            let factor = a_row[col];
            for j in 0..n {
                a_row[j] -= factor * pivot_a[j];
                inv_row[j] -= factor * pivot_inv[j];
            }
        }
    }
    Some(inv)
}
