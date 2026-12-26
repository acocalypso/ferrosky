// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/PulseLimiter.cs (PHD2 src/scope.cpp a6c02722)

//! Port of `Algorithms/PulseLimiter.cs` (PHD2 `Scope::MoveAxis` limits, `AlertLimitReached`):
//! the max pulse duration clamp per axis and PHD2's "limit reached" alert logic. Time is passed
//! in; no wall clock is read.
//!
//! PHD2 semantics: a clamp in the same direction as the previous clamp increments a counter;
//! once it reaches 5 an alert is attempted on every further clamp. Alerts are throttled to one
//! per 30 s across both axes (the throttle timestamp is updated even when the alert is
//! suppressed by the grace period), and suppressed until the grace period set by
//! [`PulseLimiter::defer_alert_check`] (120 s) has elapsed. PHD2 starts the grace period when
//! guiding output is re-enabled; the engine also calls it after dithers. Time comparisons use
//! whole seconds like PHD2's `time_t`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::core::clock::Time;
use crate::core::directions::{GuideAxis, GuideDirection};

/// Default maximum pulse duration, ms (C# `PulseLimiter.DefaultMaxDurationMs`).
pub const DEFAULT_MAX_DURATION_MS: i32 = 2500;

/// Smallest allowed max duration, ms.
pub const MIN_MAX_DURATION_MS: i32 = 50;
/// Largest allowed max duration, ms.
pub const MAX_MAX_DURATION_MS: i32 = 8000;
/// Consecutive same-direction clamps after which alerts are attempted.
pub const LIMIT_REACHED_WARN_COUNT: i32 = 5;
/// Minimum seconds between two alerts (both axes).
pub const ALERT_THROTTLE_SECONDS: i64 = 30;
/// Seconds after [`PulseLimiter::defer_alert_check`] during which alerts are suppressed.
pub const GRACE_PERIOD_SECONDS: i64 = 120;

/// Which of PHD2's three "limit reached" messages applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PulseLimitAlertKind {
    /// Max duration is at or above the default: likely a mechanical/cabling/calibration problem.
    InsufficientCorrection,
    /// The user lowered the max duration below the default; recommend restoring it.
    MaxDurationTooLow,
    /// Already at the absolute maximum (8000 ms); corrections cannot keep up.
    AtAbsoluteMaximum,
}

/// Alert raised after repeated same-direction clamps on one axis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PulseLimitAlert {
    /// The axis.
    pub axis: GuideAxis,
    /// Which message applies.
    pub kind: PulseLimitAlertKind,
    /// The clamped duration, ms.
    pub duration_ms: i32,
    /// The PHD2 message text.
    pub message: String,
}

/// Result of [`PulseLimiter::limit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LimitedPulse {
    /// Pulse direction.
    pub direction: GuideDirection,
    /// Pulse duration after the clamp, ms.
    pub duration_ms: i32,
    /// True when the pulse was clamped.
    pub limited: bool,
    /// The alert raised by this clamp, if any.
    pub alert: Option<PulseLimitAlert>,
}

/// Max pulse duration clamp per axis and PHD2's "limit reached" alert logic.
#[derive(Debug, Clone)]
pub struct PulseLimiter {
    max_ra_duration_ms: i32,
    max_dec_duration_ms: i32,
    ra_limit_reached_direction: Option<GuideDirection>,
    ra_limit_reached_count: i32,
    dec_limit_reached_direction: Option<GuideDirection>,
    dec_limit_reached_count: i32,
    last_alert_seconds: Option<i64>,
    deferral_seconds: i64,
    /// True when pulses go through the mount's pulse-guide interface (affects message text
    /// only).
    pub can_pulse_guide: bool,
}

impl Default for PulseLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl PulseLimiter {
    /// A limiter with the default maximum durations.
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_ra_duration_ms: DEFAULT_MAX_DURATION_MS,
            max_dec_duration_ms: DEFAULT_MAX_DURATION_MS,
            ra_limit_reached_direction: None,
            ra_limit_reached_count: 0,
            dec_limit_reached_direction: None,
            dec_limit_reached_count: 0,
            last_alert_seconds: None,
            deferral_seconds: i64::MIN,
            can_pulse_guide: true,
        }
    }

    /// RA max duration, ms.
    #[must_use]
    pub fn max_ra_duration_ms(&self) -> i32 {
        self.max_ra_duration_ms
    }

    /// Dec max duration, ms.
    #[must_use]
    pub fn max_dec_duration_ms(&self) -> i32 {
        self.max_dec_duration_ms
    }

    /// Consecutive same-direction clamp count, RA.
    #[must_use]
    pub fn ra_limit_reached_count(&self) -> i32 {
        self.ra_limit_reached_count
    }

    /// Consecutive same-direction clamp count, Dec.
    #[must_use]
    pub fn dec_limit_reached_count(&self) -> i32 {
        self.dec_limit_reached_count
    }

    /// Sets the RA max duration. Returns true on error (PHD2 convention).
    ///
    /// Deviation from PHD2: PHD2's setter only rejects negative values (-> default) and relies
    /// on the UI range; here values are additionally clamped to 50..8000 ms (reported as
    /// error).
    pub fn set_max_ra_duration(&mut self, ms: i32) -> bool {
        Self::set_max(&mut self.max_ra_duration_ms, ms)
    }

    /// Sets the Dec max duration. Returns true on error. See
    /// [`set_max_ra_duration`](Self::set_max_ra_duration).
    pub fn set_max_dec_duration(&mut self, ms: i32) -> bool {
        Self::set_max(&mut self.max_dec_duration_ms, ms)
    }

    fn set_max(field: &mut i32, ms: i32) -> bool {
        if ms < 0 {
            *field = DEFAULT_MAX_DURATION_MS;
            return true;
        }

        let clamped = ms.clamp(MIN_MAX_DURATION_MS, MAX_MAX_DURATION_MS);
        *field = clamped;
        clamped != ms
    }

    /// Suppresses limit alerts for 120 s from `now`.
    pub fn defer_alert_check(&mut self, now: Time) {
        self.deferral_seconds = now.as_second() + GRACE_PERIOD_SECONDS;
    }

    /// Clears the consecutive-clamp counters (not the alert throttle).
    pub fn reset_counters(&mut self) {
        self.ra_limit_reached_direction = None;
        self.ra_limit_reached_count = 0;
        self.dec_limit_reached_direction = None;
        self.dec_limit_reached_count = 0;
    }

    /// Clamps an algorithm/deduced pulse to the axis maximum and runs the alert logic. Moves
    /// that are not algorithm/deduced moves (`is_algorithm_or_deduced_move` false) pass through
    /// untouched and do not affect the counters.
    pub fn limit(
        &mut self,
        direction: GuideDirection,
        duration_ms: i32,
        now: Time,
        is_algorithm_or_deduced_move: bool,
    ) -> LimitedPulse {
        let mut duration_ms = duration_ms;
        if !is_algorithm_or_deduced_move {
            return LimitedPulse {
                direction,
                duration_ms,
                limited: false,
                alert: None,
            };
        }

        let mut limit_reached = false;
        let mut alert = None;

        if direction.axis() == GuideAxis::Dec {
            if duration_ms > self.max_dec_duration_ms {
                duration_ms = self.max_dec_duration_ms;
                limit_reached = true;
            }

            if limit_reached && Some(direction) == self.dec_limit_reached_direction {
                self.dec_limit_reached_count += 1;
                if self.dec_limit_reached_count >= LIMIT_REACHED_WARN_COUNT {
                    alert = self.alert_limit_reached(duration_ms, GuideAxis::Dec, now);
                }
            } else {
                self.dec_limit_reached_count = 0;
            }

            self.dec_limit_reached_direction = limit_reached.then_some(direction);
        } else {
            if duration_ms > self.max_ra_duration_ms {
                duration_ms = self.max_ra_duration_ms;
                limit_reached = true;
            }

            if limit_reached && Some(direction) == self.ra_limit_reached_direction {
                self.ra_limit_reached_count += 1;
                if self.ra_limit_reached_count >= LIMIT_REACHED_WARN_COUNT {
                    alert = self.alert_limit_reached(duration_ms, GuideAxis::Ra, now);
                }
            } else {
                self.ra_limit_reached_count = 0;
            }

            self.ra_limit_reached_direction = limit_reached.then_some(direction);
        }

        LimitedPulse {
            direction,
            duration_ms,
            limited: limit_reached,
            alert,
        }
    }

    fn alert_limit_reached(
        &mut self,
        duration: i32,
        axis: GuideAxis,
        now: Time,
    ) -> Option<PulseLimitAlert> {
        let now_sec = now.as_second();
        if let Some(last) = self.last_alert_seconds
            && now_sec < last + ALERT_THROTTLE_SECONDS
        {
            return None;
        }

        self.last_alert_seconds = Some(now_sec);

        if now_sec < self.deferral_seconds {
            return None;
        }

        let axis_name = if axis == GuideAxis::Ra { "RA" } else { "Dec" };
        if duration < MAX_MAX_DURATION_MS {
            if duration >= DEFAULT_MAX_DURATION_MS {
                let msg = if axis == GuideAxis::Ra {
                    if self.can_pulse_guide {
                        "The guider is not able to make sufficient corrections in RA. Check for cable snags, try re-doing your calibration, and check for problems with the mount mechanics."
                    } else {
                        "The guider is not able to make sufficient corrections in RA. Check for cable snags, try re-doing your calibration, and confirm the ST-4 cable is working properly."
                    }
                } else if self.can_pulse_guide {
                    "The guider is not able to make sufficient corrections in Dec. If the side-of-pier has changed from where you last calibrated, check whether the reverse Dec output setting is wrong. If so, fix it and recalibrate. Otherwise, check for cable snags, try re-doing your calibration, and check for problems with the mount mechanics."
                } else {
                    "The guider is not able to make sufficient corrections in Dec. Check for cable snags, try re-doing your calibration and confirm the ST-4 cable is working properly."
                };

                return Some(PulseLimitAlert {
                    axis,
                    kind: PulseLimitAlertKind::InsufficientCorrection,
                    duration_ms: duration,
                    message: msg.to_string(),
                });
            }

            let s = format!("Max {axis_name} Duration setting");
            return Some(PulseLimitAlert {
                axis,
                kind: PulseLimitAlertKind::MaxDurationTooLow,
                duration_ms: duration,
                message: format!(
                    "Your {s} is preventing the guider from making adequate corrections to keep the guide star locked. Try restoring {s} to its default value to allow larger corrections."
                ),
            });
        }

        Some(PulseLimitAlert {
            axis,
            kind: PulseLimitAlertKind::AtAbsoluteMaximum,
            duration_ms: duration,
            message: format!(
                "Even using the maximum moves, the guider can't properly correct for the large guide star movements in {axis_name}. Guiding will be impaired until you can eliminate the source of these problems."
            ),
        })
    }
}

/// A [`PulseLimiter`] shared between the axis corrector and the backlash compensation (the
/// C# code passes the same instance to both; the compensation raises the Dec max duration to
/// its pulse width).
#[derive(Debug, Clone, Default)]
pub struct SharedPulseLimiter(Arc<Mutex<PulseLimiter>>);

impl SharedPulseLimiter {
    /// A new shared limiter with the default maximum durations.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Wraps an existing limiter.
    #[must_use]
    pub fn from_limiter(limiter: PulseLimiter) -> Self {
        Self(Arc::new(Mutex::new(limiter)))
    }

    /// Locks the limiter (a poisoned lock is recovered: the limiter holds plain counters).
    pub fn lock(&self) -> MutexGuard<'_, PulseLimiter> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True when both handles refer to the same limiter (C# `BeSameAs`).
    #[must_use]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
