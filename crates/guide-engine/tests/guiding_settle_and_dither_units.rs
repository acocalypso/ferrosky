// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/SettleAndDitherTests.cs

//! Port of the tests of `Guiding/SettleAndDitherTests.cs` that exercise `SettleMonitor`,
//! `DitherPlanner` and `FastRecenter` directly. The matching full-loop cases live in
//! `tests/guiding_closed_loop.rs`.

mod support;

use std::collections::HashSet;

use ferrosky_guide_engine::core::{GuidePoint, Time};
use ferrosky_guide_engine::guiding::dither_planner::{DitherMode, DitherPlanner, FastRecenter};
use ferrosky_guide_engine::guiding::settle_monitor::{
    SettleMonitor, SettleOutcome, SettleParams, SettleProgress,
};
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-09-23T22:00:00Z".parse().expect("valid timestamp")
}

fn at(secs: f64) -> Time {
    t0().checked_add(SignedDuration::from_secs_f64(secs))
        .expect("in range")
}

fn upd(m: &mut SettleMonitor, locked: bool, err: f64, t: f64) -> SettleProgress {
    m.update(locked, err, at(t)).expect("settle active")
}

#[test]
fn settle_succeeds_after_time_in_range() {
    let mut m = SettleMonitor::new();
    m.begin(SettleParams::new(1.5, 10.0, 60.0), t0());
    let mut t = 0.0;
    assert_eq!(upd(&mut m, true, 3.0, t).outcome, SettleOutcome::InProgress);
    for _ in 1..=5 {
        t += 2.0;
        assert_eq!(upd(&mut m, true, 1.0, t).outcome, SettleOutcome::InProgress);
    }

    t += 2.0; // 10 s after first in-range frame at t0+2
    let p = upd(&mut m, true, 1.0, t + 0.5);
    assert_eq!(p.outcome, SettleOutcome::Succeeded);
    assert_eq!(p.total_frames, 7);
    assert!(!m.is_active());
}

#[test]
fn settle_restarts_in_range_timer_when_leaving_range() {
    let mut m = SettleMonitor::new();
    m.begin(SettleParams::new(1.5, 4.0, 60.0), t0());
    upd(&mut m, true, 1.0, 1.0);
    upd(&mut m, true, 1.0, 3.0);
    assert_eq!(
        upd(&mut m, true, 2.0, 5.0).outcome,
        SettleOutcome::InProgress
    );
    assert_eq!(
        upd(&mut m, true, 1.0, 7.0).outcome,
        SettleOutcome::InProgress
    );
    assert_eq!(
        upd(&mut m, true, 1.0, 9.0).outcome,
        SettleOutcome::InProgress
    );
    assert_eq!(
        upd(&mut m, true, 1.0, 11.0).outcome,
        SettleOutcome::Succeeded
    );
}

#[test]
fn settle_times_out_and_counts_dropped_frames() {
    let mut m = SettleMonitor::new();
    m.begin(SettleParams::new(0.5, 5.0, 10.0), t0());
    let mut p = None;
    for i in 1..=6 {
        let r = upd(&mut m, i % 2 == 0, 2.0, 2.0 * f64::from(i));
        let done = r.outcome != SettleOutcome::InProgress;
        p = Some(r);
        if done {
            break;
        }
    }

    let p = p.expect("progress");
    assert_eq!(p.outcome, SettleOutcome::TimedOut);
    assert_eq!(p.dropped_frames, 3);
}

#[test]
fn settle_with_zero_time_succeeds_on_first_in_range_frame() {
    let mut m = SettleMonitor::new();
    m.begin(SettleParams::new(1.0, 0.0, 10.0), t0());
    assert_eq!(
        upd(&mut m, false, 0.1, 1.0).outcome,
        SettleOutcome::InProgress
    );
    assert_eq!(
        upd(&mut m, true, 0.1, 2.0).outcome,
        SettleOutcome::Succeeded
    );
}

#[test]
fn random_dither_is_within_amount_and_ra_only_has_no_dec() {
    let mut p = DitherPlanner::new(Some(42));
    for i in 0..200 {
        let o = p.next_mount_offset(3.0, i % 2 == 0);
        assert!(o.x.abs() <= 3.0);
        assert!(o.y.abs() <= 3.0);
        if i % 2 == 0 {
            assert!(o.y.abs() < f64::EPSILON);
        }
    }
}

#[test]
#[allow(clippy::cast_possible_truncation, reason = "C# (int) truncation")]
fn spiral_dither_matches_phd2_sequence() {
    let mut p = DitherPlanner::new(None);
    p.mode = DitherMode::Spiral;
    let seq: Vec<(i32, i32)> = (0..8)
        .map(|_| p.next_mount_offset(1.0, false))
        .map(|o| (o.x as i32, o.y as i32))
        .collect();

    // PHD2: dx=-1,dy=0 initially; ROT(t=-dx; dx=dy; dy=t) when on a corner. The position walks a
    // square spiral.
    let mut pos = (0, 0);
    let mut visited = HashSet::from([pos]);
    for &(dx, dy) in &seq {
        assert_eq!(dx.abs() + dy.abs(), 1);
        pos = (pos.0 + dx, pos.1 + dy);
        assert!(visited.insert(pos), "a spiral never revisits a position");
    }

    assert_eq!(seq[0], (0, 1));
}

#[test]
#[allow(clippy::cast_possible_truncation, reason = "C# (int) truncation")]
fn spiral_ra_only_follows_documented_x_sequence() {
    let mut p = DitherPlanner::new(None);
    p.mode = DitherMode::Spiral;
    let mut x = 0;
    let mut xs = Vec::new();
    for _ in 0..9 {
        x += p.next_mount_offset(1.0, true).x as i32;
        xs.push(x);
    }

    assert_eq!(xs, [1, -1, -2, 2, 3, -3, -4, 4, 5]);
}

#[test]
fn dither_near_edge_is_reflected() {
    let lock_pos = GuidePoint::new(20.0, 100.0);
    let valid = |pt: GuidePoint| DitherPlanner::is_valid_lock_position(pt, 200, 200, 15);
    let plan = DitherPlanner::plan(lock_pos, GuidePoint::new(-8.0, 0.0), 200, 200, |m| m, valid);
    assert!(plan.lock_position_valid);
    assert!((plan.mount_delta.x - 8.0).abs() < f64::EPSILON);
    assert!((plan.new_lock_position.x - 28.0).abs() < f64::EPSILON);
}

#[test]
fn fast_recenter_steps_until_done() {
    let mut r = FastRecenter::new();
    r.start(GuidePoint::new(10.0, -5.0), 15.0);
    let (mut sum_x, mut sum_y) = (0.0, 0.0);
    let mut steps = 0;
    let mut done = false;
    while !done {
        let (ofs, d) = r.next_step().expect("active");
        sum_x += ofs.x;
        sum_y += ofs.y;
        done = d;
        steps += 1;
        assert!(steps < 10);
    }

    assert!((sum_x - -10.0).abs() <= 0.5);
    assert!((sum_y - 5.0).abs() <= 0.5);
    assert!(!r.is_active());
}
