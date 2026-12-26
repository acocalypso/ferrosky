// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/StarDetection/StarDetector.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus.Tests/StarDetection/DonutDetectionTests.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus.Tests/StarDetection/StarDetectorTests.cs
// Copyright (c) 2021-2026 George Hilios

//! Checks and measures one group of pixels of the structure map.

use super::structure::Candidate;
use crate::stars::{Star, median};

/// Smallest side of the bounding box, in pixels.
const MIN_BOX: usize = 5;
/// From this size on a star counts as defocused: it may be thin, flat or a ring.
const DEFOCUSED: f64 = 15.0;
/// Smallest filled share of a square around a star in focus. A round star fills 0.79.
const MIN_FILL: f64 = 0.5;
/// Smallest share of the bounding box that counts as the dark centre of a ring.
const MIN_HOLE: f64 = 0.15;
/// Pixels below this many times the noise carry no light.
const LIGHT_CLIP: f64 = 2.0;
/// A star needs this many times the noise.
const MIN_STRENGTH: f64 = 5.0;
/// A structure is flat, so not a star in focus, when its median reaches this share of the peak.
const FLAT: f64 = 0.75;
/// Largest distance of the light from the middle of the box, as a share of half the box.
const OFF_CENTER: f64 = 0.3;

/// The picture that is measured. All levels are in its own units.
#[derive(Clone, Copy)]
pub(super) struct Picture<'a> {
    pub pixels: &'a [u16],
    pub width: usize,
    pub height: usize,
    /// Standard deviation of the sky.
    pub noise: f64,
    /// Pixels from this level on are saturated.
    pub saturation: f64,
    /// Smaller stars are defects.
    pub min_hfr: f64,
}

impl Picture<'_> {
    fn at(&self, x: usize, y: usize) -> f64 {
        f64::from(self.pixels[y * self.width + x])
    }

    fn interpolated(&self, x: f64, y: f64) -> f64 {
        let (left, top) = (x as usize, y as usize);
        let right = (left + 1).min(self.width - 1);
        let bottom = (top + 1).min(self.height - 1);
        let (u, v) = (x - left as f64, y - top as f64);
        let upper = self.at(left, top) + u * (self.at(right, top) - self.at(left, top));
        let lower = self.at(left, bottom) + u * (self.at(right, bottom) - self.at(left, bottom));
        upper + v * (lower - upper)
    }
}

/// Buffers that one worker reuses for all of its stars.
#[derive(Default)]
pub(super) struct Scratch {
    surroundings: Vec<Sample>,
    weights: Vec<f64>,
    values: Vec<f64>,
    cells: Vec<u8>,
    stack: Vec<usize>,
}

/// A pixel relative to the centre of the bounding box.
#[derive(Clone, Copy)]
pub(super) struct Sample {
    pub dx: f64,
    pub dy: f64,
    pub value: f64,
}

/// Local background: a plane, so that a gradient does not shift the star.
#[derive(Clone, Copy, Debug)]
pub(super) struct Plane {
    x: f64,
    y: f64,
    level: f64,
    slope_x: f64,
    slope_y: f64,
}

impl Plane {
    fn at(&self, x: f64, y: f64) -> f64 {
        self.level + self.slope_x * (x - self.x) + self.slope_y * (y - self.y)
    }
}

/// A measured star and whether some of its pixels are saturated.
pub(super) struct Measured {
    pub star: Star,
    pub saturated: bool,
}

/// Measures a candidate, or returns `None` when it is not a clean single star.
pub(super) fn measure(
    picture: &Picture<'_>,
    candidate: &Candidate,
    scratch: &mut Scratch,
) -> Option<Measured> {
    let (width, height) = (candidate.width, candidate.height);
    let (right, bottom) = (candidate.left + width, candidate.top + height);
    if width.min(height) < MIN_BOX
        || candidate.left == 0
        || candidate.top == 0
        || right == picture.width
        || bottom == picture.height
    {
        return None;
    }
    let size = width.max(height) as f64;
    // A candidate of this size is a defocused star, a small one is close to focus.
    let growth = size / DEFOCUSED;
    let filled = candidate.pixels + hole(candidate, MIN_HOLE, scratch);
    if (filled as f64) < size * size * MIN_FILL * growth.recip().clamp(0.25, 1.0) {
        return None;
    }

    let center = (
        candidate.left as f64 + width as f64 / 2.0,
        candidate.top as f64 + height as f64 / 2.0,
    );
    surroundings(picture, candidate, center, &mut scratch.surroundings);
    let background = fit_plane(center, picture.noise, scratch);
    let plane = background.plane;
    let clip = LIGHT_CLIP * picture.noise;
    scratch.values.clear();
    for (x, y) in pixels(candidate) {
        let flux = picture.at(x, y) - plane.at(x as f64, y as f64);
        if flux > clip {
            scratch.values.push(flux);
        }
    }
    let count = scratch.values.len();
    if count < 2 {
        return None;
    }
    let total: f64 = scratch.values.iter().sum();
    let peak = scratch.values.iter().copied().fold(0.0, f64::max);
    let mean = total / count as f64;
    let mut strength = (peak - (1.0 - FLAT) * mean) / picture.noise;
    if growth >= 1.0 {
        // The light of a defocused star is thin, but its sum stands out.
        strength = strength.max(total / (picture.noise * (count as f64).sqrt()));
    }
    if strength <= MIN_STRENGTH {
        return None;
    }
    let radius = width.min(height) as f64 / 2.0;
    let centroid = centroid(picture, candidate, &plane, clip, radius)?;
    let tolerance = (OFF_CENTER * growth.clamp(1.0, 2.0)).min(1.0);
    if (centroid.0 - center.0).abs() > width as f64 * tolerance / 2.0
        || (centroid.1 - center.1).abs() > height as f64 * tolerance / 2.0
    {
        return None;
    }
    let flat = median(&mut scratch.values) >= FLAT * peak;
    if flat && growth < 1.0 {
        return None;
    }
    let star = photometry(picture, candidate, &plane, centroid, clip, radius)?;
    if star.hfr_px <= picture.min_hfr || background.contaminated {
        return None;
    }
    let level = plane.at(centroid.0, centroid.1) + peak;
    Some(Measured {
        star,
        saturated: level >= picture.saturation,
    })
}

fn pixels(candidate: &Candidate) -> impl Iterator<Item = (usize, usize)> + '_ {
    candidate
        .runs
        .iter()
        .flat_map(|run| (run.start..run.end).map(|x| (x, run.y)))
}

/// Pixels of the dark centre of a ring, or zero when it is smaller than `min_share` of the box.
fn hole(candidate: &Candidate, min_share: f64, scratch: &mut Scratch) -> usize {
    let (width, height) = (candidate.width, candidate.height);
    let (cells, stack) = (&mut scratch.cells, &mut scratch.stack);
    cells.clear();
    cells.resize(width * height, 0);
    for run in &candidate.runs {
        let row = (run.y - candidate.top) * width;
        cells[row + run.start - candidate.left..row + run.end - candidate.left].fill(1);
    }
    // Flood the background from the border. What stays dry is enclosed.
    stack.clear();
    let mut open = width * height - candidate.pixels;
    let mut visit = |index: usize, stack: &mut Vec<usize>| {
        if cells[index] == 0 {
            cells[index] = 1;
            open -= 1;
            stack.push(index);
        }
    };
    for x in 0..width {
        visit(x, stack);
        visit((height - 1) * width + x, stack);
    }
    for y in 0..height {
        visit(y * width, stack);
        visit(y * width + width - 1, stack);
    }
    while let Some(index) = stack.pop() {
        let (x, y) = (index % width, index / width);
        if x > 0 {
            visit(index - 1, stack);
        }
        if x + 1 < width {
            visit(index + 1, stack);
        }
        if y > 0 {
            visit(index - width, stack);
        }
        if y + 1 < height {
            visit(index + width, stack);
        }
    }
    if open as f64 >= min_share * (width * height) as f64 {
        open
    } else {
        0
    }
}

/// Collects the frame of three pixels around the bounding box.
fn surroundings(
    picture: &Picture<'_>,
    candidate: &Candidate,
    center: (f64, f64),
    out: &mut Vec<Sample>,
) {
    const FRAME: usize = 3;
    out.clear();
    let (right, bottom) = (
        candidate.left + candidate.width,
        candidate.top + candidate.height,
    );
    let columns = candidate.left.saturating_sub(FRAME)..(right + FRAME).min(picture.width);
    for y in candidate.top.saturating_sub(FRAME)..(bottom + FRAME).min(picture.height) {
        for x in columns.clone() {
            if (candidate.top..bottom).contains(&y) && (candidate.left..right).contains(&x) {
                continue;
            }
            out.push(Sample {
                dx: x as f64 - center.0,
                dy: y as f64 - center.1,
                value: picture.at(x, y),
            });
        }
    }
}

struct Background {
    plane: Plane,
    /// One side is brighter than the plane explains: a neighbour shines into the star.
    contaminated: bool,
}

/// Fits the background plane with Huber weights and looks for light from one side.
fn fit_plane(center: (f64, f64), noise: f64, scratch: &mut Scratch) -> Background {
    const HUBER: f64 = 1.345;
    const SENSITIVITY: f64 = 5.0;
    const MIN_SECTOR: usize = 8;
    let samples = &scratch.surroundings;
    let (weights, values) = (&mut scratch.weights, &mut scratch.values);
    let mut plane = Plane {
        x: center.0,
        y: center.1,
        level: 0.0,
        slope_x: 0.0,
        slope_y: 0.0,
    };
    let deviation = |fit: [f64; 3], values: &mut Vec<f64>| {
        values.clear();
        values.extend(samples.iter().map(|sample| residual(sample, fit).abs()));
        1.4826 * median(values)
    };
    weights.clear();
    weights.resize(samples.len(), 1.0);
    let mut fit = None;
    for _ in 0..4 {
        fit = solve_plane(samples, weights);
        let Some(fit) = fit else {
            break;
        };
        let sigma = deviation(fit, values);
        if sigma <= 0.0 {
            break;
        }
        for (weight, sample) in weights.iter_mut().zip(samples) {
            *weight = (HUBER * sigma / residual(sample, fit).abs()).min(1.0);
        }
    }
    let Some(fit) = fit else {
        values.clear();
        values.extend(samples.iter().map(|sample| sample.value));
        plane.level = median(values);
        return Background {
            plane,
            contaminated: false,
        };
    };
    [plane.level, plane.slope_x, plane.slope_y] = fit;
    let sigma = Some(deviation(fit, values))
        .filter(|sigma| *sigma > 0.0)
        .unwrap_or(noise);
    let contaminated = (0..8).any(|sector| {
        values.clear();
        values.extend(
            samples
                .iter()
                .filter(|sample| octant(sample.dx, sample.dy) == sector)
                .map(|sample| residual(sample, fit)),
        );
        let count = values.len();
        count >= MIN_SECTOR && median(values) > SENSITIVITY * 1.2533 * sigma / (count as f64).sqrt()
    });
    Background {
        plane,
        contaminated,
    }
}

fn residual(sample: &Sample, [level, slope_x, slope_y]: [f64; 3]) -> f64 {
    sample.value - level - slope_x * sample.dx - slope_y * sample.dy
}

/// Weighted least squares for `value = a + b dx + c dy`.
fn solve_plane(samples: &[Sample], weights: &[f64]) -> Option<[f64; 3]> {
    if samples.len() < 12 {
        return None;
    }
    let mut system = [[0.0; 4]; 3];
    for (sample, weight) in samples.iter().zip(weights) {
        let terms = [1.0, sample.dx, sample.dy, sample.value];
        for (row, factor) in system.iter_mut().zip(terms) {
            for (cell, term) in row.iter_mut().zip(terms) {
                *cell += weight * factor * term;
            }
        }
    }
    for column in 0..3 {
        let pivot = (column..3).max_by(|a, b| {
            system[*a][column]
                .abs()
                .total_cmp(&system[*b][column].abs())
        })?;
        if system[pivot][column].abs() < 1e-12 {
            return None;
        }
        system.swap(column, pivot);
        let pivot = system[column];
        for (index, row) in system.iter_mut().enumerate() {
            if index != column {
                let factor = row[column] / pivot[column];
                for (cell, value) in row.iter_mut().zip(pivot).skip(column) {
                    *cell -= factor * value;
                }
            }
        }
    }
    Some([0, 1, 2].map(|index| system[index][3] / system[index][index]))
}

/// One of eight directions around the star.
fn octant(dx: f64, dy: f64) -> usize {
    let flat = dx.abs() >= dy.abs();
    match (dx >= 0.0, dy >= 0.0) {
        (true, true) => usize::from(!flat),
        (false, true) => 2 + usize::from(flat),
        (false, false) => 4 + usize::from(!flat),
        (true, false) => 6 + usize::from(flat),
    }
}

/// Centre of the light. After the first pass only a circle around the last centre counts.
fn centroid(
    picture: &Picture<'_>,
    candidate: &Candidate,
    plane: &Plane,
    clip: f64,
    radius: f64,
) -> Option<(f64, f64)> {
    let mut center: Option<(f64, f64)> = None;
    for _ in 0..3 {
        let (mut sum, mut sum_x, mut sum_y) = (0.0, 0.0, 0.0);
        for (x, y) in pixels(candidate) {
            let (px, py) = (x as f64, y as f64);
            let flux = picture.at(x, y) - plane.at(px, py);
            let inside = center
                .is_none_or(|(cx, cy)| (px - cx).powi(2) + (py - cy).powi(2) <= radius * radius);
            if flux > clip && inside {
                sum += flux;
                sum_x += flux * px;
                sum_y += flux * py;
            }
        }
        if sum <= 0.0 {
            break;
        }
        center = Some((sum_x / sum, sum_y / sum));
    }
    center
}

/// Size, shape and flux in a circle around the centre, sampled on a grid through the centre.
fn photometry(
    picture: &Picture<'_>,
    candidate: &Candidate,
    plane: &Plane,
    (cx, cy): (f64, f64),
    clip: f64,
    radius: f64,
) -> Option<Star> {
    let (left, top) = (candidate.left as f64, candidate.top as f64);
    let columns = (cx - (cx - left).floor(), left + candidate.width as f64);
    let rows = (cy - (cy - top).floor(), top + candidate.height as f64);
    let (mut sum, mut sum_radius) = (0.0, 0.0);
    let (mut xx, mut yy, mut xy) = (0.0, 0.0, 0.0);
    let mut y = rows.0;
    while y <= rows.1 {
        let mut x = columns.0;
        while x <= columns.1 {
            let (dx, dy) = (x - cx, y - cy);
            let distance = dx.hypot(dy);
            if distance <= radius + 0.5 {
                let flux = picture.interpolated(x, y) - plane.at(x, y);
                if flux > clip {
                    // Pixels on the edge of the circle count in part.
                    let light = flux * (1.0 - (distance - radius + 0.5).max(0.0));
                    sum += light;
                    sum_radius += light * distance;
                    xx += light * dx * dx;
                    yy += light * dy * dy;
                    xy += light * dx * dy;
                }
            }
            x += 1.0;
        }
        y += 1.0;
    }
    if sum <= 0.0 {
        return None;
    }
    let spread = (xx - yy).hypot(2.0 * xy);
    let (major, minor) = (xx + yy + spread, (xx + yy - spread).max(0.0));
    Some(Star {
        x: cx,
        y: cy,
        hfr_px: sum_radius / sum,
        // The width of a Gaussian with the same second moments.
        fwhm_px: 2.3548 * (major * minor).sqrt().sqrt() / (2.0 * sum).sqrt(),
        eccentricity: if major > 0.0 {
            (1.0 - minor / major).sqrt()
        } else {
            0.0
        },
        flux: sum,
    })
}

#[cfg(test)]
mod tests {
    use super::super::structure::Run;
    use super::*;

    /// Shape in a box of 17 pixels.
    fn shape(lit: impl Fn(f64, f64) -> bool) -> Candidate {
        let mut runs = Vec::new();
        for y in 0..17 {
            for x in 0..17 {
                if lit(x as f64 - 8.0, y as f64 - 8.0) {
                    runs.push(Run {
                        y,
                        start: x,
                        end: x + 1,
                    });
                }
            }
        }
        Candidate {
            left: 0,
            top: 0,
            width: 17,
            height: 17,
            pixels: runs.len(),
            runs,
        }
    }

    #[test]
    fn only_a_closed_ring_has_a_hole() {
        let on_ring = |x: f64, y: f64| (5.0..=8.0).contains(&x.hypot(y));
        let mut scratch = Scratch::default();
        let ring = shape(on_ring);
        let inside = hole(&ring, MIN_HOLE, &mut scratch);
        assert!(inside > 0);
        assert!((ring.pixels + inside) as f64 / (17.0 * 17.0) > 0.5);
        for other in [
            shape(|x, y| x.hypot(y) <= 8.0),
            shape(|_, y| y.abs() < 2.0),
            shape(|x, y| on_ring(x, y) && !(x > 0.0 && y.abs() < 3.0)),
        ] {
            assert_eq!(hole(&other, MIN_HOLE, &mut scratch), 0);
        }
        // A tiny gap in a disc is no ring.
        let gap = shape(|x, y| x.hypot(y) <= 8.0 && x.hypot(y) >= 1.5);
        assert_eq!(hole(&gap, MIN_HOLE, &mut scratch), 0);
    }

    /// Frame of pixels on a slope, with one of the eight directions brighter or darker.
    fn frame(slopes: (f64, f64), bump: Option<(usize, f64)>) -> Scratch {
        let mut scratch = Scratch::default();
        for y in -8..=8 {
            for x in -8..=8 {
                let (dx, dy) = (f64::from(x), f64::from(y));
                if !(4.0..=8.0).contains(&dx.hypot(dy)) {
                    continue;
                }
                let mut value = 10.0 + slopes.0 * dx + slopes.1 * dy;
                if let Some((sector, height)) = bump
                    && octant(dx, dy) == sector
                {
                    value += height;
                }
                scratch.surroundings.push(Sample { dx, dy, value });
            }
        }
        scratch
    }

    #[test]
    fn a_smooth_gradient_is_background() {
        let fit = fit_plane((100.0, 50.0), 1.0, &mut frame((0.5, -0.25), None));
        assert!(!fit.contaminated);
        for (x, y, expected) in [(100.0, 50.0, 10.0), (110.0, 50.0, 15.0), (100.0, 60.0, 7.5)] {
            assert!((fit.plane.at(x, y) - expected).abs() < 1e-3);
        }
    }

    #[test]
    fn light_from_one_side_is_a_neighbour_and_a_dark_side_is_not() {
        for sector in 0..8 {
            let mut bright = frame((0.5, -0.25), Some((sector, 50.0)));
            assert!(fit_plane((0.0, 0.0), 1.0, &mut bright).contaminated);
        }
        let mut dark = frame((0.0, 0.0), Some((2, -9.0)));
        assert!(!fit_plane((0.0, 0.0), 1.0, &mut dark).contaminated);
    }

    #[test]
    fn too_few_pixels_give_their_median() {
        let mut scratch = frame((0.0, 0.0), None);
        scratch.surroundings.truncate(3);
        let fit = fit_plane((0.0, 0.0), 1.0, &mut scratch);
        assert!(!fit.contaminated);
        assert!((fit.plane.at(30.0, -30.0) - 10.0).abs() < 1e-12);
    }
}
