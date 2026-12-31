// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bayer patterns and bilinear debayer.

use ferrosky_core::frame::SensorType;
use rayon::prelude::*;

/// 2x2 colour filter layout, named by the row-major colours of the top-left cell.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BayerPattern {
    /// `R G / G B`
    Rggb,
    /// `B G / G R`
    Bggr,
    /// `G B / R G`
    Gbrg,
    /// `G R / B G`
    Grbg,
    /// `G R / G B`
    Grgb,
    /// `G B / G R`
    Gbgr,
    /// `R G / B G`
    Rgbg,
    /// `B G / R G`
    Bgrg,
}

const R: u8 = 0;
const G: u8 = 1;
const B: u8 = 2;

impl BayerPattern {
    /// Colours (0 = R, 1 = G, 2 = B) of the cells `(0,0), (1,0), (0,1), (1,1)`.
    #[must_use]
    pub fn colors(self) -> [u8; 4] {
        match self {
            Self::Rggb => [R, G, G, B],
            Self::Bggr => [B, G, G, R],
            Self::Gbrg => [G, B, R, G],
            Self::Grbg => [G, R, B, G],
            Self::Grgb => [G, R, G, B],
            Self::Gbgr => [G, B, G, R],
            Self::Rgbg => [R, G, B, G],
            Self::Bgrg => [B, G, R, G],
        }
    }

    /// Share of clipped pixels of the red, green and blue cells of a raw frame: those at the full
    /// scale of `bit_depth`, or just below it, where cameras end that fill the low bits with zeros.
    #[must_use]
    pub fn clipped(self, pixels: &[u16], width: u32, bit_depth: u8) -> [f64; 3] {
        let full = (1u32 << bit_depth.clamp(1, 16)) - 1;
        let limit = u16::try_from(full - full / 1000).unwrap_or(u16::MAX);
        let colors = self.colors();
        let width = (width as usize).max(1);
        let counts = pixels
            .par_chunks(width)
            .enumerate()
            .map(|(y, row)| {
                let (even, odd) = (y % 2 * 2, y % 2 * 2 + 1);
                let mut clipped = [0u64; 2];
                for (x, value) in row.iter().enumerate() {
                    clipped[x % 2] += u64::from(*value >= limit);
                }
                let mut counts = [(0u64, 0u64); 3];
                for (cell, clipped, all) in [
                    (even, clipped[0], row.len().div_ceil(2)),
                    (odd, clipped[1], row.len() / 2),
                ] {
                    let count = &mut counts[usize::from(colors[cell])];
                    count.0 += clipped;
                    count.1 += all as u64;
                }
                counts
            })
            .reduce(
                || [(0, 0); 3],
                |a, b| std::array::from_fn(|i| (a[i].0 + b[i].0, a[i].1 + b[i].1)),
            );
        counts.map(|(clipped, all)| {
            if all == 0 {
                0.0
            } else {
                clipped as f64 / all as f64
            }
        })
    }

    fn from_colors(c: [u8; 4]) -> Option<Self> {
        [
            Self::Rggb,
            Self::Bggr,
            Self::Gbrg,
            Self::Grbg,
            Self::Grgb,
            Self::Gbgr,
            Self::Rgbg,
            Self::Bgrg,
        ]
        .into_iter()
        .find(|p| p.colors() == c)
    }

    /// The pattern seen when the sensor origin is shifted by `offset` (x, y; only parity matters).
    #[must_use]
    pub fn shifted(self, offset: (u8, u8)) -> Self {
        let c = self.colors();
        let (ox, oy) = (usize::from(offset.0 & 1), usize::from(offset.1 & 1));
        let mut n = [0u8; 4];
        for y in 0..2 {
            for x in 0..2 {
                n[y * 2 + x] = c[((y + oy) & 1) * 2 + ((x + ox) & 1)];
            }
        }
        Self::from_colors(n).unwrap_or(self)
    }

    /// Pattern for a sensor type and Bayer offset; `None` for non-Bayer sensors.
    #[must_use]
    pub fn from_sensor(s: SensorType, offset: (u8, u8)) -> Option<Self> {
        let base = match s {
            SensorType::Rggb => Self::Rggb,
            SensorType::Bggr => Self::Bggr,
            SensorType::Gbrg => Self::Gbrg,
            SensorType::Grbg => Self::Grbg,
            SensorType::Grgb => Self::Grgb,
            SensorType::Gbgr => Self::Gbgr,
            SensorType::Rgbg => Self::Rgbg,
            SensorType::Bgrg => Self::Bgrg,
            SensorType::Monochrome
            | SensorType::Color
            | SensorType::Cmyg
            | SensorType::Cmyg2
            | SensorType::Lrgb => return None,
        };
        Some(base.shifted(offset))
    }
}

/// Mirror-reflect `i + d` into `[0, n)` (preserves Bayer parity for `|d| <= 1`, `n >= 2`).
fn reflect(i: usize, d: isize, n: usize) -> usize {
    let j = i as isize + d;
    if j < 0 {
        (-j) as usize
    } else if j >= n as isize {
        2 * n - 2 - j as usize
    } else {
        j as usize
    }
}

/// Full-resolution bilinear debayer to interleaved RGB. Requires `w >= 2`, `h >= 2`.
#[must_use]
pub fn bilinear(src: &[u16], w: usize, h: usize, pattern: BayerPattern) -> Vec<u16> {
    let col = pattern.colors();
    let mut out = vec![0u16; w * h * 3];
    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
        let ys = [reflect(y, -1, h), y, reflect(y, 1, h)];
        for x in 0..w {
            let xs = [reflect(x, -1, w), x, reflect(x, 1, w)];
            let own = col[(y & 1) * 2 + (x & 1)];
            let mut sum = [0u32; 3];
            let mut cnt = [0u32; 3];
            for (dy, &yy) in ys.iter().enumerate() {
                let line = &src[yy * w..yy * w + w];
                for (dx, &xx) in xs.iter().enumerate() {
                    // Colour of the neighbour follows from parity: shift by (dx-1, dy-1).
                    let c = col[((y + dy + 1) & 1) * 2 + ((x + dx + 1) & 1)];
                    sum[usize::from(c)] += u32::from(line[xx]);
                    cnt[usize::from(c)] += 1;
                }
            }
            let px = &mut row[x * 3..x * 3 + 3];
            for c in 0..3 {
                px[c] = if c == usize::from(own) {
                    src[y * w + x]
                } else {
                    ((sum[c] + cnt[c] / 2) / cnt[c].max(1)) as u16
                };
            }
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clipped_colour_is_told_apart_from_the_others() {
        // 6x5 pixels of a sensor that starts with a green cell; every blue one is full.
        let pattern = BayerPattern::Gbrg;
        let pixels: Vec<u16> = (0..30)
            .map(|i| match pattern.colors()[(i / 6 % 2) * 2 + i % 6 % 2] {
                B => 65_520,
                _ => 30_000,
            })
            .collect();
        let [red, green, blue] = pattern.clipped(&pixels, 6, 16);
        assert_eq!((red, green), (0.0, 0.0));
        assert!((blue - 1.0).abs() < f64::EPSILON);
        assert_eq!(pattern.clipped(&[], 6, 16), [0.0; 3]);
        assert_eq!(
            pattern.clipped(&[4094; 4], 2, 12),
            [0.0, 0.0, 0.0].map(|_: f64| 1.0)
        );
        assert_eq!(pattern.clipped(&[4000; 4], 2, 12), [0.0; 3]);
    }

    #[test]
    fn offsets_shift_pattern() {
        assert_eq!(BayerPattern::Rggb.shifted((1, 0)), BayerPattern::Grbg);
        assert_eq!(BayerPattern::Rggb.shifted((0, 1)), BayerPattern::Gbrg);
        assert_eq!(BayerPattern::Rggb.shifted((1, 1)), BayerPattern::Bggr);
        assert_eq!(BayerPattern::Rggb.shifted((2, 2)), BayerPattern::Rggb);
        assert_eq!(BayerPattern::Grgb.shifted((1, 0)), BayerPattern::Rgbg);
        assert_eq!(
            BayerPattern::from_sensor(SensorType::Rggb, (0, 0)),
            Some(BayerPattern::Rggb)
        );
        assert_eq!(
            BayerPattern::from_sensor(SensorType::Monochrome, (0, 0)),
            None
        );
    }

    #[test]
    fn all_bayer_patterns_preserve_colour_at_each_crop_phase() {
        let patterns = [
            (SensorType::Rggb, b"RGGB"),
            (SensorType::Bggr, b"BGGR"),
            (SensorType::Gbrg, b"GBRG"),
            (SensorType::Grbg, b"GRBG"),
            (SensorType::Grgb, b"GRGB"),
            (SensorType::Gbgr, b"GBGR"),
            (SensorType::Rgbg, b"RGBG"),
            (SensorType::Bgrg, b"BGRG"),
        ];
        // Odd dimensions exercise reflected edges and ensure the fast path reads whole cells.
        let (width, height) = (9, 7);
        for (sensor, mosaic) in patterns {
            for offset in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (ox, oy) = (usize::from(offset.0), usize::from(offset.1));
                let src: Vec<u16> = (0..width * height)
                    .map(|i| {
                        let x = ((i % width) + ox) % 2;
                        let y = ((i / width) + oy) % 2;
                        match mosaic[y * 2 + x] {
                            b'R' => 100,
                            b'G' => 200,
                            b'B' => 300,
                            colour => panic!("unknown test mosaic colour {colour}"),
                        }
                    })
                    .collect();
                let pattern = BayerPattern::from_sensor(sensor, offset).unwrap();
                let full = bilinear(&src, width, height, pattern);
                let fast =
                    crate::downsample::superpixel_resample(&src, width, height, pattern, 3, 2);
                assert_eq!(full.len(), width * height * 3);
                assert_eq!(fast.len(), 3 * 2 * 3);
                for output in [&full, &fast] {
                    assert!(
                        output
                            .as_chunks::<3>()
                            .0
                            .iter()
                            .all(|pixel| *pixel == [100, 200, 300]),
                        "sensor {sensor:?} at {offset:?}"
                    );
                }
            }
        }
    }
}
