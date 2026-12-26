// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/SafetyTests.cs

//! Port of `Guiding/SafetyTests.cs`.

mod support;

use std::time::Duration;

use ferrosky_guide_engine::core::{GuideAxis, MountSnapshot, PierSide, Time};
use ferrosky_guide_engine::guiding::safety::{
    CameraFailureAction, CameraRetryPolicy, MountPauseReason, MountResponseMonitor,
    MountStateWatcher, ReacquireAction, ReacquirePolicy, RunawayCause, RunawayDetector,
    SafetySettings, SafetyVerdict, SlowProcessingMonitor, SlowProcessingVerdict,
};
use ferrosky_guide_engine::simulation::DotnetRandom;
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-09-23T22:00:00Z".parse().expect("valid timestamp")
}

fn at(secs: f64) -> Time {
    t0().checked_add(SignedDuration::from_secs_f64(secs))
        .expect("in range")
}

#[test]
fn after_the_timeout_the_full_frame_search_backs_off_to_every_30_s() {
    let mut p = ReacquirePolicy::new(&SafetySettings::default());
    p.star_lost(t0(), 1000.0, 20.0);
    let mut due = Vec::new();
    let mut t = 0.0;
    while t <= 200.0 {
        if p.full_frame_search_due(at(t)) {
            due.push(t);
        }
        t += 0.5;
    }

    assert_eq!(due[..6], [0.0, 2.0, 6.0, 14.0, 30.0, 60.0]);
    assert!(due.windows(2).all(|w| w[1] - w[0] <= 30.0));

    p.reset();
    p.star_lost(at(400.0), 1000.0, 20.0);
    assert!(p.full_frame_search_due(at(400.0)), "a new loss starts over");
}

#[test]
fn runaway_detected_when_corrections_make_error_grow() {
    let mut d = RunawayDetector::new(&SafetySettings::default());
    let mut err = 0.8;
    let mut v = SafetyVerdict::Ok;
    let mut frame = 0;
    while v == SafetyVerdict::Ok && frame < 20 {
        v = d.record(at(2.0 * f64::from(frame)), err, 300, 0.1, 0).0;
        err *= 1.5; // wrong-sign correction pushes the star further away
        frame += 1;
    }

    assert_eq!(v, SafetyVerdict::Runaway);
    assert!(frame <= 8);
    assert_eq!(d.cause(), Some(RunawayCause::ErrorGrowing));
}

#[test]
#[allow(clippy::cast_possible_truncation, reason = "C# (int) truncation")]
fn no_runaway_for_noisy_normal_guiding() {
    let mut d = RunawayDetector::new(&SafetySettings::default());
    let mut rnd = DotnetRandom::new(1);
    for i in 0..2000 {
        let ra = rnd.next_double() * 1.6 - 0.8;
        let dec = rnd.next_double() * 1.2 - 0.6;
        let v = d
            .record(
                at(2.0 * f64::from(i)),
                ra,
                (-ra * 400.0) as i32,
                dec,
                (-dec * 300.0) as i32,
            )
            .0;
        assert_eq!(v, SafetyVerdict::Ok);
    }
}

#[test]
fn no_runaway_while_recovering_from_dither() {
    let mut d = RunawayDetector::new(&SafetySettings::default());
    let mut err = 8.0;
    for i in 0..15 {
        assert_eq!(
            d.record(at(2.0 * f64::from(i)), err, 1500, 0.0, 0).0,
            SafetyVerdict::Ok
        );
        err *= 0.5;
    }
}

#[test]
fn excessive_pulse_duty_is_a_runaway() {
    let mut d = RunawayDetector::new(&SafetySettings::default());
    let mut v = SafetyVerdict::Ok;
    let mut i = 0;
    while i <= 30 && v == SafetyVerdict::Ok {
        let err = 0.5 * f64::from((i % 2) * 2 - 1);
        let (verdict, axis) = d.record(at(2.0 * f64::from(i)), err, 1500, 0.0, 0);
        v = verdict;
        if v != SafetyVerdict::Ok {
            assert_eq!(axis, Some(GuideAxis::Ra));
        }
        i += 1;
    }

    assert_eq!(v, SafetyVerdict::Runaway);
    assert_eq!(
        d.cause(),
        Some(RunawayCause::PulseDuty),
        "the error swung around zero and never grew"
    );
    d.reset();
    assert_eq!(d.cause(), None);
}

#[test]
fn mount_not_responding_after_three_ignored_large_pulses() {
    let mut m = MountResponseMonitor::new(&SafetySettings::default());
    m.pulse_issued(GuideAxis::Ra, 5.0, -5.0);
    assert!(!m.evaluate(5.1, 0.0));
    m.pulse_issued(GuideAxis::Ra, 5.1, -5.0);
    assert!(!m.evaluate(5.0, 0.0));
    m.pulse_issued(GuideAxis::Ra, 5.0, -5.0);
    assert!(m.evaluate(4.9, 0.0));
}

#[test]
fn responding_mount_resets_counter_and_small_pulses_are_ignored() {
    let mut m = MountResponseMonitor::new(&SafetySettings::default());
    for i in 0..10 {
        m.pulse_issued(GuideAxis::Dec, 5.0, -5.0);
        assert!(!m.evaluate(0.0, if i % 2 == 0 { 4.9 } else { 1.0 }));
    }

    m.pulse_issued(GuideAxis::Dec, 1.0, -1.0); // too small to judge
    assert!(!m.evaluate(0.0, 1.0));
}

#[test]
fn mount_state_watcher_pauses_and_requires_resume_after_large_move() {
    let mut w = MountStateWatcher::new(&SafetySettings::default());
    let tracking = MountSnapshot {
        is_connected: true,
        right_ascension_hours: Some(5.0),
        declination_deg: Some(20.0),
        pier_side: PierSide::West,
        ..MountSnapshot::default()
    };
    assert_eq!(w.update(&tracking), MountPauseReason::None);
    assert_eq!(
        w.update(&MountSnapshot {
            is_slewing: true,
            ..tracking
        }),
        MountPauseReason::Slewing
    );
    assert_eq!(
        w.update(&MountSnapshot {
            right_ascension_hours: Some(6.0),
            ..tracking
        }),
        MountPauseReason::None
    );
    assert!(w.requires_explicit_resume());
    w.clear_explicit_resume();

    assert_eq!(
        w.update(&MountSnapshot {
            is_tracking: false,
            ..tracking
        }),
        MountPauseReason::TrackingOff
    );
    assert_eq!(w.update(&tracking), MountPauseReason::None);
    assert!(!w.requires_explicit_resume());

    assert_eq!(
        MountStateWatcher::evaluate(&MountSnapshot {
            is_parked: true,
            is_slewing: true,
            ..tracking
        }),
        MountPauseReason::Parked
    );
    assert_eq!(
        MountStateWatcher::evaluate(&MountSnapshot {
            is_connected: false,
            ..tracking
        }),
        MountPauseReason::Disconnected
    );
}

#[test]
fn pier_side_change_during_pause_requires_explicit_resume() {
    let mut w = MountStateWatcher::new(&SafetySettings::default());
    let s = MountSnapshot {
        is_connected: true,
        pier_side: PierSide::West,
        ..MountSnapshot::default()
    };
    w.update(&s);
    w.update(&MountSnapshot {
        is_slewing: true,
        ..s
    });
    w.update(&MountSnapshot {
        pier_side: PierSide::East,
        ..s
    });
    assert!(w.requires_explicit_resume());
}

#[test]
fn camera_retry_policy_escalates() {
    let mut p = CameraRetryPolicy::new(&SafetySettings::default());
    assert_eq!(p.failure(), CameraFailureAction::Retry);
    assert_eq!(p.failure(), CameraFailureAction::Retry);
    assert_eq!(p.failure(), CameraFailureAction::Reconnect);
    assert_eq!(p.failure(), CameraFailureAction::Retry);
    assert_eq!(p.failure(), CameraFailureAction::Retry);
    assert_eq!(p.failure(), CameraFailureAction::Fail);
    p.success();
    assert_eq!(p.failure(), CameraFailureAction::Retry);
}

#[test]
fn reacquire_policy_phases_and_plausibility() {
    let mut r = ReacquirePolicy::new(&SafetySettings::default());
    r.star_lost(t0(), 10000.0, 40.0);
    assert_eq!(r.next(at(2.0)), Some(ReacquireAction::SearchLocal));
    let actions: Vec<_> = (0..6)
        .map(|i| r.next(at(12.0 + 2.0 * f64::from(i))))
        .collect();
    assert!(actions.contains(&Some(ReacquireAction::SearchFullFrame)));
    assert!(actions.contains(&Some(ReacquireAction::SearchLocal)));
    assert_eq!(r.next(at(61.0)), Some(ReacquireAction::GiveUp));

    assert!(r.is_plausible(9000.0, 35.0));
    assert!(!r.is_plausible(50000.0, 200.0));
    assert!(!r.is_plausible(9000.0, 5.0));
}

type Reports = Vec<(f64, SlowProcessingVerdict)>;

fn frames(from: f64, to: f64, interval: f64, ms: impl Fn(f64) -> f64) -> Vec<(f64, f64)> {
    let mut v = Vec::new();
    let mut t = from;
    while t <= to {
        v.push((t, ms(t)));
        t += interval;
    }
    v
}

fn record_slow(m: &mut SlowProcessingMonitor, frames: &[(f64, f64)]) -> Reports {
    frames
        .iter()
        .map(|&(t, ms)| (t, m.record(Duration::from_secs_f64(t), ms).0))
        .filter(|r| r.1 != SlowProcessingVerdict::None)
        .collect()
}

#[test]
#[allow(
    clippy::float_cmp,
    reason = "exact comparison of generated timestamps, as in the C# test"
)]
fn a_single_slow_frame_gets_a_note_at_most_every_5_minutes_and_no_warning() {
    let mut m = SlowProcessingMonitor::new(&SafetySettings::default());
    let f = frames(0.0, 1200.0, 2.0, |t| {
        if t == 100.0 || t == 110.0 || t == 500.0 {
            800.0
        } else {
            50.0
        }
    });
    let reports = record_slow(&mut m, &f);
    assert_eq!(
        reports,
        vec![
            (100.0, SlowProcessingVerdict::SlowFrame),
            (500.0, SlowProcessingVerdict::SlowFrame)
        ]
    );
}

#[test]
fn slow_frames_for_a_minute_raise_the_warning_at_most_every_5_minutes() {
    let mut m = SlowProcessingMonitor::new(&SafetySettings::default());
    let reports = record_slow(&mut m, &frames(0.0, 700.0, 2.0, |_| 700.0));

    // the first minute is not enough for a median: only the note
    assert_eq!(
        reports,
        vec![
            (0.0, SlowProcessingVerdict::SlowFrame),
            (60.0, SlowProcessingVerdict::SlowMedian),
            (360.0, SlowProcessingVerdict::SlowMedian),
            (660.0, SlowProcessingVerdict::SlowMedian)
        ]
    );
    let (_, median) = m.record(Duration::from_secs(702), 700.0);
    assert!((median - 700.0).abs() < f64::EPSILON);

    // after more than a minute without frames (guiding stopped) the minute starts over
    assert_eq!(
        record_slow(&mut m, &frames(1000.0, 1100.0, 2.0, |_| 700.0)),
        vec![
            (1000.0, SlowProcessingVerdict::SlowFrame),
            (1060.0, SlowProcessingVerdict::SlowMedian)
        ]
    );
}

#[test]
#[allow(
    clippy::float_cmp,
    reason = "exact comparison of generated timestamps, as in the C# test"
)]
fn the_warning_needs_the_median_above_the_limit() {
    // fewer than half of the frames slow: notes only
    let mut m = SlowProcessingMonitor::new(&SafetySettings::default());
    let r = record_slow(
        &mut m,
        &frames(
            0.0,
            1200.0,
            2.0,
            |t| if t % 6.0 == 0.0 { 900.0 } else { 100.0 },
        ),
    );
    assert!(r.iter().all(|r| r.1 == SlowProcessingVerdict::SlowFrame));

    // 40 s guide exposures: a minute holds two frames, and one slow frame of them is no median
    let mut m = SlowProcessingMonitor::new(&SafetySettings::default());
    let r = record_slow(
        &mut m,
        &frames(0.0, 1200.0, 40.0, |t| {
            if t % 80.0 == 40.0 { 900.0 } else { 100.0 }
        }),
    );
    assert!(r.iter().all(|r| r.1 == SlowProcessingVerdict::SlowFrame));
}

#[test]
fn a_note_counts_the_slow_frames_since_the_last_one() {
    let mut m = SlowProcessingMonitor::new(&SafetySettings::default());
    let s = Duration::from_secs;
    assert_eq!(m.record(s(0), 600.0).0, SlowProcessingVerdict::SlowFrame);
    assert_eq!(m.unreported_slow_frames(), 0);

    assert_eq!(m.record(s(100), 900.0).0, SlowProcessingVerdict::None);
    assert_eq!(m.record(s(200), 2100.0).0, SlowProcessingVerdict::None);
    assert_eq!(m.record(s(250), 100.0).0, SlowProcessingVerdict::None);
    assert_eq!(m.record(s(300), 700.0).0, SlowProcessingVerdict::SlowFrame);
    assert_eq!(m.unreported_slow_frames(), 2);
    assert!((m.unreported_max_ms() - 2100.0).abs() < f64::EPSILON);

    assert_eq!(m.record(s(600), 800.0).0, SlowProcessingVerdict::SlowFrame);
    assert_eq!(m.unreported_slow_frames(), 0);
}
