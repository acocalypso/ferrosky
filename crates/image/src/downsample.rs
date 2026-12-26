// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Area-average downsampling, including a fused 2x2 superpixel debayer.

use crate::debayer::BayerPattern;
use rayon::prelude::*;

/// Output height preserving the aspect ratio for a `sw x sh` source scaled to width `tw`.
#[must_use]
pub fn scaled_height(sw: usize, sh: usize, tw: usize) -> usize {
    ((sh as u64 * tw as u64 + sw as u64 / 2) / sw as u64).max(1) as usize
}

/// `(start, end)` source ranges covered by each of `t` output cells over `s` source cells.
fn ranges(s: usize, t: usize) -> Vec<(usize, usize)> {
    (0..t)
        .map(|o| {
            let a = o * s / t;
            let b = ((o + 1) * s / t).max(a + 1).min(s);
            (a, b.max(a + 1).min(s))
        })
        .collect()
}

/// Sum of a `u16` run (AVX2-dispatched on x86-64).
#[multiversion::multiversion(targets("x86_64+avx2", "x86_64+sse4.1"))]
fn sum_u16(v: &[u16]) -> u64 {
    v.iter().map(|&x| u64::from(x)).sum()
}

fn div_round(sum: u64, n: u64) -> u16 {
    ((sum + n / 2) / n) as u16
}

/// Area-average resample of interleaved `ch`-channel `sw x sh` data to `tw x th` (`tw <= sw`, `th <= sh`).
#[must_use]
pub fn area_resample(
    src: &[u16],
    sw: usize,
    sh: usize,
    ch: usize,
    tw: usize,
    th: usize,
) -> Vec<u16> {
    let xr = ranges(sw, tw);
    let yr = ranges(sh, th);
    let mut out = vec![0u16; tw * th * ch];
    out.par_chunks_mut(tw * ch)
        .zip(yr.par_iter())
        .for_each_init(
            || vec![0u64; tw * ch],
            |acc, (row, &(y0, y1))| {
                acc.fill(0);
                for y in y0..y1 {
                    let line = &src[y * sw * ch..(y + 1) * sw * ch];
                    for (ox, &(x0, x1)) in xr.iter().enumerate() {
                        let cell = &line[x0 * ch..x1 * ch];
                        if ch == 1 {
                            acc[ox] += sum_u16(cell);
                        } else {
                            for px in cell.chunks_exact(ch) {
                                for (a, &v) in acc[ox * ch..ox * ch + ch].iter_mut().zip(px) {
                                    *a += u64::from(v);
                                }
                            }
                        }
                    }
                }
                for (ox, &(x0, x1)) in xr.iter().enumerate() {
                    let n = ((x1 - x0) * (y1 - y0)) as u64;
                    for c in 0..ch {
                        row[ox * ch + c] = div_round(acc[ox * ch + c], n);
                    }
                }
            },
        );
    out
}

/// Fused 2x2 superpixel debayer + area downsample to interleaved RGB of `tw x th`
/// (`tw <= sw/2`, `th <= sh/2`). Each superpixel contributes R, mean(G, G) and B.
#[must_use]
pub fn superpixel_resample(
    src: &[u16],
    sw: usize,
    sh: usize,
    pattern: BayerPattern,
    tw: usize,
    th: usize,
) -> Vec<u16> {
    let (cw, ch) = (sw / 2, sh / 2);
    let col = pattern.colors().map(usize::from);
    let xr = ranges(cw, tw);
    let yr = ranges(ch, th);
    let mut out = vec![0u16; tw * th * 3];
    out.par_chunks_mut(tw * 3).zip(yr.par_iter()).for_each_init(
        || vec![0u64; tw * 3],
        |acc, (row, &(y0, y1))| {
            acc.fill(0);
            for cy in y0..y1 {
                let r0 = &src[2 * cy * sw..(2 * cy + 1) * sw];
                let r1 = &src[(2 * cy + 1) * sw..(2 * cy + 2) * sw];
                for (ox, &(x0, x1)) in xr.iter().enumerate() {
                    let mut s = [0u64; 3];
                    for cx in x0..x1 {
                        s[col[0]] += u64::from(r0[2 * cx]);
                        s[col[1]] += u64::from(r0[2 * cx + 1]);
                        s[col[2]] += u64::from(r1[2 * cx]);
                        s[col[3]] += u64::from(r1[2 * cx + 1]);
                    }
                    for c in 0..3 {
                        acc[ox * 3 + c] += s[c];
                    }
                }
            }
            for (ox, &(x0, x1)) in xr.iter().enumerate() {
                let n = ((x1 - x0) * (y1 - y0)) as u64;
                row[ox * 3] = div_round(acc[ox * 3], n);
                row[ox * 3 + 1] = div_round(acc[ox * 3 + 1], 2 * n);
                row[ox * 3 + 2] = div_round(acc[ox * 3 + 2], n);
            }
        },
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mono_box_average() {
        let src: Vec<u16> = (0..16).collect(); // 4x4
        let out = area_resample(&src, 4, 4, 1, 2, 2);
        assert_eq!(out, vec![3, 5, 11, 13]); // means of 2x2 blocks (rounded)
    }

    #[test]
    fn non_integer_ratio_has_exact_dims() {
        let src = vec![1000u16; 101 * 77];
        let th = scaled_height(101, 77, 33);
        let out = area_resample(&src, 101, 77, 1, 33, th);
        assert_eq!(out.len(), 33 * th);
        assert!(out.iter().all(|&v| v == 1000));
    }

    #[test]
    fn superpixel_channels() {
        let (w, h) = (8, 8);
        let col = BayerPattern::Rggb.colors();
        let src: Vec<u16> = (0..w * h)
            .map(|i| [10, 20, 30][usize::from(col[((i / w) & 1) * 2 + ((i % w) & 1)])])
            .collect();
        let out = superpixel_resample(&src, w, h, BayerPattern::Rggb, 2, 2);
        assert_eq!(out.len(), 12);
        for px in out.chunks(3) {
            assert_eq!(px, [10, 20, 30]);
        }
    }
}
