// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/CycleTiming.cs

//! Port of `Guiding/CycleTiming.cs`. T48 ports the timing records (part of the guider API); T55
//! adds `CycleTimer`.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};

use crate::core::Time;

/// One guide cycle, ms, from the start of one capture to the start of the next.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CycleTimes {
    /// The whole cycle.
    pub cycle_ms: f64,
    /// The exposure that was asked for.
    pub exposure_ms: f64,
    /// The capture beyond the exposure: starting it, reading out and transferring the frame. The
    /// engine sees only when the frame arrives, not when the exposure ended.
    pub camera_ms: f64,
    /// Frame arrived to frame processed (preprocessing, stars, algorithms).
    pub processing_ms: f64,
    /// Frame arrived to the first pulse handed to the guide output; `None` without pulses. It
    /// overlaps `processing_ms` and `other_ms`, so it is not one of the parts that add up to the
    /// cycle. The command still has to reach the mount (about 9 ms on a 9600 baud serial line).
    pub frame_to_pulse_ms: Option<f64>,
    /// Pulses handed over to the output reporting them done (0 without pulses).
    pub pulse_ms: f64,
    /// The rest of the cycle: between processing and the pulses, then events, logs and the mount
    /// check before the next capture. Exposure, camera, processing, pulses and this add up to the
    /// cycle.
    pub other_ms: f64,
}

/// The guide loop's timing: the last cycle, medians of recent cycles and the frame rate they give.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct GuideTiming {
    /// The last complete cycle.
    pub last: CycleTimes,
    /// Medians over the last `cycles` cycles, each field on its own; `frame_to_pulse_ms` and
    /// `pulse_ms` over the cycles that sent pulses.
    pub median: CycleTimes,
    /// 1000 / median cycle.
    pub frames_per_second: f64,
    /// How many cycles the medians cover.
    pub cycles: i32,
}

/// Milliseconds between two timestamps, as .NET `TotalMilliseconds` (100 ns ticks).
#[allow(
    clippy::cast_precision_loss,
    reason = "tick counts stay far below 2^53"
)]
fn ms(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000.0
}

/// Median as in the C# `CycleTimer` (0 for no values).
fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return 0.0;
    }
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        f64::midpoint(values[mid - 1], values[mid])
    }
}

#[derive(Debug, Default)]
struct CycleState {
    recent: VecDeque<CycleTimes>,
    capture_start: Option<Time>,
    frame_ready: Option<Time>,
    processed: Option<Time>,
    pulses_start: Option<Time>,
    pulses_done: Option<Time>,
    exposure_ms: f64,
    timing: Option<GuideTiming>,
}

impl CycleState {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        reason = "the window holds at most CycleTimer::WINDOW cycles"
    )]
    fn complete(&mut self, start: Time, ready: Time, next: Time) {
        let processed_at = self.processed.unwrap_or(ready);
        let cycle = ms(next, start);
        let camera = (ms(ready, start) - self.exposure_ms).max(0.0);
        let processing = ms(processed_at, ready);
        let frame_to_pulse = self.pulses_start.map(|ps| ms(ps, ready));
        let pulse = match (self.pulses_start, self.pulses_done) {
            (Some(p), Some(pd)) => ms(pd, p),
            _ => 0.0,
        };
        let last_mark = self
            .pulses_done
            .or(self.pulses_start)
            .unwrap_or(processed_at);
        let before_pulses = match self.pulses_start {
            Some(pulses_at) if pulses_at > processed_at => ms(pulses_at, processed_at),
            _ => 0.0,
        };
        let other = ms(next, last_mark) + before_pulses;
        let times = CycleTimes {
            cycle_ms: cycle,
            exposure_ms: self.exposure_ms,
            camera_ms: camera,
            processing_ms: processing,
            frame_to_pulse_ms: frame_to_pulse,
            pulse_ms: pulse,
            other_ms: other,
        };

        self.recent.push_back(times);
        while self.recent.len() > CycleTimer::WINDOW {
            self.recent.pop_front();
        }

        let r = &self.recent;
        let with_pulses = || r.iter().filter(|t| t.frame_to_pulse_ms.is_some());
        let median_times = CycleTimes {
            cycle_ms: median(r.iter().map(|t| t.cycle_ms).collect()),
            exposure_ms: median(r.iter().map(|t| t.exposure_ms).collect()),
            camera_ms: median(r.iter().map(|t| t.camera_ms).collect()),
            processing_ms: median(r.iter().map(|t| t.processing_ms).collect()),
            frame_to_pulse_ms: if with_pulses().next().is_some() {
                Some(median(
                    with_pulses().filter_map(|t| t.frame_to_pulse_ms).collect(),
                ))
            } else {
                None
            },
            // DefaultIfEmpty(0) and the median of nothing are both 0
            pulse_ms: median(with_pulses().map(|t| t.pulse_ms).collect()),
            other_ms: median(r.iter().map(|t| t.other_ms).collect()),
        };
        self.timing = Some(GuideTiming {
            last: times,
            median: median_times,
            frames_per_second: if median_times.cycle_ms > 0.0 {
                1000.0 / median_times.cycle_ms
            } else {
                0.0
            },
            cycles: self.recent.len() as i32,
        });
    }
}

/// Measures the guide loop from timestamps the loop sets: a cycle is complete when the next
/// capture starts. A cycle broken off (a failed capture, a pause, the loop stopping) is dropped,
/// so it never shows as one long cycle. Thread-safe.
#[derive(Debug, Default)]
pub struct CycleTimer {
    state: Mutex<CycleState>,
}

impl CycleTimer {
    /// Cycles the medians cover.
    pub const WINDOW: usize = 20;

    /// An empty timer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, CycleState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The latest timing; `None` until a cycle completed.
    #[must_use]
    pub fn timing(&self) -> Option<GuideTiming> {
        self.lock().timing
    }

    /// A capture starts: completes the cycle before it, if it got as far as a frame.
    pub fn capture_starting(&self, now: Time, requested_exposure_ms: f64) {
        let mut s = self.lock();
        if let (Some(start), Some(ready)) = (s.capture_start, s.frame_ready) {
            s.complete(start, ready, now);
        }

        s.capture_start = Some(now);
        s.exposure_ms = requested_exposure_ms;
        s.frame_ready = None;
        s.processed = None;
        s.pulses_start = None;
        s.pulses_done = None;
    }

    /// The frame arrived.
    pub fn frame_ready(&self, now: Time) {
        let mut s = self.lock();
        if s.capture_start.is_some() {
            s.frame_ready = Some(now);
        }
    }

    /// The frame is processed.
    pub fn processed(&self, now: Time) {
        let mut s = self.lock();
        if s.capture_start.is_some() {
            s.processed = Some(now);
        }
    }

    /// The first pulse is handed to the output.
    pub fn pulses_starting(&self, now: Time) {
        let mut s = self.lock();
        if s.capture_start.is_some() {
            s.pulses_start = Some(now);
        }
    }

    /// The output reported the pulses done.
    pub fn pulses_done(&self, now: Time) {
        let mut s = self.lock();
        if s.capture_start.is_some() {
            s.pulses_done = Some(now);
        }
    }

    /// Drops the cycle in progress; the last timing stays.
    pub fn discard(&self) {
        let mut s = self.lock();
        s.capture_start = None;
        s.frame_ready = None;
        s.processed = None;
        s.pulses_start = None;
        s.pulses_done = None;
    }
}
