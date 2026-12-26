// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Imaging/DarkAndDefectTests.cs

//! Port of `Imaging/DarkAndDefectTests.cs`.

mod support;

use ferrosky_guide_engine::core::{GuideFrame, IntRect};
use ferrosky_guide_engine::imaging::dark_library::{
    DarkFrame, DarkLibrary, DarkPedestalMode, MasterDarkBuilder,
};
use ferrosky_guide_engine::imaging::defect_map::{DefectMap, DefectMapBuilder, PixelCoord};
use ferrosky_guide_engine::imaging::{FramePreprocessor, NoiseReduction, image_math};
use ferrosky_guide_engine::stars::{Star, StarFindMode, StarFindResult};
use support::star_field_renderer::StarFieldRenderer;

fn flat_with(w: i32, h: i32, v: u16, exposure_ms: f64, binning: i32) -> GuideFrame {
    let mut f = GuideFrame::new(w, h);
    f.exposure_ms = exposure_ms;
    f.binning = binning;
    f.pixels.fill(v);
    f
}

fn flat(w: i32, h: i32, v: u16) -> GuideFrame {
    flat_with(w, h, v, 1000.0, 1)
}

fn flat_exp(w: i32, h: i32, v: u16, exposure_ms: f64) -> GuideFrame {
    flat_with(w, h, v, exposure_ms, 1)
}

#[test]
fn select_dark_smallest_at_least_exposure_else_longest() {
    let lib = DarkLibrary::new();
    lib.add(flat_exp(4, 4, 10, 500.0));
    lib.add(flat_exp(4, 4, 20, 2000.0));
    lib.add(flat_exp(4, 4, 30, 1000.0));
    lib.add(flat_with(4, 4, 99, 800.0, 2));

    let exp = |e: f64, b: i32| lib.select_dark(e, b).map(|d| d.exposure_ms());
    assert_eq!(exp(700.0, 1), Some(1000.0));
    assert_eq!(exp(1000.0, 1), Some(1000.0));
    assert_eq!(exp(100.0, 1), Some(500.0));
    assert_eq!(exp(5000.0, 1), Some(2000.0));
    assert_eq!(exp(100.0, 2), Some(800.0));
    assert!(lib.select_dark(100.0, 3).is_none());
}

#[test]
fn subtract_phd2_runtime_mode_pedestal_is_dark_median() {
    let mut light = flat(8, 8, 1000);
    let mut dark = flat(8, 8, 300);
    dark[(3, 3)] = 5000; // hot pixel in dark only
    assert!(DarkLibrary::subtract_dark(
        &mut light,
        &DarkFrame::new(dark),
        DarkPedestalMode::Phd2Runtime
    ));
    assert_eq!(light.pedestal, 300);
    assert_eq!(light[(0, 0)], 1000);
    assert_eq!(light[(3, 3)], 0, "clamped at 0");
}

#[test]
fn subtract_light_median_mode_uses_formula() {
    let mut light = flat(8, 8, 1000);
    let mut dark = flat(8, 8, 300);
    DarkLibrary::subtract_dark(
        &mut light,
        &DarkFrame::new(dark.clone()),
        DarkPedestalMode::LightMedian,
    );
    assert_eq!(light.pedestal, 0, "dark median below light median");
    assert_eq!(light[(1, 1)], 700);

    let mut light2 = flat(8, 8, 200);
    light2[(0, 0)] = 65535;
    dark[(0, 0)] = 0;
    DarkLibrary::subtract_dark(
        &mut light2,
        &DarkFrame::new(dark),
        DarkPedestalMode::LightMedian,
    );
    assert_eq!(light2.pedestal, 100);
    assert_eq!(light2[(1, 1)], 0);
    assert_eq!(light2[(0, 0)], 65535, "clamped at 65535");
}

#[test]
fn subtract_subframe_only_touches_subframe_and_uses_dark_roi_median() {
    let mut light = flat(10, 10, 1000);
    light.subframe = IntRect::new(2, 2, 4, 4);
    let mut dark = flat(10, 10, 100);
    for y in 2..6 {
        for x in 2..6 {
            dark[(x, y)] = 400;
        }
    }
    DarkLibrary::subtract_dark(
        &mut light,
        &DarkFrame::new(dark),
        DarkPedestalMode::Phd2Runtime,
    );
    assert_eq!(light.pedestal, 400);
    assert_eq!(light[(3, 3)], 1000);
    assert_eq!(light[(0, 0)], 1000, "outside subframe untouched");
}

#[test]
fn subtract_incompatible_size_returns_false() {
    let mut light = flat(8, 8, 1);
    assert!(!DarkLibrary::subtract_dark(
        &mut light,
        &DarkFrame::new(flat(4, 4, 1)),
        DarkPedestalMode::Phd2Runtime
    ));
}

#[test]
fn master_dark_builder_averages_with_integer_division() {
    let mut b = MasterDarkBuilder::new();
    b.add(&flat_exp(3, 3, 10, 1500.0)).unwrap();
    b.add(&flat_exp(3, 3, 11, 1500.0)).unwrap();
    b.add(&flat_exp(3, 3, 13, 1500.0)).unwrap();
    let m = b.build().unwrap();
    assert_eq!(m[(1, 1)], 11); // 34/3
    assert!((m.exposure_ms - 1500.0).abs() < f64::EPSILON);
    assert_eq!(b.frame_count(), 3);
    assert_eq!(DarkLibrary::DEFAULT_FRAMES_PER_DARK, 5);
}

#[test]
fn dark_subtraction_removes_hot_pixels_so_auto_find_ignores_them() {
    let mut r = StarFieldRenderer::new(200, 150);
    r.seed = 3;
    r.add_default_star(100.3, 75.6, 30000.0);
    let mut dark_r = StarFieldRenderer::new(200, 150);
    dark_r.background = 0.0;
    dark_r.seed = 4;
    for hp in [(40, 40), (150, 30), (60, 120)] {
        r.hot_pixels.push((hp.0, hp.1, 20000));
        dark_r.hot_pixels.push((hp.0, hp.1, 19600));
    }

    let darks: Vec<GuideFrame> = (0..5).map(|i| dark_r.render(Some(100 + i))).collect();
    let lib = DarkLibrary::new();
    let mut master = MasterDarkBuilder::average(darks.iter()).unwrap();
    master.exposure_ms = 2000.0;
    lib.add(master);
    let mut light = r.render(None);
    assert!(lib.subtract(&mut light));
    assert!(light[(40, 40)] < 1500);
    assert!(light.pedestal > 400);
}

fn master_dark_with_defects() -> (GuideFrame, Vec<PixelCoord>, Vec<PixelCoord>) {
    let mut r = StarFieldRenderer::new(120, 90);
    r.background = 0.0;
    r.bias = 1000.0;
    r.read_noise = 3.0;
    r.gain = 0.0;
    r.seed = 21;
    let mut f = r.render(None);
    let hot = vec![
        PixelCoord::new(10, 10),
        PixelCoord::new(50, 60),
        PixelCoord::new(0, 5),
        PixelCoord::new(119, 89),
    ];
    let cold = vec![PixelCoord::new(70, 20)];
    for p in &hot {
        f[(p.x, p.y)] = 3000;
    }
    for p in &cold {
        f[(p.x, p.y)] = 50;
    }
    (f, hot, cold)
}

#[test]
fn defect_map_builder_finds_hot_and_cold_pixels() {
    let (master, hot, cold) = master_dark_with_defects();
    let mut b = DefectMapBuilder::new();
    b.init(&master, None);
    b.set_aggressiveness(0, 0); // 8 sigma: only the planted defects
    let map = b.build().unwrap();
    for p in hot.iter().chain(&cold) {
        assert!(map.defects().contains(p), "{p:?}");
    }
    assert_eq!(map.count(), hot.len() + cold.len());
    assert_eq!(b.hot_pixel_count(), hot.len());
    assert_eq!(b.cold_pixel_count(), cold.len());
    assert_eq!(map.defects()[0], cold[0], "cold defects are emitted first");

    b.set_aggressiveness(100, 100);
    assert!(
        b.hot_pixel_count() > hot.len(),
        "aggressive threshold picks up noise too"
    );
    assert!((DefectMapBuilder::aggr_to_sigma(0) - 8.0).abs() < f64::EPSILON);
    assert!((DefectMapBuilder::aggr_to_sigma(100) - 0.125).abs() < f64::EPSILON);
}

#[test]
fn defect_map_apply_replaces_defects_with_neighbour_median_and_respects_subframe() {
    let (master, hot, _) = master_dark_with_defects();
    let map = DefectMapBuilder::from_master_dark(&master, 0, 0);
    let mut light = master.clone();
    map.apply(&mut light);
    for p in &hot {
        assert!((980..=1020).contains(&light[(p.x, p.y)]), "{p:?}");
    }

    let mut light2 = master.clone();
    light2.subframe = IntRect::new(0, 0, 30, 30);
    map.apply(&mut light2);
    assert!((980..=1020).contains(&light2[(10, 10)]));
    assert_eq!(light2[(50, 60)], 3000, "outside the subframe");
}

#[test]
fn defect_map_serialize_round_trip() {
    let map = DefectMap::from_points([PixelCoord::new(1, 2), PixelCoord::new(300, 4000)]);
    let text = format!("# comment\n{}", map.serialize());
    let back = DefectMap::parse(&text).unwrap();
    assert_eq!(back.defects(), map.defects());
}

#[test]
fn frame_preprocessor_defect_map_replaces_dark_subtraction() {
    let mut light = flat(20, 20, 1000);
    light[(5, 5)] = 30000;
    let lib = DarkLibrary::new();
    lib.add(flat_exp(20, 20, 300, 1000.0));
    let mut pre = FramePreprocessor::new();
    pre.darks = Some(std::sync::Arc::new(lib));
    pre.defect_map = Some(std::sync::Arc::new(DefectMap::from_points([
        PixelCoord::new(5, 5),
    ])));
    let (out_frame, info) = pre.process_with_info(light);
    assert!(info.defect_map_applied);
    assert!(!info.dark_subtracted);
    assert_eq!(out_frame[(5, 5)], 1000);
    assert_eq!(out_frame[(0, 0)], 1000);
    assert_eq!(out_frame.pedestal, 0);

    pre.defect_map = None;
    let light2 = flat_exp(20, 20, 1000, 900.0);
    let (light2, info) = pre.process_with_info(light2);
    assert!(info.dark_subtracted);
    assert_eq!(info.dark_exposure_ms, Some(1000.0));
    assert_eq!(light2.pedestal, 300);
}

#[test]
fn frame_preprocessor_noise_reduction_and_binning_on_subframe() {
    let mut r = StarFieldRenderer::new(64, 48);
    r.seed = 5;
    let mut src = r.render(None);
    src.subframe = IntRect::new(8, 8, 32, 24);
    let mut expected = src.clone();
    image_math::median3(&mut expected, None);

    let mut pre = FramePreprocessor::new();
    pre.noise_reduction = NoiseReduction::Median3x3;
    let mut f = src.clone();
    let _ = pre.process_in_place(&mut f);
    assert_eq!(f.pixels, expected.pixels);

    pre.noise_reduction = NoiseReduction::Mean2x2;
    pre.software_binning = 2;
    let binned = pre.process(src.clone());
    assert_eq!(binned.width, 32);
    assert_eq!(binned.subframe, IntRect::new(4, 4, 16, 12));
    assert_eq!(binned.binning, 2);
}

#[test]
fn frame_preprocessor_pedestal_keeps_saturation_detection_correct() {
    // saturated star in a light frame; after dark subtraction with pedestal the known-ADU test
    // still fires
    let mut r = StarFieldRenderer::new(100, 100);
    r.saturation = 4095;
    r.bits_per_pixel = 12;
    r.bias = 200.0;
    r.seed = 8;
    r.add_default_star(50.2, 49.7, 400_000.0);
    let light = r.render(None);
    let lib = DarkLibrary::new();
    lib.add(flat_exp(100, 100, 200, 2000.0));
    let mut pre = FramePreprocessor::new();
    pre.darks = Some(std::sync::Arc::new(lib));
    let light = pre.process(light);
    assert_eq!(light.pedestal, 200);
    let mut s = Star::new();
    assert!(s.find(
        &light,
        15,
        50,
        50,
        StarFindMode::Centroid,
        1.5,
        20.0,
        4095 - 200
    ));
    assert_eq!(s.last_find_result, StarFindResult::Saturated);
}
