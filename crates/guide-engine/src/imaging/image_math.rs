// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Imaging/ImageMath.cs (PHD2 src/image_math.cpp, src/image_math.h, src/usImage.cpp, src/camera.cpp a6c02722)

//! Pixel-level image helpers ported from PHD2's `image_math.cpp`: small fixed-size medians, the 3x3
//! median filter ([`median3`]), the sliding 2x2 mean ([`quick_l_recon`]), the neighbour median used
//! for defect correction, software binning, selection helpers and a histogram median filter.
//!
//! The C# code filters large frames on several threads; the result is identical to the sequential
//! computation (each output row depends only on the source), so this port runs sequentially.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "pixel index arithmetic: coordinates are validated non-negative like in the C# source"
)]

use crate::core::guide_frame::GuideFrame;
use crate::core::int_rect::IntRect;

/// Min / max / median ADU of a frame region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameStats {
    /// Minimum.
    pub min: u16,
    /// Maximum.
    pub max: u16,
    /// Median (element n/2 of the sorted values).
    pub median: u16,
}

/// Image statistics used by the defect map builder (PHD2 `ImageStats`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ImageStats {
    /// Mean.
    pub mean: f64,
    /// Standard deviation.
    pub stdev: f64,
    /// Median.
    pub median: u16,
    /// Median absolute deviation.
    pub mad: u16,
}

#[inline]
fn swap(a: &mut u16, b: &mut u16) {
    std::mem::swap(a, b);
}

/// Median of nine values (PHD2 `Median9`).
#[must_use]
#[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
pub fn median9(
    a0: u16,
    a1: u16,
    a2: u16,
    a3: u16,
    a4: u16,
    a5: u16,
    a6: u16,
    a7: u16,
    a8: u16,
) -> u16 {
    let (mut l0, mut l1, mut l2, mut l3, mut l4) = (a0, a1, a2, a3, a4);
    for mut x in [a5, a6, a7, a8] {
        if x < l0 {
            swap(&mut x, &mut l0);
        }
        if x < l1 {
            swap(&mut x, &mut l1);
        }
        if x < l2 {
            swap(&mut x, &mut l2);
        }
        if x < l3 {
            swap(&mut x, &mut l3);
        }
        if x < l4 {
            swap(&mut x, &mut l4);
        }
    }
    if l1 > l0 {
        l0 = l1;
    }
    if l2 > l0 {
        l0 = l2;
    }
    if l3 > l0 {
        l0 = l3;
    }
    if l4 > l0 {
        l0 = l4;
    }
    l0
}

/// Median of eight values: the average of the two middle values (PHD2 `Median8`).
///
/// # Panics
/// When `l` holds fewer than eight values.
#[must_use]
pub fn median8(l: &[u16]) -> u16 {
    let (mut l0, mut l1, mut l2, mut l3, mut l4) = (l[0], l[1], l[2], l[3], l[4]);
    for mut x in [l[5], l[6], l[7]] {
        if x < l0 {
            swap(&mut x, &mut l0);
        }
        if x < l1 {
            swap(&mut x, &mut l1);
        }
        if x < l2 {
            swap(&mut x, &mut l2);
        }
        if x < l3 {
            swap(&mut x, &mut l3);
        }
        if x < l4 {
            swap(&mut x, &mut l4);
        }
    }
    if l2 > l0 {
        swap(&mut l2, &mut l0);
    }
    if l2 > l1 {
        swap(&mut l2, &mut l1);
    }
    if l3 > l0 {
        swap(&mut l3, &mut l0);
    }
    if l3 > l1 {
        swap(&mut l3, &mut l1);
    }
    if l4 > l0 {
        swap(&mut l4, &mut l0);
    }
    if l4 > l1 {
        swap(&mut l4, &mut l1);
    }
    u32::midpoint(u32::from(l0), u32::from(l1)) as u16
}

/// Median of six values: the average of the two middle values (PHD2 `Median6`).
#[must_use]
pub fn median6(a0: u16, a1: u16, a2: u16, a3: u16, a4: u16, a5: u16) -> u16 {
    let (mut l0, mut l1, mut l2, mut l3) = (a0, a1, a2, a3);
    for mut x in [a4, a5] {
        if x < l0 {
            swap(&mut x, &mut l0);
        }
        if x < l1 {
            swap(&mut x, &mut l1);
        }
        if x < l2 {
            swap(&mut x, &mut l2);
        }
        if x < l3 {
            swap(&mut x, &mut l3);
        }
    }
    if l2 > l0 {
        swap(&mut l2, &mut l0);
    }
    if l2 > l1 {
        swap(&mut l2, &mut l1);
    }
    if l3 > l0 {
        swap(&mut l3, &mut l0);
    }
    if l3 > l1 {
        swap(&mut l3, &mut l1);
    }
    u32::midpoint(u32::from(l0), u32::from(l1)) as u16
}

/// Median of five values (PHD2 `Median5`).
#[must_use]
pub fn median5(a0: u16, a1: u16, a2: u16, a3: u16, a4: u16) -> u16 {
    let (mut l0, mut l1, mut l2) = (a0, a1, a2);
    for mut x in [a3, a4] {
        if x < l0 {
            swap(&mut x, &mut l0);
        }
        if x < l1 {
            swap(&mut x, &mut l1);
        }
        if x < l2 {
            swap(&mut x, &mut l2);
        }
    }
    if l1 > l0 {
        l0 = l1;
    }
    if l2 > l0 {
        l0 = l2;
    }
    l0
}

/// Median of four values: the average of the two middle values (PHD2 `Median4`).
#[must_use]
pub fn median4(a0: u16, a1: u16, a2: u16, a3: u16) -> u16 {
    let (mut l0, mut l1, mut l2) = (a0, a1, a2);
    let mut x = a3;
    if x < l0 {
        swap(&mut x, &mut l0);
    }
    if x < l1 {
        swap(&mut x, &mut l1);
    }
    if x < l2 {
        swap(&mut x, &mut l2);
    }
    if l2 > l0 {
        swap(&mut l2, &mut l0);
    }
    if l2 > l1 {
        swap(&mut l2, &mut l1);
    }
    u32::midpoint(u32::from(l0), u32::from(l1)) as u16
}

/// Median of three values (C# `Median3Values`).
#[must_use]
pub fn median3_values(a0: u16, a1: u16, a2: u16) -> u16 {
    let (mut l0, mut l1, mut l2) = (a0, a1, a2);
    if l2 < l0 {
        swap(&mut l2, &mut l0);
    }
    if l2 < l1 {
        swap(&mut l2, &mut l1);
    }
    if l1 > l0 {
        l0 = l1;
    }
    l0
}

/// 3x3 median filter of `rect` from `src` into `dst` (both row-major with row length `width`).
/// Border pixels use the median of the available neighbours (4 or 6 values), as in PHD2. Pixels
/// outside `rect` are not written.
pub fn median3_rect(dst: &mut [u16], src: &[u16], width: i32, rect: IntRect) {
    // Deviation from PHD2: PHD2 reads out of bounds for regions narrower than 2 px; we copy instead.
    if rect.width < 2 || rect.height < 2 {
        for y in rect.top()..=rect.bottom() {
            let o = (y * width + rect.x) as usize;
            let n = rect.width.max(0) as usize;
            dst[o..o + n].copy_from_slice(&src[o..o + n]);
        }
        return;
    }
    for y in 0..rect.height {
        median3_row(dst, src, width, rect, y);
    }
}

fn median3_row(dst: &mut [u16], src: &[u16], width: i32, rect: IntRect, y: i32) {
    let (rx, ry, rw, rh) = (rect.x, rect.y, rect.width, rect.height);
    let w = width as usize;
    let rwu = rw as usize;
    let cur = ((ry + y) * width + rx) as usize;
    let mut d = cur;
    if y == 0 || y == rh - 1 {
        // top row pairs with the row below, bottom row with the row above
        let (r0, r1) = if y == 0 {
            (cur, cur + w)
        } else {
            (cur - w, cur)
        };
        dst[d] = median4(src[r0], src[r0 + 1], src[r1], src[r1 + 1]);
        d += 1;
        for x in 1..=rwu - 2 {
            dst[d] = median6(
                src[r0 + x - 1],
                src[r0 + x],
                src[r0 + x + 1],
                src[r1 + x - 1],
                src[r1 + x],
                src[r1 + x + 1],
            );
            d += 1;
        }
        dst[d] = median4(
            src[r0 + rwu - 2],
            src[r0 + rwu - 1],
            src[r1 + rwu - 2],
            src[r1 + rwu - 1],
        );
        return;
    }
    let u = cur - w;
    let c = cur;
    let b = cur + w;
    dst[d] = median6(src[u], src[u + 1], src[c], src[c + 1], src[b], src[b + 1]);
    d += 1;
    for x in 1..=rwu - 2 {
        dst[d] = median9(
            src[u + x - 1],
            src[u + x],
            src[u + x + 1],
            src[c + x - 1],
            src[c + x],
            src[c + x + 1],
            src[b + x - 1],
            src[b + x],
            src[b + x + 1],
        );
        d += 1;
    }
    dst[d] = median6(
        src[u + rwu - 2],
        src[u + rwu - 1],
        src[c + rwu - 2],
        src[c + rwu - 1],
        src[b + rwu - 2],
        src[b + rwu - 1],
    );
}

/// In-place 3x3 median filter (PHD2 `Median3(usImage&)`). With a subframe only the subframe is
/// filtered and, as in PHD2, all pixels outside it are cleared to 0.
///
/// `scratch` is an optional reusable buffer of at least `width * height` elements.
pub fn median3(img: &mut GuideFrame, scratch: Option<&mut Vec<u16>>) {
    let n = img.pixels.len();
    let mut local = Vec::new();
    let tmp = ensure_scratch(scratch, &mut local, n);
    if img.subframe.is_empty() {
        let rect = IntRect::new(0, 0, img.width, img.height);
        median3_rect(tmp, &img.pixels, img.width, rect);
    } else {
        tmp[..n].fill(0);
        median3_rect(tmp, &img.pixels, img.width, img.subframe);
    }
    img.pixels.copy_from_slice(&tmp[..n]);
}

/// In-place sliding 2x2 mean ("2x2 mean" noise reduction, PHD2 `QuickLRecon`). With a subframe only
/// the subframe is processed and pixels outside it are cleared to 0, as in PHD2.
pub fn quick_l_recon(img: &mut GuideFrame, scratch: Option<&mut Vec<u16>>) {
    let w = img.width as usize;
    let n = img.pixels.len();
    let mut local = Vec::new();
    let tmp = ensure_scratch(scratch, &mut local, n);
    let (rx, ry, rw, rh);
    if img.subframe.is_empty() {
        rx = 0usize;
        ry = 0usize;
        rw = img.width as usize;
        rh = img.height as usize;
    } else {
        rx = img.subframe.x as usize;
        ry = img.subframe.y as usize;
        rw = img.subframe.width.max(0) as usize;
        rh = img.subframe.height.max(0) as usize;
        tmp[..n].fill(0);
    }
    if rw < 1 || rh < 1 {
        return;
    }
    let src = &img.pixels;
    for y in 0..rh.saturating_sub(1) {
        let mut d = (ry + y) * w + rx;
        let r0 = (ry + y) * w + rx;
        let r1 = r0 + w;
        for x in 0..rw.saturating_sub(1) {
            let mut t = u32::from(src[r0 + x]);
            t += u32::from(src[r0 + x + 1]);
            t += u32::from(src[r1 + x]);
            t += u32::from(src[r1 + x + 1]);
            tmp[d] = (t >> 2) as u16;
            d += 1;
        }
        // last col
        let mut t = u32::from(src[r0 + rw - 1]);
        t += u32::from(src[r1 + rw - 1]);
        tmp[d] = (t >> 1) as u16;
    }
    // last row
    let lr = (ry + rh - 1) * w + rx;
    let mut d = lr;
    for x in 0..rw.saturating_sub(1) {
        let mut t = u32::from(src[lr + x]);
        t += u32::from(src[lr + x + 1]);
        tmp[d] = (t >> 1) as u16;
        d += 1;
    }
    // bottom-right pixel
    tmp[d] = src[lr + rw - 1];
    img.pixels.copy_from_slice(&tmp[..n]);
}

/// Median of the (up to 8) pixels bordering `(x, y)` (PHD2 `MedianBorderingPixels`).
#[must_use]
pub fn median_bordering_pixels(img: &GuideFrame, x: i32, y: i32) -> u16 {
    median_bordering_pixels_raw(&img.pixels, img.width, img.height, x, y)
}

/// [`median_bordering_pixels`] on a raw pixel buffer.
#[must_use]
pub fn median_bordering_pixels_raw(p: &[u16], xsize: i32, ysize: i32, x: i32, y: i32) -> u16 {
    let at = |xx: i32, yy: i32| p[(xx + yy * xsize) as usize];
    if x > 0 && y > 0 && x < xsize - 1 && y < ysize - 1 {
        let a = [
            at(x - 1, y - 1),
            at(x, y - 1),
            at(x + 1, y - 1),
            at(x - 1, y),
            at(x + 1, y),
            at(x - 1, y + 1),
            at(x, y + 1),
            at(x + 1, y + 1),
        ];
        return median8(&a);
    }
    if x == 0 && y > 0 && y < ysize - 1 {
        // left edge
        return median5(
            at(x, y - 1),
            at(x, y + 1),
            at(x + 1, y - 1),
            at(x + 1, y),
            at(x + 1, y + 1),
        );
    }
    if x == xsize - 1 && y > 0 && y < ysize - 1 {
        // right edge
        return median5(
            at(x, y - 1),
            at(x, y + 1),
            at(x - 1, y - 1),
            at(x - 1, y),
            at(x - 1, y + 1),
        );
    }
    if y == 0 && x > 0 && x < xsize - 1 {
        return median5(
            at(x - 1, y),
            at(x - 1, y + 1),
            at(x, y + 1),
            at(x + 1, y),
            at(x + 1, y + 1),
        );
    }
    if y == ysize - 1 && x > 0 && x < xsize - 1 {
        return median5(
            at(x - 1, y),
            at(x - 1, y - 1),
            at(x, y - 1),
            at(x + 1, y),
            at(x + 1, y - 1),
        );
    }
    if x == 0 && y == 0 {
        return median3_values(at(x + 1, y), at(x, y + 1), at(x + 1, y + 1));
    }
    if x == 0 && y == ysize - 1 {
        return median3_values(at(x + 1, y), at(x, y - 1), at(x + 1, y - 1));
    }
    if x == xsize - 1 && y == ysize - 1 {
        return median3_values(at(x - 1, y), at(x, y - 1), at(x - 1, y - 1));
    }
    if x == xsize - 1 && y == 0 {
        return median3_values(at(x - 1, y), at(x, y + 1), at(x - 1, y + 1));
    }
    0 // unreachable for valid coordinates (1-pixel wide images)
}

/// Software binning (PHD2 `BinPixels`): each output pixel is the integer average of a
/// `binning` x `binning` block. Supported factors 2, 3, 4. The destination is `(w/b) x (h/b)`.
///
/// # Panics
/// When `binning` is outside 2..=4 (C# `ArgumentOutOfRangeException`).
pub fn bin_pixels(dst: &mut [u16], src: &[u16], src_width: i32, src_height: i32, binning: i32) {
    assert!((2..=4).contains(&binning), "binning must be 2..=4");
    // Deviation from PHD2: PHD2 iterates the full (even) source size for 2x/4x and would read past
    // the last row/column for sizes not divisible by the factor; we only emit whole blocks, which is
    // identical for divisible sizes and matches the destination size used by GuideCamera::Capture.
    let dw = src_width / binning;
    let dh = src_height / binning;
    let n = (binning * binning) as u32;
    let mut k = 0usize;
    for yy in 0..dh {
        for xx in 0..dw {
            let mut sum = 0u32;
            let sy = yy * binning;
            let sx = xx * binning;
            for j in 0..binning {
                let row = ((sy + j) * src_width + sx) as usize;
                for i in 0..binning as usize {
                    sum += u32::from(src[row + i]);
                }
            }
            dst[k] = (sum / n) as u16;
            k += 1;
        }
    }
}

/// Returns a software-binned copy of `src` (as PHD2 `GuideCamera::Capture` does after dark
/// subtraction): size, subframe and `binning` are scaled.
#[must_use]
pub fn software_bin(src: &GuideFrame, binning: i32) -> GuideFrame {
    if binning == 1 {
        return src.clone();
    }
    let dw = src.width / binning;
    let dh = src.height / binning;
    let mut dst = GuideFrame::new(dw, dh);
    dst.pedestal = src.pedestal;
    dst.bits_per_pixel = src.bits_per_pixel;
    dst.binning = src.binning * binning;
    dst.exposure_ms = src.exposure_ms;
    dst.start_time = src.start_time;
    dst.frame_number = src.frame_number;
    bin_pixels(&mut dst.pixels, &src.pixels, src.width, src.height, binning);
    if !src.subframe.is_empty() {
        // binned_rect from camera.cpp
        dst.subframe = IntRect::new(
            src.subframe.x / binning,
            src.subframe.y / binning,
            src.subframe.width / binning,
            src.subframe.height / binning,
        );
    }
    dst
}

/// Rearranges `values` so that the element at `k` is the one that would be there after sorting
/// (`std::nth_element` semantics) and returns it.
///
/// # Panics
/// When `k` is out of range.
pub fn nth_element<T: Ord + Copy>(values: &mut [T], k: usize) -> T {
    assert!(k < values.len(), "k out of range");
    let mut lo: isize = 0;
    let mut hi: isize = values.len() as isize - 1;
    let k = k as isize;
    while hi > lo {
        // median of three pivot
        let mid = lo + ((hi - lo) >> 1);
        let (l, m, h) = (lo as usize, mid as usize, hi as usize);
        if values[m] < values[l] {
            values.swap(m, l);
        }
        if values[h] < values[l] {
            values.swap(h, l);
        }
        if values[h] < values[m] {
            values.swap(h, m);
        }
        let pivot = values[m];
        let (mut i, mut j) = (lo, hi);
        while i <= j {
            while values[i as usize] < pivot {
                i += 1;
            }
            while pivot < values[j as usize] {
                j -= 1;
            }
            if i <= j {
                values.swap(i as usize, j as usize);
                i += 1;
                j -= 1;
            }
        }
        if k <= j {
            hi = j;
        } else if k >= i {
            lo = i;
        } else {
            break;
        }
    }
    values[k as usize]
}

/// Median as PHD2 computes it: the element at index `n / 2` of the sorted values (upper median).
///
/// # Panics
/// When `values` is empty.
pub fn median<T: Ord + Copy>(values: &mut [T]) -> T {
    let k = values.len() / 2;
    nth_element(values, k)
}

/// Median ADU of `roi` (PHD2 `median_value_in_roi`).
#[must_use]
pub fn median_value_in_roi(data: &[u16], width: i32, roi: IntRect) -> u16 {
    histogram_stats(data, width, roi).median
}

/// Min, max and median (element `n / 2` of the sorted values) of a region using a histogram, like
/// PHD2's `HistogramBuilder` in `usImage::CalcStats`.
#[must_use]
pub fn histogram_stats(data: &[u16], width: i32, roi: IntRect) -> FrameStats {
    if roi.is_empty() {
        return FrameStats::default();
    }
    let mut histo = vec![0i32; 65536];
    let (mut min, mut max) = (u16::MAX, 0u16);
    for y in roi.top()..=roi.bottom() {
        let row = (y * width) as usize;
        for x in roi.left()..=roi.right() {
            let v = data[row + x as usize];
            histo[usize::from(v)] += 1;
            if v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
        }
    }
    let count = roi.width * roi.height;
    let mut left = count / 2;
    let mut median = max;
    for i in min..max {
        let h = histo[usize::from(i)];
        if h > left {
            median = i;
            break;
        }
        left -= h;
    }
    FrameStats { min, max, median }
}

/// Min/max/median of the valid region of a frame.
#[must_use]
pub fn compute_stats(frame: &GuideFrame) -> FrameStats {
    histogram_stats(&frame.pixels, frame.width, frame.valid_rect())
}

/// Mean, standard deviation, median and MAD of a region (PHD2 `image_math.cpp` `GetImageStats`).
#[must_use]
pub fn get_image_stats(img: &GuideFrame, win: IntRect) -> ImageStats {
    let n = (win.width * win.height) as usize;
    let mut tmp = vec![0u16; n];
    let (mut a, mut q, mut k, mut km1) = (0.0f64, 0.0f64, 1.0f64, 0.0f64);
    let mut t = 0usize;
    for y in win.top()..=win.bottom() {
        let row = (y * img.width) as usize;
        for x in win.left()..=win.right() {
            let p = img.pixels[row + x as usize];
            tmp[t] = p;
            t += 1;
            let xv = f64::from(p);
            let a0 = a;
            a += (xv - a) / k;
            q += (xv - a0) * (xv - a);
            km1 = k;
            k += 1.0;
        }
    }
    let mean = a;
    let stdev = (q / km1).sqrt();
    let median = nth_element(&mut tmp, n / 2);
    for v in &mut tmp {
        *v = (i32::from(*v) - i32::from(median)).unsigned_abs() as u16;
    }
    let mad = nth_element(&mut tmp, n / 2);
    ImageStats {
        mean,
        stdev,
        median,
        mad,
    }
}

/// Square median filter of half-width `half_width` (window `2 * half_width + 1`) using a two
/// level histogram, exact port of PHD2's `MedianFilter` (`image_math.cpp`).
#[must_use]
pub fn median_filter(src: &GuideFrame, half_width: i32) -> GuideFrame {
    let width = src.width;
    let height = src.height;
    let mut dst = GuideFrame::new(width, height);
    let s = &src.pixels;
    let d = &mut dst.pixels;
    // The C# histograms are `ushort[]`; counts wrap like unchecked ushort arithmetic.
    let mut histo1 = vec![0u16; 256];
    let mut histo2 = vec![0u16; 65536];
    for y in 0..height {
        let mut di = (y * width) as usize;
        let top = (y - half_width).max(0);
        let bot = (y + half_width).min(height - 1);
        let mut left = 0;
        let mut right = half_width;
        histo1.fill(0);
        histo2.fill(0);
        for j in top..=bot {
            let p = (j * width + left) as usize;
            let n_cols = (right - left + 1).max(0) as usize;
            for &v in &s[p..p + n_cols] {
                histo1[usize::from(v >> 8)] = histo1[usize::from(v >> 8)].wrapping_add(1);
                histo2[usize::from(v)] = histo2[usize::from(v)].wrapping_add(1);
            }
        }
        let mut n = ((right - left + 1) * (bot - top + 1)) as u32;
        d[di] = histo_median(&histo1, &histo2, n as i32);
        di += 1;
        for i in 1..width {
            left = (i - half_width).max(0);
            right = (i + half_width).min(width - 1);
            if left > 0 {
                let mut p = (top * width + left - 1) as usize;
                for _ in top..=bot {
                    let v = s[p];
                    histo1[usize::from(v >> 8)] = histo1[usize::from(v >> 8)].wrapping_sub(1);
                    histo2[usize::from(v)] = histo2[usize::from(v)].wrapping_sub(1);
                    p += width as usize;
                }
                n = n.wrapping_sub((bot - top + 1) as u32);
            }
            if i + half_width < width {
                let mut p = (top * width + right) as usize;
                for _ in top..=bot {
                    let v = s[p];
                    histo1[usize::from(v >> 8)] = histo1[usize::from(v >> 8)].wrapping_add(1);
                    histo2[usize::from(v)] = histo2[usize::from(v)].wrapping_add(1);
                    p += width as usize;
                }
                n = n.wrapping_add((bot - top + 1) as u32);
            }
            d[di] = histo_median(&histo1, &histo2, n as i32);
            di += 1;
        }
    }
    dst
}

fn histo_median(histo1: &[u16], histo2: &[u16], mut n: i32) -> u16 {
    n /= 2;
    let mut i: u32 = 0;
    while i < 256 {
        if i32::from(histo1[i as usize]) > n {
            break;
        }
        n -= i32::from(histo1[i as usize]);
        i += 1;
    }
    i <<= 8;
    while i < 65536 {
        if i32::from(histo2[i as usize]) > n {
            break;
        }
        n -= i32::from(histo2[i as usize]);
        i += 1;
    }
    i as u16
}

/// Returns `scratch` when it is large enough, else `local` grown to `length`.
fn ensure_scratch<'a>(
    scratch: Option<&'a mut Vec<u16>>,
    local: &'a mut Vec<u16>,
    length: usize,
) -> &'a mut [u16] {
    match scratch {
        Some(s) if s.len() >= length => s.as_mut_slice(),
        _ => {
            local.resize(length, 0);
            local.as_mut_slice()
        }
    }
}
