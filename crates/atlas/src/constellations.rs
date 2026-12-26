// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/constellations.js

//! Clip a great-circle segment against the observing horizon.
use crate::{Point, j2000};

pub(crate) fn vector(p: Point) -> [f64; 3] {
    let (sin_ra, cos_ra) = p.ra_deg.to_radians().sin_cos();
    let (sin_dec, cos_dec) = p.dec_deg.to_radians().sin_cos();
    [cos_dec * cos_ra, cos_dec * sin_ra, sin_dec]
}

/// Bisect a segment with one hidden endpoint. Caller supplies a visibility mask.
pub fn clip([start, end]: [Point; 2], visible: impl Fn(Point) -> bool) -> Option<[Point; 2]> {
    let first = visible(start);
    if first == visible(end) {
        return first.then_some([start, end]);
    }
    let left = vector(start);
    let right = vector(end);
    let angle = std::iter::zip(left, right)
        .map(|(a, b)| a * b)
        .sum::<f64>()
        .clamp(-1., 1.)
        .acos();
    let weight = |t: f64| {
        if angle.sin() > 1e-8 {
            (t * angle).sin() / angle.sin()
        } else {
            t
        }
    };
    let between = |t: f64| {
        let [x, y, z]: [f64; 3] =
            std::array::from_fn(|i| left[i] * weight(1. - t) + right[i] * weight(t));
        Point {
            frame: start.frame,
            ..j2000(y.atan2(x).to_degrees(), z.atan2(x.hypot(y)).to_degrees())
        }
    };
    let (mut shown, mut hidden) = if first { (0., 1.) } else { (1., 0.) };
    for _ in 0..12 {
        let middle = f64::midpoint(shown, hidden);
        if visible(between(middle)) {
            shown = middle;
        } else {
            hidden = middle;
        }
    }
    let cut = between(shown);
    Some(if first { [start, cut] } else { [cut, end] })
}
