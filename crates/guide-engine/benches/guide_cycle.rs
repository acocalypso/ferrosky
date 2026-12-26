// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/MultiStar/PerformanceSmokeTests.cs

//! Criterion bench of the guide cycle on a full 1936x1216 frame (the Pi 5 budget is < 150 ms per
//! frame and < 300 ms for `AutoFind`): dark + median preprocessing, `Star::find`, `AutoFind` and a
//! tracked multi-star frame. Ported from the timing smoke test `PerformanceSmokeTests`.
//!
//! Two cases cover the M7 additions: `predictive_step` (one `PredictiveAlgorithm` RA step, a
//! warmed-up filter fed a periodic offset at a 2 s cadence) and `incident_recorder_frame` (one
//! frame fed to an active flight recorder: context image, star crops, history upkeep).

#![allow(
    unreachable_pub,
    dead_code,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    reason = "the synthetic renderer is shared with the integration tests and uses the C# casts"
)]

#[path = "../tests/support/star_field_renderer.rs"]
mod star_field_renderer;

use std::hint::black_box;
use std::sync::Arc;

use criterion::{Bencher, Criterion, criterion_group, criterion_main};
use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::algorithms::GuideAlgorithm;
use ferrosky_guide_engine::algorithms::predictive::PredictiveAlgorithm;
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::{GuideFrame, IntRect, SystemClock};
use ferrosky_guide_engine::guiding::{GuiderState, StarInfo};
use ferrosky_guide_engine::imaging::dark_library::DarkLibrary;
use ferrosky_guide_engine::imaging::{FramePreprocessor, NoiseReduction};
use ferrosky_guide_engine::incidents::recorder::{IncidentFrameInfo, IncidentRecorder};
use ferrosky_guide_engine::incidents::{
    IncidentContext, IncidentFrameRecord, IncidentSettings, IncidentStore, IncidentStoreOptions,
};
use ferrosky_guide_engine::multi_star::multi_star_tracker::MultiStarTracker;
use ferrosky_guide_engine::multi_star::{MultiStarOptions, TrackerState};
use ferrosky_guide_engine::simulation::DotnetRandom;
use ferrosky_guide_engine::stars::{GuideStar, Star, StarFindMode, StarFinderOptions};
use jiff::SignedDuration;
use star_field_renderer::{PsfShape, StarFieldRenderer, SyntheticStar};

const W: i32 = 1936;
const H: i32 = 1216;

fn scene() -> StarFieldRenderer {
    let mut r = StarFieldRenderer::new(W, H);
    r.seed = 77;
    r.background = 300.0;
    r.read_noise = 8.0;
    let mut rng = DotnetRandom::new(5);
    for _ in 0..40 {
        let x = 60.0 + rng.next_double() * f64::from(W - 120);
        let y = 60.0 + rng.next_double() * f64::from(H - 120);
        let flux = 5000.0 + rng.next_double() * 80000.0;
        let fwhm = 2.5 + rng.next_double();
        r.add_star(x, y, flux, fwhm, PsfShape::Gaussian);
    }
    for _ in 0..200 {
        let x = rng.next_max(W);
        let y = rng.next_max(H);
        let v = rng.next_range(5000, 60000);
        r.hot_pixels
            .push((x, y, u16::try_from(v).unwrap_or(u16::MAX)));
    }
    r
}

fn drifted(r: &StarFieldRenderer, k: i32) -> GuideFrame {
    let kf = f64::from(k);
    let (dx, dy) = (0.15 * (kf * 0.9).sin(), 0.12 * (kf * 1.7).cos());
    let mut rr = StarFieldRenderer::new(W, H);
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
}

fn preprocessor() -> FramePreprocessor {
    let mut dark_r = StarFieldRenderer::new(W, H);
    dark_r.seed = 78;
    dark_r.background = 0.0;
    dark_r.read_noise = 8.0;
    let lib = DarkLibrary::new();
    lib.add(dark_r.render(None));
    let mut pre = FramePreprocessor::new();
    pre.darks = Some(Arc::new(lib));
    pre.noise_reduction = NoiseReduction::Median3x3;
    pre
}

/// One RA step of a warmed-up `PredictiveAlgorithm` (2 s cadence, 480 s sinusoid).
fn predictive_step(b: &mut Bencher) {
    let t0: Time = "2026-01-01T00:00:00Z".parse().expect("timestamp");
    let mut algo = PredictiveAlgorithm::new(true);
    algo.guiding_started();
    let mut rng = DotnetRandom::new(11);
    let mut i = 0i64;
    let mut step = |algo: &mut PredictiveAlgorithm, i: i64| {
        let secs = 2.0 * i as f64;
        let offset =
            2.0 * (std::f64::consts::TAU * secs / 480.0).sin() + 0.1 * (rng.next_double() - 0.5);
        // what the guide loop does per frame: the measurement sigma, the result, then the
        // correction that actually went out
        algo.set_measurement_sigma_px(Some(0.1));
        let result = algo.result_at(offset, t0 + SignedDuration::from_secs(2 * i));
        algo.correction_applied(result);
        result
    };
    for _ in 0..1500 {
        step(&mut algo, i);
        i += 1;
    }
    b.iter(|| {
        let r = step(&mut algo, i);
        i += 1;
        black_box(r)
    });
}

/// One frame fed to an active flight recorder (context image, crops, history upkeep).
fn incident_recorder_frame(b: &mut Bencher, frames: &[GuideFrame]) {
    let t0: Time = "2026-01-01T00:00:00Z".parse().expect("timestamp");
    let dir = std::env::temp_dir().join("ferrosky-bench-incident-recorder");
    let store = Arc::new(IncidentStore::new(
        dir,
        IncidentStoreOptions::default(),
        None,
    ));
    let mut rec = IncidentRecorder::new(
        Arc::new(SystemClock),
        Arc::new(|_| {}),
        Box::new(IncidentContext::default),
        Box::new(|| None),
    );
    rec.configure(&IncidentSettings::default());
    rec.set_store(Some(store), None);
    assert!(rec.is_active(), "recorder must be active");
    rec.on_state_changed(GuiderState::Guiding, GuiderState::Selected, false);
    rec.on_guiding_started();

    let guide_frames: Vec<Arc<GuideFrame>> = frames.iter().take(4).cloned().map(Arc::new).collect();
    let stars: Vec<StarInfo> = (0..9)
        .map(|k| StarInfo {
            x: 200.0 + 180.0 * f64::from(k),
            y: 300.0 + 70.0 * f64::from(k),
            snr: 40.0,
            mass: 50_000.0,
            hfd: 3.0,
            is_primary: k == 0,
            used: true,
            weight: 1.0,
            reject_reason: None,
        })
        .collect();
    let record = |i: i64| IncidentFrameRecord {
        frame: i,
        time: t0 + SignedDuration::from_secs(2 * i),
        exposure_ms: 2000.0,
        state: GuiderState::Guiding,
        star_found: true,
        lock: Some(GuidePoint::new(stars[0].x, stars[0].y)),
        star: Some(GuidePoint::new(stars[0].x, stars[0].y)),
        dx: Some(0.1),
        dy: Some(-0.1),
        ra_distance_raw: Some(0.2 * (i as f64 * 0.7).sin()),
        dec_distance_raw: Some(0.1 * (i as f64 * 1.3).cos()),
        snr: Some(40.0),
        star_mass: Some(50_000.0),
        hfd: Some(3.0),
        stars: stars.clone(),
        ..IncidentFrameRecord::default()
    };
    let info = IncidentFrameInfo {
        pixel_scale: 1.0,
        search_region: 15,
        ..IncidentFrameInfo::default()
    };
    let mut i = 0i64;
    for _ in 0..5 {
        let f = &guide_frames[usize::try_from(i).unwrap_or(0) % guide_frames.len()];
        rec.on_frame(record(i), f, info.clone());
        i += 1;
    }
    assert!(rec.buffered_bytes() > 0, "recorder must buffer images");

    b.iter(|| {
        let f = &guide_frames[usize::try_from(i).unwrap_or(0) % guide_frames.len()];
        rec.on_frame(record(i), f, info.clone());
        i += 1;
    });
    black_box(rec.buffered_bytes());
}

fn guide_cycle(c: &mut Criterion) {
    let r = scene();
    let raw = r.render(None);
    let mut pre = preprocessor();
    let frame = pre.process(raw.clone());
    let frames: Vec<GuideFrame> = (0..12).map(|k| drifted(&r, k)).collect();

    let mut g = c.benchmark_group("guide_cycle");
    g.sample_size(20);

    g.bench_function("preprocess_dark_median3", |b| {
        b.iter(|| {
            let mut f = raw.clone();
            f.pedestal = 0;
            black_box(pre.process(f))
        });
    });

    g.bench_function("auto_find_full_frame", |b| {
        let o = StarFinderOptions::default();
        b.iter(|| {
            black_box(GuideStar::auto_find(
                &frame,
                0,
                15,
                IntRect::EMPTY,
                12,
                &o,
                None,
            ))
        });
    });

    let sel_star = {
        let mut tracker = MultiStarTracker::new(None, None);
        let sel = tracker.auto_select(&frame, IntRect::EMPTY, 0);
        sel.primary.position
    };
    g.bench_function("star_find", |b| {
        let mut s = Star::new();
        b.iter(|| {
            black_box(s.find(
                &frame,
                15,
                sel_star.x as i32,
                sel_star.y as i32,
                StarFindMode::Centroid,
                1.5,
                20.0,
                0,
            ))
        });
    });

    g.bench_function("track_frame_multi_star", |b| {
        let mut tracker = MultiStarTracker::new(None, Some(MultiStarOptions::default()));
        let sel = tracker.auto_select(&frame, IntRect::EMPTY, 0);
        let lock = sel.lock_position();
        let t0: Time = "2026-01-01T00:00:00Z".parse().expect("timestamp");
        let processed: Vec<GuideFrame> = frames
            .iter()
            .map(|f| {
                let mut f = f.clone();
                f.pedestal = 0;
                pre.process(f)
            })
            .collect();
        let mut i = 0usize;
        b.iter(|| {
            let f = &processed[i % processed.len()];
            let res = tracker.process_frame(
                f,
                lock,
                TrackerState::GUIDING,
                t0 + SignedDuration::from_secs(2 * i64::try_from(i).unwrap_or(0)),
            );
            i += 1;
            black_box(res)
        });
    });

    g.bench_function("predictive_step", predictive_step);
    g.bench_function("incident_recorder_frame", |b| {
        incident_recorder_frame(b, &frames);
    });
    g.finish();
}

criterion_group!(benches, guide_cycle);
criterion_main!(benches);
