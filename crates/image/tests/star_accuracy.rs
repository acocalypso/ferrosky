// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Star metric accuracy against synthetic fields with a known point-spread function.
//!
//! Ground truth for a circular 2-D Gaussian of width `sigma`: `FWHM = 2 sqrt(2 ln 2) sigma`
//! and the half-flux radius is `sqrt(2 ln 2) sigma`. The tolerances asserted here are the
//! ones asserted below. Run with `--nocapture` for the table.

// Synthetic-data generators: numeric casts and short math names are intentional here.
#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_lossless,
    clippy::many_single_char_names,
    clippy::needless_pass_by_value
)]

use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_image::stars::{Star, StarAnalysis, detect_frame, detect_stars};
use std::time::Duration;

const LN2_2: f64 = std::f64::consts::LN_2 * 2.0;

struct Rng(u64);

impl Rng {
    fn uniform(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 11) as f64 / (1_u64 << 53) as f64
    }
    /// Approximately normal (sum of twelve uniforms).
    fn normal(&mut self) -> f64 {
        (0..12).map(|_| self.uniform()).sum::<f64>() - 6.0
    }
}

#[derive(Clone, Copy)]
struct Spec {
    x: f64,
    y: f64,
    sigma: f64,
    /// Total flux in ADU above the sky.
    flux: f64,
}

/// Mono field with sky, gradient, read noise and shot noise on the stars.
fn field(width: usize, height: usize, stars: &[Spec], seed: u64, sky: f64, read: f64) -> Vec<u16> {
    let mut rng = Rng(seed);
    let mut out = Vec::with_capacity(width * height);
    for y in 0..height {
        for x in 0..width {
            let mut v = sky + 0.004 * x as f64 + 0.002 * y as f64;
            for s in stars {
                let r2 = (x as f64 - s.x).powi(2) + (y as f64 - s.y).powi(2);
                let peak = s.flux / (2.0 * std::f64::consts::PI * s.sigma * s.sigma);
                let signal = peak * (-0.5 * r2 / (s.sigma * s.sigma)).exp();
                // Shot noise with gain 1 e-/ADU.
                v += signal + signal.max(0.0).sqrt() * rng.normal();
            }
            v += read * rng.normal();
            out.push(v.round().clamp(0.0, 65535.0) as u16);
        }
    }
    out
}

fn median_of(a: &StarAnalysis, f: impl Fn(&Star) -> f64) -> f64 {
    let mut v: Vec<f64> = a.stars.iter().map(f).collect();
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// A grid of identical stars at varied sub-pixel offsets.
fn grid(sigma: f64, flux: f64) -> (usize, usize, Vec<Spec>) {
    let mut stars = Vec::new();
    for gy in 0..4 {
        for gx in 0..5 {
            stars.push(Spec {
                x: 40.0 + 80.0 * gx as f64 + 0.13 * (gx * 3 + gy) as f64 % 1.0,
                y: 40.0 + 80.0 * gy as f64 + 0.31 * (gy * 2 + gx) as f64 % 1.0,
                sigma,
                flux,
            });
        }
    }
    (400, 320, stars)
}

#[test]
fn hfr_and_fwhm_track_the_true_psf_across_seeing_and_snr() {
    println!("sigma  flux   n  hfr_err%  fwhm_err%  ecc");
    // (sigma px, total flux ADU, HFR tolerance %, FWHM tolerance %)
    for (sigma, flux, hfr_tol, fwhm_tol) in [
        (1.2, 6_000.0, 3.0, 3.0),
        (1.5, 6_000.0, 3.0, 3.0),
        (2.0, 6_000.0, 5.0, 5.0),
        (3.0, 12_000.0, 8.0, 7.0),
        (4.0, 25_000.0, 10.0, 10.0),
        (2.0, 1_500.0, 12.0, 15.0),
    ] {
        let (w, h, stars) = grid(sigma, flux);
        let pixels = field(w, h, &stars, 7, 600.0, 4.0);
        let a = detect_stars(&pixels, w as u32, h as u32, 16).expect("detect");
        assert!(
            a.stars.len() >= 18,
            "sigma {sigma}: {} stars",
            a.stars.len()
        );
        let hfr = a.median_hfr_px().unwrap();
        let fwhm = a.median_fwhm_px().unwrap();
        let hfr_true = (LN2_2).sqrt() * sigma;
        let fwhm_true = 2.0 * (LN2_2).sqrt() * sigma;
        let hfr_err = 100.0 * (hfr - hfr_true) / hfr_true;
        let fwhm_err = 100.0 * (fwhm - fwhm_true) / fwhm_true;
        let ecc = a.median_eccentricity().unwrap();
        println!(
            "{sigma:<5} {flux:<6} {:>3} {hfr_err:>8.1} {fwhm_err:>9.1} {ecc:>6.3}",
            a.stars.len()
        );
        // The documented tolerances: sub-3 % for FWHM up to 3.5 px, and a negative bias that
        // grows to roughly 8 % at FWHM 9.4 px because the 1 %-of-peak flux floor and the
        // 15 px sky box clip the wings of defocused stars. Round stars read eccentricity 0.18-0.25 (0.40 at peak SNR 15).
        assert!(hfr_err.abs() < hfr_tol, "sigma {sigma}: hfr {hfr_err:.1} %");
        assert!(
            fwhm_err.abs() < fwhm_tol,
            "sigma {sigma}: fwhm {fwhm_err:.1} %"
        );
        let ecc_tol = if flux < 3_000.0 { 0.5 } else { 0.35 };
        assert!(ecc < ecc_tol, "sigma {sigma}: ecc {ecc}");
        let xs = median_of(&a, |s| s.flux);
        assert!(xs > 0.8 * flux && xs < 1.2 * flux, "flux {xs} vs {flux}");
    }
}

#[test]
fn centroids_are_within_a_tenth_of_a_pixel() {
    let (w, h, stars) = grid(2.0, 8_000.0);
    let pixels = field(w, h, &stars, 11, 600.0, 4.0);
    let a = detect_stars(&pixels, w as u32, h as u32, 16).expect("detect");
    let mut worst = 0.0_f64;
    for s in &a.stars {
        let near = stars
            .iter()
            .map(|t| ((t.x - s.x).powi(2) + (t.y - s.y).powi(2)).sqrt())
            .fold(f64::INFINITY, f64::min);
        worst = worst.max(near);
    }
    println!("worst centroid error {worst:.3} px");
    assert!(worst < 0.1, "{worst}");
}

fn frame(pixels: Vec<u16>, w: u32, h: u32, sensor: SensorType, bayer: (u8, u8)) -> RawFrame {
    let pool = FramePool::new(1);
    let mut buf = pool.acquire(pixels.len());
    buf.as_mut_slice().copy_from_slice(&pixels);
    RawFrame {
        width: w,
        height: h,
        bit_depth: 16,
        pixels: buf.freeze(),
        sensor_type: sensor,
        bayer_offset: bayer,
        exposure_start: jiff::Timestamp::UNIX_EPOCH,
        exposure_duration: Duration::from_secs(1),
    }
}

#[test]
fn a_bayer_frame_reports_metrics_in_original_pixels_for_any_phase() {
    // A sigma 2.4 star measured on a mosaic (2x2 luminance) must stay within 12 % of truth
    // for every Bayer phase, because the binned sample is phase independent.
    let (w, h, stars) = grid(2.4, 12_000.0);
    let pixels = field(w, h, &stars, 3, 600.0, 4.0);
    let hfr_true = LN2_2.sqrt() * 2.4;
    for sensor in [
        SensorType::Rggb,
        SensorType::Bggr,
        SensorType::Grbg,
        SensorType::Gbrg,
    ] {
        for offset in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            let a = detect_frame(&frame(pixels.clone(), w as u32, h as u32, sensor, offset))
                .expect("detect");
            assert!(
                a.stars.len() >= 18,
                "{sensor:?}{offset:?}: {}",
                a.stars.len()
            );
            let hfr = a.median_hfr_px().unwrap();
            assert!(
                (hfr - hfr_true).abs() / hfr_true < 0.12,
                "{sensor:?}{offset:?}: hfr {hfr} vs {hfr_true}"
            );
        }
    }
}
