// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Synthetic, deterministic star catalogue and a fast frame renderer (Gaussian PSF,
//! shot and read noise, optional Bayer mosaic, saturation).

use rayon::prelude::*;

use crate::config::SkyCfg;

/// Flux of a magnitude-0 star in electrons per second for an 80 mm aperture.
pub const ZERO_POINT_E_S_80MM: f64 = 4.0e7;

const ARCSEC_PER_RAD: f64 = 206_264.806_247;
/// Rows rendered per parallel task.
const BAND_ROWS: usize = 32;
/// Largest stamp radius in pixels.
const MAX_RADIUS: f32 = 96.0;

/// Fast deterministic generator (wyrand).
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    /// Seeded generator.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        let mut r = Self(seed ^ 0x9E37_79B9_7F4A_7C15);
        r.next_u64();
        r
    }

    /// Next 64 random bits.
    #[inline]
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0xa076_1d64_78bd_642f);
        let t = u128::from(self.0) * u128::from(self.0 ^ 0xe703_7ed1_a0b4_28db);
        ((t >> 64) ^ t) as u64
    }

    /// Uniform in `[0, 1)`.
    #[inline]
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Approximately standard normal (sum of four 16-bit uniforms).
    #[inline]
    pub fn gauss(&mut self) -> f32 {
        let r = self.next_u64();
        let s = (r & 0xffff) + ((r >> 16) & 0xffff) + ((r >> 32) & 0xffff) + (r >> 48);
        (s as f32 - 131_070.0) * (1.0 / 37_837.0)
    }
}

fn mix(a: u64, b: u64) -> u64 {
    let mut r = Rng::new(a ^ b.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    r.next_u64()
}

/// A catalogue star.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct CatalogStar {
    /// J2000 right ascension, degrees.
    pub ra_deg: f64,
    /// J2000 declination, degrees.
    pub dec_deg: f64,
    /// Magnitude.
    pub mag: f32,
    /// Relative red, green and blue content (mean 1).
    pub color: [f32; 3],
}

const CELL_DEG: f64 = 0.2;

/// Deterministic stars within `radius_deg` of a J2000 position. The same sky comes back for the
/// same `seed` whatever the query, so frames at nearby pointings overlap consistently.
#[must_use]
pub fn catalog_stars(
    seed: u64,
    sky: &SkyCfg,
    ra_deg: f64,
    dec_deg: f64,
    radius_deg: f64,
) -> Vec<CatalogStar> {
    let mut out = Vec::new();
    let band_lo = (((dec_deg - radius_deg).max(-90.0) + 90.0) / CELL_DEG).floor() as i64;
    let band_hi = (((dec_deg + radius_deg).min(90.0) + 90.0) / CELL_DEG).floor() as i64;
    let m_lo = 6.0_f64;
    let m_hi = sky.limiting_mag.max(m_lo + 1.0);
    let a = 0.3_f64;
    let span = 10f64.powf(a * (m_hi - m_lo)) - 1.0;
    for band in band_lo..=band_hi {
        let d0 = -90.0 + band as f64 * CELL_DEG;
        let d1 = (d0 + CELL_DEG).min(90.0);
        let dmid = f64::midpoint(d0, d1);
        let cosd = dmid.to_radians().cos().max(0.01);
        let n_ra = ((360.0 * cosd / CELL_DEG).floor() as i64).max(1);
        let cell_w = 360.0 / n_ra as f64;
        let area = cell_w * cosd * (d1 - d0);
        // RA range to scan.
        let ra_span = if dec_deg.abs() + radius_deg >= 89.0 {
            180.0
        } else {
            (radius_deg / cosd.min(1.0)).min(180.0) + cell_w
        };
        let i_lo = ((ra_deg - ra_span) / cell_w).floor() as i64;
        let i_hi = ((ra_deg + ra_span) / cell_w).floor() as i64;
        let count = (i_hi - i_lo + 1).min(n_ra);
        for k in 0..count {
            let i = (i_lo + k).rem_euclid(n_ra);
            let mut r = Rng::new(mix(seed, (band as u64) << 32 | i as u64));
            let lambda = sky.star_density_per_sq_deg * area;
            let n = (lambda + lambda.sqrt() * f64::from(r.gauss()))
                .round()
                .max(0.0) as u32;
            for _ in 0..n {
                let ra = (i as f64 + r.uniform()) * cell_w;
                let dec = d0 + r.uniform() * (d1 - d0);
                let mag = m_lo + (1.0 + r.uniform() * span).log10() / a;
                let c = (r.uniform() as f32 - 0.4) * 0.7;
                out.push(CatalogStar {
                    ra_deg: ra,
                    dec_deg: dec,
                    mag: mag as f32,
                    color: [1.0 + c, 1.0, 1.0 - c],
                });
            }
        }
    }
    let r2 = radius_deg.to_radians();
    let (s0, c0) = dec_deg.to_radians().sin_cos();
    out.retain(|s| {
        let (sd, cd) = s.dec_deg.to_radians().sin_cos();
        let cosang = s0 * sd + c0 * cd * (s.ra_deg - ra_deg).to_radians().cos();
        cosang >= r2.cos()
    });
    out
}

/// Gnomonic projection of the sky onto the (unbinned) sensor.
#[derive(Copy, Clone, Debug)]
pub struct Projection {
    /// Centre RA in radians.
    pub ra0: f64,
    /// Centre Dec in radians.
    pub dec0: f64,
    /// Arcseconds per unbinned pixel.
    pub scale_arcsec_px: f64,
    /// Rotation in radians.
    pub rotation: f64,
    /// Sensor centre x in unbinned pixels.
    pub cx: f64,
    /// Sensor centre y in unbinned pixels.
    pub cy: f64,
}

impl Projection {
    /// Unbinned pixel position of a J2000 position (north up, east left at rotation 0).
    #[must_use]
    pub fn project(&self, ra_deg: f64, dec_deg: f64) -> Option<(f64, f64)> {
        let (sd, cd) = dec_deg.to_radians().sin_cos();
        let (s0, c0) = self.dec0.sin_cos();
        let (sa, ca) = (ra_deg.to_radians() - self.ra0).sin_cos();
        let d = s0 * sd + c0 * cd * ca;
        if d <= 1e-6 {
            return None;
        }
        let xi = cd * sa / d * ARCSEC_PER_RAD;
        let eta = (c0 * sd - s0 * cd * ca) / d * ARCSEC_PER_RAD;
        let (dx, dy) = (-xi, -eta);
        let (sr, cr) = self.rotation.sin_cos();
        Some((
            self.cx + (dx * cr - dy * sr) / self.scale_arcsec_px,
            self.cy + (dx * sr + dy * cr) / self.scale_arcsec_px,
        ))
    }
}

/// Colour filter array layout: channel (0 R, 1 G, 2 B) of each 2x2 cell, row-major.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Cfa {
    /// Channels of the 2x2 cell.
    pub pattern: [u8; 4],
    /// Offset of the pattern (x, y).
    pub offset: (u8, u8),
}

impl Cfa {
    /// RGGB.
    pub const RGGB: Self = Self {
        pattern: [0, 1, 1, 2],
        offset: (0, 0),
    };

    #[inline]
    fn channel(self, x: usize, y: usize) -> usize {
        let xx = (x + usize::from(self.offset.0)) & 1;
        let yy = (y + usize::from(self.offset.1)) & 1;
        usize::from(self.pattern[yy * 2 + xx])
    }
}

/// A star ready for stamping, in output pixel coordinates (pixel `i` spans `[i, i+1)`).
#[derive(Copy, Clone, Debug)]
pub struct RenderStar {
    /// Centre x.
    pub x: f32,
    /// Centre y.
    pub y: f32,
    /// Total electrons collected over the exposure (all channels).
    pub flux_e: f32,
    /// PSF FWHM in output pixels.
    pub fwhm_px: f32,
    /// Relative R, G, B content for colour sensors (mean 1, filter response applied).
    pub color: [f32; 3],
}

/// Everything the renderer needs besides the stars.
#[derive(Clone, Debug)]
pub struct RenderParams {
    /// Output width in pixels.
    pub width: usize,
    /// Output height in pixels.
    pub height: usize,
    /// Bayer mosaic (`None` = monochrome).
    pub cfa: Option<Cfa>,
    /// Absolute position of the output's left column in sensor pixels (for the mosaic phase).
    pub origin: (usize, usize),
    /// Maximum ADU value.
    pub max_adu: u16,
    /// Bias level in ADU.
    pub bias_adu: f32,
    /// Electrons per ADU.
    pub e_per_adu: f32,
    /// Read noise in electrons.
    pub read_noise_e: f32,
    /// Mean background (sky plus dark) in electrons per output pixel.
    pub background_e: f32,
    /// Multiplier of all noise (1 = physical).
    pub noise_scale: f32,
    /// Noise seed.
    pub seed: u64,
}

struct Prep {
    x: f32,
    y: f32,
    inv2s2: f32,
    amp: f32,
    radius: f32,
    color: [f32; 3],
}

fn prepare(stars: &[RenderStar], p: &RenderParams) -> Vec<Prep> {
    let mut v = Vec::with_capacity(stars.len());
    for s in stars {
        let sigma = (s.fwhm_px / 2.354_82).max(0.6);
        let amp = s.flux_e / (std::f32::consts::TAU * sigma * sigma);
        if amp < 0.05 {
            continue;
        }
        let radius = (sigma * (2.0 * (2.0 * amp).max(1.0).ln()).sqrt())
            .clamp(2.0, MAX_RADIUS)
            .ceil();
        if s.x + radius < 0.0
            || s.y + radius < 0.0
            || s.x - radius > p.width as f32
            || s.y - radius > p.height as f32
        {
            continue;
        }
        v.push(Prep {
            x: s.x,
            y: s.y,
            inv2s2: 0.5 / (sigma * sigma),
            amp,
            radius,
            color: s.color,
        });
    }
    v
}

/// Render `stars` plus background and noise into `out` (`width * height` values).
///
/// # Panics
/// If `out.len() != width * height`.
pub fn render(p: &RenderParams, stars: &[RenderStar], out: &mut [u16]) {
    assert_eq!(out.len(), p.width * p.height);
    if p.width == 0 || p.height == 0 {
        return;
    }
    let prep = prepare(stars, p);
    let max = f32::from(p.max_adu);
    let inv_gain = 1.0 / p.e_per_adu;
    let mean = p.bias_adu + p.background_e * inv_gain;
    let sigma_adu =
        (p.read_noise_e * p.read_noise_e + p.background_e).sqrt() * inv_gain * p.noise_scale;
    out.par_chunks_mut(p.width * BAND_ROWS)
        .enumerate()
        .for_each(|(band, chunk)| {
            let y0 = band * BAND_ROWS;
            let rows = chunk.len() / p.width;
            let mut rng = Rng::new(p.seed ^ (band as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
            for px in chunk.iter_mut() {
                let v = mean + sigma_adu * rng.gauss();
                *px = (v + 0.5).clamp(0.0, max) as u16;
            }
            let mut wx = [0f32; 2 * MAX_RADIUS as usize + 2];
            for s in &prep {
                let ylo = (s.y - s.radius).floor().max(y0 as f32) as usize;
                let yhi_f = (s.y + s.radius).ceil().min((y0 + rows) as f32);
                if yhi_f <= ylo as f32 {
                    continue;
                }
                let yhi = yhi_f as usize;
                let xlo = (s.x - s.radius).floor().max(0.0) as usize;
                let xhi = ((s.x + s.radius).ceil().min(p.width as f32)) as usize;
                if xhi <= xlo {
                    continue;
                }
                for (i, x) in (xlo..xhi).enumerate() {
                    let dx = x as f32 + 0.5 - s.x;
                    wx[i] = (-dx * dx * s.inv2s2).exp();
                }
                for y in ylo..yhi {
                    let dy = y as f32 + 0.5 - s.y;
                    let wy = s.amp * (-dy * dy * s.inv2s2).exp();
                    let row = &mut chunk[(y - y0) * p.width..(y - y0 + 1) * p.width];
                    for (i, x) in (xlo..xhi).enumerate() {
                        let mut e = wy * wx[i];
                        if let Some(cfa) = &p.cfa {
                            e *= s.color[(*cfa).channel(x + p.origin.0, y + p.origin.1)];
                        }
                        if e < 0.02 {
                            continue;
                        }
                        let n = rng.gauss() * e.sqrt() * p.noise_scale;
                        let add = (e + n) * inv_gain;
                        let v = f32::from(row[x]) + add;
                        row[x] = (v + 0.5).clamp(0.0, max) as u16;
                    }
                }
            }
        });
}

/// Half-flux radius of a star image for a Gaussian of the given FWHM (pixels), for tests.
#[must_use]
pub fn hfr_of_fwhm(fwhm_px: f64) -> f64 {
    // Half-flux radius of a 2D Gaussian: sigma * sqrt(2 ln 2) = FWHM / 2.
    fwhm_px * 0.5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(w: usize, h: usize) -> RenderParams {
        RenderParams {
            width: w,
            height: h,
            cfa: None,
            origin: (0, 0),
            max_adu: 65535,
            bias_adu: 500.0,
            e_per_adu: 1.0,
            read_noise_e: 2.0,
            background_e: 100.0,
            noise_scale: 1.0,
            seed: 7,
        }
    }

    #[test]
    fn catalog_is_deterministic_and_dense() {
        let sky = SkyCfg::default();
        let a = catalog_stars(1, &sky, 83.0, -5.0, 0.6);
        let b = catalog_stars(1, &sky, 83.0, -5.0, 0.6);
        assert_eq!(a, b);
        let area = std::f64::consts::PI * 0.36;
        let density = a.len() as f64 / area;
        assert!((900.0..2200.0).contains(&density), "{density}");
        let c = catalog_stars(2, &sky, 83.0, -5.0, 0.6);
        assert_ne!(a, c);
        // A smaller query is a subset of the larger one.
        let small = catalog_stars(1, &sky, 83.0, -5.0, 0.2);
        assert!(small.iter().all(|s| a.contains(s)));
        // RA wrap-around near 0/360.
        assert!(!catalog_stars(1, &sky, 359.9, 10.0, 0.5).is_empty());
        assert!(!catalog_stars(1, &sky, 10.0, 89.9, 0.5).is_empty());
    }

    #[test]
    fn projection_centre_and_orientation() {
        let p = Projection {
            ra0: 10f64.to_radians(),
            dec0: 20f64.to_radians(),
            scale_arcsec_px: 1.0,
            rotation: 0.0,
            cx: 500.0,
            cy: 400.0,
        };
        let (x, y) = p.project(10.0, 20.0).unwrap();
        assert!((x - 500.0).abs() < 1e-6 && (y - 400.0).abs() < 1e-6);
        let (xe, _) = p.project(10.01, 20.0).unwrap();
        assert!(xe < 500.0, "east is left");
        let (_, yn) = p.project(10.0, 20.01).unwrap();
        assert!(yn < 400.0, "north is up");
        assert!(p.project(190.0, -20.0).is_none());
    }

    #[test]
    fn background_statistics_match_model() {
        let p = params(512, 256);
        let mut buf = vec![0u16; p.width * p.height];
        render(&p, &[], &mut buf);
        let n = buf.len() as f64;
        let mean = buf.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
        let var = buf
            .iter()
            .map(|&v| (f64::from(v) - mean).powi(2))
            .sum::<f64>()
            / n;
        assert!((mean - 600.0).abs() < 1.0, "{mean}");
        let expect = (4.0f64 + 100.0).sqrt();
        assert!((var.sqrt() - expect).abs() < 0.5, "{}", var.sqrt());
    }

    #[test]
    fn star_has_gaussian_profile_and_conserved_flux() {
        let p = params(128, 128);
        let star = RenderStar {
            x: 64.0,
            y: 64.0,
            flux_e: 50_000.0,
            fwhm_px: 4.0,
            color: [1.0; 3],
        };
        let mut buf = vec![0u16; 128 * 128];
        render(&p, &[star], &mut buf);
        let bg = 600.0;
        let total: f64 = buf.iter().map(|&v| f64::from(v) - bg).sum();
        assert!((total - 50_000.0).abs() < 2_500.0, "{total}");
        let peak = f64::from(buf[63 * 128 + 63]) - bg;
        let sigma = 4.0 / 2.354_82;
        let expect =
            50_000.0 / (std::f64::consts::TAU * sigma * sigma) * (-0.25f64 / (sigma * sigma)).exp();
        assert!((peak - expect).abs() < expect * 0.1, "{peak} vs {expect}");
        let edge = f64::from(buf[63 * 128 + 63 + 8]) - bg;
        assert!(edge < peak * 0.1);
    }

    #[test]
    fn bright_star_saturates() {
        let mut p = params(64, 64);
        p.max_adu = 4095;
        let star = RenderStar {
            x: 32.0,
            y: 32.0,
            flux_e: 5.0e6,
            fwhm_px: 3.0,
            color: [1.0; 3],
        };
        let mut buf = vec![0u16; 64 * 64];
        render(&p, &[star], &mut buf);
        assert_eq!(buf[31 * 64 + 31], 4095);
        assert!(buf.iter().all(|&v| v <= 4095));
    }

    #[test]
    fn bayer_star_colour_follows_mosaic() {
        let mut p = params(64, 64);
        p.cfa = Some(Cfa::RGGB);
        p.read_noise_e = 0.0;
        p.background_e = 0.0;
        p.noise_scale = 0.0;
        p.bias_adu = 0.0;
        let star = RenderStar {
            x: 32.0,
            y: 32.0,
            flux_e: 100_000.0,
            fwhm_px: 6.0,
            color: [2.0, 1.0, 0.2],
        };
        let mut buf = vec![0u16; 64 * 64];
        render(&p, &[star], &mut buf);
        // Even row/even col = R, odd row/odd col = B near the centre.
        let r = f64::from(buf[32 * 64 + 32]);
        let g = f64::from(buf[32 * 64 + 33]);
        let b = f64::from(buf[33 * 64 + 33]);
        assert!(r > g * 1.5 && g > b * 3.0, "{r} {g} {b}");
    }

    #[test]
    fn defocused_star_is_wider_and_dimmer() {
        let p = params(128, 128);
        let mk = |fwhm| RenderStar {
            x: 64.0,
            y: 64.0,
            flux_e: 20_000.0,
            fwhm_px: fwhm,
            color: [1.0; 3],
        };
        let mut a = vec![0u16; 128 * 128];
        let mut b = vec![0u16; 128 * 128];
        render(&p, &[mk(3.0)], &mut a);
        render(&p, &[mk(9.0)], &mut b);
        assert!(a.iter().max() > b.iter().max());
        assert!(hfr_of_fwhm(9.0) > hfr_of_fwhm(3.0));
    }
}
