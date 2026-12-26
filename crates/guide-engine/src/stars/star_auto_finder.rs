// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stars/StarAutoFinder.cs (PHD2 src/star.cpp a6c02722)

//! Port of `Stars/StarAutoFinder.cs` (PHD2 `GuideStar::AutoFind`): the diagnostics types and the
//! finder ([`StarAutoFinder::auto_find`], also `GuideStar::auto_find`).
//!
//! The C# code runs the PSF convolution and the candidate scan on several threads; the results are
//! identical to the sequential computation, so this port runs sequentially.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "pixel index arithmetic on coordinates clamped to the frame, as in the C# source"
)]

use std::ops::{BitAnd, BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

use super::star::{GuideStar, StarFindMode, StarFindResult};
use super::star_finder_options::StarFinderOptions;
use crate::core::guide_frame::GuideFrame;
use crate::core::guide_point::GuidePoint;
use crate::core::int_rect::IntRect;
use crate::imaging::image_math;

/// Why an `AutoFind` candidate was not chosen as primary (C# `[Flags]` enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct AutoFindPenalty(pub u32);

impl AutoFindPenalty {
    /// No penalty.
    pub const NONE: Self = Self(0);
    /// HFD in the lowest quartile and well below the median: hot-pixel like.
    pub const LOW_HFD: Self = Self(1);
    /// Another non-negligible peak inside the search box.
    pub const CROWDED: Self = Self(2);
    /// Within one search region of the `AutoFind` edge margin.
    pub const NEAR_EDGE: Self = Self(4);

    /// True when every bit of `other` is set.
    #[must_use]
    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for AutoFindPenalty {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for AutoFindPenalty {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for AutoFindPenalty {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

/// A local maximum that survived merging, crowding and edge rejection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoFindCandidate {
    /// Peak x (image coordinates).
    pub x: i32,
    /// Peak y.
    pub y: i32,
    /// Convolved intensity.
    pub intensity: f32,
    /// Result of measuring the candidate.
    pub find_result: StarFindResult,
    /// Measured SNR.
    pub snr: f64,
    /// Measured mass.
    pub mass: f64,
    /// Measured HFD.
    pub hfd: f64,
    /// Peak pixel value.
    pub peak_value: u16,
    /// Scoring penalties.
    pub penalty: AutoFindPenalty,
}

/// Intermediate results of `GuideStar::auto_find`, for diagnostics, tests and parity checks.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoFindDiagnostics {
    /// Downsample factor that was used.
    pub downsample: i32,
    /// Global mean of the (downsampled) image.
    pub global_mean: f64,
    /// Global standard deviation.
    pub global_stdev: f64,
    /// Local maxima (image coordinates) after the top-100 cut, before merging; ascending
    /// intensity.
    pub local_maxima: Vec<(i32, i32, f32)>,
    /// Surviving candidates, brightest first.
    pub candidates: Vec<AutoFindCandidate>,
    /// Saturation level including the pedestal.
    pub saturation_level: u32,
    /// Near-saturation threshold (90 % of range above the pedestal).
    pub saturation_threshold: u16,
    /// Pass (1..3) in which the primary was accepted, 0 when none.
    pub pass: i32,
    /// Integer peak coordinates of the chosen primary (PHD2 sets the `AutoFind` star to these).
    pub primary_peak: GuidePoint,
    /// The candidate PHD2 would have chosen (differs from `primary_peak` only when scoring
    /// changed the choice).
    pub phd2_primary_peak: GuidePoint,
}

impl Default for AutoFindDiagnostics {
    fn default() -> Self {
        Self {
            downsample: 0,
            global_mean: 0.0,
            global_stdev: 0.0,
            local_maxima: Vec::new(),
            candidates: Vec::new(),
            saturation_level: 0,
            saturation_threshold: 0,
            pass: 0,
            primary_peak: GuidePoint::INVALID,
            phd2_primary_peak: GuidePoint::INVALID,
        }
    }
}

const CONV_RADIUS: i32 = 4;
const TOP_N: usize = 100;
const THRESHOLD: f64 = 0.1;
const DOWNSAMPLE_SCALE_THRESH: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Peak {
    x: i32,
    y: i32,
    val: f32,
}

impl GuideStar {
    /// Multi-star `AutoFind` (port of PHD2 `GuideStar::AutoFind`). Returns the found stars, primary
    /// first; an empty list when no star was found. `max_stars` is the list size (PHD2 passes
    /// `MAX_LIST_SIZE` = 12 in multi-star mode and 1 otherwise); `roi` empty = full frame.
    ///
    /// `image` must be a full frame (`AutoFind` fails on subframes, as in PHD2).
    /// `extra_edge_allowance` is an extra edge margin, e.g. the calibration distance when
    /// uncalibrated. `diagnostics` optionally receives intermediate results.
    #[must_use]
    pub fn auto_find(
        image: &GuideFrame,
        extra_edge_allowance: i32,
        search_region: i32,
        roi: IntRect,
        max_stars: i32,
        options: &StarFinderOptions,
        diagnostics: Option<&mut AutoFindDiagnostics>,
    ) -> Vec<GuideStar> {
        StarAutoFinder::auto_find(
            image,
            extra_edge_allowance,
            search_region,
            roi,
            max_stars,
            options,
            diagnostics,
        )
    }
}

/// Port of PHD2 `GuideStar::AutoFind` (C# `internal static class StarAutoFinder`).
#[derive(Debug, Clone, Copy)]
pub struct StarAutoFinder;

impl StarAutoFinder {
    /// See [`GuideStar::auto_find`].
    #[must_use]
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        clippy::cognitive_complexity,
        clippy::float_cmp,
        clippy::neg_cmp_op_on_partial_ord,
        reason = "1:1 port of the C# method (the negated comparisons are NaN-safe in the source)"
    )]
    pub fn auto_find(
        image: &GuideFrame,
        extra_edge_allowance: i32,
        search_region: i32,
        roi: IntRect,
        max_stars: i32,
        options: &StarFinderOptions,
        mut diag: Option<&mut AutoFindDiagnostics>,
    ) -> Vec<GuideStar> {
        let mut found_stars: Vec<GuideStar> = Vec::new();

        if !image.subframe.is_empty() {
            return found_stars; // AutoFind called on subframe, returning error
        }

        // run a 3x3 median first to eliminate hot pixels
        let mut smoothed = vec![0u16; image.pixels.len()];
        let mut region = IntRect::new(0, 0, image.width, image.height);
        if !roi.is_empty() {
            // set the subframe to the roi so that the Median3 operation blanks pixels outside the ROI
            region = roi.intersect(region);
            if region.width < search_region || region.height < search_region {
                return found_stars; // bad ROI
            }
        }

        image_math::median3_rect(&mut smoothed, &image.pixels, image.width, region);

        // convert to floating point
        let mut w = image.width;
        let mut h = image.height;
        let mut conv: Vec<f32> = smoothed.iter().map(|&v| f32::from(v)).collect();

        // downsample the source image
        let mut downsample = options.auto_find_downsample;
        if downsample == 0 {
            downsample = if options.pixel_scale > DOWNSAMPLE_SCALE_THRESH {
                1
            } else {
                2
            };
        }
        if downsample > 1 {
            let (c, dw, dh) = downsample_image(&conv, w, h, downsample);
            conv = c;
            w = dw;
            h = dh;
        }

        if let Some(d) = diag.as_deref_mut() {
            d.downsample = downsample;
        }

        // run the PSF convolution
        conv = psf_conv(&conv, w, h);

        let dw = w;
        let dh = h;
        let conv_rect = IntRect::new(
            CONV_RADIUS,
            CONV_RADIUS,
            dw - 2 * CONV_RADIUS,
            dh - 2 * CONV_RADIUS,
        );
        if conv_rect.is_empty() {
            return found_stars;
        }

        let (global_mean, global_stdev) = get_stats(&conv, dw, conv_rect);
        if let Some(d) = diag.as_deref_mut() {
            d.global_mean = global_mean;
            d.global_stdev = global_stdev;
        }

        // keep track of the brightest stars (std::set<Peak>: ordered by value, equal values are
        // rejected)
        let mut stars: Vec<Peak> = Vec::with_capacity(TOP_N + 2);

        // find each local maximum
        let srch = 4;
        // A pixel is a local maximum when no pixel of its 9x9 window is greater, i.e. when it
        // equals the window maximum. The row-wise 9-pixel maxima are precomputed; the candidate
        // scan below keeps PHD2's row-major order, which matters for the top-N set.
        let hmax = row_max(&conv, dw, conv_rect, srch);

        let y_first = conv_rect.top() + srch;
        let y_last = conv_rect.bottom() - srch;
        let g_stdev = global_stdev;
        let ds = downsample;
        for y in y_first..=y_last {
            for x in conv_rect.left() + srch..=conv_rect.right() - srch {
                let val = conv[(dw * y + x) as usize];
                if !(val > 0.0f32) || !is_local_max(&hmax, dw, x, y, val, srch) {
                    continue;
                }

                // compare local maximum to mean value of surrounding pixels
                let local = 7;
                let local_rect = IntRect::new(x - local, y - local, 2 * local + 1, 2 * local + 1)
                    .intersect(conv_rect);
                let local_mean = get_mean(&conv, dw, local_rect);

                // this is our measure of star intensity
                let hh = (f64::from(val) - local_mean) / g_stdev;
                if hh < THRESHOLD {
                    continue;
                }

                // coordinates on the original image
                let imgx = x * ds + ds / 2;
                let imgy = y * ds + ds / 2;
                set_insert(
                    &mut stars,
                    Peak {
                        x: imgx,
                        y: imgy,
                        val: hh as f32,
                    },
                );
                if stars.len() > TOP_N {
                    stars.remove(0);
                }
            }
        }

        if let Some(d) = diag.as_deref_mut() {
            for p in &stars {
                d.local_maxima.push((p.x, p.y, p.val));
            }
        }

        // merge stars that are very close into a single star
        {
            let minlimitsq = 5 * 5;
            loop {
                let mut repeat = false;
                let mut a = 0;
                while a < stars.len() && !repeat {
                    for b in a + 1..stars.len() {
                        let dx = stars[a].x - stars[b].x;
                        let dy = stars[a].y - stars[b].y;
                        let d2 = dx * dx + dy * dy;
                        if d2 < minlimitsq {
                            // very close, treat as single star; erase the dimmer one
                            stars.remove(a);
                            repeat = true;
                            break;
                        }
                    }
                    a += 1;
                }
                if !repeat {
                    break;
                }
            }
        }

        // Candidates after merging (used by the crowding penalty of the scoring extension).
        let merged = stars.clone();

        // exclude stars that would fit within a single searchRegion box
        {
            let mut to_erase = std::collections::HashSet::new();
            let extra = 5; // extra safety margin
            let fullw = search_region + extra;
            for a in 0..stars.len() {
                for b in a + 1..stars.len() {
                    let dx = (stars[a].x - stars[b].x).abs();
                    let dy = (stars[a].y - stars[b].y).abs();
                    if dx <= fullw && dy <= fullw {
                        // stars closer than search region, exclude them both
                        // but do not let a very dim star eliminate a very bright star
                        if !(stars[b].val / stars[a].val >= 5.0) {
                            to_erase.insert(a);
                            to_erase.insert(b);
                        }
                    }
                }
            }

            if !to_erase.is_empty() {
                let kept: Vec<Peak> = stars
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !to_erase.contains(i))
                    .map(|(_, p)| *p)
                    .collect();
                stars = kept;
            }
        }

        // exclude stars too close to the edge
        let edge_dist = search_region + extra_edge_allowance;
        stars.retain(|p| {
            !(p.x <= edge_dist
                || p.x >= image.width - edge_dist
                || p.y <= edge_dist
                || p.y >= image.height - edge_dist)
        });

        // brightest first (the reverse iteration order used by all remaining PHD2 loops)
        stars.reverse();

        // Star::Find is deterministic, so each candidate is measured once and the result reused by
        // the saturation probe, the multi-star list and the three selection passes (PHD2 repeats
        // the Find).
        let mode = StarFindMode::Centroid;
        let sat_adu = options.saturation_adu;
        let mut finds: Vec<GuideStar> = Vec::with_capacity(stars.len());
        for p in &stars {
            let mut tmp = GuideStar::default();
            tmp.find(
                image,
                search_region,
                p.x,
                p.y,
                mode,
                options.min_hfd,
                options.max_hfd,
                sat_adu,
            );
            finds.push(tmp);
        }

        // At first I tried running Star::Find on the survivors to find the best star. This had the
        // unfortunate effect of locating hot pixels which the psf convolution so nicely avoids. -ag

        let pedestal = u32::from(image.pedestal);
        // saturation level, including pedestal
        let sat_level: u32 = if sat_adu > 0 {
            // Known saturation level
            u32::from(sat_adu) + pedestal
        } else {
            // try to identify the saturation point; first, find the peak pixel overall
            let max_val = image.pixels.iter().copied().max().unwrap_or(0);

            // next see if any of the stars has a flat-top
            let mut found_saturated = false;
            for tmp in &finds {
                if tmp.was_found() && tmp.last_find_result == StarFindResult::Saturated {
                    // C#: int * uint is long arithmetic
                    if (i64::from(max_val) - i64::from(tmp.peak_value)) * 255 > i64::from(max_val) {
                        // false positive saturation, flat top but below maxVal
                    } else {
                        // a saturated star was found
                        found_saturated = true;
                        break;
                    }
                }
            }

            if found_saturated {
                u32::from(max_val) // includes pedestal
            } else {
                (1u32.wrapping_shl(image.bits_per_pixel as u32))
                    .wrapping_sub(1)
                    .wrapping_add(pedestal)
            }
        };

        let range = sat_level.saturating_sub(pedestal);
        // "near-saturation" threshold at 90% saturation
        let mut t = pedestal.wrapping_add((9u32.wrapping_mul(range)) / 10);
        if t > 65535 {
            t = 65535;
        }
        let sat_thresh = t as u16;

        // scoring extension (own code, KStars idea): penalties per candidate
        let mut penalties = vec![AutoFindPenalty::NONE; stars.len()];
        if options.auto_find_scoring {
            compute_penalties(
                &stars,
                &finds,
                &merged,
                &mut penalties,
                search_region,
                edge_dist,
                image.width,
                image.height,
            );
        }

        if let Some(d) = diag.as_deref_mut() {
            d.saturation_level = sat_level;
            d.saturation_threshold = sat_thresh;
            for (i, s) in stars.iter().enumerate() {
                let f = &finds[i];
                d.candidates.push(AutoFindCandidate {
                    x: s.x,
                    y: s.y,
                    intensity: s.val,
                    find_result: f.last_find_result,
                    snr: f.snr,
                    mass: f.mass,
                    hfd: f.hfd,
                    peak_value: f.peak_value,
                    penalty: penalties[i],
                });
            }
        }

        // Before sifting for the best star, collect all the viable candidates
        let min_snr = options.min_snr;
        if max_stars > 1 {
            for tmp in &finds {
                // We're repeating the find, so we're vulnerable to hot pixels and creation of
                // unwanted duplicates
                if tmp.was_found() && tmp.snr >= min_snr {
                    let duplicate = found_stars
                        .iter()
                        .any(|other| other.position.distance_to(tmp.position) < 25.0);
                    if !duplicate {
                        let gs = GuideStar::from(tmp.star.clone()); // referencePoint = position
                        found_stars.push(gs);
                    }
                }
            }
        }

        // Final star selection - either the only star or the primary one for multi-star mode
        //   pass 1: find brightest star with peak value < 90% saturation AND SNR >= MinSNR
        //       (defaults to 6); this pass will reject saturated and nearly-saturated stars
        //   pass 2: find brightest non-saturated star with SNR >= MinSNR
        //   pass 3: find brightest star, even if saturated or below MinSNR
        for pass in 1..=3 {
            let mut phd2_choice: Option<usize> = None;
            let mut choice: Option<usize> = None;
            for (i, tmp) in finds.iter().enumerate() {
                if !tmp.was_found() {
                    continue;
                }
                if pass == 1 {
                    if tmp.peak_value > sat_thresh {
                        continue; // near-saturated
                    }
                    if tmp.last_find_result == StarFindResult::Saturated || tmp.snr < min_snr {
                        continue;
                    }
                } else if pass == 2
                    && (tmp.last_find_result == StarFindResult::Saturated || tmp.snr < min_snr)
                {
                    continue;
                }

                if phd2_choice.is_none() {
                    phd2_choice = Some(i);
                    if !options.auto_find_scoring || pass == 3 {
                        break;
                    }
                }

                // A preferred primary must also head the multi-star list, otherwise PHD2's list
                // logic would drop all secondaries; keep searching in that case.
                if penalties[i] == AutoFindPenalty::NONE
                    && (max_stars <= 1
                        || found_stars
                            .iter()
                            .any(|g| g.x() == tmp.x() && g.y() == tmp.y()))
                {
                    choice = Some(i);
                    break;
                }
            }

            let Some(phd2_choice) = phd2_choice else {
                continue;
            };
            let choice = choice.unwrap_or(phd2_choice);

            // star accepted
            let primary = &finds[choice];
            let peak = stars[choice];
            if let Some(d) = diag.as_deref_mut() {
                d.pass = pass;
                d.primary_peak = GuidePoint::new(f64::from(peak.x), f64::from(peak.y));
                d.phd2_primary_peak = GuidePoint::new(
                    f64::from(stars[phd2_choice].x),
                    f64::from(stars[phd2_choice].y),
                );
            }

            if max_stars > 1 {
                // Find the chosen star in the list and compute the offsetFromPrimary for all
                // secondary stars
                let mut primary_loc: Option<usize> = None;
                let primary_ref = GuidePoint::new(f64::from(peak.x), f64::from(peak.y));
                for (k, gs) in found_stars.iter_mut().enumerate() {
                    if gs.x() == primary.x() && gs.y() == primary.y() {
                        primary_loc = Some(k);
                    } else {
                        gs.offset_from_primary = gs.reference_point - primary_ref;
                    }
                }

                if let Some(loc) = primary_loc {
                    // Delete saturated stars ahead of chosen star, likely saturated or otherwise
                    // flawed
                    found_stars.drain(..loc);
                    // Prune total list size to match maxStars parameter
                    found_stars.truncate(max_stars as usize);
                } else {
                    // Secondary stars are presumably degraded, just put primary star at head of
                    // list
                    found_stars.clear();
                    found_stars.push(GuideStar::from(primary.star.clone()));
                }
            } else {
                found_stars.push(GuideStar::from(primary.star.clone()));
            }

            return found_stars;
        }

        // no star found
        found_stars.clear();
        found_stars
    }
}

#[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
fn compute_penalties(
    stars: &[Peak],
    finds: &[GuideStar],
    merged: &[Peak],
    penalties: &mut [AutoFindPenalty],
    search_region: i32,
    edge_dist: i32,
    width: i32,
    height: i32,
) {
    // hot-pixel like: lowest HFD quartile and clearly below the median HFD of the found candidates
    let mut hfds: Vec<f64> = Vec::new();
    for f in finds {
        if f.was_found() {
            hfds.push(f.hfd);
        }
    }
    let mut q1 = f64::NEG_INFINITY;
    let mut median = 0.0;
    if hfds.len() >= 4 {
        hfds.sort_by(f64::total_cmp);
        q1 = hfds[(hfds.len() - 1) / 4];
        median = hfds[hfds.len() / 2];
    }

    let box_ = search_region + 5;
    let edge2 = edge_dist + search_region;
    for (i, s) in stars.iter().enumerate() {
        let mut p = AutoFindPenalty::NONE;
        if finds[i].was_found() && finds[i].hfd <= q1 && finds[i].hfd < 0.8 * median {
            p |= AutoFindPenalty::LOW_HFD;
        }

        for o in merged {
            if o.x == s.x && o.y == s.y {
                continue;
            }
            if (o.x - s.x).abs() <= box_ && (o.y - s.y).abs() <= box_ && o.val >= 0.1f32 * s.val {
                p |= AutoFindPenalty::CROWDED;
                break;
            }
        }

        if s.x <= edge2 || s.x >= width - edge2 || s.y <= edge2 || s.y >= height - edge2 {
            p |= AutoFindPenalty::NEAR_EDGE;
        }
        penalties[i] = p;
    }
}

// std::set<Peak>::insert with ordering by value: equal values are not inserted
fn set_insert(set: &mut Vec<Peak>, p: Peak) {
    let mut lo = 0usize;
    let mut hi = set.len();
    while lo < hi {
        let mid = usize::midpoint(lo, hi);
        if set[mid].val < p.val {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }

    #[allow(
        clippy::neg_cmp_op_on_partial_ord,
        reason = "std::set equivalence test of the source"
    )]
    if lo < set.len() && !(p.val < set[lo].val) {
        return; // equivalent element exists
    }
    set.insert(lo, p);
}

// hmax[y*dw + x] = max(conv[y, x-srch .. x+srch]) for the rows of convRect and the candidate columns
fn row_max(conv: &[f32], dw: i32, conv_rect: IntRect, srch: i32) -> Vec<f32> {
    let mut hmax = vec![0.0f32; conv.len()];
    let x0 = conv_rect.left() + srch;
    let x1 = conv_rect.right() - srch;
    if x1 < x0 {
        return hmax;
    }
    for y in conv_rect.top()..=conv_rect.bottom() {
        let row = y * dw;
        for x in x0..=x1 {
            let mut m = conv[(row + x - srch) as usize];
            for i in -srch + 1..=srch {
                let v = conv[(row + x + i) as usize];
                if v > m {
                    m = v;
                }
            }
            hmax[(row + x) as usize] = m;
        }
    }
    hmax
}

// true when no pixel in the (2*srch+1)^2 window is greater than val (val itself is part of the window)
fn is_local_max(hmax: &[f32], dw: i32, x: i32, y: i32, val: f32, srch: i32) -> bool {
    for j in -srch..=srch {
        if hmax[(dw * (y + j) + x) as usize] > val {
            return false;
        }
    }
    true
}

// The mean part of GetStats: PHD2 computes mean = sum / count with the same row-major double
// accumulation, so skipping the (unused) Welford variance gives a bit-identical mean.
fn get_mean(img: &[f32], width: i32, win: IntRect) -> f64 {
    let mut sum = 0.0f64;
    let mut p0 = win.top() * width + win.left();
    for _ in 0..win.height {
        let end = p0 + win.width;
        for p in p0..end {
            sum += f64::from(img[p as usize]);
        }
        p0 += width;
    }
    sum / (f64::from(win.width) * f64::from(win.height))
}

fn get_stats(img: &[f32], width: i32, win: IntRect) -> (f64, f64) {
    // Determine the mean and standard deviation
    let mut sum = 0.0f64;
    let mut a = 0.0f64;
    let mut q = 0.0f64;
    let mut k = 1.0f64;
    let mut km1 = 0.0f64;

    let mut p0 = win.top() * width + win.left();
    for _ in 0..win.height {
        let end = p0 + win.width;
        for p in p0..end {
            let x = f64::from(img[p as usize]);
            sum += x;
            let a0 = a;
            a += (x - a) / k;
            q += (x - a0) * (x - a);
            km1 = k;
            k += 1.0;
        }
        p0 += width;
    }

    (sum / km1, (q / km1).sqrt())
}

fn downsample_image(src: &[f32], width: i32, height: i32, downsample: i32) -> (Vec<f32>, i32, i32) {
    let dw = width / downsample;
    let dh = height / downsample;
    let mut dst = vec![0.0f32; (dw * dh).max(0) as usize];
    let d2 = (downsample * downsample) as f32;
    for yy in 0..dh {
        for xx in 0..dw {
            let mut sum = 0.0f32;
            for j in 0..downsample {
                for i in 0..downsample {
                    sum += src[((yy * downsample + j) * width + xx * downsample + i) as usize];
                }
            }
            dst[(yy * dw + xx) as usize] = sum / d2;
        }
    }
    (dst, dw, dh)
}

//                      A      B1     B2    C1     C2    C3     D1     D2     D3
const PSF: [f64; 9] = [
    0.906, 0.584, 0.365, 0.117, 0.049, -0.05, -0.064, -0.074, -0.094,
];

fn psf_conv(src: &[f32], width: i32, height: i32) -> Vec<f32> {
    let mut dst = vec![0.0f32; (width * height).max(0) as usize];
    let psf_size = 4;
    if height - psf_size > psf_size {
        for y in psf_size..height - psf_size {
            psf_conv_row(&mut dst, src, width, y);
        }
    }
    dst
}

/* PSF Grid is:
D3 D3 D3 D3 D3 D3 D3 D3 D3
D3 D3 D3 D2 D1 D2 D3 D3 D3
D3 D3 C3 C2 C1 C2 C3 D3 D3
D3 D2 C2 B2 B1 B2 C2 D2 D3
D3 D1 C1 B1 A  B1 C1 D1 D3
D3 D2 C2 B2 B1 B2 C2 D2 D3
D3 D3 C3 C2 C1 C2 C3 D3 D3
D3 D3 D3 D2 D1 D2 D3 D3 D3
D3 D3 D3 D3 D3 D3 D3 D3 D3
*/
fn psf_conv_row(dst: &mut [f32], src: &[f32], width: i32, y: i32) {
    let psf_size = 4;
    let [p0, p1, p2, p3, p4, p5, p6, p7, p8] = PSF;
    let w = width as isize;
    for x in psf_size..width - psf_size {
        let c = (width * y + x) as isize;
        let at = |i: isize| src[i as usize];
        let (m1, m2, m3, m4) = (c - w, c - 2 * w, c - 3 * w, c - 4 * w);
        let (q1, q2, q3, q4) = (c + w, c + 2 * w, c + 3 * w, c + 4 * w);

        // Float additions in exactly the order of PHD2 psf_conv so the result is bit-identical.
        let a = at(c);
        let b1 = at(m1) + at(q1) + at(c + 1) + at(c - 1);
        let b2 = at(m1 - 1) + at(m1 + 1) + at(q1 - 1) + at(q1 + 1);
        let c1 = at(m2) + at(c - 2) + at(c + 2) + at(q2);
        let c2 = at(m2 - 1)
            + at(m2 + 1)
            + at(m1 - 2)
            + at(m1 + 2)
            + at(q1 - 2)
            + at(q1 + 2)
            + at(q2 - 1)
            + at(q2 + 1);
        let c3 = at(m2 - 2) + at(m2 + 2) + at(q2 - 2) + at(q2 + 2);
        let d1 = at(m3) + at(c - 3) + at(c + 3) + at(q3);
        let d2 = at(m3 - 1)
            + at(m3 + 1)
            + at(m1 - 3)
            + at(m1 + 3)
            + at(q1 - 3)
            + at(q1 + 3)
            + at(q3 - 1)
            + at(q3 + 1);
        let mut d3 = at(m2 - 4)
            + at(m2 - 3)
            + at(m2 + 3)
            + at(m2 + 4)
            + at(m1 - 4)
            + at(m1 + 4)
            + at(c - 4)
            + at(c + 4)
            + at(q1 - 4)
            + at(q1 + 4)
            + at(q2 - 4)
            + at(q2 - 3)
            + at(q2 + 3)
            + at(q2 + 4);

        for i in -4..5 {
            d3 += at(m4 + i);
        }
        for i in -4..-1 {
            d3 += at(m3 + i);
        }
        for i in 2..5 {
            d3 += at(m3 + i);
        }
        for i in -4..-1 {
            d3 += at(q3 + i);
        }
        for i in 2..5 {
            d3 += at(q3 + i);
        }
        for i in -4..5 {
            d3 += at(q4 + i);
        }

        let mean = f64::from(a + b1 + b2 + c1 + c2 + c3 + d1 + d2 + d3) / 81.0;
        let psf_fit = p0 * (f64::from(a) - mean)
            + p1 * (f64::from(b1) - 4.0 * mean)
            + p2 * (f64::from(b2) - 4.0 * mean)
            + p3 * (f64::from(c1) - 4.0 * mean)
            + p4 * (f64::from(c2) - 8.0 * mean)
            + p5 * (f64::from(c3) - 4.0 * mean)
            + p6 * (f64::from(d1) - 4.0 * mean)
            + p7 * (f64::from(d2) - 8.0 * mean)
            + p8 * (f64::from(d3) - 44.0 * mean);

        dst[(width * y + x) as usize] = psf_fit as f32;
    }
}
