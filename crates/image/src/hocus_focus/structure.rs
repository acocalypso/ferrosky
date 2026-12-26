// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/StarDetection/StarDetector.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/StarDetection/StructureRunIndex.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/Utility/AtrousWaveletFast.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus/Utility/CvImageUtility.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus.Tests/StarDetection/CandidateCollectionTests.cs
// Ported-From: hocus-focus@bced3c30d8a86114e2578039149667242737b942 Joko.NINA.Plugins/Joko.NINA.Plugins.HocusFocus.Tests/Utility/AtrousWaveletFastTests.cs
// Copyright (c) 2021-2026 George Hilios

//! The structure map: what is brighter than its surroundings and smaller than a nebula.

use rayon::prelude::*;

/// Side of the blocks for the local background and noise.
const BLOCK: usize = 128;
/// Middle of the first block.
const MIDDLE: f32 = (BLOCK as f32 - 1.0) / 2.0;
/// B3 spline, centre first. Each wavelet layer doubles the distance between the taps.
const SPLINE: [f32; 3] = [0.375, 0.25, 0.0625];

/// Half of a normalized Gaussian of `2 * radius + 1` pixels, centre first.
fn gaussian(radius: usize) -> Vec<f32> {
    let sigma = 0.159_758 * (2 * radius + 1) as f64;
    let weight = |x: usize| (-0.5 * (x as f64 / sigma).powi(2)).exp();
    let total = weight(0) + 2.0 * (1..=radius).map(weight).sum::<f64>();
    (0..=radius).map(|x| (weight(x) / total) as f32).collect()
}

/// Mirrors an index at the borders, with the border pixel repeated: -1 is 0 and -2 is 1.
fn reflect(mut index: isize, len: usize) -> usize {
    let len = len as isize;
    while !(0..len).contains(&index) {
        index = if index < 0 {
            -index - 1
        } else {
            2 * len - 1 - index
        };
    }
    index as usize
}

/// `out += tap * (a + b)`
#[multiversion::multiversion(targets("x86_64+avx2", "x86_64+sse4.1"))]
fn add_pair<T: Copy + Into<f32>>(out: &mut [f32], a: &[T], b: &[T], tap: f32) {
    for ((out, a), b) in out.iter_mut().zip(a).zip(b) {
        *out += tap * ((*a).into() + (*b).into());
    }
}

#[multiversion::multiversion(targets("x86_64+avx2", "x86_64+sse4.1"))]
fn scale<T: Copy + Into<f32>>(out: &mut [f32], row: &[T], tap: f32) {
    for (out, value) in out.iter_mut().zip(row) {
        *out = tap * (*value).into();
    }
}

/// Smooths with a symmetric filter in both directions. `taps` holds the centre first, and
/// `distance` pixels lie between two of them. Only every `step`th pixel is calculated.
fn smooth<T: Copy + Into<f32> + Sync>(
    source: &[T],
    width: usize,
    taps: &[f32],
    distance: usize,
    step: usize,
) -> Vec<f32> {
    let height = source.len() / width;
    let margin = (taps.len() - 1) * distance;
    let mut out = vec![0.0; width.div_ceil(step) * height.div_ceil(step)];
    out.par_chunks_exact_mut(width.div_ceil(step))
        .enumerate()
        .for_each_init(
            || vec![0.0; width + 2 * margin],
            |padded, (y, out)| {
                let row = |offset: isize| {
                    let start = reflect((y * step) as isize + offset, height) * width;
                    &source[start..start + width]
                };
                let inside = &mut padded[margin..margin + width];
                scale(inside, row(0), taps[0]);
                for (tap, reach) in taps.iter().zip((0..).step_by(distance)).skip(1) {
                    add_pair(inside, row(-reach), row(reach), *tap);
                }
                for index in 0..margin {
                    let offset = index as isize;
                    padded[index] = padded[margin + reflect(offset - margin as isize, width)];
                    padded[margin + width + index] =
                        padded[margin + reflect(width as isize + offset, width)];
                }
                if step == 1 {
                    scale(out, &padded[margin..], taps[0]);
                    for (tap, reach) in taps.iter().zip((0..).step_by(distance)).skip(1) {
                        add_pair(
                            out,
                            &padded[margin - reach..],
                            &padded[margin + reach..],
                            *tap,
                        );
                    }
                    return;
                }
                for (out, x) in out.iter_mut().zip((margin..).step_by(step)) {
                    *out = taps[0] * padded[x];
                    for (tap, reach) in taps.iter().zip((0..).step_by(distance)).skip(1) {
                        *out += tap * (padded[x - reach] + padded[x + reach]);
                    }
                }
            },
        );
    out
}

/// Subtracts the structures larger than `layers` wavelet layers and cuts negative values.
///
/// A layer only needs every pixel of the last one that is a multiple of its own distance. So the
/// first three layers halve the picture, which gives the same values with a fraction of the work.
/// The pixels between them are interpolated. That is exact enough, because what is left after
/// all layers is much smoother than the eight pixels between two values.
fn remove_large_structures(map: &mut [f32], width: usize, layers: usize) {
    let mut large = Vec::new();
    let (mut spacing, mut columns) = (1, width);
    for layer in 0..layers {
        let source: &[f32] = if layer == 0 { map } else { &large };
        let step = if layer < 3 { 2 } else { 1 };
        large = smooth(source, columns, &SPLINE, (1 << layer) / spacing, step);
        columns = columns.div_ceil(step);
        spacing *= step;
    }
    if large.is_empty() {
        return;
    }
    map.par_chunks_exact_mut(width).enumerate().for_each_init(
        || vec![0.0; width],
        |row, (y, map)| {
            interpolate(&large, columns, spacing, 0.0, y, row);
            for (value, large) in map.iter_mut().zip(row) {
                *value = (*value - *large).max(0.0);
            }
        },
    );
}

/// Row `y` between the values of a coarse grid. The first value belongs to pixel `first` in both
/// directions, and `spacing` pixels lie between two values.
fn interpolate(
    values: &[f32],
    columns: usize,
    spacing: usize,
    first: f32,
    y: usize,
    out: &mut [f32],
) {
    let last = values.len() / columns - 1;
    let place = ((y as f32 - first) / spacing as f32).clamp(0.0, last as f32);
    let top = place as usize;
    let down = place - top as f32;
    let at = |column: usize| {
        let upper = values[top * columns + column];
        upper + down * (values[(top + 1).min(last) * columns + column] - upper)
    };
    let mut start = 0;
    // The pixels before the first value and after the last one repeat it.
    for column in 0..=columns {
        let (left, right) = (at(column.saturating_sub(1)), at(column.min(columns - 1)));
        let node = first + (column * spacing) as f32;
        let end = if column == columns {
            out.len()
        } else {
            (node.ceil() as usize).min(out.len())
        };
        let slope = (right - left) / spacing as f32;
        for (offset, out) in out[start..end].iter_mut().enumerate() {
            *out = right - slope * (node - (start + offset) as f32);
        }
        start = end;
    }
}

/// One value per block of 128 pixels.
pub(super) struct Grid {
    columns: usize,
    values: Vec<f32>,
}

fn middle(values: &mut [f32]) -> f32 {
    let half = values.len() / 2;
    *values.select_nth_unstable_by(half, f32::total_cmp).1
}

impl Grid {
    /// Median of each block, or with `spread` its noise from the median absolute deviation.
    pub fn new<T: Copy + Into<f32> + Sync>(map: &[T], width: usize, spread: bool) -> Self {
        let height = map.len() / width;
        let columns = width.div_ceil(BLOCK);
        let mut values = vec![0.0; columns * height.div_ceil(BLOCK)];
        values.par_iter_mut().enumerate().for_each_init(
            || Vec::with_capacity(BLOCK * BLOCK),
            |block, (index, value)| {
                let (left, top) = (index % columns * BLOCK, index / columns * BLOCK);
                block.clear();
                // Every second pixel of every second row is enough for a median.
                for y in (top..(top + BLOCK).min(height)).step_by(2) {
                    let end = (left + BLOCK).min(width);
                    let row = &map[y * width + left..y * width + end];
                    block.extend(row.iter().step_by(2).map(|value| (*value).into()));
                }
                *value = middle(block);
                if spread {
                    let median = *value;
                    for value in &mut *block {
                        *value = (*value - median).abs();
                    }
                    *value = 1.4826 * middle(block);
                }
            },
        );
        Self { columns, values }
    }

    /// Value of the block that holds this pixel.
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.values[y / BLOCK * self.columns + x / BLOCK]
    }
}

/// Pixels `start..end` of one row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Run {
    pub y: usize,
    pub start: usize,
    pub end: usize,
}

/// Runs of the pixels above their local threshold, per row.
pub(super) type Rows = Vec<Vec<Run>>;

/// Finds the pixels that stand out: smoothing, removal of large structures, smoothing again, and
/// a threshold of `clip` times the local noise above the local background.
pub(super) fn structure_map(
    pixels: &[u16],
    width: usize,
    [before, after]: [usize; 2],
    layers: usize,
    clip: f32,
    noise_floor: f32,
) -> Rows {
    let mut map = smooth(pixels, width, &gaussian(before), 1, 1);
    let noise = Grid::new(&map, width, true);
    remove_large_structures(&mut map, width, layers);
    let map = smooth(&map, width, &gaussian(after), 1, 1);
    let mut threshold = Grid::new(&map, width, false);
    for (value, noise) in threshold.values.iter_mut().zip(noise.values) {
        *value += clip * noise.max(noise_floor);
    }
    map.par_chunks_exact(width)
        .enumerate()
        .map_init(
            || vec![0.0; width],
            |limits, (y, row)| {
                interpolate(
                    &threshold.values,
                    threshold.columns,
                    BLOCK,
                    MIDDLE,
                    y,
                    limits,
                );
                lit_runs(y, row, limits)
            },
        )
        .collect()
}

fn lit_runs(y: usize, row: &[f32], limits: &[f32]) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut start = None;
    for (x, (value, limit)) in row.iter().zip(limits).enumerate() {
        match (value > limit, start) {
            (true, None) => start = Some(x),
            (false, Some(first)) => {
                runs.push(Run {
                    y,
                    start: first,
                    end: x,
                });
                start = None;
            }
            _ => {}
        }
    }
    if let Some(start) = start {
        runs.push(Run {
            y,
            start,
            end: row.len(),
        });
    }
    runs
}

/// Joins the pieces of a broken ring: morphological closing with a disc of five pixels.
pub(super) fn close(rows: &Rows, width: usize) -> Rows {
    // The disc covers five pixels in the three middle rows and one in the outer two.
    const DISC: [(isize, usize); 5] = [(-2, 0), (-1, 2), (0, 2), (1, 2), (2, 0)];
    let height = rows.len() as isize;
    let near = |rows: &'_ Rows, y: usize, offset: isize| {
        let y = y as isize + offset;
        (0..height)
            .contains(&y)
            .then_some(y as usize)
            .map(|y| rows[y].clone())
    };
    let grown: Rows = (0..rows.len())
        .into_par_iter()
        .map(|y| {
            let mut spans: Vec<(usize, usize)> = DISC
                .iter()
                .filter_map(|(offset, reach)| Some((near(rows, y, *offset)?, *reach)))
                .flat_map(|(runs, reach)| {
                    runs.into_iter().map(move |run| {
                        (
                            run.start.saturating_sub(reach),
                            (run.end + reach).min(width),
                        )
                    })
                })
                .collect();
            spans.sort_unstable();
            let mut merged: Vec<Run> = Vec::new();
            for (start, end) in spans {
                match merged.last_mut() {
                    Some(last) if start <= last.end => last.end = last.end.max(end),
                    _ => merged.push(Run { y, start, end }),
                }
            }
            merged
        })
        .collect();
    (0..rows.len())
        .into_par_iter()
        .map(|y| {
            let mut kept = grown[y].clone();
            for (offset, reach) in DISC {
                // Outside of the picture nothing limits the shrinking.
                let Some(limits) = near(&grown, y, offset) else {
                    continue;
                };
                let mut next = Vec::new();
                for limit in limits {
                    let left = if limit.start == 0 {
                        0
                    } else {
                        limit.start + reach
                    };
                    let right = if limit.end == width {
                        width
                    } else {
                        limit.end - reach.min(limit.end)
                    };
                    for run in &kept {
                        let (start, end) = (run.start.max(left), run.end.min(right));
                        if start < end {
                            next.push(Run { y, start, end });
                        }
                    }
                }
                kept = next;
            }
            kept
        })
        .collect()
}

/// A connected group of pixels, with its bounding box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidate {
    pub left: usize,
    pub top: usize,
    pub width: usize,
    pub height: usize,
    pub pixels: usize,
    pub runs: Vec<Run>,
}

/// Collects the groups of pixels that touch each other, also over corners, in raster order.
pub(super) fn candidates(rows: &Rows) -> Vec<Candidate> {
    fn root(parents: &mut [usize], mut index: usize) -> usize {
        while parents[index] != index {
            parents[index] = parents[parents[index]];
            index = parents[index];
        }
        index
    }
    let runs: Vec<Run> = rows.iter().flatten().copied().collect();
    let mut parents: Vec<usize> = (0..runs.len()).collect();
    let mut previous = 0..0;
    for row in rows {
        let current = previous.end..previous.end + row.len();
        let mut first = previous.start;
        for index in current.clone() {
            let run = runs[index];
            while first < previous.end && runs[first].end < run.start {
                first += 1;
            }
            let touching = runs[first..previous.end]
                .iter()
                .take_while(|above| above.start <= run.end);
            for above in first..first + touching.count() {
                let (a, b) = (root(&mut parents, above), root(&mut parents, index));
                // The first run of a group stays its root, which keeps the raster order.
                parents[a.max(b)] = a.min(b);
            }
        }
        previous = current;
    }
    let mut places = vec![usize::MAX; runs.len()];
    let mut groups: Vec<Vec<Run>> = Vec::new();
    for (index, run) in runs.iter().enumerate() {
        let root = root(&mut parents, index);
        if places[root] == usize::MAX {
            places[root] = groups.len();
            groups.push(Vec::new());
        }
        groups[places[root]].push(*run);
    }
    groups
        .into_iter()
        .filter_map(|runs| {
            let (top, bottom) = (runs.first()?.y, runs.last()?.y);
            let left = runs.iter().map(|run| run.start).min()?;
            let right = runs.iter().map(|run| run.end).max()?;
            Some(Candidate {
                left,
                top,
                width: right - left,
                height: bottom - top + 1,
                pixels: runs.iter().map(|run| run.end - run.start).sum(),
                runs,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(lines: &[&str]) -> Rows {
        lines
            .iter()
            .enumerate()
            .map(|(y, line)| {
                let row: Vec<f32> = line
                    .bytes()
                    .map(|cell| f32::from(u8::from(cell == b'#')))
                    .collect();
                lit_runs(y, &row, &vec![0.5; row.len()])
            })
            .collect()
    }

    fn random(count: usize, mut state: u32) -> Vec<f32> {
        (0..count)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 8) as f32 / (1 << 24) as f32
            })
            .collect()
    }

    #[test]
    fn borders_mirror_with_the_edge_repeated() {
        let mirrored: Vec<usize> = (-7..8).map(|index| reflect(index, 3)).collect();
        assert_eq!(mirrored, [0, 0, 1, 2, 2, 1, 0, 0, 1, 2, 2, 1, 0, 0, 1]);
        assert_eq!(reflect(-5, 1), 0);
    }

    #[test]
    fn wavelets_match_a_direct_convolution() {
        for (width, height, layers) in [(64, 64, 2), (129, 97, 3), (161, 147, 4), (40, 30, 1)] {
            let source = random(width * height, 7 + width as u32);
            let mut smooth: Vec<f64> = source.iter().map(|value| f64::from(*value)).collect();
            for layer in 0..layers {
                let taps = [(-2, 0.0625), (-1, 0.25), (0, 0.375), (1, 0.25), (2, 0.0625)];
                let last = smooth.clone();
                for (index, value) in smooth.iter_mut().enumerate() {
                    let (x, y) = ((index % width) as isize, (index / width) as isize);
                    *value = 0.0;
                    for (v, down) in taps {
                        let row = reflect(y + (v << layer), height) * width;
                        for (u, across) in taps {
                            *value += down * across * last[row + reflect(x + (u << layer), width)];
                        }
                    }
                }
            }
            let mut map = source.clone();
            remove_large_structures(&mut map, width, layers);
            // The calculated pixels are exact away from the mirrored border.
            let (spacing, border) = (1 << layers.min(3), 2 << layers);
            for y in (0..height - border).filter(|y| y % spacing == 0 && *y >= border) {
                for x in (0..width - border).filter(|x| x % spacing == 0 && *x >= border) {
                    let index = y * width + x;
                    let expected = (f64::from(source[index]) - smooth[index]).max(0.0);
                    assert!((f64::from(map[index]) - expected).abs() < 5e-6, "{x}, {y}");
                }
            }
        }
    }

    #[test]
    fn large_structures_vanish_between_the_calculated_pixels() {
        let (width, height) = (400, 300);
        let value = |x: f64, y: f64| {
            let distance = |a: f64, b: f64| (x - a).powi(2) + (y - b).powi(2);
            let nebula = 800.0 * (-distance(200.0, 150.0) / 45_000.0).exp();
            let star = 1000.0 * (-distance(203.0, 149.0) / 18.0).exp();
            [nebula, nebula + star].map(|value| value as f32)
        };
        let map = |which: usize| {
            let mut map: Vec<f32> = (0..width * height)
                .map(|index| value((index % width) as f64, (index / width) as f64)[which])
                .collect();
            remove_large_structures(&mut map, width, 6);
            map
        };
        let (nebula, star) = (map(0), map(1));
        // The nebula is up to 800 units bright, and 46 of them are left.
        assert!(
            nebula[150 * width..151 * width]
                .iter()
                .all(|left| *left < 60.0)
        );
        assert!(star[149 * width + 203] > 950.0);
    }

    #[test]
    fn a_grid_is_interpolated_between_its_values() {
        let mut row = [0.0; 12];
        interpolate(&[1.0, 5.0, 3.0, 7.0], 2, 4, 1.5, 0, &mut row);
        assert_eq!(
            row,
            [1.0, 1.0, 1.5, 2.5, 3.5, 4.5, 5.0, 5.0, 5.0, 5.0, 5.0, 5.0]
        );
        interpolate(&[1.0, 5.0, 3.0, 7.0], 2, 4, 0.0, 2, &mut row);
        assert_eq!(row[..6], [2.0, 3.0, 4.0, 5.0, 6.0, 6.0]);
    }

    #[test]
    fn a_flat_picture_has_no_structures() {
        let rows = structure_map(&vec![500; 200 * 150], 200, [4, 4], 6, 3.0, 0.06);
        assert_eq!(candidates(&rows), []);
    }

    #[test]
    fn groups_hold_each_lit_pixel_once() {
        let lit = random(120 * 80, 99);
        let rows: Rows = lit
            .chunks(120)
            .enumerate()
            .map(|(y, row)| lit_runs(y, row, &[0.7; 120]))
            .collect();
        let mut seen = vec![0; lit.len()];
        for candidate in candidates(&rows) {
            let mut pixels = 0;
            for run in &candidate.runs {
                assert!(run.start >= candidate.left);
                assert!(run.end <= candidate.left + candidate.width);
                assert!((candidate.top..candidate.top + candidate.height).contains(&run.y));
                pixels += run.end - run.start;
                for x in run.start..run.end {
                    seen[run.y * 120 + x] += 1;
                }
            }
            assert_eq!(pixels, candidate.pixels);
        }
        for (count, value) in seen.iter().zip(&lit) {
            assert_eq!(*count, i32::from(*value > 0.7));
        }
    }

    #[test]
    fn a_group_does_not_swallow_another_one_in_its_box() {
        let boxes: Vec<_> = candidates(&picture(&[
            "#......", "#...##.", "#...##.", "#......", "#######",
        ]))
        .iter()
        .map(|found| {
            (
                found.left,
                found.top,
                found.width,
                found.height,
                found.pixels,
            )
        })
        .collect();
        assert_eq!(boxes, [(0, 0, 7, 5, 11), (4, 1, 2, 2, 4)]);
    }

    #[test]
    fn a_ring_and_a_diagonal_are_one_group_each() {
        let ring = candidates(&picture(&[".###.", "#...#", "#...#", "#...#", ".###."]));
        assert_eq!(ring.len(), 1);
        assert_eq!((ring[0].width, ring[0].height, ring[0].pixels), (5, 5, 12));
        assert_eq!(candidates(&picture(&["#..", ".#.", "..#"])).len(), 1);
    }

    #[test]
    fn closing_joins_a_broken_ring_and_keeps_the_rest() {
        let broken = picture(&[
            "...............",
            "...............",
            "...####..###...",
            "...####..###...",
            "...####..###...",
            "...####..###...",
            "...####..###...",
            "...............",
            "...............",
        ]);
        assert_eq!(candidates(&broken).len(), 2);
        let closed = candidates(&close(&broken, 15));
        assert_eq!(closed.len(), 1);
        assert_eq!(
            (closed[0].left, closed[0].width, closed[0].height),
            (3, 9, 5)
        );
        let single = picture(&["......", "......", "..##..", "..##..", "......", "......"]);
        assert_eq!(close(&single, 6), single);
    }
}
