// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Stars/AutoFindTests.cs

//! Port of `Stars/AutoFindTests.cs`.

#![allow(
    clippy::many_single_char_names,
    reason = "x/y/f/r/o/d names of the C# tests"
)]

mod support;

use ferrosky_guide_engine::core::{GuideFrame, IntRect};
use ferrosky_guide_engine::simulation::DotnetRandom;
use ferrosky_guide_engine::stars::star_auto_finder::{AutoFindDiagnostics, AutoFindPenalty};
use ferrosky_guide_engine::stars::{GuideStar, StarFindResult, StarFinderOptions};
use support::sim_test_helpers::assert_approx;
use support::star_field_renderer::{PsfShape, StarFieldRenderer};

fn phd2() -> StarFinderOptions {
    StarFinderOptions {
        auto_find_scoring: false,
        ..StarFinderOptions::default()
    }
}

fn scoring() -> StarFinderOptions {
    StarFinderOptions {
        auto_find_scoring: true,
        ..StarFinderOptions::default()
    }
}

fn run_full(
    f: &GuideFrame,
    o: &StarFinderOptions,
    max_stars: i32,
    edge: i32,
    roi: IntRect,
) -> (Vec<GuideStar>, AutoFindDiagnostics) {
    let mut d = AutoFindDiagnostics::default();
    let stars = GuideStar::auto_find(f, edge, o.search_region, roi, max_stars, o, Some(&mut d));
    (stars, d)
}

fn run(f: &GuideFrame, o: &StarFinderOptions) -> (Vec<GuideStar>, AutoFindDiagnostics) {
    run_full(f, o, 12, 0, IntRect::EMPTY)
}

fn field(seed: i32) -> StarFieldRenderer {
    let mut r = StarFieldRenderer::new(400, 300);
    r.seed = seed;
    r.background = 150.0;
    r.read_noise = 6.0;
    r
}

fn star(r: &mut StarFieldRenderer, x: f64, y: f64, flux: f64) {
    r.add_default_star(x, y, flux);
}

fn star_fwhm(r: &mut StarFieldRenderer, x: f64, y: f64, flux: f64, fwhm: f64) {
    r.add_star(x, y, flux, fwhm, PsfShape::Gaussian);
}

#[test]
fn picks_brightest_unsaturated_star_avoids_saturated_and_hot_pixels() {
    let mut r = field(1);
    r.saturation = 60000;
    star(&mut r, 100.3, 100.6, 40000.0);
    star(&mut r, 250.7, 150.2, 90000.0);
    star_fwhm(&mut r, 320.1, 220.4, 8_000_000.0, 3.5); // saturated flat top
    r.hot_pixels.push((60, 250, 60000));
    r.hot_pixels.push((200, 50, 60000));
    let f = r.render(None);

    let (stars, d) = run(&f, &phd2());
    assert_ne!(stars.len(), 0);
    assert_approx(stars[0].x(), 250.7, 0.2);
    assert_approx(stars[0].y(), 150.2, 0.2);
    assert_eq!(d.pass, 1);
    assert_eq!(
        d.saturation_level, 60000,
        "a flat-topped star at the frame maximum sets the saturation level"
    );
    assert!(
        !d.candidates
            .iter()
            .any(|c| (c.x == 60 && c.y == 250) || (c.x == 200 && c.y == 50)),
        "median3 removes hot pixels"
    );
    assert!(
        !stars.iter().any(|s| (s.x() - 320.1).abs() < 3.0),
        "saturated star ahead of the primary is dropped from the list"
    );
}

#[test]
fn known_saturation_adu_sets_threshold_from_it() {
    let mut r = field(2);
    star(&mut r, 200.2, 150.3, 60000.0);
    let mut f = r.render(None);
    f.pedestal = 100;
    let o = StarFinderOptions {
        saturation_adu: 20000,
        ..phd2()
    };
    let (_, d) = run(&f, &o);
    assert_eq!(d.saturation_level, 20100);
    assert_eq!(d.saturation_threshold, 100 + 18000); // 100 + 9 * 20000 / 10
}

#[test]
fn rejects_stars_too_close_to_edge() {
    let mut r = field(3);
    star(&mut r, 12.4, 150.2, 200_000.0); // brightest, within searchRegion of the edge
    star(&mut r, 200.3, 120.8, 40000.0);
    let (stars, _) = run(&r.render(None), &phd2());
    assert_approx(stars[0].x(), 200.3, 0.2);

    // extra edge allowance (e.g. calibration distance) widens the margin
    let mut r2 = field(4);
    star(&mut r2, 40.4, 150.2, 200_000.0);
    star(&mut r2, 200.3, 120.8, 40000.0);
    let (s0, _) = run_full(&r2.render(None), &phd2(), 12, 0, IntRect::EMPTY);
    assert_approx(s0[0].x(), 40.4, 0.2);
    let (s30, _) = run_full(&r2.render(None), &phd2(), 12, 30, IntRect::EMPTY);
    assert_approx(s30[0].x(), 200.3, 0.2);
}

#[test]
fn rejects_crowded_pairs_unless_one_is_five_times_brighter() {
    let mut r = field(5);
    star(&mut r, 150.2, 150.3, 120_000.0);
    star(&mut r, 160.7, 152.1, 100_000.0); // similar brightness within the search box: both excluded
    star(&mut r, 300.4, 100.6, 30000.0);
    let (stars, _) = run(&r.render(None), &phd2());
    assert_approx(stars[0].x(), 300.4, 0.2);
}

#[test]
fn multi_star_list_primary_first_separated_and_limited() {
    let mut r = field(6);
    let mut rng = DotnetRandom::new(3);
    for i in 0..20 {
        let x = 40.0 + f64::from((i % 5) * 75) + rng.next_double();
        let y = 40.0 + f64::from((i / 5) * 60) + rng.next_double();
        star(&mut r, x, y, f64::from(20000 + 5000 * i));
    }
    let f = r.render(None);
    let (stars, d) = run_full(&f, &phd2(), 12, 0, IntRect::EMPTY);
    assert!((2..=12).contains(&stars.len()), "{}", stars.len());
    for i in 0..stars.len() {
        assert!(stars[i].snr >= 6.0);
        assert_eq!(stars[i].reference_point, stars[i].position);
        for j in i + 1..stars.len() {
            assert!(stars[i].position.distance_to(stars[j].position) >= 25.0);
        }
    }

    // offsets are relative to the primary's integer peak
    for s in stars.iter().skip(1) {
        assert_approx(s.offset_from_primary.x, s.x() - d.primary_peak.x, 1e-9);
        assert_approx(s.offset_from_primary.y, s.y() - d.primary_peak.y, 1e-9);
    }

    assert!(run_full(&f, &phd2(), 4, 0, IntRect::EMPTY).0.len() <= 4);
    assert_eq!(run_full(&f, &phd2(), 1, 0, IntRect::EMPTY).0.len(), 1);
}

#[test]
fn subframe_image_returns_nothing() {
    let mut r = field(7);
    star(&mut r, 200.0, 150.0, 50000.0);
    let mut f = r.render(None);
    f.subframe = IntRect::new(100, 100, 100, 100);
    assert_eq!(run(&f, &phd2()).0.len(), 0);
}

#[test]
fn roi_restricts_search() {
    let mut r = field(8);
    star(&mut r, 100.2, 100.4, 150_000.0);
    star(&mut r, 300.6, 200.3, 40000.0);
    let f = r.render(None);
    assert_approx(run(&f, &phd2()).0[0].x(), 100.2, 0.2);
    let (s, _) = run_full(&f, &phd2(), 12, 0, IntRect::new(220, 120, 160, 160));
    assert_approx(s[0].x(), 300.6, 0.2);
    let (s, _) = run_full(&f, &phd2(), 12, 0, IntRect::new(220, 120, 10, 10));
    assert_eq!(s.len(), 0, "ROI smaller than the search region");
}

#[test]
fn auto_downsample_for_small_pixel_scale() {
    let mut r = field(9);
    star_fwhm(&mut r, 200.3, 150.8, 60000.0, 5.0);
    let o = StarFinderOptions {
        pixel_scale: 0.5,
        ..phd2()
    };
    let (stars, d) = run(&r.render(None), &o);
    assert_eq!(d.downsample, 2);
    assert_approx(stars[0].x(), 200.3, 0.3);
    let o1 = StarFinderOptions {
        pixel_scale: 1.2,
        ..phd2()
    };
    let (_, d1) = run(&r.render(None), &o1);
    assert_eq!(d1.downsample, 1);
}

#[test]
fn no_stars_returns_empty() {
    let (stars, d) = run(&field(10).render(None), &phd2());
    assert_eq!(stars.len(), 0);
    assert_eq!(d.pass, 0);
}

#[test]
fn scoring_avoids_near_edge_candidate_but_phd2_mode_does_not() {
    let mut r = field(11);
    star(&mut r, 24.3, 150.4, 150_000.0); // passes PHD2's edge cut (15) but within 2 search regions
    star(&mut r, 200.6, 120.2, 50000.0);
    star(&mut r, 300.2, 220.7, 40000.0);
    let f = r.render(None);
    assert_approx(run(&f, &phd2()).0[0].x(), 24.3, 0.2);
    let (scored, d) = run(&f, &scoring());
    assert_approx(scored[0].x(), 200.6, 0.2);
    assert_approx(d.phd2_primary_peak.x, 24.0, 1.0);
    let c: Vec<_> = d
        .candidates
        .iter()
        .filter(|c| (c.x - 24).abs() <= 1)
        .collect();
    assert_eq!(c.len(), 1);
    assert!(c[0].penalty.contains(AutoFindPenalty::NEAR_EDGE));
}

#[test]
fn scoring_avoids_hot_pixel_like_compact_source() {
    let mut r = field(12);
    // compact 3x3 blob brighter than the stars (hot-pixel cluster / cosmic ray), survives median3
    // (values differ so that the flat-top saturation heuristic does not flag it)
    let mut k = 0u16;
    for y in 149..=151 {
        for x in 199..=201 {
            let v = if x == 200 && y == 150 {
                15000
            } else {
                let v = 11000 + 150 * k;
                k += 1;
                v
            };
            r.hot_pixels.push((x, y, v));
        }
    }
    star_fwhm(&mut r, 100.3, 80.6, 60000.0, 4.0);
    star_fwhm(&mut r, 300.8, 90.1, 50000.0, 4.0);
    star_fwhm(&mut r, 90.2, 220.3, 45000.0, 4.0);
    star_fwhm(&mut r, 310.5, 230.9, 40000.0, 4.0);
    star_fwhm(&mut r, 220.4, 250.2, 35000.0, 4.0);
    let f = r.render(None);
    let (p, _) = run(&f, &phd2());
    assert_approx(p[0].x(), 200.0, 0.5); // PHD2 picks the bright compact blob
    let (scored, d) = run(&f, &scoring());
    assert_approx(scored[0].x(), 100.3, 0.3);
    let c: Vec<_> = d
        .candidates
        .iter()
        .filter(|c| (c.x - 200).abs() <= 1)
        .collect();
    assert_eq!(c.len(), 1);
    assert!(c[0].penalty.contains(AutoFindPenalty::LOW_HFD));
}

#[test]
fn scoring_prefers_uncrowded_candidate() {
    let mut r = field(13);
    star(&mut r, 150.4, 150.2, 150_000.0);
    star(&mut r, 162.2, 158.9, 20000.0); // < 1/5 of the bright one: PHD2 keeps both
    star(&mut r, 300.7, 80.3, 60000.0);
    let f = r.render(None);
    assert_approx(run(&f, &phd2()).0[0].x(), 150.4, 0.3);
    let (scored, d) = run(&f, &scoring());
    assert_approx(scored[0].x(), 300.7, 0.3);
    let c: Vec<_> = d
        .candidates
        .iter()
        .filter(|c| (c.x - 150).abs() <= 1)
        .collect();
    assert_eq!(c.len(), 1);
    assert!(c[0].penalty.contains(AutoFindPenalty::CROWDED));
}

#[test]
fn scoring_falls_back_to_phd2_choice_when_all_are_penalised() {
    let mut r = field(14);
    star(&mut r, 22.2, 150.3, 50000.0); // only star, near edge
    let (stars, _) = run(&r.render(None), &scoring());
    assert_eq!(stars.len(), 1);
    assert_approx(stars[0].x(), 22.2, 0.3);
}

#[test]
fn pass_2_and_3_used_when_only_saturated_or_faint_stars() {
    let mut r = field(15);
    r.saturation = 50000;
    star_fwhm(&mut r, 200.2, 150.1, 9_000_000.0, 3.5);
    let (stars, d) = run(&r.render(None), &phd2());
    assert_eq!(stars.len(), 1);
    assert_eq!(d.pass, 3);
    assert_eq!(stars[0].last_find_result, StarFindResult::Saturated);
}
