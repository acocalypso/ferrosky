// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/CycleTimerTests.cs

//! Port of `Guiding/CycleTimerTests.cs`.

mod support;

use ferrosky_guide_engine::core::Time;
use ferrosky_guide_engine::guiding::cycle_timing::CycleTimer;
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-10-10T22:00:00Z".parse().expect("valid timestamp")
}

// ticks, so fractions of a millisecond survive
#[allow(
    clippy::cast_possible_truncation,
    reason = "C# (long) of a rounded value"
)]
fn at(ms: f64) -> Time {
    let ticks = (ms * 10_000.0).round_ties_even() as i64;
    t0().checked_add(SignedDuration::from_nanos(ticks * 100))
        .expect("in range")
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} vs {b}");
}

/// A 500 ms exposure, the frame 52 ms after it, 1 ms processing, a 300 ms pulse done after 347 ms.
fn pulsed_cycle(timer: &CycleTimer, start: f64) {
    timer.capture_starting(at(start), 500.0);
    timer.frame_ready(at(start + 552.0));
    timer.processed(at(start + 553.0));
    timer.pulses_starting(at(start + 553.8));
    timer.pulses_done(at(start + 900.8));
}

#[test]
fn a_cycle_is_complete_when_the_next_capture_starts() {
    let timer = CycleTimer::new();
    pulsed_cycle(&timer, 0.0);
    assert!(timer.timing().is_none());

    timer.capture_starting(at(912.8), 500.0);

    let timing = timer.timing().expect("timing");
    let last = timing.last;
    near(last.cycle_ms, 912.8);
    near(last.exposure_ms, 500.0);
    near(last.camera_ms, 52.0);
    near(last.processing_ms, 1.0);
    near(last.frame_to_pulse_ms.expect("pulses"), 1.8);
    near(last.pulse_ms, 347.0);
    // 12 ms after the pulses and 0.8 ms between processing and the pulses
    near(last.other_ms, 12.8);
    near(
        last.exposure_ms + last.camera_ms + last.processing_ms + last.pulse_ms + last.other_ms,
        last.cycle_ms,
    );
    near(timing.frames_per_second, 1000.0 / 912.8);
    assert_eq!(timing.cycles, 1);
}

#[test]
fn a_cycle_without_pulses_has_no_frame_to_pulse_time() {
    let timer = CycleTimer::new();
    timer.capture_starting(at(0.0), 500.0);
    timer.frame_ready(at(552.0));
    timer.processed(at(553.0));
    timer.capture_starting(at(564.0), 500.0);

    let timing = timer.timing().expect("timing");
    assert!(timing.last.frame_to_pulse_ms.is_none());
    assert!(timing.last.pulse_ms.abs() < f64::EPSILON);
    near(timing.last.other_ms, 11.0);
    assert!(timing.median.frame_to_pulse_ms.is_none());
}

#[test]
fn medians_cover_the_last_twenty_cycles_and_pulse_times_only_cycles_with_pulses() {
    let timer = CycleTimer::new();
    let mut t = 0.0;
    for i in 0..30 {
        if i % 2 == 0 {
            pulsed_cycle(&timer, t);
            t += 912.8;
        } else {
            timer.capture_starting(at(t), 500.0);
            timer.frame_ready(at(t + 552.0));
            timer.processed(at(t + 553.0));
            t += 564.0;
        }
    }
    timer.capture_starting(at(t), 500.0);

    let timing = timer.timing().expect("timing");
    assert_eq!(
        usize::try_from(timing.cycles).ok(),
        Some(CycleTimer::WINDOW)
    );
    near(timing.median.cycle_ms, f64::midpoint(564.0, 912.8));
    near(timing.median.pulse_ms, 347.0);
    near(timing.median.frame_to_pulse_ms.expect("pulses"), 1.8);
}

#[test]
fn a_broken_off_cycle_is_dropped() {
    let timer = CycleTimer::new();
    pulsed_cycle(&timer, 0.0);
    timer.capture_starting(at(912.8), 500.0);

    // the capture fails: no frame, so the next start must not complete a 5 s cycle
    timer.capture_starting(at(1000.0), 500.0);
    timer.discard();
    timer.capture_starting(at(6000.0), 500.0);

    let timing = timer.timing().expect("timing");
    assert_eq!(timing.cycles, 1);
    near(timing.last.cycle_ms, 912.8);
}

#[test]
fn marks_without_a_capture_in_progress_are_ignored() {
    let timer = CycleTimer::new();
    timer.frame_ready(at(10.0));
    timer.pulses_starting(at(20.0));
    timer.capture_starting(at(30.0), 500.0);

    assert!(timer.timing().is_none());
}
