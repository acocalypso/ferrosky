// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/SimTestHelpers.cs

//! Helpers for the simulator tests.
//!
//! `clean(magnitude)` is the C# `Clean` scenario: one star at the field centre, no tracking
//! errors, no seeing motion, no defects.

use ferrosky_guide_engine::core::{GuideFrame, IntRect};
use ferrosky_guide_engine::simulation::config::{
    CameraSimConfig, MountSimConfig, SimStar, SkySimConfig,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;

/// A noise-free-ish scenario: one star at the field centre, no tracking errors, no seeing motion,
/// no defects (C# default magnitude 7.0).
pub fn clean(magnitude: f64) -> SimulatorScenario {
    SimulatorScenario {
        name: "Clean".to_owned(),
        mount: MountSimConfig {
            declination_deg: 0.0,
            ..MountSimConfig::default()
        },
        sky: SkySimConfig {
            stars: Some(vec![SimStar::new(0.0, 0.0, magnitude)]),
            seeing_jitter_arcsec: 0.0,
            ..SkySimConfig::default()
        },
        camera: CameraSimConfig {
            hot_pixel_count: 0,
            cold_pixel_count: 0,
            ..CameraSimConfig::default()
        },
    }
}

/// `FluentAssertions` `BeApproximately`: `|actual - expected| <= tolerance`.
#[track_caller]
pub fn assert_approx(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "expected {actual} to be within {tolerance} of {expected}"
    );
}

/// Background-subtracted intensity-weighted centroid in a square window (C# default radius 12).
/// Returns `(x, y, flux)`.
pub fn centroid(f: &GuideFrame, cx: f64, cy: f64, radius: i32) -> (f64, f64, f64) {
    let x0 = cx.round_ties_even() as i32;
    let y0 = cy.round_ties_even() as i32;

    // background: median of a ring just outside the window
    let mut ring = Vec::new();
    for y in y0 - radius - 6..=y0 + radius + 6 {
        for x in x0 - radius - 6..=x0 + radius + 6 {
            if x < 0 || y < 0 || x >= f.width || y >= f.height {
                continue;
            }
            if (x - x0).abs() <= radius + 2 && (y - y0).abs() <= radius + 2 {
                continue;
            }
            ring.push(f64::from(f[(x, y)]));
        }
    }
    ring.sort_by(f64::total_cmp);
    let bg = ring[ring.len() / 2];
    let (mut sx, mut sy, mut s) = (0.0, 0.0, 0.0);
    for y in y0 - radius..=y0 + radius {
        for x in x0 - radius..=x0 + radius {
            let v = f64::from(f[(x, y)]) - bg;
            sx += v * f64::from(x);
            sy += v * f64::from(y);
            s += v;
        }
    }
    (sx / s, sy / s, s)
}

/// Mean and population σ of the pixels in `r`.
pub fn frame_stats(f: &GuideFrame, r: IntRect) -> (f64, f64) {
    let (mut sum, mut sum2) = (0.0, 0.0);
    let mut n = 0i64;
    for y in r.top()..=r.bottom() {
        for x in r.left()..=r.right() {
            let v = f64::from(f[(x, y)]);
            sum += v;
            sum2 += v * v;
            n += 1;
        }
    }
    let mean = sum / n as f64;
    (mean, (sum2 / n as f64 - mean * mean).sqrt())
}
