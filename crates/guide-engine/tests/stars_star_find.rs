// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Stars/StarFindTests.cs

//! Port of `Stars/StarFindTests.cs`.
//!
//! `Find_DoesNotAllocate` counts heap allocations with a counting global allocator of this test
//! binary (per thread, so parallel tests do not disturb it).

#![allow(
    unsafe_code,
    reason = "a counting GlobalAlloc is needed to port Find_DoesNotAllocate; it only forwards to System"
)]
#![allow(
    clippy::many_single_char_names,
    reason = "x/y/r/s/n names of the C# tests"
)]

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ferrosky_guide_engine::core::{GuideFrame, GuidePoint, IntRect};
use ferrosky_guide_engine::simulation::DotnetRandom;
use ferrosky_guide_engine::stars::{Star, StarFindMode, StarFindResult};
use support::sim_test_helpers::assert_approx;
use support::star_field_renderer::{PsfShape, StarFieldRenderer, SyntheticStar};

struct CountingAlloc;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards every call to the system allocator unchanged; the counter is a const-initialised
// thread local that never allocates.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = ALLOCATED.try_with(|c| c.set(c.get() + layout.size()));
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = ALLOCATED.try_with(|c| c.set(c.get() + new_size));
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const SR: i32 = 15;

#[allow(
    clippy::cast_possible_truncation,
    reason = "C# (int) truncation of the hint"
)]
fn find_full(
    f: &GuideFrame,
    x: f64,
    y: f64,
    sat: u16,
    mode: StarFindMode,
    min_hfd: f64,
    max_hfd: f64,
) -> Star {
    let mut s = Star::new();
    s.find(f, SR, x as i32, y as i32, mode, min_hfd, max_hfd, sat);
    s
}

fn find_at(f: &GuideFrame, x: f64, y: f64) -> Star {
    find_full(f, x, y, 0, StarFindMode::Centroid, 1.5, 20.0)
}

fn centroid_noise_free(shape: PsfShape, fwhm: f64, flux: f64, max_rms: f64) {
    // Pixel-phase (systematic) error of the thresholded first moment over random sub-pixel
    // positions. Moffat wings extend beyond the r=7 aperture centred on the integer peak, which
    // biases slightly towards the peak pixel (inherent to PHD2's algorithm).
    let mut rng = DotnetRandom::new(42);
    let (mut sum_sq, mut max_err) = (0.0f64, 0.0f64);
    let n = 60;
    for i in 0..n {
        let x = 40.0 + rng.next_double();
        let y = 30.0 + rng.next_double();
        let mut r = StarFieldRenderer::new(80, 60);
        r.seed = 1000 + i;
        r.background = 200.0;
        r.read_noise = 0.0;
        r.gain = 0.0;
        let mut st = SyntheticStar::new(x, y, flux);
        st.fwhm = fwhm;
        st.shape = shape;
        r.stars.push(st);
        let s = find_at(&r.render(None), x, y);
        assert!(s.was_found());
        let e2 = (s.x() - x) * (s.x() - x) + (s.y() - y) * (s.y() - y);
        sum_sq += e2;
        max_err = max_err.max(e2.sqrt());
    }
    let rms = (sum_sq / f64::from(n)).sqrt();
    println!(
        "noise-free {shape:?} fwhm={fwhm} flux={flux}: centroid rms={rms:.4} px max={max_err:.4} px"
    );
    assert!(rms < max_rms, "rms {rms}");
    assert!(max_err < 2.0 * max_rms, "max {max_err}");
}

#[test]
fn centroid_noise_free_systematic_error_is_small_gaussian_2_5() {
    centroid_noise_free(PsfShape::Gaussian, 2.5, 20000.0, 0.005);
}

#[test]
fn centroid_noise_free_systematic_error_is_small_gaussian_4_0() {
    centroid_noise_free(PsfShape::Gaussian, 4.0, 20000.0, 0.005);
}

#[test]
fn centroid_noise_free_systematic_error_is_small_moffat_3_0() {
    centroid_noise_free(PsfShape::Moffat, 3.0, 20000.0, 0.02);
}

#[test]
fn centroid_noise_free_systematic_error_is_small_gaussian_flux_5000() {
    centroid_noise_free(PsfShape::Gaussian, 3.0, 5000.0, 0.005);
}

fn centroid_with_noise(shape: PsfShape, fwhm: f64, flux: f64, max_rms: f64) {
    // With shot + read noise the error is noise dominated (about 3.7 px / SNR for FWHM 3); the
    // systematic part is covered by the noise-free test. Bounds leave ~20 % headroom over
    // measured values.
    let mut rng = DotnetRandom::new(42);
    let (mut sum_sq, mut sum_snr, mut bx, mut by) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let n = 100;
    for i in 0..n {
        let x = 40.0 + rng.next_double();
        let y = 30.0 + rng.next_double();
        let mut r = StarFieldRenderer::new(80, 60);
        r.seed = 1000 + i;
        r.background = 200.0;
        r.read_noise = 6.0;
        let mut st = SyntheticStar::new(x, y, flux);
        st.fwhm = fwhm;
        st.shape = shape;
        r.stars.push(st);
        let s = find_at(&r.render(None), x, y);
        assert!(s.was_found());
        sum_snr += s.snr;
        bx += s.x() - x;
        by += s.y() - y;
        sum_sq += (s.x() - x) * (s.x() - x) + (s.y() - y) * (s.y() - y);
    }
    let nf = f64::from(n);
    let rms = (sum_sq / nf).sqrt();
    println!(
        "{shape:?} fwhm={fwhm} flux={flux}: mean SNR={:.1} centroid rms={rms:.4} px bias=({:.4},{:.4})",
        sum_snr / nf,
        bx / nf,
        by / nf
    );
    assert!(rms < max_rms, "rms {rms}");
    assert!((bx / nf).abs() < 0.03);
    assert!((by / nf).abs() < 0.03);
}

#[test]
fn centroid_with_noise_rms_error_vs_truth_gaussian_2_5() {
    centroid_with_noise(PsfShape::Gaussian, 2.5, 20000.0, 0.05);
}

#[test]
fn centroid_with_noise_rms_error_vs_truth_gaussian_4_0() {
    centroid_with_noise(PsfShape::Gaussian, 4.0, 20000.0, 0.05);
}

#[test]
fn centroid_with_noise_rms_error_vs_truth_moffat_3_0() {
    centroid_with_noise(PsfShape::Moffat, 3.0, 20000.0, 0.06);
}

#[test]
fn centroid_with_noise_rms_error_vs_truth_gaussian_flux_50000() {
    centroid_with_noise(PsfShape::Gaussian, 3.0, 50000.0, 0.03);
}

#[test]
fn centroid_with_noise_rms_error_vs_truth_gaussian_flux_5000() {
    centroid_with_noise(PsfShape::Gaussian, 3.0, 5000.0, 0.12);
}

#[test]
fn centroid_with_noise_rms_error_vs_truth_gaussian_flux_2000() {
    centroid_with_noise(PsfShape::Gaussian, 3.0, 2000.0, 0.25);
}

#[test]
fn snr_increases_monotonically_with_flux() {
    let mut prev = 0.0;
    for flux in [1500.0, 3000.0, 6000.0, 12000.0, 24000.0, 48000.0] {
        let mut r = StarFieldRenderer::new(60, 60);
        r.seed = 7;
        r.background = 100.0;
        r.read_noise = 5.0;
        r.add_default_star(30.3, 29.6, flux);
        let s = find_at(&r.render(None), 30.0, 30.0);
        assert!(s.was_found());
        assert!(s.snr > prev);
        // PHD2 SNR uses a nominal gain of 0.5 e-/ADU, so for a bright star SNR ~ sqrt(0.5 * mass)
        if flux >= 24000.0 {
            let m = (0.5 * s.mass).sqrt();
            assert!(
                s.snr >= 0.7 * m && s.snr <= m * 1.001,
                "snr {} vs {m}",
                s.snr
            );
        }
        prev = s.snr;
    }
}

#[test]
fn hfd_tracks_fwhm_and_is_plausible() {
    let mut prev = 0.0;
    for fwhm in [2.0, 3.0, 4.5, 6.0] {
        let mut r = StarFieldRenderer::new(80, 80);
        r.seed = 11;
        r.background = 50.0;
        r.read_noise = 3.0;
        r.add_star(40.4, 39.7, 200_000.0, fwhm, PsfShape::Gaussian);
        let s = find_at(&r.render(None), 40.0, 40.0);
        assert!(s.was_found());
        println!("fwhm {fwhm}: HFD {:.2}", s.hfd);
        // For a Gaussian HFD = FWHM; PHD2's thresholded HFD is slightly smaller
        assert!(s.hfd >= 0.75 * fwhm && s.hfd <= 1.1 * fwhm, "hfd {}", s.hfd);
        assert!(s.hfd > prev);
        prev = s.hfd;
    }
}

#[test]
fn result_ok_and_position() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 1;
    r.add_default_star(25.25, 33.75, 30000.0);
    let s = find_at(&r.render(None), 27.0, 31.0);
    assert_eq!(s.last_find_result, StarFindResult::Ok);
    assert!(s.is_valid());
    assert_approx(s.x(), 25.25, 0.1);
    assert_approx(s.y(), 33.75, 0.1);
    assert!(s.peak_value > 1000);
}

#[test]
fn result_low_mass_on_noise_free_flat_field() {
    let mut f = GuideFrame::new(50, 50);
    f.pixels.fill(1000);
    let s = find_at(&f, 25.0, 25.0);
    assert_eq!(s.last_find_result, StarFindResult::LowMass);
    assert!(!s.was_found());
    assert!(
        (s.x() - 25.0).abs() < f64::EPSILON,
        "position stays at the search hint"
    );
    assert!(s.hfd.abs() < f64::EPSILON);
}

#[test]
fn result_low_snr_on_pure_noise() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 3;
    r.read_noise = 20.0;
    let s = find_at(&r.render(None), 30.0, 30.0);
    assert!(
        matches!(
            s.last_find_result,
            StarFindResult::LowSnr | StarFindResult::LowMass
        ),
        "{:?}",
        s.last_find_result
    );
    assert!(!s.was_found());

    // a very faint star is below SNR 3 as well
    let mut r2 = StarFieldRenderer::new(60, 60);
    r2.seed = 5;
    r2.read_noise = 20.0;
    r2.add_default_star(30.0, 30.0, 600.0);
    assert_eq!(
        find_at(&r2.render(None), 30.0, 30.0).last_find_result,
        StarFindResult::LowSnr
    );
}

#[test]
fn result_low_hfd_for_hot_pixel() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 4;
    r.read_noise = 3.0;
    r.hot_pixels.push((30, 30, 20000));
    let s = find_at(&r.render(None), 30.0, 30.0);
    assert_eq!(s.last_find_result, StarFindResult::LowHfd);
    assert!(s.hfd < 1.5);
    assert_approx(s.x(), 30.0, 0.01); // centroid position is kept for low HFD
}

#[test]
fn result_high_hfd() {
    let mut r = StarFieldRenderer::new(80, 80);
    r.seed = 6;
    r.add_star(40.0, 40.0, 300_000.0, 9.0, PsfShape::Gaussian);
    let s = find_full(
        &r.render(None),
        40.0,
        40.0,
        0,
        StarFindMode::Centroid,
        1.5,
        5.0,
    );
    assert_eq!(s.last_find_result, StarFindResult::HighHfd);
}

#[test]
fn result_saturated_known_adu_and_flat_top_16_and_8_bit() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 8;
    r.saturation = 40000;
    r.add_star(30.2, 29.8, 2_000_000.0, 3.5, PsfShape::Gaussian);
    let f = r.render(None);
    let known = find_full(&f, 30.0, 30.0, 40000, StarFindMode::Centroid, 1.5, 20.0);
    assert_eq!(known.last_find_result, StarFindResult::Saturated);
    assert!(known.was_found(), "saturated counts as found");

    // flat-top heuristic, 16 bit: top 3 values equal
    assert_eq!(
        find_at(&f, 30.0, 30.0).last_find_result,
        StarFindResult::Saturated
    );

    // not saturated when the known level is higher
    assert_eq!(
        find_full(&f, 30.0, 30.0, 50000, StarFindMode::Centroid, 1.5, 20.0).last_find_result,
        StarFindResult::Ok
    );

    // 8 bit camera, flat top within 1/191
    let mut r8 = StarFieldRenderer::new(60, 60);
    r8.seed = 9;
    r8.saturation = 255;
    r8.bits_per_pixel = 8;
    r8.bias = 10.0;
    r8.background = 5.0;
    r8.read_noise = 1.0;
    r8.gain = 0.0;
    r8.add_star(30.0, 30.0, 20000.0, 3.5, PsfShape::Gaussian);
    assert_eq!(
        find_at(&r8.render(None), 30.0, 30.0).last_find_result,
        StarFindResult::Saturated
    );

    // unsaturated bright star: top values differ, not flagged
    let mut ok = StarFieldRenderer::new(60, 60);
    ok.seed = 10;
    ok.add_star(30.3, 30.1, 100_000.0, 3.0, PsfShape::Gaussian);
    assert_eq!(
        find_at(&ok.render(None), 30.0, 30.0).last_find_result,
        StarFindResult::Ok
    );
}

#[test]
fn result_error_for_invalid_coordinates() {
    let f = StarFieldRenderer::new(40, 40).render(None);
    let s = find_at(&f, -100.0, -100.0);
    assert_eq!(s.last_find_result, StarFindResult::Error);
    assert!(s.mass.abs() < f64::EPSILON);
    assert!(s.snr.abs() < f64::EPSILON);
    assert!(!s.was_found());
    assert!((s.x() + 100.0).abs() < f64::EPSILON);
}

#[test]
fn result_codes_keep_phd2_order() {
    let order = [
        StarFindResult::Ok,
        StarFindResult::Saturated,
        StarFindResult::LowSnr,
        StarFindResult::LowMass,
        StarFindResult::LowHfd,
        StarFindResult::HighHfd,
        StarFindResult::TooNearEdge,
        StarFindResult::MassChange,
        StarFindResult::Error,
    ];
    for (i, r) in order.iter().enumerate() {
        assert_eq!(*r as i32, i32::try_from(i).unwrap());
    }
    assert!(StarFindResult::Saturated.was_found());
    assert!(!StarFindResult::MassChange.was_found());
    // TooNearEdge exists for compatibility but, as in PHD2, Star::find never returns it;
    // MassChange is set by the multi-star tracker (see the multi-star tracker tests).
}

#[test]
fn star_near_frame_edge_is_still_measured() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 12;
    r.add_default_star(4.3, 30.2, 30000.0);
    let s = find_at(&r.render(None), 5.0, 30.0);
    assert!(s.was_found());
    assert_approx(s.x(), 4.3, 0.2);
}

#[test]
fn peak_mode_returns_brightest_pixel() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 13;
    r.add_default_star(30.4, 30.4, 50000.0);
    let f = r.render(None);
    let s = find_full(&f, 30.0, 30.0, 0, StarFindMode::Peak, 1.5, 20.0);
    assert!(s.was_found());
    assert!((s.hfd - 0.5).abs() < f64::EPSILON, "single pixel: HFR 0.25");
    assert!((s.mass - f64::from(s.peak_value)).abs() < f64::EPSILON);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "positions are small pixel coordinates"
    )]
    let (px, py) = (
        s.x().round_ties_even() as i32,
        s.y().round_ties_even() as i32,
    );
    assert_eq!(f[(px, py)], s.peak_value);
}

#[test]
fn subframe_limits_search() {
    let mut r = StarFieldRenderer::new(100, 100);
    r.seed = 14;
    r.add_default_star(50.5, 50.5, 40000.0);
    r.add_default_star(70.2, 50.2, 90000.0); // brighter but outside the subframe
    let mut f = r.render(None);
    f.subframe = IntRect::new(35, 35, 31, 31);
    let s = find_at(&f, 55.0, 50.0);
    assert!(s.was_found());
    assert_approx(s.x(), 50.5, 0.2);
}

#[test]
fn convenience_find_truncates_hint_like_phd2() {
    let mut r = StarFieldRenderer::new(60, 60);
    r.seed = 15;
    r.add_default_star(30.2, 30.2, 30000.0);
    let f = r.render(None);
    let mut s = Star::new();
    s.position = GuidePoint::new(29.99, 29.99);
    assert!(s.find_at_position(&f, SR, StarFindMode::Centroid, 1.5, 20.0, 0));
    let s2 = find_at(&f, 29.0, 29.0);
    assert_eq!(s.position, s2.position);
}

#[test]
fn find_does_not_allocate() {
    let mut r = StarFieldRenderer::new(200, 200);
    r.seed = 16;
    r.add_default_star(100.3, 100.7, 30000.0);
    let f = r.render(None);
    let mut s = Star::new();
    s.find(&f, SR, 100, 100, StarFindMode::Centroid, 1.5, 20.0, 0); // warm-up
    let before = ALLOCATED.with(Cell::get);
    for _ in 0..200 {
        s.find(&f, SR, 100, 100, StarFindMode::Centroid, 1.5, 20.0, 0);
    }
    let after = ALLOCATED.with(Cell::get);
    assert_eq!(after - before, 0);
}

#[test]
fn invalidate_keeps_coordinates_as_hint() {
    let mut s = Star::new();
    s.position = GuidePoint::new(12.5, 7.25);
    s.mass = 5.0;
    s.snr = 3.0;
    s.last_find_result = StarFindResult::Ok;
    s.invalidate();
    assert!(!s.is_valid());
    assert!((s.x() - 12.5).abs() < f64::EPSILON);
    assert!(s.mass.abs() < f64::EPSILON);
    assert_eq!(s.last_find_result, StarFindResult::Error);
}
