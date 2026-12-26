// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Stats/GuidingStatisticsTests.cs

//! Port of `Stats/GuidingStatisticsTests.cs`.

use std::time::Duration;

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::stats::guiding_statistics::{GuideStepSample, GuidingStatistics};

/// 2026-09-23T22:00:00Z
const T0_SECS: i64 = 1_790_200_800;

fn at(secs: i64) -> Time {
    Time::from_second(T0_SECS + secs).expect("time")
}

fn t0() -> Time {
    at(0)
}

#[derive(Default)]
struct Opts {
    excluded: bool,
    ra_corr: f64,
    dec_corr: f64,
    ra_ms: i32,
    dec_ms: i32,
    snr: Option<f64>,
    stars: Option<i32>,
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "call sites build the options inline with struct update syntax"
)]
fn s(i: i64, ra: f64, dec: f64, o: Opts) -> GuideStepSample {
    GuideStepSample {
        timestamp: at(2 * i),
        ra_px: ra,
        dec_px: dec,
        ra_correction_px: o.ra_corr,
        dec_correction_px: o.dec_corr,
        ra_duration_ms: o.ra_ms,
        dec_duration_ms: o.dec_ms,
        snr: o.snr,
        star_count: o.stars,
        excluded: o.excluded,
        ..GuideStepSample::default()
    }
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} vs {b}");
}

fn stats(window: i32, scale: f64) -> GuidingStatistics {
    GuidingStatistics::new(window, scale).expect("window")
}

#[test]
fn rms_is_population_sigma_about_the_mean() {
    let mut gs = stats(100, 2.0);
    gs.start(t0());
    let ra = [1.0, -1.0, 1.0, -1.0];
    let dec = [3.0, 3.0, 5.0, 5.0]; // mean 4, sigma 1
    for i in 0..4 {
        gs.add(s(
            i64::try_from(i).expect("small index"),
            ra[i],
            dec[i],
            Opts::default(),
        ));
    }
    let w = gs.get_snapshot(at(10)).window;
    near(w.rms_ra_px, 1.0, 1e-12);
    near(w.rms_dec_px, 1.0, 1e-12);
    near(w.rms_total_px, 2f64.sqrt(), 1e-12);
    near(w.rms_total_arcsec, 2.0 * 2f64.sqrt(), 1e-12);
    assert_eq!(w.peak_ra_px, 1.0);
    assert_eq!(w.peak_dec_px, 5.0);
    assert_eq!(w.peak_dec_arcsec, 10.0);
}

#[test]
fn excluded_frames_are_left_out_of_rms_but_counted() {
    let mut gs = GuidingStatistics::default();
    gs.add(s(0, 1.0, 0.0, Opts::default()));
    gs.add(s(1, -1.0, 0.0, Opts::default()));
    gs.add(s(
        2,
        50.0,
        50.0,
        Opts {
            excluded: true,
            ..Opts::default()
        },
    ));
    let snap = gs.get_snapshot(at(4));
    assert_eq!(snap.window.frames, 3);
    assert_eq!(snap.window.included_frames, 2);
    near(snap.window.rms_ra_px, 1.0, 1e-12);
    assert_eq!(snap.window.peak_ra_px, 1.0);
    near(snap.session.rms_ra_px, 1.0, 1e-12);
    assert_eq!(snap.frame_count, 3);
}

#[test]
fn window_keeps_last_frames_while_session_accumulates() {
    let mut gs = stats(3, 1.0);
    let ra = [10.0, -10.0, 1.0, -1.0, 1.0];
    for (i, r) in ra.iter().enumerate() {
        gs.add(s(
            i64::try_from(i).expect("small index"),
            *r,
            0.0,
            Opts::default(),
        ));
    }
    let snap = gs.get_snapshot(at(10));
    assert_eq!(snap.window.included_frames, 3);
    assert_eq!(snap.window.peak_ra_px, 1.0);
    near(snap.window.rms_ra_px, (8.0f64 / 9.0).sqrt(), 1e-12); // [1,-1,1]
    assert_eq!(snap.session.included_frames, 5);
    assert_eq!(snap.session.peak_ra_px, 10.0);
    gs.change_window_size(2).expect("size");
    assert_eq!(gs.get_snapshot(t0()).window.included_frames, 2);
}

fn drifting(declination: Option<f64>) -> GuidingStatistics {
    // True Dec drift 0.5 px/min; each 2 s frame shows the drift since the last frame and it is
    // fully corrected.
    let per_frame = 0.5 / 30.0;
    let mut gs = stats(100, 2.0);
    gs.declination_deg = declination;
    gs.start(t0());
    for i in 0..60 {
        gs.add(s(
            i,
            0.1,
            per_frame,
            Opts {
                dec_corr: per_frame,
                ra_corr: 0.1 - 0.05,
                ..Opts::default()
            },
        ));
    }
    gs
}

#[test]
fn drift_is_reconstructed_from_offsets_and_corrections() {
    let gs = drifting(Some(60.0));
    let w = gs.get_snapshot(at(120)).window;
    near(w.dec_drift_px_per_min.expect("dec drift"), 0.5, 1e-9);
    near(w.dec_drift_arcsec_per_min.expect("dec drift"), 1.0, 1e-9);
    near(w.ra_drift_px_per_min.expect("ra drift"), 0.05 * 30.0, 1e-9);
    near(
        w.polar_alignment_error_arcmin.expect("pae"),
        3.8197 * 0.5 * 2.0 / 0.5,
        1e-9,
    );
    assert!(!w.polar_alignment_dec_assumed);
}

#[test]
fn polar_alignment_assumes_dec_zero_when_unknown() {
    let mut gs = stats(100, 1.5);
    for i in 0..31 {
        gs.add(s(
            i,
            0.0,
            0.02,
            Opts {
                dec_corr: 0.02,
                ..Opts::default()
            },
        ));
    }
    let w = gs.get_snapshot(at(60)).window;
    near(w.dec_drift_px_per_min.expect("dec drift"), 0.6, 1e-9);
    near(
        w.polar_alignment_error_arcmin.expect("pae"),
        3.8197 * 0.6 * 1.5,
        1e-9,
    );
    assert!(w.polar_alignment_dec_assumed);
}

fn polar_alignment_is_not_estimated_near_the_pole(declination: f64) {
    // the formula divides by cos(dec): 0.5 px/min at 2 arcsec/px gave about 438 arcmin at 89 deg
    let gs = drifting(Some(declination));
    let w = gs.get_snapshot(at(120)).window;
    near(
        w.dec_drift_px_per_min
            .expect("the drift itself is still reported"),
        0.5,
        1e-9,
    );
    assert_eq!(w.polar_alignment_error_arcmin, None);
}

#[test]
fn polar_alignment_is_not_estimated_near_the_pole_north() {
    polar_alignment_is_not_estimated_near_the_pole(85.5);
}

#[test]
fn polar_alignment_is_not_estimated_near_the_pole_south() {
    polar_alignment_is_not_estimated_near_the_pole(-89.0);
}

#[test]
fn dither_lock_jump_does_not_create_drift() {
    let mut gs = GuidingStatistics::default();
    let mut i = 0;
    while i < 20 {
        gs.add(s(i, 0.0, 0.0, Opts::default()));
        i += 1;
    }
    // dither: lock moved, recenter
    gs.add(s(
        i,
        5.0,
        5.0,
        Opts {
            excluded: true,
            ra_corr: 2.5,
            dec_corr: 2.5,
            ..Opts::default()
        },
    ));
    i += 1;
    gs.add(s(
        i,
        2.5,
        2.5,
        Opts {
            excluded: true,
            ra_corr: 2.5,
            dec_corr: 2.5,
            ..Opts::default()
        },
    ));
    i += 1;
    while i < 40 {
        gs.add(s(i, 0.0, 0.0, Opts::default()));
        i += 1;
    }
    let snap = gs.get_snapshot(at(120));
    near(snap.window.dec_drift_px_per_min.expect("drift"), 0.0, 1e-12);
    near(snap.session.ra_drift_px_per_min.expect("drift"), 0.0, 1e-12);
}

#[test]
fn drift_is_null_without_enough_data() {
    let mut gs = GuidingStatistics::default();
    gs.add(s(0, 1.0, 1.0, Opts::default()));
    let w = gs.get_snapshot(t0()).window;
    assert_eq!(w.dec_drift_px_per_min, None);
    assert_eq!(w.polar_alignment_error_arcmin, None);
}

#[test]
fn oscillation_index_and_phd2_thresholds() {
    let mut alternating = GuidingStatistics::default();
    for i in 0..10 {
        alternating.add(s(
            i,
            if i % 2 == 0 { 0.5 } else { -0.5 },
            0.0,
            Opts::default(),
        ));
    }
    let a = alternating.get_snapshot(t0()).window;
    assert_eq!(a.oscillation_index, 1.0);
    assert!(a.oscillation_alert);

    let mut same_side = GuidingStatistics::default();
    for i in 0..10 {
        same_side.add(s(i, 0.5, 0.0, Opts::default()));
    }
    assert_eq!(same_side.get_snapshot(t0()).window.oscillation_index, 0.0);
    assert!(same_side.get_snapshot(t0()).window.oscillation_alert);

    let mut healthy = GuidingStatistics::default();
    let ra = [0.3, 0.2, -0.1, -0.2, 0.1, 0.3, -0.2, -0.1, 0.2]; // 4 same-side pairs of 8
    for (i, r) in ra.iter().enumerate() {
        healthy.add(s(
            i64::try_from(i).expect("small index"),
            *r,
            0.0,
            Opts::default(),
        ));
    }
    let snap = healthy.get_snapshot(t0());
    near(snap.window.oscillation_index, 0.5, 1e-12);
    assert!(!snap.window.oscillation_alert);
    assert_eq!(
        snap.window.oscillation_index,
        snap.session.oscillation_index
    );
}

#[test]
fn duty_snr_and_star_count() {
    let mut gs = GuidingStatistics::default();
    gs.add(s(
        0,
        0.1,
        0.1,
        Opts {
            ra_ms: 100,
            snr: Some(20.0),
            stars: Some(5),
            ..Opts::default()
        },
    ));
    gs.add(s(
        1,
        0.1,
        0.1,
        Opts {
            ra_ms: 100,
            dec_ms: 50,
            snr: Some(10.0),
            stars: Some(7),
            ..Opts::default()
        },
    ));
    gs.add(s(
        2,
        0.1,
        0.1,
        Opts {
            snr: Some(30.0),
            stars: Some(6),
            ..Opts::default()
        },
    ));
    gs.add(s(
        3,
        0.1,
        0.1,
        Opts {
            ra_ms: 100,
            excluded: true,
            snr: Some(1.0),
            ..Opts::default()
        },
    ));
    let w = gs.get_snapshot(t0()).window;
    near(w.ra_duty_percent, 200.0 / 3.0, 1e-9);
    near(w.dec_duty_percent, 100.0 / 3.0, 1e-9);
    assert_eq!(w.snr_min, Some(10.0));
    assert_eq!(w.snr_avg, Some(20.0));
    assert_eq!(w.snr_last, Some(30.0));
    assert_eq!(w.star_count_avg, Some(6.0));
}

#[test]
fn elapsed_star_lost_and_restart() {
    let mut gs = GuidingStatistics::default();
    gs.start(t0());
    gs.add(s(1, 0.0, 0.0, Opts::default()));
    gs.add_star_lost(at(4));
    let snap = gs.get_snapshot(at(90));
    assert_eq!(snap.elapsed, Duration::from_secs(90));
    assert_eq!(snap.star_lost_count, 1);
    assert_eq!(snap.frame_count, 1);
    gs.start(at(3600));
    assert_eq!(gs.get_snapshot(at(3600)).frame_count, 0);
}

#[test]
fn limit_counts_include_all_frames() {
    let mut gs = GuidingStatistics::default();
    gs.add(GuideStepSample {
        ra_limited: true,
        ..s(0, 5.0, 0.0, Opts::default())
    });
    gs.add(GuideStepSample {
        dec_limited: true,
        ..s(
            1,
            5.0,
            0.0,
            Opts {
                excluded: true,
                ..Opts::default()
            },
        )
    });
    let w = gs.get_snapshot(t0()).window;
    assert_eq!(w.ra_limited_count, 1);
    assert_eq!(w.dec_limited_count, 1);
}
