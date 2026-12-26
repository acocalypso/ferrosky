// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2018 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stats/AxisStats.cs (PHD2 src/guiding_stats.cpp a6c02722)

//! Port of `Stats/AxisStats.cs`: incremental statistics of (time, position, guide amount)
//! samples, plus the windowed variant.

use std::collections::VecDeque;
use std::ops::Deref;

use super::descriptive_stats::{CPP_DOUBLE_MIN, math_max, math_min};

/// A guide star displacement sample with relative time (PHD2 `StarDisplacement`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StarDisplacement {
    /// Relative time of the sample.
    pub delta_time: f64,
    /// Star position.
    pub star_pos: f64,
    /// A guide pulse (non-zero guide amount) followed.
    pub guided: bool,
    /// The guide amount reversed the previous non-zero one.
    pub reversal: bool,
}

impl StarDisplacement {
    /// A sample that is neither guided nor a reversal.
    #[must_use]
    pub const fn new(delta_time: f64, star_pos: f64) -> Self {
        Self {
            delta_time,
            star_pos,
            guided: false,
            reversal: false,
        }
    }
}

/// Result of a least-squares linear fit of position over time.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinearFit {
    /// R² (coefficient of determination).
    pub r2: f64,
    /// Slope in position units per time unit.
    pub slope: f64,
    /// Intercept.
    pub intercept: f64,
    /// Sample sigma of the drift-removed data (0 unless computed with
    /// [`AxisStats::get_linear_fit_results_with_sigma`]).
    pub sigma: f64,
}

/// Collects (time, position, guide amount) samples and computes statistics incrementally (PHD2
/// `AxisStats`). Timestamps should be small relative values (e.g. seconds since start) since
/// they are only used for linear fits.
///
/// PHD2 quirks are kept on purpose: the max/min displacement start at `DBL_MAX` / `DBL_MIN`
/// (the smallest positive double, so the maximum of an all-negative dataset is ~2.2e-308), and
/// the max delta is only tracked from the third sample on.
#[derive(Debug, Clone)]
pub struct AxisStats {
    entries: VecDeque<StarDisplacement>,
    axis_moves: i32,
    axis_reversals: i32,
    prev_move: f64,
    prev_position: f64,
    sum_x: f64,
    sum_y: f64,
    sum_xy: f64,
    sum_x_sq: f64,
    sum_y_sq: f64,
    max_displacement: f64,
    min_displacement: f64,
    max_delta: f64,
    max_delta_inx: i32,
}

impl Default for AxisStats {
    fn default() -> Self {
        Self::new()
    }
}

impl AxisStats {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        let mut s = Self {
            entries: VecDeque::new(),
            axis_moves: 0,
            axis_reversals: 0,
            prev_move: 0.0,
            prev_position: 0.0,
            sum_x: 0.0,
            sum_y: 0.0,
            sum_xy: 0.0,
            sum_x_sq: 0.0,
            sum_y_sq: 0.0,
            max_displacement: 0.0,
            min_displacement: 0.0,
            max_delta: 0.0,
            max_delta_inx: 0,
        };
        s.initialize_scalars();
        s
    }

    fn initialize_scalars(&mut self) {
        self.axis_moves = 0;
        self.axis_reversals = 0;
        self.sum_y = 0.0;
        self.sum_y_sq = 0.0;
        self.sum_x = 0.0;
        self.sum_xy = 0.0;
        self.sum_x_sq = 0.0;
        self.prev_position = 0.0;
        self.prev_move = 0.0;
        self.min_displacement = f64::MAX;
        self.max_displacement = CPP_DOUBLE_MIN;
        self.max_delta = 0.0;

        // Deviation from PHD2: max_delta_inx is left uninitialised in PHD2; we start at 0.
        self.max_delta_inx = 0;
    }

    /// Removes all samples and resets the statistics.
    pub fn clear_all(&mut self) {
        self.initialize_scalars();
        self.entries.clear();
    }

    /// Number of samples in the dataset with a non-zero guide amount.
    #[must_use]
    pub fn move_count(&self) -> i32 {
        self.axis_moves
    }

    /// Number of samples whose guide amount reversed the direction of the previous non-zero one.
    #[must_use]
    pub fn reversal_count(&self) -> i32 {
        self.axis_reversals
    }

    /// Number of samples.
    #[must_use]
    pub fn count(&self) -> i32 {
        i32::try_from(self.entries.len()).unwrap_or(i32::MAX)
    }

    /// The entry at `index` (oldest = 0) or a zero entry when out of range.
    #[must_use]
    pub fn get_entry(&self, index: i32) -> StarDisplacement {
        usize::try_from(index)
            .ok()
            .and_then(|i| self.entries.get(i))
            .copied()
            .unwrap_or_default()
    }

    /// The newest entry or a zero entry when empty.
    #[must_use]
    pub fn last_entry(&self) -> StarDisplacement {
        self.entries.back().copied().unwrap_or_default()
    }

    /// Adds a sample of relative time, star position and guide amount.
    pub fn add_guide_info(&mut self, delta_t: f64, star_pos: f64, guide_amt: f64) {
        let mut guided = false;
        let mut reversal = false;
        self.min_displacement = math_min(star_pos, self.min_displacement);
        self.max_displacement = math_max(star_pos, self.max_displacement);
        self.sum_x += delta_t;
        self.sum_xy += delta_t * star_pos;
        self.sum_x_sq += delta_t * delta_t;
        self.sum_y_sq += star_pos * star_pos;
        self.sum_y += star_pos;
        #[allow(
            clippy::float_cmp,
            reason = "PHD2: a guide amount of exactly 0 is no move"
        )]
        if guide_amt != 0.0 {
            guided = true;
            self.axis_moves += 1;
            if guide_amt * self.prev_move < 0.0 {
                self.axis_reversals += 1;
                reversal = true;
            }

            self.prev_move = guide_amt;
        }

        if self.entries.len() > 1 {
            let new_delta = (star_pos - self.prev_position).abs();
            if new_delta >= self.max_delta {
                self.max_delta = new_delta;
                self.max_delta_inx = self.count();
            }
        }

        self.entries.push_back(StarDisplacement {
            delta_time: delta_t,
            star_pos,
            guided,
            reversal,
        });
        self.prev_position = star_pos;
    }

    /// Maximum absolute difference between consecutive positions (see the type remarks).
    #[must_use]
    pub fn max_delta(&self) -> f64 {
        if self.entries.len() > 1 {
            self.max_delta
        } else {
            0.0
        }
    }

    /// Sum of the positions.
    #[must_use]
    pub fn sum(&self) -> f64 {
        self.sum_y
    }

    /// Mean position (0 when empty).
    #[must_use]
    pub fn mean(&self) -> f64 {
        if self.entries.is_empty() {
            0.0
        } else {
            self.sum_y / f64::from(self.count())
        }
    }

    /// Sample variance (n-1).
    #[must_use]
    pub fn variance(&self) -> f64 {
        let sz = self.count();
        if sz <= 1 {
            return 0.0;
        }
        let n = f64::from(sz);
        (n * self.sum_y_sq - self.sum_y * self.sum_y) / (n * (n - 1.0))
    }

    /// Sample standard deviation (n-1).
    #[must_use]
    pub fn sigma(&self) -> f64 {
        let sz = self.count();
        if sz <= 1 {
            return 0.0;
        }
        let n = f64::from(sz);
        let variance = (n * self.sum_y_sq - self.sum_y * self.sum_y) / (n * (n - 1.0));
        if variance >= 0.0 {
            variance.sqrt()
        } else {
            0.0
        }
    }

    /// Population standard deviation (n) about the mean.
    #[must_use]
    pub fn population_sigma(&self) -> f64 {
        let sz = self.count();
        if sz <= 1 {
            return 0.0;
        }
        let n = f64::from(sz);
        let variance = (n * self.sum_y_sq - self.sum_y * self.sum_y) / (n * n);
        if variance >= 0.0 {
            variance.sqrt()
        } else {
            0.0
        }
    }

    /// Median position (0 when empty).
    #[must_use]
    #[allow(
        clippy::manual_midpoint,
        reason = "(a + b) / 2.0 as in the C#; the results are compared exactly"
    )]
    pub fn median(&self) -> f64 {
        let sz = self.entries.len();
        if sz > 1 {
            let mut sorted: Vec<f64> = self.entries.iter().map(|e| e.star_pos).collect();
            sorted.sort_by(f64::total_cmp);
            let ctr = sz / 2;
            return if sz % 2 == 1 {
                sorted[ctr]
            } else {
                (sorted[ctr] + sorted[ctr - 1]) / 2.0
            };
        }

        self.entries.front().map_or(0.0, |e| e.star_pos)
    }

    /// Smallest position (0 when empty).
    #[must_use]
    pub fn min_displacement(&self) -> f64 {
        if self.entries.is_empty() {
            0.0
        } else {
            self.min_displacement
        }
    }

    /// Largest position (0 when empty).
    #[must_use]
    pub fn max_displacement(&self) -> f64 {
        if self.entries.is_empty() {
            0.0
        } else {
            self.max_displacement
        }
    }

    /// Least-squares linear fit of position over time; `sigma` of the result is 0.
    #[must_use]
    pub fn get_linear_fit_results(&self) -> LinearFit {
        self.linear_fit(false)
    }

    /// Least-squares linear fit; also returns the sample sigma of the drift-removed data.
    #[must_use]
    pub fn get_linear_fit_results_with_sigma(&self) -> LinearFit {
        self.linear_fit(true)
    }

    fn linear_fit(&self, want_sigma: bool) -> LinearFit {
        let num_vals = self.count();
        if num_vals <= 1 {
            return LinearFit::default();
        }

        let nv = f64::from(num_vals);
        let mut sigma_out = 0.0;
        let mut current_variance = 0.0;
        let mut current_mean = 0.0;
        let slope = ((nv * self.sum_xy) - (self.sum_x * self.sum_y))
            / ((nv * self.sum_x_sq) - (self.sum_x * self.sum_x));
        let intcpt = (self.sum_y - (slope * self.sum_x)) / nv;
        if want_sigma {
            for (inx, e) in self.entries.iter().enumerate() {
                let new_val = e.star_pos - (e.delta_time * slope + intcpt);
                if inx == 0 {
                    current_mean = new_val;
                } else {
                    // PHD2 quirk: divides by numVals rather than the running count.
                    let delta = new_val - current_mean;
                    let new_mean = current_mean + delta / nv;
                    current_variance += delta * delta;
                    current_mean = new_mean;
                }
            }

            sigma_out = (current_variance / f64::from(num_vals - 1)).sqrt();
        }

        let syy = self.sum_y_sq - (self.sum_y * self.sum_y) / nv;
        let sxy = self.sum_xy - (self.sum_x * self.sum_y) / nv;
        let sxx = self.sum_x_sq - (self.sum_x * self.sum_x) / nv;
        let sse = syy - (sxy * sxy) / sxx;
        LinearFit {
            r2: (syy - sse) / syy,
            slope,
            intercept: intcpt,
            sigma: sigma_out,
        }
    }
}

/// [`AxisStats`] limited to the most recent entries (PHD2 `WindowedAxisStats`). Auto-trimmed
/// when constructed with a positive window size, otherwise trimmed by the caller via
/// [`remove_oldest_entry`](Self::remove_oldest_entry). The read-only statistics of
/// [`AxisStats`] are available through `Deref`.
#[derive(Debug, Clone, Default)]
pub struct WindowedAxisStats {
    base: AxisStats,
    auto_windowing: bool,
    window_size: i32,
}

impl Deref for WindowedAxisStats {
    type Target = AxisStats;

    fn deref(&self) -> &AxisStats {
        &self.base
    }
}

impl WindowedAxisStats {
    /// `auto_window_size` is the window size; 0 = no automatic trimming.
    #[must_use]
    pub fn new(auto_window_size: i32) -> Self {
        Self {
            base: AxisStats::new(),
            auto_windowing: auto_window_size > 0,
            window_size: auto_window_size,
        }
    }

    /// The auto-window size (0 when not windowing).
    #[must_use]
    pub fn window_size(&self) -> i32 {
        self.window_size
    }

    /// Removes all samples and resets the statistics.
    pub fn clear_all(&mut self) {
        self.base.clear_all();
    }

    /// Changes the auto-window size, trimming older entries. 0 disables auto-windowing.
    /// Returns false for a negative size.
    pub fn change_window_size(&mut self, new_size: i32) -> bool {
        if new_size > 0 {
            let mut num_deletes = self.base.count() - new_size;
            while num_deletes > 0 {
                self.remove_oldest_entry();
                num_deletes -= 1;
            }

            self.window_size = new_size;
            self.auto_windowing = true;
            return true;
        }

        if new_size == 0 {
            self.auto_windowing = false;
            self.window_size = 0;
            return true;
        }

        false
    }

    /// Must be called before the oldest entry is removed.
    #[allow(clippy::float_cmp, reason = "PHD2 compares the stored doubles exactly")]
    fn adjust_min_max_values(&mut self) {
        let Some(target) = self.base.entries.front().copied() else {
            return;
        };
        let mut recal_needed = false;
        let mut prev = target.star_pos;
        if self.base.entries.len() > 1 {
            recal_needed = target.star_pos == self.base.max_displacement
                || target.star_pos == self.base.min_displacement
                || self.base.max_delta_inx == 0;
            if recal_needed {
                self.base.min_displacement = f64::MAX;
                self.base.max_displacement = CPP_DOUBLE_MIN;
                self.base.max_delta = 0.0;
            }
        }

        if recal_needed {
            for (idx, entry) in self.base.entries.iter().enumerate().skip(1) {
                self.base.min_displacement = math_min(self.base.min_displacement, entry.star_pos);
                self.base.max_displacement = math_max(self.base.max_displacement, entry.star_pos);
                if idx > 1 && (entry.star_pos - prev).abs() > self.base.max_delta {
                    self.base.max_delta = (entry.star_pos - prev).abs();
                    self.base.max_delta_inx = i32::try_from(idx).unwrap_or(i32::MAX);
                }

                prev = entry.star_pos;
            }
        }
    }

    /// Removes the oldest entry and updates the statistics.
    pub fn remove_oldest_entry(&mut self) {
        let Some(target) = self.base.entries.front().copied() else {
            return;
        };
        let val = target.star_pos;
        let delta_t = target.delta_time;
        self.base.sum_y -= val;
        self.base.sum_y_sq -= val * val;
        self.base.sum_x -= delta_t;
        self.base.sum_x_sq -= delta_t * delta_t;
        self.base.sum_xy -= delta_t * val;
        if target.reversal {
            self.base.axis_reversals -= 1;
        }
        if target.guided {
            self.base.axis_moves -= 1;
        }
        self.adjust_min_max_values();
        self.base.entries.pop_front();
        self.base.max_delta_inx -= 1;
    }

    /// Adds a sample and trims the window when auto-windowing.
    pub fn add_guide_info(&mut self, delta_t: f64, star_pos: f64, guide_amt: f64) {
        self.base.add_guide_info(delta_t, star_pos, guide_amt);
        if self.auto_windowing && self.base.count() > self.window_size {
            self.remove_oldest_entry();
        }
    }
}
