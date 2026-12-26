// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2013 Andy Galasso
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/SettleMonitor.cs (PHD2 src/phdcontrol.cpp a6c02722)

//! Port of `Guiding/SettleMonitor.cs` (PHD2 `STATE_SETTLE_BEGIN` / `STATE_SETTLE_WAIT`). T48 ports
//! [`SettleParams`]; T55 adds the monitor.

use serde::{Deserialize, Serialize};

use crate::core::Time;

/// Settle criteria (PHD2 `SettleParams`). `frames` defaults to "unlimited" as when set via the
/// API.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SettleParams {
    /// Distance from the lock position that counts as settled, px.
    pub tolerance_px: f64,
    /// Time the star must stay within the tolerance, s.
    pub settle_time_sec: f64,
    /// Give up after this many seconds.
    pub timeout_sec: f64,
    /// Give up after this many frames (C# default 99999).
    pub frames: i32,
}

impl SettleParams {
    /// C# default for `frames`.
    pub const DEFAULT_FRAMES: i32 = 99999;

    /// Settle criteria with the default frame limit.
    #[must_use]
    pub const fn new(tolerance_px: f64, settle_time_sec: f64, timeout_sec: f64) -> Self {
        Self {
            tolerance_px,
            settle_time_sec,
            timeout_sec,
            frames: Self::DEFAULT_FRAMES,
        }
    }
}

/// How a settle ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettleOutcome {
    /// Still settling.
    InProgress,
    /// Settled.
    Succeeded,
    /// Gave up after the timeout.
    TimedOut,
}

/// Per-frame settle progress (PHD2 `Settling` event fields).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettleProgress {
    /// The outcome so far.
    pub outcome: SettleOutcome,
    /// Current guide error, px.
    pub distance: f64,
    /// Time in range, s.
    pub time_in_range_sec: f64,
    /// Required settle time, s.
    pub settle_time_sec: f64,
    /// The star was locked this frame.
    pub star_locked: bool,
    /// Frames since `begin`.
    pub total_frames: i32,
    /// Frames without a locked star.
    pub dropped_frames: i32,
}

/// Milliseconds between two timestamps, as .NET `TotalMilliseconds` (100 ns ticks).
#[allow(
    clippy::cast_precision_loss,
    reason = "tick counts stay far below 2^53"
)]
fn ms_between(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000.0
}

/// Settle state machine. Call [`SettleMonitor::begin`] after a dither or guide start, then
/// [`SettleMonitor::update`] once per guide frame with the current guide error.
#[derive(Debug, Clone, Default)]
pub struct SettleMonitor {
    settle: Option<SettleParams>,
    prior_frame_in_range: bool,
    in_range_start: Option<Time>,
    timeout_start: Option<Time>,
    frame_count: i32,
    dropped_frames: i32,
}

impl SettleMonitor {
    /// An inactive monitor.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// True while settling.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.settle.is_some()
    }

    /// The criteria in force.
    #[must_use]
    pub fn params(&self) -> Option<SettleParams> {
        self.settle
    }

    /// Starts settling.
    pub fn begin(&mut self, p: SettleParams, now: Time) {
        self.settle = Some(p);
        self.prior_frame_in_range = false;
        self.frame_count = 0;
        self.dropped_frames = 0;
        self.timeout_start = Some(now);
    }

    /// Stops settling.
    pub fn cancel(&mut self) {
        self.settle = None;
    }

    /// One guide frame. `locked_on_star`: the star was found this frame and a lock position
    /// exists. `current_error`: current guide error (PHD2 `CurrentError`). `None` when no settle
    /// is active (C# throws).
    pub fn update(
        &mut self,
        locked_on_star: bool,
        current_error: f64,
        now: Time,
    ) -> Option<SettleProgress> {
        let s = self.settle?;
        let in_range = locked_on_star && current_error <= s.tolerance_px;
        let mut time_in_range = 0.0;

        self.frame_count += 1;
        if !locked_on_star {
            self.dropped_frames += 1;
        }

        if self.frame_count >= s.frames {
            return Some(self.finish(SettleOutcome::Succeeded, current_error, 0.0, locked_on_star));
        }

        if in_range {
            if self.prior_frame_in_range {
                // PHD2 compares whole seconds (integer ms / 1000)
                let start = self.in_range_start.unwrap_or(now);
                time_in_range = ms_between(now, start);
                if (time_in_range / 1000.0).floor() >= s.settle_time_sec {
                    return Some(self.finish(
                        SettleOutcome::Succeeded,
                        current_error,
                        time_in_range / 1000.0,
                        locked_on_star,
                    ));
                }
            } else {
                // first frame in range
                if s.settle_time_sec <= 0.0 {
                    return Some(self.finish(
                        SettleOutcome::Succeeded,
                        current_error,
                        0.0,
                        locked_on_star,
                    ));
                }

                self.in_range_start = Some(now);
            }
        }

        let timeout_start = self.timeout_start.unwrap_or(now);
        if (ms_between(now, timeout_start) / 1000.0).floor() >= s.timeout_sec {
            return Some(self.finish(
                SettleOutcome::TimedOut,
                current_error,
                time_in_range / 1000.0,
                locked_on_star,
            ));
        }

        self.prior_frame_in_range = in_range;
        Some(SettleProgress {
            outcome: SettleOutcome::InProgress,
            distance: current_error,
            time_in_range_sec: time_in_range / 1000.0,
            settle_time_sec: s.settle_time_sec,
            star_locked: locked_on_star,
            total_frames: self.frame_count,
            dropped_frames: self.dropped_frames,
        })
    }

    fn finish(
        &mut self,
        outcome: SettleOutcome,
        distance: f64,
        time_in_range: f64,
        locked: bool,
    ) -> SettleProgress {
        let p = SettleProgress {
            outcome,
            distance,
            time_in_range_sec: time_in_range,
            settle_time_sec: self.settle.map_or(0.0, |s| s.settle_time_sec),
            star_locked: locked,
            total_frames: self.frame_count,
            dropped_frames: self.dropped_frames,
        };
        self.settle = None;
        p
    }
}
