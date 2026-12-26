// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sharpness of the stars in nine zones of a frame, and what it says about a tilted camera.
//!
//! N.I.N.A.'s aberration inspector shows crops only (see [`crate::aberration`]). This module adds
//! the numbers: the median half-flux radius per zone, the corners compared with each other (tilt)
//! and with the centre (field curvature or a wrong distance of the flattener).

use crate::stars::{Star, median};

/// Zones per side.
pub const ZONES: usize = 3;
/// A zone with fewer stars has no value: one odd star would decide it.
pub const MIN_STARS: usize = 5;

/// A corner or a side of the frame, as the camera delivers it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// First row, first column.
    TopLeft,
    /// First row.
    Top,
    /// First row, last column.
    TopRight,
    /// Last column.
    Right,
    /// Last row, last column.
    BottomRight,
    /// Last row.
    Bottom,
    /// Last row, first column.
    BottomLeft,
    /// First column.
    Left,
}

/// Corners in a circle, so neighbours in the list are neighbours in the frame.
const CORNERS: [(Place, usize, usize); 4] = [
    (Place::TopLeft, 0, 0),
    (Place::TopRight, 0, ZONES - 1),
    (Place::BottomRight, ZONES - 1, ZONES - 1),
    (Place::BottomLeft, ZONES - 1, 0),
];
/// The side between corner `n` and the next one, and the side opposite to it.
const SIDES: [(Place, Place); 4] = [
    (Place::Top, Place::Bottom),
    (Place::Right, Place::Left),
    (Place::Bottom, Place::Top),
    (Place::Left, Place::Right),
];

/// The stars in one ninth of the frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Zone {
    /// Stars found.
    pub stars: usize,
    /// Median half-flux radius in pixels; none with fewer than [`MIN_STARS`] stars.
    pub hfr_px: Option<f64>,
}

/// How much worse one part of the edge is than another.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tilt {
    /// Where the stars are largest.
    pub worse: Place,
    /// Where they are smallest: another corner, or the opposite side.
    pub better: Place,
    /// By how much the half-flux radius is larger, in percent.
    pub percent: f64,
}

/// Sharpness over the field of one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldAnalysis {
    /// Zones by row, then column, as the camera delivers the frame.
    pub zones: [[Zone; ZONES]; ZONES],
    /// Tilt; none when a corner has too few stars.
    pub tilt: Option<Tilt>,
    /// By how much the corners together are worse than the centre, in percent (negative: better).
    pub corners_percent: Option<f64>,
}

/// Sorts the stars of a `width` x `height` frame into nine zones and compares them.
#[must_use]
pub fn analyze_field(stars: &[Star], width: u32, height: u32) -> FieldAnalysis {
    let zone_of = |position: f64, size: u32| {
        // The centre of the first pixel is 0, so the frame starts at -0.5.
        let zone = (position + 0.5) / f64::from(size.max(1)) * ZONES as f64;
        (zone.max(0.0) as usize).min(ZONES - 1)
    };
    let mut values: [[Vec<f64>; ZONES]; ZONES] = Default::default();
    for star in stars {
        values[zone_of(star.y, height)][zone_of(star.x, width)].push(star.hfr_px);
    }
    let zones = values.map(|row| {
        row.map(|mut zone| Zone {
            stars: zone.len(),
            hfr_px: (zone.len() >= MIN_STARS).then(|| median(&mut zone)),
        })
    });
    let corners = CORNERS.map(|(_, row, column)| zones[row][column].hfr_px);
    let corners = match corners {
        [Some(a), Some(b), Some(c), Some(d)] => Some([a, b, c, d]),
        _ => None,
    };
    let middle = zones[ZONES / 2][ZONES / 2].hfr_px;
    FieldAnalysis {
        zones,
        tilt: corners.map(tilt),
        corners_percent: corners
            .zip(middle)
            .map(|(corners, middle)| excess(corners.iter().sum::<f64>() / 4.0, middle)),
    }
}

fn excess(worse: f64, better: f64) -> f64 {
    (worse / better.max(f64::MIN_POSITIVE) - 1.0) * 100.0
}

/// Compares corners with corners only: the middles of the sides lie closer to the centre, so
/// field curvature alone would make them look better.
fn tilt(hfr: [f64; 4]) -> Tilt {
    let mut order = [0, 1, 2, 3];
    order.sort_by(|&a, &b| hfr[b].total_cmp(&hfr[a]));
    let [first, second, third, last] = order.map(|corner| hfr[corner]);
    let [a, b, ..] = order;
    // Two neighbours that differ more from the others than from each other are a side.
    let between = second - third > (first - second).max(third - last);
    let side = if (a + 1) % 4 == b {
        Some(a)
    } else if (b + 1) % 4 == a {
        Some(b)
    } else {
        None
    };
    if let Some(side) = side.filter(|_| between) {
        let (worse, better) = SIDES[side];
        return Tilt {
            worse,
            better,
            percent: excess(first + second, third + last),
        };
    }
    Tilt {
        worse: CORNERS[a].0,
        better: CORNERS[order[3]].0,
        percent: excess(first, last),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Six stars per zone with the radius `hfr(row, column)`.
    fn field(hfr: impl Fn(usize, usize) -> f64) -> Vec<Star> {
        let mut stars = Vec::new();
        for row in 0..ZONES {
            for column in 0..ZONES {
                for n in 0..6 {
                    stars.push(Star {
                        x: column as f64 * 100.0 + 10.0 * f64::from(n),
                        y: row as f64 * 50.0 + 5.0 * f64::from(n),
                        hfr_px: hfr(row, column),
                        fwhm_px: 3.0,
                        eccentricity: 0.1,
                        flux: 1000.0,
                    });
                }
            }
        }
        stars
    }

    #[test]
    fn an_even_field_has_no_tilt() {
        let field = analyze_field(&field(|_, _| 2.0), 300, 150);
        assert_eq!(field.zones[2][1].stars, 6);
        assert_eq!(field.zones[1][2].hfr_px, Some(2.0));
        assert_eq!(field.tilt.unwrap().percent, 0.0);
        assert_eq!(field.corners_percent, Some(0.0));
    }

    #[test]
    fn one_worse_corner_is_named_with_the_best_one() {
        let field = analyze_field(
            &field(|row, column| match (row, column) {
                (0, 0) => 2.24,
                (2, 2) => 2.0,
                _ => 2.1,
            }),
            300,
            150,
        );
        let tilt = field.tilt.unwrap();
        assert_eq!(
            (tilt.worse, tilt.better),
            (Place::TopLeft, Place::BottomRight)
        );
        assert!((tilt.percent - 12.0).abs() < 1e-9);
    }

    #[test]
    fn two_worse_corners_on_one_side_are_a_side() {
        for (side, better, worse) in [
            (Place::Top, Place::Bottom, [(0, 0), (0, 2)]),
            (Place::Right, Place::Left, [(0, 2), (2, 2)]),
            (Place::Bottom, Place::Top, [(2, 0), (2, 2)]),
            (Place::Left, Place::Right, [(0, 0), (2, 0)]),
        ] {
            let hfr = |row, column| {
                if (row, column) == worse[0] {
                    3.05
                } else if (row, column) == worse[1] {
                    2.95
                } else {
                    2.0
                }
            };
            let tilt = analyze_field(&field(hfr), 300, 150).tilt.unwrap();
            assert_eq!((tilt.worse, tilt.better), (side, better));
            assert!((tilt.percent - 50.0).abs() < 1e-9, "{tilt:?}");
        }
    }

    #[test]
    fn worse_corners_all_round_are_not_a_tilt() {
        let field = analyze_field(
            &field(|row, column| if row != 1 && column != 1 { 3.0 } else { 2.0 }),
            300,
            150,
        );
        assert_eq!(field.tilt.unwrap().percent, 0.0);
        assert!((field.corners_percent.unwrap() - 50.0).abs() < 1e-9);
    }

    #[test]
    fn a_corner_with_few_stars_gives_no_verdict() {
        let mut stars = field(|_, _| 2.0);
        stars.drain(..2);
        let field = analyze_field(&stars, 300, 150);
        assert_eq!(
            field.zones[0][0],
            Zone {
                stars: 4,
                hfr_px: None
            }
        );
        assert_eq!((field.tilt, field.corners_percent), (None, None));
        assert_eq!(analyze_field(&[], 0, 0).tilt, None);
    }
}
