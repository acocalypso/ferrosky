// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2020 Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/MultiStar/DistanceChecker.cs (PHD2 src/guider_multistar.cpp, src/guider.cpp a6c02722)

//! Moving averages of the guide-star distance ([`DistanceAverager`]) and the "tolerate jumps"
//! filter ([`DistanceChecker`], PHD2 `DistanceChecker`).

/// Moving averages of the guide-star distance from the lock position (PHD2 `Guider`
/// `m_avgDistance*`): a fast EMA (alpha = 0.3) and a heavily smoothed one (mean of the first 10
/// samples, then alpha = 0.045). Used by the jump filter and useful for settling.
#[derive(Debug, Clone, Default)]
pub struct DistanceAverager {
    avg_distance: f64,
    avg_distance_ra: f64,
    avg_distance_long: f64,
    avg_distance_long_ra: f64,
    star_found_time_ms: Option<i64>,
    frame_count: i32,
    /// Set when the average history must be re-initialised (PHD2: leaving a full pause).
    pub need_reset: bool,
}

impl DistanceAverager {
    /// Value reported when no star was found for more than 20 s.
    pub const LARGE_DISTANCE: f64 = 100.0;

    const THRESHOLD_SECONDS: i64 = 20;

    /// A fresh averager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of frames averaged.
    #[must_use]
    pub fn frame_count(&self) -> i32 {
        self.frame_count
    }

    /// PHD2 `Guider::UpdateCurrentDistance`.
    pub fn update(&mut self, distance: f64, distance_ra: f64, is_guiding: bool, now_ms: i64) {
        self.star_found_time_ms = Some(now_ms);

        if is_guiding {
            // update moving average distance
            let alpha = 0.3; // moderately high weighting for latest sample
            self.avg_distance += alpha * (distance - self.avg_distance);
            self.avg_distance_ra += alpha * (distance_ra - self.avg_distance_ra);

            self.frame_count += 1;

            if self.frame_count < 10 {
                // initialize smoothed running avg with mean of first 10 pts
                let n = f64::from(self.frame_count);
                self.avg_distance_long += (distance - self.avg_distance_long) / n;
                self.avg_distance_long_ra += (distance_ra - self.avg_distance_long_ra) / n;
            } else {
                let alpha_long = 0.045; // heavy smoothing, .045 => 15 frame half-life
                self.avg_distance_long += alpha_long * (distance - self.avg_distance_long);
                self.avg_distance_long_ra += alpha_long * (distance_ra - self.avg_distance_long_ra);
            }
        } else {
            // not yet guiding, reinitialize average distance
            self.avg_distance = distance;
            self.avg_distance_long = distance;
            self.avg_distance_ra = distance_ra;
            self.avg_distance_long_ra = distance_ra;
            self.frame_count = 1;
        }

        if self.need_reset {
            // avg distance history invalidated
            self.avg_distance = distance;
            self.avg_distance_long = distance;
            self.avg_distance_ra = distance_ra;
            self.avg_distance_long_ra = distance_ra;
            self.frame_count = 1;
            self.need_reset = false;
        }
    }

    /// Adds a dither offset right away so the current distance reflects it (PHD2
    /// `MoveLockPosition`).
    pub fn add_dither(&mut self, distance: f64, distance_ra: f64) {
        self.avg_distance += distance;
        self.avg_distance_long += distance;
        self.avg_distance_ra += distance_ra;
        self.avg_distance_long_ra += distance_ra;
    }

    /// PHD2 `Guider::CurrentError` (fast average).
    #[must_use]
    pub fn current_error(&self, ra_only: bool, now_ms: i64) -> f64 {
        if self.stale(now_ms) {
            Self::LARGE_DISTANCE
        } else if ra_only {
            self.avg_distance_ra
        } else {
            self.avg_distance
        }
    }

    /// PHD2 `Guider::CurrentErrorSmoothed` (slow average).
    #[must_use]
    pub fn current_error_smoothed(&self, ra_only: bool, now_ms: i64) -> f64 {
        if self.stale(now_ms) {
            Self::LARGE_DISTANCE
        } else if ra_only {
            self.avg_distance_long_ra
        } else {
            self.avg_distance_long
        }
    }

    // PHD2 compares time_t seconds: now - found > 20
    fn stale(&self, now_ms: i64) -> bool {
        match self.star_found_time_ms {
            None => true,
            Some(t) => {
                (now_ms as f64 / 1000.0).floor() - (t as f64 / 1000.0).floor()
                    > Self::THRESHOLD_SECONDS as f64
            }
        }
    }
}

const WAIT_INTERVAL_MS: i64 = 5000;
const MIN_FRAMES_FOR_STATS: i32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Guiding,
    Waiting,
    Recovering,
}

/// "Tolerate jumps" filter (PHD2 `DistanceChecker`): while guiding, rejects a frame whose distance
/// from the lock position exceeds `tolerance * CurrentErrorSmoothed`; after 5 s of rejections it
/// enters a recovering state that accepts frames again.
#[derive(Debug, Clone)]
pub struct DistanceChecker {
    state: State,
    expires_ms: i64,
    force_tolerance: f64,
}

impl Default for DistanceChecker {
    fn default() -> Self {
        Self::new()
    }
}

impl DistanceChecker {
    /// A checker in the guiding state.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: State::Guiding,
            expires_ms: 0,
            force_tolerance: 0.0,
        }
    }

    /// Starts the waiting phase with a forced tolerance of 2 (after a lock position change).
    pub fn activate(&mut self, now_ms: i64) {
        if self.state == State::Guiding {
            self.state = State::Waiting;
            self.expires_ms = now_ms + WAIT_INTERVAL_MS;
            self.force_tolerance = 2.0;
        }
    }

    /// Back to the guiding state.
    pub fn reset(&mut self) {
        self.state = State::Guiding;
        self.force_tolerance = 0.0;
    }

    #[allow(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        clippy::neg_cmp_op_on_partial_ord,
        reason = "1:1 port of the C# signature; the negated comparison is NaN-safe in the source"
    )]
    fn check_distance_inner(
        distance: f64,
        ra_only: bool,
        tolerance: f64,
        is_guiding: bool,
        is_paused: bool,
        is_settling: bool,
        avg: &DistanceAverager,
        now_ms: i64,
    ) -> bool {
        if !is_guiding || is_paused || is_settling || avg.frame_count() < MIN_FRAMES_FOR_STATS {
            return true;
        }
        let avg_dist = avg.current_error_smoothed(ra_only, now_ms);
        let threshold = tolerance * avg_dist;
        !(distance > threshold)
    }

    /// Returns true when the frame is accepted.
    #[allow(
        clippy::too_many_arguments,
        clippy::fn_params_excessive_bools,
        clippy::float_cmp,
        reason = "1:1 port of the C# signature and its exact zero test"
    )]
    pub fn check_distance(
        &mut self,
        distance: f64,
        ra_only: bool,
        mut tolerance: f64,
        is_guiding: bool,
        is_paused: bool,
        is_settling: bool,
        avg: &DistanceAverager,
        now_ms: i64,
    ) -> bool {
        if self.force_tolerance != 0.0 {
            tolerance = self.force_tolerance;
        }

        let small_offset = Self::check_distance_inner(
            distance,
            ra_only,
            tolerance,
            is_guiding,
            is_paused,
            is_settling,
            avg,
            now_ms,
        );

        match self.state {
            State::Guiding => {
                if small_offset {
                    return true;
                }
                self.state = State::Waiting;
                self.expires_ms = now_ms + WAIT_INTERVAL_MS;
                false
            }
            State::Waiting => {
                if small_offset {
                    self.state = State::Guiding;
                    self.force_tolerance = 0.0;
                    return true;
                }

                // large distance
                if now_ms < self.expires_ms {
                    return false; // reject frame
                }

                // timed-out
                self.state = State::Recovering;
                if small_offset {
                    self.state = State::Guiding;
                }
                true
            }
            State::Recovering => {
                if small_offset {
                    self.state = State::Guiding;
                }
                true
            }
        }
    }
}
