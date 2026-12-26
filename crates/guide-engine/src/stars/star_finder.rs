// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stars/StarFinder.cs (PHD2 src/star.cpp a6c02722)

//! Exact port of PHD2 `Star::Find` (and `hfr`), plus the inherent `Star::find` methods of the C#
//! `Star` class.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "pixel index arithmetic on coordinates clamped to the frame, as in the C# source"
)]

use super::star::{Star, StarFindMode, StarFindResult};
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;

/// Inner radius of the background annulus / centroid aperture radius.
pub const A: i32 = 7;

/// Outer radius of the background annulus.
pub const B: i32 = 12;

/// Minimum SNR of a found star.
pub const LOW_SNR: f64 = 3.0;

/// Nominal gain (electrons per ADU) used by the SNR estimate.
pub const GAIN: f64 = 0.5;

/// Upper bound for the number of aperture pixels (integer points with r² <= 49 is 149).
const MAX_APERTURE_PIXELS: usize = 160;

#[derive(Debug, Clone, Copy, Default)]
struct R2M {
    r2: f64,
    x: i32,
    y: i32,
    m: f64,
}

/// Namespace of the star finder (C# `internal static class StarFinder`).
#[derive(Debug, Clone, Copy)]
pub struct StarFinder;

impl Star {
    /// Finds the star near `(base_x, base_y)` within ±`search_region`. Returns true when the star
    /// was found (Ok or Saturated). Port of PHD2 `Star::Find`. `saturation` is the saturation ADU,
    /// 0 for auto-detection from the star profile.
    #[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
    pub fn find(
        &mut self,
        img: &GuideFrame,
        search_region: i32,
        base_x: i32,
        base_y: i32,
        mode: StarFindMode,
        min_hfd: f64,
        max_hfd: f64,
        saturation: u16,
    ) -> bool {
        StarFinder::find(
            self,
            img,
            search_region,
            base_x,
            base_y,
            mode,
            min_hfd,
            max_hfd,
            saturation,
        )
    }

    /// Find using the star's current position as the search hint. As in PHD2 (implicit
    /// double-to-int conversion) the hint is truncated, not rounded.
    pub fn find_at_position(
        &mut self,
        img: &GuideFrame,
        search_region: i32,
        mode: StarFindMode,
        min_hfd: f64,
        max_hfd: f64,
        saturation: u16,
    ) -> bool {
        let (x, y) = (self.x() as i32, self.y() as i32);
        self.find(img, search_region, x, y, mode, min_hfd, max_hfd, saturation)
    }
}

impl StarFinder {
    /// Exact port of PHD2 `Star::Find`; see [`Star::find`].
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        clippy::cognitive_complexity,
        reason = "1:1 port of the C# method"
    )]
    pub fn find(
        star: &mut Star,
        img: &GuideFrame,
        search_region: i32,
        base_x: i32,
        base_y: i32,
        mode: StarFindMode,
        min_hfd: f64,
        max_hfd: f64,
        max_adu: u16,
    ) -> bool {
        let mut result = StarFindResult::Ok;
        let mut new_x = f64::from(base_x);
        let mut new_y = f64::from(base_y);

        // Values assigned to the star (PHD2 assigns the members directly as it goes).
        let mut mass = star.mass;
        let mut snr = star.snr;
        let mut hfd = star.hfd;
        let mut peak_val = star.peak_value;
        let mut hfrvec = [R2M::default(); MAX_APERTURE_PIXELS];

        'find: {
            let (minx, miny, maxx, maxy);
            if img.subframe.is_empty() {
                minx = 0;
                miny = 0;
                maxx = img.width - 1;
                maxy = img.height - 1;
            } else {
                minx = img.subframe.left();
                maxx = img.subframe.right();
                miny = img.subframe.top();
                maxy = img.subframe.bottom();
            }

            // search region bounds
            let mut start_x = (base_x - search_region).max(minx);
            let mut end_x = (base_x + search_region).min(maxx);
            let mut start_y = (base_y - search_region).max(miny);
            let mut end_y = (base_y + search_region).min(maxy);

            if end_x <= start_x || end_y <= start_y {
                // "coordinates are invalid"
                result = StarFindResult::Error;
                break 'find;
            }

            let rowsize = img.width;
            let px = &img.pixels;
            let at = |x: i32, y: i32| px[(y * rowsize + x) as usize];
            let mut peak_x = 0i32;
            let mut peak_y = 0i32;
            let mut peak_value: u32 = 0;
            let (mut max0, mut max1, mut max2) = (0u16, 0u16, 0u16);

            if mode == StarFindMode::Peak {
                for y in start_y..=end_y {
                    for x in start_x..=end_x {
                        let val = at(x, y);
                        if u32::from(val) > peak_value {
                            peak_value = u32::from(val);
                            peak_x = x;
                            peak_y = y;
                        }
                    }
                }
                peak_val = peak_value as u16;
            } else {
                // find the peak value within the search region using a smoothing function
                // also check for saturation
                for y in start_y + 1..end_y {
                    for x in start_x + 1..end_x {
                        let mut p = at(x, y);
                        let val = 4 * u32::from(p)
                            + u32::from(at(x - 1, y - 1))
                            + u32::from(at(x + 1, y - 1))
                            + u32::from(at(x - 1, y + 1))
                            + u32::from(at(x + 1, y + 1))
                            + 2 * u32::from(at(x, y - 1))
                            + 2 * u32::from(at(x - 1, y))
                            + 2 * u32::from(at(x + 1, y))
                            + 2 * u32::from(at(x, y + 1));

                        if val > peak_value {
                            peak_value = val;
                            peak_x = x;
                            peak_y = y;
                        }

                        if p > max0 {
                            std::mem::swap(&mut p, &mut max0);
                        }
                        if p > max1 {
                            std::mem::swap(&mut p, &mut max1);
                        }
                        if p > max2 {
                            std::mem::swap(&mut p, &mut max2);
                        }
                    }
                }
                peak_val = max0; // raw peak val
                peak_value /= 16; // smoothed peak value
            }

            // measure noise in the annulus with inner radius A and outer radius B
            let a2 = A * A;
            let b2 = B * B;

            // center window around peak value
            start_x = (peak_x - B).max(minx);
            end_x = (peak_x + B).min(maxx);
            start_y = (peak_y - B).max(miny);
            end_y = (peak_y + B).min(maxy);

            // find the mean and stdev of the background
            let mut nbg: u32 = 0;
            let mut mean_bg = 0.0f64;
            let mut sigma2_bg = 0.0f64;
            let mut sigma_bg = 0.0f64;

            for iter in 0..9 {
                let mut sum = 0.0f64;
                let mut a = 0.0f64;
                let mut q = 0.0f64;
                nbg = 0;

                for y in start_y..=end_y {
                    let dy = y - peak_y;
                    let dy2 = dy * dy;
                    for x in start_x..=end_x {
                        let dx = x - peak_x;
                        let r2 = dx * dx + dy2;

                        // exclude points not in annulus
                        if r2 <= a2 || r2 > b2 {
                            continue;
                        }

                        let val = f64::from(at(x, y));

                        if iter > 0
                            && (val < mean_bg - 2.0 * sigma_bg || val > mean_bg + 2.0 * sigma_bg)
                        {
                            continue;
                        }

                        sum += val;
                        nbg += 1;
                        let k = f64::from(nbg);
                        let a0 = a;
                        a += (val - a) / k;
                        q += (val - a0) * (val - a);
                    }
                }

                if nbg < 10 {
                    // only possible after the first iteration
                    break;
                }

                let prev_mean_bg = mean_bg;
                mean_bg = sum / f64::from(nbg);
                sigma2_bg = q / f64::from(nbg - 1);
                sigma_bg = sigma2_bg.sqrt();

                if iter > 0 && (mean_bg - prev_mean_bg).abs() < 0.5 {
                    break;
                }
            }

            let thresh: u16;
            let mut cx = 0.0f64;
            let mut cy = 0.0f64;
            let mut m = 0.0f64;
            let n: u32;
            let mut hfr_count = 0usize;

            if mode == StarFindMode::Peak {
                m = f64::from(peak_value);
                n = 1;
                thresh = 0;
            } else {
                thresh = to_ushort(mean_bg + 3.0 * sigma_bg + 0.5);

                // find pixels over threshold within aperture; compute mass and centroid
                start_x = (peak_x - A).max(minx);
                end_x = (peak_x + A).min(maxx);
                start_y = (peak_y - A).max(miny);
                end_y = (peak_y + A).min(maxy);

                let mut count: u32 = 0;
                for y in start_y..=end_y {
                    let dy = y - peak_y;
                    let dy2 = dy * dy;
                    if dy2 > a2 {
                        continue;
                    }

                    for x in start_x..=end_x {
                        let dx = x - peak_x;

                        // exclude points outside aperture
                        if dx * dx + dy2 > a2 {
                            continue;
                        }

                        // exclude points below threshold
                        let val = at(x, y);
                        if val < thresh {
                            continue;
                        }

                        let d = f64::from(val) - mean_bg;

                        cx += f64::from(dx) * d;
                        cy += f64::from(dy) * d;
                        m += d;
                        count += 1;

                        let e = &mut hfrvec[hfr_count];
                        hfr_count += 1;
                        e.x = x;
                        e.y = y;
                        e.m = d;
                    }
                }
                n = count;
            }

            mass = m;

            // SNR estimate from: Measuring the Signal-to-Noise Ratio S/N of the CCD Image of a Star
            // or Nebula, J.H.Simonetti, 2004 January 8
            snr = if n > 0 {
                m / (m / GAIN + sigma2_bg * f64::from(n) * (1.0 + 1.0 / f64::from(nbg))).sqrt()
            } else {
                0.0
            };

            // a few scattered pixels over threshold can give a false positive
            // avoid this by requiring the smoothed peak value to be above the threshold
            if peak_value <= u32::from(thresh) && snr >= LOW_SNR {
                snr = LOW_SNR - 0.1;
            }

            if m < 10.0 {
                hfd = 0.0;
                result = StarFindResult::LowMass;
                break 'find;
            }

            if snr < LOW_SNR {
                hfd = 0.0;
                result = StarFindResult::LowSnr;
                break 'find;
            }

            new_x = f64::from(peak_x) + cx / m;
            new_y = f64::from(peak_y) + cy / m;

            hfd = 2.0 * hfr(&mut hfrvec[..hfr_count], new_x, new_y, m);

            // Check for constraints on HFD value
            if mode != StarFindMode::Peak {
                if hfd < min_hfd {
                    result = StarFindResult::LowHfd;
                    break 'find;
                }

                if hfd > max_hfd {
                    result = StarFindResult::HighHfd;
                    break 'find;
                }
            }

            // check for saturation
            let mut mx = u32::from(max0);

            // remove pedestal
            if mx >= u32::from(img.pedestal) {
                mx -= u32::from(img.pedestal);
            } else {
                mx = 0; // unlikely
            }

            if max_adu > 0 {
                // maxADU is known
                if mx >= u32::from(max_adu) {
                    result = StarFindResult::Saturated;
                }
                break 'find;
            }

            // maxADU not known, use the "flat-top" heuristic
            //
            // even at saturation, the max values may vary a bit due to noise
            // Call it saturated if the the top three values are within 32 parts per 65535 of max for
            // 16-bit cameras, or within 1 part per 191 for 8-bit cameras
            let dd = (i32::from(max0) - i32::from(max2)) as u32;

            if img.bits_per_pixel < 12 {
                if dd.wrapping_mul(191) < mx {
                    result = StarFindResult::Saturated;
                }
            } else if dd.wrapping_mul(65535) < 32u32.wrapping_mul(mx) {
                result = StarFindResult::Saturated;
            }
        }

        // update state
        star.position = GuidePoint::new(new_x, new_y);
        star.last_find_result = result;
        star.peak_value = peak_val;

        if result == StarFindResult::Error {
            mass = 0.0;
            snr = 0.0;
            hfd = 0.0;
        }

        star.mass = mass;
        star.snr = snr;
        star.hfd = hfd;

        result.was_found()
    }
}

/// C++ `(unsigned short)(double)` for the value range that occurs in practice.
/// Deviation from PHD2: out-of-range values (undefined behaviour in C++) are clamped.
fn to_ushort(v: f64) -> u16 {
    if v >= 65535.0 {
        u16::MAX
    } else if v <= 0.0 {
        0
    } else {
        v as u32 as u16
    }
}

fn hfr(vec: &mut [R2M], cx: f64, cy: f64, mass: f64) -> f64 {
    if vec.len() == 1 {
        // hot pixel?
        return 0.25;
    }

    // compute Half Flux Radius (HFR)
    for e in vec.iter_mut() {
        let dx = f64::from(e.x) - cx;
        let dy = f64::from(e.y) - cy;
        e.r2 = dx * dx + dy * dy;
    }

    // sort by ascending radius^2
    // Deviation from PHD2: std::sort is not stable; entries with exactly equal r² (only possible
    // for exactly symmetric centroids) may be ordered differently. We use a stable insertion sort.
    for i in 1..vec.len() {
        let v = vec[i];
        let mut j = i as isize - 1;
        while j >= 0 && vec[j as usize].r2 > v.r2 {
            vec[(j + 1) as usize] = vec[j as usize];
            j -= 1;
        }
        vec[(j + 1) as usize] = v;
    }

    // find radius of half-mass
    let (mut r20, mut r21, mut m0, mut m1) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    let halfm = 0.5 * mass;
    for e in vec.iter() {
        r20 = r21;
        m0 = m1;
        r21 = e.r2;
        m1 += e.m;
        if m1 > halfm {
            break;
        }
    }

    // interpolate
    if m1 > m0 {
        let r0 = r20.sqrt();
        let r1 = r21.sqrt();
        let s = (r1 - r0) / (m1 - m0);
        r0 + s * (halfm - m0)
    } else {
        0.25
    }
}
