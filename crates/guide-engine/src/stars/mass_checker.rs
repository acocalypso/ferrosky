// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2020 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stars/MassChecker.cs (PHD2 src/guider_multistar.cpp a6c02722)

//! Port of `Stars/MassChecker.cs` (PHD2 `MassChecker`): sudden star mass changes. The limits
//! record and the default constants are T48 contract items.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

/// PHD2 `DefaultTimeWindowMs`; the effective window is twice this value (45 s).
pub const DEFAULT_TIME_WINDOW_MS: i32 = 22500;

/// PHD2 `DefaultMassChangeThreshold`.
pub const DEFAULT_THRESHOLD: f64 = 0.5;

/// Limits computed by `MassChecker::check_mass` (PHD2 `limits[4]`).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct MassLimits {
    /// Lower limit.
    pub low: f64,
    /// Median mass.
    pub median: f64,
    /// Upper limit.
    pub high: f64,
    /// Spike limit.
    pub spike: f64,
}

/// Detects a sudden change of star mass (wrong star, clouds...). Keeps the masses of the last
/// time window, and rejects a mass below `low * (1 - t)`, above `high * (1 + t)` or above
/// `median * (1 + 2t)`. Time comes from the caller (no wall clock).
#[derive(Debug, Clone)]
pub struct MassChecker {
    data: VecDeque<(i64, f64)>,
    tmp: Vec<f64>,
    high_mass: f64, // high-water mark
    low_mass: f64,  // low-water mark
    time_window: i64,
    exposure: f64,
    is_auto_exposure: bool,
}

impl Default for MassChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl MassChecker {
    /// A checker with the default time window.
    #[must_use]
    pub fn new() -> Self {
        let mut c = Self {
            data: VecDeque::new(),
            tmp: vec![0.0; 64],
            high_mass: 0.0,
            low_mass: 9e99,
            time_window: 0,
            exposure: 0.0,
            is_auto_exposure: false,
        };
        c.set_time_window(DEFAULT_TIME_WINDOW_MS);
        c
    }

    /// Number of samples held.
    #[must_use]
    pub fn count(&self) -> usize {
        self.data.len()
    }

    /// An abrupt change in mass affects the median after approx. half the window, so the window
    /// is doubled.
    pub fn set_time_window(&mut self, milliseconds: i32) {
        self.time_window = i64::from(milliseconds) * 2;
    }

    /// Sets the exposure; with auto exposure masses are normalised by exposure. A change of
    /// exposure without auto exposure (or a change of the auto-exposure flag) resets the history.
    #[allow(
        clippy::float_cmp,
        reason = "1:1 port: exact exposure change detection"
    )]
    pub fn set_exposure(&mut self, exposure_ms: f64, is_auto_exposure: bool) {
        if is_auto_exposure != self.is_auto_exposure {
            self.is_auto_exposure = is_auto_exposure;
            self.exposure = exposure_ms;
            self.reset();
        } else if exposure_ms != self.exposure {
            self.exposure = exposure_ms;
            if !self.is_auto_exposure {
                self.reset();
            }
        }
    }

    /// The mass as stored: divided by the exposure with auto exposure.
    #[must_use]
    pub fn adjusted_mass(&self, mass: f64) -> f64 {
        if self.is_auto_exposure {
            mass / self.exposure
        } else {
            mass
        }
    }

    /// Appends a mass measured at `time_ms` (monotonic ms) and drops old entries.
    pub fn append_data(&mut self, mass: f64, time_ms: i64) {
        let oldest = time_ms - self.time_window;
        while self.data.front().is_some_and(|e| e.0 < oldest) {
            self.data.pop_front();
        }
        let m = self.adjusted_mass(mass);
        self.data.push_back((time_ms, m));
    }

    /// Returns `(reject, limits)`: whether `mass` should be rejected (needs at least 5 samples)
    /// and the limits (default zero limits when fewer than 5 samples).
    pub fn check_mass(&mut self, mass: f64, threshold: f64) -> (bool, MassLimits) {
        if self.data.len() < 5 {
            return (false, MassLimits::default());
        }

        if self.tmp.len() < self.data.len() {
            self.tmp = vec![0.0; self.data.len() + 10];
        }

        let mut n = 0usize;
        for e in &self.data {
            self.tmp[n] = e.1;
            n += 1;
        }

        let mid = n / 2;
        let med = nth_element_f64(&mut self.tmp[..n], mid);

        if med > self.high_mass {
            self.high_mass = med;
        }
        if med < self.low_mass {
            self.low_mass = med;
        }

        // let the low water mark drift to follow the median so that it moves back up after a
        // period of intermittent clouds has brought it down
        self.low_mass += 0.05 * (med - self.low_mass);

        let mut l0 = self.low_mass * (1.0 - threshold);
        let mut l1 = med;
        let mut l2 = self.high_mass * (1.0 + threshold);
        // when mass is depressed by sky conditions, we still want to trigger a rejection when
        // there is a large spike in mass, even if it is still below the high water mark-based
        // threshold
        let mut l3 = med * (1.0 + 2.0 * threshold);

        let adjmass = self.adjusted_mass(mass);
        let reject = adjmass < l0 || adjmass > l2 || adjmass > l3;

        if reject && self.is_auto_exposure {
            // convert back to mass-like numbers for logging by caller
            l0 *= self.exposure;
            l1 *= self.exposure;
            l2 *= self.exposure;
            l3 *= self.exposure;
        }

        (
            reject,
            MassLimits {
                low: l0,
                median: l1,
                high: l2,
                spike: l3,
            },
        )
    }

    /// Clears the history and the water marks.
    pub fn reset(&mut self) {
        self.data.clear();
        self.high_mass = 0.0;
        self.low_mass = 9e99;
    }
}

#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "indices of a small slice, kept signed like the C# loop"
)]
/// `ImageMath.NthElement<double>`: the same selection algorithm on `f64` (total order of the
/// finite masses; NaN compares as equal like `IComparable` is not defined for it here).
fn nth_element_f64(values: &mut [f64], k: usize) -> f64 {
    let lt = |a: f64, b: f64| a.partial_cmp(&b) == Some(std::cmp::Ordering::Less);
    let mut lo: isize = 0;
    let mut hi: isize = values.len() as isize - 1;
    let k = k as isize;
    while hi > lo {
        let mid = lo + ((hi - lo) >> 1);
        let (l, m, h) = (lo as usize, mid as usize, hi as usize);
        if lt(values[m], values[l]) {
            values.swap(m, l);
        }
        if lt(values[h], values[l]) {
            values.swap(h, l);
        }
        if lt(values[h], values[m]) {
            values.swap(h, m);
        }
        let pivot = values[m];
        let (mut i, mut j) = (lo, hi);
        while i <= j {
            while lt(values[i as usize], pivot) {
                i += 1;
            }
            while lt(pivot, values[j as usize]) {
                j -= 1;
            }
            if i <= j {
                values.swap(i as usize, j as usize);
                i += 1;
                j -= 1;
            }
        }
        if k <= j {
            hi = j;
        } else if k >= i {
            lo = i;
        } else {
            break;
        }
    }
    values[k as usize]
}
