// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Self-tests of the shared test support (`tests/support`): the golden loader reads every
//! section, and the star-field renderer is deterministic and puts the flux where it should.

mod support;

use std::time::Duration;

use ferrosky_guide_engine::core::IntRect;
use support::golden_data::{self, GoldenExt};
use support::sim_test_helpers::{centroid, frame_stats};
use support::star_field_renderer::{PsfShape, StarFieldRenderer, erf};
use support::wall_clock_guard;

#[test]
fn golden_data_loads_every_section() {
    assert!(
        golden_data::root()["source"]
            .as_str()
            .unwrap()
            .starts_with("PHD2 a6c02722")
    );
    for s in ["algorithms", "backlash", "stats"] {
        assert!(!golden_data::section(s).is_empty(), "{s}");
    }
    let names = golden_data::case_names("algorithms");
    let first = golden_data::case("algorithms", &names[0]);
    assert_eq!(first.s("kind"), "Identity");
    let op = &first["ops"][0];
    // Correctly rounded parse of "0.094691920298974386".
    let expected: f64 = "0.094691920298974386".parse().unwrap();
    assert_eq!(op.d("in").to_bits(), expected.to_bits());
    assert!(golden_data::num(&serde_json::json!("NaN")).is_nan());
}

#[test]
fn renderer_is_deterministic_and_centred() {
    let mut renderer = StarFieldRenderer::new(64, 48);
    renderer.add_default_star(30.3, 20.7, 20000.0).add_star(
        50.0,
        10.0,
        5000.0,
        4.0,
        PsfShape::Moffat,
    );
    renderer.hot_pixels.push((5, 5, 60000));
    let a = renderer.render(None);
    let b = renderer.render(None);
    assert_eq!(a, b);
    assert_ne!(a.pixels, renderer.render(Some(2)).pixels);
    assert_eq!(a[(5, 5)], 60000);
    let (cx, cy, flux) = centroid(&a, 30.0, 21.0, 8);
    assert!((cx - 30.3).abs() < 0.1, "x {cx}");
    assert!((cy - 20.7).abs() < 0.1, "y {cy}");
    assert!((flux - 20000.0).abs() < 1500.0, "flux {flux}");
    let (mean, sd) = frame_stats(&a, IntRect::new(0, 30, 20, 18));
    assert!((mean - 600.0).abs() < 3.0, "mean {mean}");
    assert!(sd > 8.0 && sd < 14.0, "sd {sd}");
    assert!((erf(0.5) - 0.520_499_877_813_046_5).abs() < 1.2e-7);

    // Bit-exact against the C# StarFieldRenderer (FNV-1a over the pixels, printed by .NET 8).
    let fnv = |p: &[u16]| {
        p.iter().fold(1_469_598_103_934_665_603_u64, |h, &v| {
            (h ^ u64::from(v)).wrapping_mul(1_099_511_628_211)
        })
    };
    assert_eq!(fnv(&a.pixels), 18_089_326_140_691_305_162);
    assert_eq!((a[(0, 0)], a[(30, 21)], a[(50, 10)]), (607, 2405, 810));
    let c = renderer.render(Some(2));
    assert_eq!(fnv(&c.pixels), 11_972_960_756_286_455_710);
    assert_eq!((c[(0, 0)], c[(30, 21)], c[(50, 10)]), (589, 2368, 785));
}

#[test]
fn wall_clock_guard_scales_with_simulated_time() {
    assert_eq!(
        wall_clock_guard::for_duration(Duration::ZERO),
        Duration::from_secs(60)
    );
    assert_eq!(
        wall_clock_guard::for_duration(Duration::from_secs(600)),
        Duration::from_secs(210)
    );
}
