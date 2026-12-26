// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/MultiStar/PerformanceSmokeTests.cs

//! Port of `MultiStar/PerformanceSmokeTests.cs`: timing smoke test on a full 1936x1216 frame. Only
//! logs timings (bounds are very generous so the test is not flaky); the Pi 5 budget is < 150 ms
//! per frame and < 300 ms for `AutoFind` (release build; see `benches/guide_cycle.rs`).

#![allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one long timing scenario, as in the C# test"
)]

mod support;

use std::sync::Arc;
use std::time::Instant;

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::core::IntRect;
use ferrosky_guide_engine::imaging::dark_library::DarkLibrary;
use ferrosky_guide_engine::imaging::{FramePreprocessor, NoiseReduction};
use ferrosky_guide_engine::multi_star::multi_star_tracker::MultiStarTracker;
use ferrosky_guide_engine::multi_star::{MultiStarOptions, TrackerState};
use ferrosky_guide_engine::simulation::DotnetRandom;
use ferrosky_guide_engine::stars::{GuideStar, StarFinderOptions};
use jiff::SignedDuration;
use support::star_field_renderer::{PsfShape, StarFieldRenderer, SyntheticStar};

#[test]
#[ignore = "slow"] // about 40 s in a debug build; the release timing is the criterion bench guide_cycle
fn full_frame_per_frame_processing_and_auto_find_timing() {
    let (w, h) = (1936, 1216);
    let mut r = StarFieldRenderer::new(w, h);
    r.seed = 77;
    r.background = 300.0;
    r.read_noise = 8.0;
    let mut rng = DotnetRandom::new(5);
    for _ in 0..40 {
        let x = 60.0 + rng.next_double() * f64::from(w - 120);
        let y = 60.0 + rng.next_double() * f64::from(h - 120);
        let flux = 5000.0 + rng.next_double() * 80000.0;
        let fwhm = 2.5 + rng.next_double();
        r.add_star(x, y, flux, fwhm, PsfShape::Gaussian);
    }
    for _ in 0..200 {
        let x = rng.next_max(w);
        let y = rng.next_max(h);
        let v = rng.next_range(5000, 60000);
        r.hot_pixels.push((x, y, u16::try_from(v).unwrap()));
    }
    let raw = r.render(None);
    // unique frames with a small common drift so the secondaries are really measured (identical
    // repeated frames would make secondaries look like hot pixels: zero displacement)
    let drifted: Vec<_> = (0..12)
        .map(|k| {
            let kf = f64::from(k);
            let (dx, dy) = (0.15 * (kf * 0.9).sin(), 0.12 * (kf * 1.7).cos());
            let mut rr = StarFieldRenderer::new(w, h);
            rr.seed = 90 + k;
            rr.background = 300.0;
            rr.read_noise = 8.0;
            for st in &r.stars {
                rr.stars.push(SyntheticStar {
                    x: st.x + dx,
                    y: st.y + dy,
                    ..*st
                });
            }
            rr.hot_pixels.extend_from_slice(&r.hot_pixels);
            rr.render(None)
        })
        .collect();

    let mut dark_r = StarFieldRenderer::new(w, h);
    dark_r.seed = 78;
    dark_r.background = 0.0;
    dark_r.read_noise = 8.0;
    let lib = DarkLibrary::new();
    lib.add(dark_r.render(None));
    let mut pre = FramePreprocessor::new();
    pre.darks = Some(Arc::new(lib));
    pre.noise_reduction = NoiseReduction::Median3x3;

    // AutoFind (includes the first-call warm-up)
    let frame = pre.process(raw.clone());
    let sw = Instant::now();
    let mut tracker = MultiStarTracker::new(
        Some(StarFinderOptions::default()),
        Some(MultiStarOptions::default()),
    );
    let sel = tracker.auto_select(&frame, IntRect::EMPTY, 0);
    let auto_find_first = sw.elapsed().as_millis();
    assert!(sel.success);
    let mut times = Vec::new();
    for _ in 0..5 {
        let sw = Instant::now();
        let _ = GuideStar::auto_find(
            &frame,
            0,
            15,
            IntRect::EMPTY,
            12,
            &StarFinderOptions::default(),
            None,
        );
        times.push(sw.elapsed().as_secs_f64() * 1000.0);
    }
    let auto_find = times.iter().copied().fold(f64::MAX, f64::min);

    // per frame: preprocessing + tracking (guiding, multi-star)
    let mut pre_times = Vec::new();
    let mut track_times = Vec::new();
    let mut used_counts = Vec::new();
    let t0: Time = "2026-01-01T00:00:00Z".parse().unwrap();
    for (i, d) in drifted.iter().enumerate() {
        let mut f = d.clone();
        f.pedestal = 0;
        let sw = Instant::now();
        let pf = pre.process(f);
        pre_times.push(sw.elapsed().as_secs_f64() * 1000.0);
        let sw = Instant::now();
        let res = tracker.process_frame(
            &pf,
            sel.lock_position(),
            TrackerState::GUIDING,
            t0 + SignedDuration::from_secs(2 * i64::try_from(i).unwrap()),
        );
        track_times.push(sw.elapsed().as_secs_f64() * 1000.0);
        assert!(res.star_found());
        used_counts.push(res.stars_used);
    }

    pre_times.sort_by(f64::total_cmp);
    track_times.sort_by(f64::total_cmp);
    let pre_med = pre_times[pre_times.len() / 2];
    let track_med = track_times[track_times.len() / 2];
    println!(
        "stars in list: {}, max stars used per frame: {}",
        tracker.guide_star_count(),
        used_counts.iter().max().unwrap()
    );
    println!("AutoSelect first call: {auto_find_first} ms, AutoFind best of 5: {auto_find:.1} ms");
    println!(
        "preprocess (dark + median3) median: {pre_med:.1} ms, tracking median: {track_med:.2} ms (max {:.2}), total {:.1} ms",
        track_times.last().unwrap(),
        pre_med + track_med
    );

    assert!(pre_med + track_med < 2000.0);
    assert!(auto_find < 10000.0);
}
