// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Imaging/ImageMathTests.cs

//! Port of `Imaging/ImageMathTests.cs`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    reason = "test pixel arithmetic mirrors the C# tests (PHD2 integer medians, x/y/v names)"
)]

use ferrosky_guide_engine::core::{GuideFrame, IntRect};
use ferrosky_guide_engine::imaging::image_math;
use ferrosky_guide_engine::simulation::DotnetRandom;

fn random_frame(w: i32, h: i32, seed: i32, max: i32) -> GuideFrame {
    let mut rng = DotnetRandom::new(seed);
    let mut f = GuideFrame::new(w, h);
    for p in &mut f.pixels {
        *p = rng.next_max(max) as u16;
    }
    f
}

// Reference: PHD2 medians return the middle element for odd counts, the (integer) mean of the two
// middle elements for even counts.
fn ref_median(mut v: Vec<u16>) -> u16 {
    v.sort_unstable();
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        ((u32::from(v[n / 2 - 1]) + u32::from(v[n / 2])) / 2) as u16
    }
}

fn ref_median3_at(f: &GuideFrame, r: IntRect, x: i32, y: i32) -> u16 {
    let mut v = Vec::new();
    for j in y - 1..=y + 1 {
        for i in x - 1..=x + 1 {
            if i >= r.left() && i <= r.right() && j >= r.top() && j <= r.bottom() {
                v.push(f[(i, j)]);
            }
        }
    }
    ref_median(v)
}

#[test]
fn median3_matches_brute_force_full_frame() {
    let src = random_frame(37, 23, 1, 4000);
    let mut copy = src.clone();
    image_math::median3(&mut copy, None);
    let r = IntRect::new(0, 0, 37, 23);
    for y in 0..23 {
        for x in 0..37 {
            assert_eq!(copy[(x, y)], ref_median3_at(&src, r, x, y), "pixel {x},{y}");
        }
    }
}

#[test]
fn median3_subframe_filters_only_subframe_and_clears_outside() {
    let src = random_frame(40, 30, 2, 4000);
    let mut f = src.clone();
    let sf = IntRect::new(5, 7, 20, 11);
    f.subframe = sf;
    image_math::median3(&mut f, None);
    for y in 0..30 {
        for x in 0..40 {
            if sf.contains(x, y) {
                assert_eq!(f[(x, y)], ref_median3_at(&src, sf, x, y));
            } else {
                assert_eq!(f[(x, y)], 0);
            }
        }
    }
}

#[test]
fn median3_large_frame_equals_sequential_reference() {
    let src = random_frame(700, 500, 3, 4000);
    let mut dst = vec![0u16; src.pixels.len()];
    image_math::median3_rect(&mut dst, &src.pixels, 700, IntRect::new(0, 0, 700, 500));
    let r = IntRect::new(0, 0, 700, 500);
    let mut rng = DotnetRandom::new(9);
    for _ in 0..2000 {
        let x = rng.next_max(700);
        let y = rng.next_max(500);
        assert_eq!(dst[(y * 700 + x) as usize], ref_median3_at(&src, r, x, y));
    }
}

#[test]
fn quick_l_recon_is_2x2_sliding_mean() {
    let src = random_frame(9, 7, 4, 4000);
    let mut f = src.clone();
    image_math::quick_l_recon(&mut f, None);
    let g = |x: i32, y: i32| u32::from(src[(x, y)]);
    for y in 0..7 {
        for x in 0..9 {
            let expected = if x < 8 && y < 6 {
                (g(x, y) + g(x + 1, y) + g(x, y + 1) + g(x + 1, y + 1)) >> 2
            } else if x == 8 && y < 6 {
                (g(x, y) + g(x, y + 1)) >> 1
            } else if y == 6 && x < 8 {
                (g(x, y) + g(x + 1, y)) >> 1
            } else {
                g(x, y)
            };
            assert_eq!(f[(x, y)], expected as u16, "{x},{y}");
        }
    }
}

#[test]
fn quick_l_recon_subframe() {
    let src = random_frame(20, 20, 5, 4000);
    let mut f = src.clone();
    f.subframe = IntRect::new(3, 4, 6, 5);
    image_math::quick_l_recon(&mut f, None);
    let g = |x: i32, y: i32| u32::from(src[(x, y)]);
    assert_eq!(
        f[(3, 4)],
        ((g(3, 4) + g(4, 4) + g(3, 5) + g(4, 5)) >> 2) as u16
    );
    assert_eq!(f[(8, 8)], src[(8, 8)]); // bottom-right of subframe
    assert_eq!(f[(0, 0)], 0);
}

#[test]
fn median_bordering_pixels_interior_edge_corner() {
    let f = random_frame(6, 5, 6, 4000);
    let interior = vec![
        f[(1, 1)],
        f[(2, 1)],
        f[(3, 1)],
        f[(1, 2)],
        f[(3, 2)],
        f[(1, 3)],
        f[(2, 3)],
        f[(3, 3)],
    ];
    assert_eq!(
        image_math::median_bordering_pixels(&f, 2, 2),
        ref_median(interior)
    );
    let left = vec![f[(0, 1)], f[(0, 3)], f[(1, 1)], f[(1, 2)], f[(1, 3)]];
    assert_eq!(
        image_math::median_bordering_pixels(&f, 0, 2),
        ref_median(left)
    );
    let corner = vec![f[(1, 0)], f[(0, 1)], f[(1, 1)]];
    assert_eq!(
        image_math::median_bordering_pixels(&f, 0, 0),
        ref_median(corner)
    );
    let corner2 = vec![f[(4, 4)], f[(5, 3)], f[(4, 3)]];
    assert_eq!(
        image_math::median_bordering_pixels(&f, 5, 4),
        ref_median(corner2)
    );
}

#[test]
fn software_bin_2x2_averages_blocks_and_scales_metadata() {
    let mut src = random_frame(10, 8, 7, 4000);
    src.subframe = IntRect::new(2, 2, 6, 4);
    src.pedestal = 12;
    let b = image_math::software_bin(&src, 2);
    assert_eq!(b.width, 5);
    assert_eq!(b.height, 4);
    assert_eq!(b.binning, 2);
    assert_eq!(b.pedestal, 12);
    assert_eq!(b.subframe, IntRect::new(1, 1, 3, 2));
    let g = |x: i32, y: i32| u32::from(src[(x, y)]);
    assert_eq!(
        b[(1, 2)],
        ((g(2, 4) + g(3, 4) + g(2, 5) + g(3, 5)) / 4) as u16
    );
}

#[test]
fn nth_element_and_histogram_stats_match_sort() {
    let mut rng = DotnetRandom::new(8);
    for _ in 0..50 {
        let n = rng.next_range(1, 300);
        let mut a = vec![0u16; n as usize];
        for v in &mut a {
            *v = rng.next_max(50) as u16;
        }
        let mut sorted = a.clone();
        sorted.sort_unstable();
        let k = rng.next_max(n) as usize;
        assert_eq!(image_math::nth_element(&mut a.clone(), k), sorted[k]);
        let st = image_math::histogram_stats(&a, n, IntRect::new(0, 0, n, 1));
        assert_eq!(st.median, sorted[n as usize / 2]);
        assert_eq!(st.min, sorted[0]);
        assert_eq!(st.max, *sorted.last().unwrap());
    }
}

#[test]
fn median_filter_matches_brute_force() {
    let src = random_frame(25, 19, 10, 300);
    let filt = image_math::median_filter(&src, 3);
    // PHD2's histogram median returns the element at index n/2 of the sorted window
    for y in 0..19 {
        for x in 0..25 {
            let mut v = Vec::new();
            for j in (y - 3).max(0)..=(y + 3).min(18) {
                for i in (x - 3).max(0)..=(x + 3).min(24) {
                    v.push(src[(i, j)]);
                }
            }
            v.sort_unstable();
            assert_eq!(filt[(x, y)], v[v.len() / 2], "{x},{y}");
        }
    }
}
