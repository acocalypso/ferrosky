// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/Utility/HotpixelFiltering.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/Utility/CvImageUtility.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus.Tests/Utility/HotpixelFilteringTests.cs
// Copyright (c) 2021-2026 George Hilios

//! Hot pixel removal at full resolution, followed by the optional 2x2 binning.

use rayon::prelude::*;
use std::ops::Range;

/// How the neighbours of a pixel are chosen for the hot pixel test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Layout {
    /// Every pixel sees the same light: median of the 3x3 block.
    Mono,
    /// 2x2 colour filter: median of the pixel and the nearest four diagonal pixels of its colour.
    Mosaic {
        /// Parity of `x + y` of the green pixels, when they lie on a diagonal.
        green: Option<usize>,
    },
}

/// Replaces pixels that differ from the median of their neighbours by more than `threshold`.
/// With `bin` the result is averaged in 2x2 blocks; an incomplete last row or column is dropped.
pub(super) fn prepare(
    pixels: &[u16],
    width: usize,
    layout: Layout,
    threshold: u16,
    bin: bool,
) -> Vec<u16> {
    let height = pixels.len() / width;
    let row = |y: isize| {
        let y = y.clamp(0, height as isize - 1) as usize;
        &pixels[y * width..(y + 1) * width]
    };
    let clean = |y: usize, out: &mut [u16]| {
        let y = y as isize;
        let rows = Rows {
            row: row(y),
            near: [row(y - 1), row(y + 1)],
            far: [row(y - 2), row(y + 2)],
            outer: [row(y - 3), row(y + 3)],
        };
        match layout {
            Layout::Mono => mono_row(&rows, threshold, out),
            Layout::Mosaic { green } => {
                let green = green.map(|green| (y as usize + green) % 2);
                mosaic_row(&rows, green, threshold, out);
            }
        }
    };
    if !bin {
        let mut out = vec![0; pixels.len()];
        out.par_chunks_exact_mut(width)
            .enumerate()
            .for_each(|(y, out)| clean(y, out));
        return out;
    }
    let half = width / 2;
    let mut out = vec![0; half * (height / 2)];
    out.par_chunks_exact_mut(half).enumerate().for_each_init(
        || vec![0; 2 * width],
        |rows, (y, out)| {
            let (upper, lower) = rows.split_at_mut(width);
            clean(2 * y, upper);
            clean(2 * y + 1, lower);
            bin_row(upper, lower, out);
        },
    );
    out
}

#[multiversion::multiversion(targets("x86_64+avx2", "x86_64+sse4.1"))]
fn bin_row(upper: &[u16], lower: &[u16], out: &mut [u16]) {
    let pairs = upper
        .as_chunks::<2>()
        .0
        .iter()
        .zip(lower.as_chunks::<2>().0);
    for (out, (a, b)) in out.iter_mut().zip(pairs) {
        let sum = u32::from(a[0]) + u32::from(a[1]) + u32::from(b[0]) + u32::from(b[1]);
        *out = ((sum + 2) / 4) as u16;
    }
}

/// How many times higher than its neighbours the middle of a sharp star can be.
const SHARPEST: i32 = 4;

/// Returns the median when the value is a defect. `light` is how far the pixels next to it stand
/// above their surroundings: a star of two pixels width lights them up, a hot pixel does not.
/// The original has no such test and flattens the cores of sharp stars.
#[inline]
fn replace(value: u16, median: u16, light: i32, threshold: u16) -> u16 {
    let excess = i32::from(value) - i32::from(median);
    let star = excess > 0 && excess <= SHARPEST * light;
    if excess.abs() > i32::from(threshold) && !star {
        median
    } else {
        value
    }
}

/// Pixels that are filtered together. Loops over arrays of this length become SIMD code.
const LANES: usize = 32;
type Lanes = [u16; LANES];

/// Columns that have all neighbours and are filtered in groups. A tiny picture has none.
fn inner(width: usize) -> Range<usize> {
    if width >= LANES + 6 {
        3..width - 3
    } else {
        0..0
    }
}

/// The rows around one row. Outside of the picture the border row repeats.
struct Rows<'a> {
    /// The row itself, then the ones above and below it at distances of one to three.
    row: &'a [u16],
    near: [&'a [u16]; 2],
    far: [&'a [u16]; 2],
    outer: [&'a [u16]; 2],
}

/// Pixels of `row` from `start` on.
#[inline]
fn load(row: &[u16], start: usize) -> Lanes {
    let mut lanes = [0; LANES];
    lanes.copy_from_slice(&row[start..start + LANES]);
    lanes
}

#[inline]
fn lanes<T: Copy + Default>(value: impl Fn(usize) -> T) -> [T; LANES] {
    // `std::array::from_fn` is not turned into SIMD code here.
    let mut lanes = [T::default(); LANES];
    for (index, lane) in lanes.iter_mut().enumerate() {
        *lane = value(index);
    }
    lanes
}

/// Filters the pixels from `x` on. All neighbours are inside of the row.
#[inline]
fn finish(rows: &Rows<'_>, x: usize, median: &Lanes, threshold: u16, out: &mut [u16]) {
    let row = load(rows.row, x);
    let (left, right) = (load(rows.row, x - 1), load(rows.row, x + 1));
    let (left_outer, right_outer) = (load(rows.row, x - 3), load(rows.row, x + 3));
    let [above, below] = rows.near.map(|row| load(row, x));
    let [above_outer, below_outer] = rows.outer.map(|row| load(row, x));
    let out = &mut out[x..x + LANES];
    for i in 0..LANES {
        // The nearest pixels and those at a distance of three have the same colour.
        let beside = rise(left[i], right[i], left_outer[i], right_outer[i]);
        let over = rise(above[i], below[i], above_outer[i], below_outer[i]);
        out[i] = replace(row[i], median[i], beside.max(over), threshold);
    }
}

/// How far the nearest two pixels stand above the outer two.
#[inline]
fn rise(a: u16, b: u16, outer_a: u16, outer_b: u16) -> i32 {
    (i32::from(a) + i32::from(b) - i32::from(outer_a) - i32::from(outer_b)) / 2
}

#[multiversion::multiversion(targets("x86_64+avx2", "x86_64+sse4.1"))]
fn mono_row(rows: &Rows<'_>, threshold: u16, out: &mut [u16]) {
    let width = out.len();
    let block = [rows.near[0], rows.row, rows.near[1]];
    // Next to the left and right border only the median counts.
    let inner = inner(width);
    for x in (0..inner.start).chain(inner.end..width) {
        let columns = [x.saturating_sub(1), x, (x + 1).min(width - 1)];
        let mut values: [u16; 9] = std::array::from_fn(|i| block[i / 3][columns[i % 3]]);
        values.sort_unstable();
        out[x] = replace(rows.row[x], values[4], 0, threshold);
    }
    for x in inner.clone().step_by(LANES) {
        // The last group overlaps the one before.
        let x = x.min(inner.end - LANES);
        let median = median_of_nine(std::array::from_fn(|i| load(block[i / 3], x + i % 3 - 1)));
        finish(rows, x, &median, threshold, out);
    }
}

/// The original filters in place, so that a pixel can see neighbours that were already replaced.
/// This one reads the untouched picture, which gives the same result for single hot pixels and
/// can run in parallel. `green` is the parity of the green pixels in this row.
#[multiversion::multiversion(targets("x86_64+avx2", "x86_64+sse4.1"))]
fn mosaic_row(rows: &Rows<'_>, green: Option<usize>, threshold: u16, out: &mut [u16]) {
    let width = out.len();
    // Next to the left and right border the neighbours are mirrored and only the median counts.
    let inner = inner(width);
    for x in (0..inner.start).chain(inner.end..width) {
        let ([above, below], reach) = if Some(x % 2) == green {
            (rows.near, 1)
        } else {
            (rows.far, 2)
        };
        let left = x.checked_sub(reach).unwrap_or(x + reach);
        let right = if x + reach < width {
            x + reach
        } else {
            x - reach
        };
        let mut values = [
            rows.row[x],
            above[left],
            above[right],
            below[left],
            below[right],
        ];
        values.sort_unstable();
        out[x] = replace(rows.row[x], values[2], 0, threshold);
    }
    for x in inner.clone().step_by(LANES) {
        let x = x.min(inner.end - LANES);
        let row = load(rows.row, x);
        let diagonal = |[above, below]: [&[u16]; 2], reach: usize| {
            median_of_five([
                row,
                load(above, x - reach),
                load(above, x + reach),
                load(below, x - reach),
                load(below, x + reach),
            ])
        };
        let (close, wide) = (diagonal(rows.near, 1), diagonal(rows.far, 2));
        let median = lanes(|i| {
            if Some((x + i) % 2) == green {
                close[i]
            } else {
                wide[i]
            }
        });
        finish(rows, x, &median, threshold, out);
    }
}

/// Exchange network with 19 steps.
#[inline]
fn median_of_nine(mut values: [Lanes; 9]) -> Lanes {
    const STEPS: [(usize, usize); 19] = [
        (1, 2),
        (4, 5),
        (7, 8),
        (0, 1),
        (3, 4),
        (6, 7),
        (1, 2),
        (4, 5),
        (7, 8),
        (0, 3),
        (5, 8),
        (4, 7),
        (3, 6),
        (1, 4),
        (2, 5),
        (4, 7),
        (4, 2),
        (6, 4),
        (4, 2),
    ];
    for (low, high) in STEPS {
        for lane in 0..LANES {
            let (a, b) = (values[low][lane], values[high][lane]);
            values[low][lane] = a.min(b);
            values[high][lane] = a.max(b);
        }
    }
    values[4]
}

#[inline]
fn median_of_five([center, a, b, c, d]: [Lanes; 5]) -> Lanes {
    let lower = high(low(a, b), low(c, d));
    let upper = low(high(a, b), high(c, d));
    // The two are the middle ones of the four, in any order.
    high(low(lower, upper), low(center, high(lower, upper)))
}

#[inline]
fn low(a: Lanes, b: Lanes) -> Lanes {
    lanes(|i| a[i].min(b[i]))
}

#[inline]
fn high(a: Lanes, b: Lanes) -> Lanes {
    lanes(|i| a[i].max(b[i]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medians_match_a_sort() {
        let mut state = 7_u32;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 24) as u16
        };
        for _ in 0..500 {
            let nine: [Lanes; 9] = std::array::from_fn(|_| lanes(|_| 0).map(|_: u16| next()));
            let five: [Lanes; 5] = std::array::from_fn(|index| nine[index]);
            let (nine_median, five_median) = (median_of_nine(nine), median_of_five(five));
            for lane in 0..LANES {
                let mut sorted = nine.map(|lanes| lanes[lane]);
                sorted.sort_unstable();
                assert_eq!(nine_median[lane], sorted[4], "{sorted:?}");
                let mut sorted = five.map(|lanes| lanes[lane]);
                sorted.sort_unstable();
                assert_eq!(five_median[lane], sorted[2], "{sorted:?}");
            }
        }
    }

    #[test]
    fn a_single_bright_or_dark_pixel_goes_and_small_differences_stay() {
        let mut pixels = vec![100_u16; 19 * 7];
        pixels[3 * 19 + 9] = 5000;
        pixels[0] = 4000;
        pixels[6 * 19 + 18] = 0;
        pixels[5 * 19 + 7] = 140;
        for layout in [
            Layout::Mono,
            Layout::Mosaic { green: Some(0) },
            Layout::Mosaic { green: Some(1) },
            Layout::Mosaic { green: None },
        ] {
            let out = prepare(&pixels, 19, layout, 65, false);
            assert_eq!(out[3 * 19 + 9], 100, "{layout:?}");
            assert_eq!(out[0], 100, "{layout:?}");
            assert_eq!(out[6 * 19 + 18], 100, "{layout:?}");
            assert_eq!(out[5 * 19 + 7], 140, "{layout:?}");
        }
    }

    #[test]
    fn a_mosaic_keeps_its_colours_aload() {
        // Red, green and blue differ by far more than the threshold.
        let pixels: Vec<u16> = (0..18 * 8)
            .map(|index| match (index % 2, index / 18 % 2) {
                (0, 0) => 1000,
                (1, 1) => 3000,
                _ => 2000,
            })
            .collect();
        assert_eq!(
            prepare(&pixels, 18, Layout::Mosaic { green: Some(1) }, 65, false),
            pixels
        );
        let binned = prepare(&pixels, 18, Layout::Mosaic { green: Some(1) }, 65, true);
        assert_eq!(binned, vec![2000; 36]);
    }

    #[test]
    fn sharp_stars_stay_whole() {
        // Two pixels wide at half of the peak, as seen by a mosaic with weaker red and blue.
        let star = |x: usize, y: usize| {
            let distance = (x as f64 - 8.0).hypot(y as f64 - 8.0);
            8000.0 * (-std::f64::consts::LN_2 * distance * distance).exp()
        };
        let mono: Vec<u16> = (0..41 * 17)
            .map(|index| 100 + star(index % 41, index / 41) as u16)
            .collect();
        assert_eq!(prepare(&mono, 41, Layout::Mono, 65, false), mono);
        let mosaic: Vec<u16> = (0..41 * 17)
            .map(|index| {
                let (x, y) = (index % 41, index / 41);
                let filter = if (x + y) % 2 == 0 { 0.6 } else { 0.9 };
                ((100.0 + star(x, y)) * filter) as u16
            })
            .collect();
        let layout = Layout::Mosaic { green: Some(1) };
        assert_eq!(
            prepare(&mosaic, 41, layout, 65, false)[8 * 42],
            mosaic[8 * 42]
        );
    }
}
