// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/TestSupport/StarFieldRenderer.cs

//! Deterministic synthetic guide-frame renderer for tests: pixel-integrated Gaussian or Moffat
//! PSFs with sub-pixel truth, sky background, Poisson shot noise (via a gain in e-/ADU), Gaussian
//! read noise, bias offset, hot pixels and clipping at a saturation level. Fixed seeds make every
//! frame reproducible: the noise comes from [`DotnetRandom`], the port of the seeded .NET
//! `System.Random`, so frames match the C# renderer bit for bit.

use ferrosky_guide_engine::core::GuideFrame;
use ferrosky_guide_engine::simulation::DotnetRandom;

/// PSF shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PsfShape {
    /// Gaussian.
    #[default]
    Gaussian,
    /// Moffat.
    Moffat,
}

/// A synthetic star. Pixel (i, j) covers [i−0.5, i+0.5] × [j−0.5, j+0.5], so x/y are in PHD2 pixel
/// coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SyntheticStar {
    /// X, px.
    pub x: f64,
    /// Y, px.
    pub y: f64,
    /// Total flux, ADU.
    pub flux: f64,
    /// FWHM, px (C# default 3).
    pub fwhm: f64,
    /// Shape (C# default Gaussian).
    pub shape: PsfShape,
    /// Moffat β (C# default 3).
    pub moffat_beta: f64,
}

impl SyntheticStar {
    /// A star with the C# defaults (FWHM 3, Gaussian, β 3).
    pub fn new(x: f64, y: f64, flux: f64) -> Self {
        Self {
            x,
            y,
            flux,
            fwhm: 3.0,
            shape: PsfShape::Gaussian,
            moffat_beta: 3.0,
        }
    }
}

/// Deterministic synthetic guide-frame renderer (see the module documentation).
#[derive(Debug, Clone)]
pub struct StarFieldRenderer {
    /// Width, px.
    pub width: i32,
    /// Height, px.
    pub height: i32,
    /// Sky background in ADU (above bias).
    pub background: f64,
    /// Bias/offset ADU added to every pixel (noise free).
    pub bias: f64,
    /// Read noise, ADU rms.
    pub read_noise: f64,
    /// Gain in electrons per ADU for shot noise; 0 disables shot noise.
    pub gain: f64,
    /// Clip level (ADU); pixels at or above are set to it.
    pub saturation: u16,
    /// Bits per pixel.
    pub bits_per_pixel: i32,
    /// Noise seed.
    pub seed: i32,
    /// Stars.
    pub stars: Vec<SyntheticStar>,
    /// Hot pixels (absolute value written after noise, before clipping).
    pub hot_pixels: Vec<(i32, i32, u16)>,
}

impl StarFieldRenderer {
    /// A renderer with the C# defaults.
    pub fn new(width: i32, height: i32) -> Self {
        Self {
            width,
            height,
            background: 100.0,
            bias: 500.0,
            read_noise: 5.0,
            gain: 1.0,
            saturation: 65535,
            bits_per_pixel: 16,
            seed: 1,
            stars: Vec::new(),
            hot_pixels: Vec::new(),
        }
    }

    /// Adds a star (FWHM 3, Gaussian by default in C#).
    pub fn add_star(&mut self, x: f64, y: f64, flux: f64, fwhm: f64, shape: PsfShape) -> &mut Self {
        self.stars.push(SyntheticStar {
            fwhm,
            shape,
            ..SyntheticStar::new(x, y, flux)
        });
        self
    }

    /// Adds a Gaussian star with FWHM 3 (the C# defaults of `AddStar`).
    pub fn add_default_star(&mut self, x: f64, y: f64, flux: f64) -> &mut Self {
        self.add_star(x, y, flux, 3.0, PsfShape::Gaussian)
    }

    fn len(&self) -> usize {
        usize::try_from(self.width).unwrap() * usize::try_from(self.height).unwrap()
    }

    /// Noise-free expected ADU image above bias (background + stars).
    pub fn render_expected(&self) -> Vec<f64> {
        let mut img = vec![self.background; self.len()];
        for s in &self.stars {
            self.add_psf(&mut img, s);
        }
        img
    }

    /// Renders a frame with noise; `seed` overrides [`StarFieldRenderer::seed`].
    pub fn render(&self, seed: Option<i32>) -> GuideFrame {
        let expected = self.render_expected();
        let mut rng = DotnetRandom::new(seed.unwrap_or(self.seed));
        let mut f = GuideFrame::new(self.width, self.height);
        f.bits_per_pixel = self.bits_per_pixel;
        f.exposure_ms = 2000.0;
        let max = f64::from(self.saturation).min(f64::from((1i32 << self.bits_per_pixel) - 1));
        for (i, &e) in expected.iter().enumerate() {
            let mut v = e;
            if self.gain > 0.0 {
                v = poisson(&mut rng, v * self.gain) / self.gain;
            }
            v += self.bias + self.read_noise * normal(&mut rng);
            v = v.round_ties_even();
            if v < 0.0 {
                v = 0.0;
            }
            if v > max {
                v = max;
            }
            f.pixels[i] = v as u16;
        }
        for &(x, y, value) in &self.hot_pixels {
            f[(x, y)] = f64::from(value).min(max) as u16;
        }
        f
    }

    fn add_psf(&self, img: &mut [f64], s: &SyntheticStar) {
        let sigma = s.fwhm / 2.354_820_045_030_949_3;
        let r = if s.shape == PsfShape::Gaussian {
            (6.0 * sigma).ceil() as i32 + 1
        } else {
            (8.0 * s.fwhm).ceil() as i32 + 1
        };
        let x0 = 0.max(s.x.floor() as i32 - r);
        let x1 = (self.width - 1).min(s.x.ceil() as i32 + r);
        let y0 = 0.max(s.y.floor() as i32 - r);
        let y1 = (self.height - 1).min(s.y.ceil() as i32 + r);
        let w = self.width as usize;
        if s.shape == PsfShape::Gaussian {
            // exact pixel integration: separable erf differences
            let k = 1.0 / (2f64.sqrt() * sigma);
            let fx: Vec<f64> = (x0..=x1)
                .map(|x| {
                    let x = f64::from(x);
                    0.5 * (erf((x + 0.5 - s.x) * k) - erf((x - 0.5 - s.x) * k))
                })
                .collect();
            let fy: Vec<f64> = (y0..=y1)
                .map(|y| {
                    let y = f64::from(y);
                    0.5 * (erf((y + 0.5 - s.y) * k) - erf((y - 0.5 - s.y) * k))
                })
                .collect();
            for y in y0..=y1 {
                for x in x0..=x1 {
                    img[y as usize * w + x as usize] +=
                        s.flux * fx[(x - x0) as usize] * fy[(y - y0) as usize];
                }
            }
        } else {
            const SS: i32 = 8;
            // Moffat, 8x8 supersampled, normalised: I(r) = (β−1)/(π α²) (1 + r²/α²)^−β
            let beta = s.moffat_beta;
            let alpha = s.fwhm / (2.0 * (2f64.powf(1.0 / beta) - 1.0).sqrt());
            let norm = (beta - 1.0) / (std::f64::consts::PI * alpha * alpha);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let mut sum = 0.0;
                    for j in 0..SS {
                        let py = f64::from(y) - 0.5 + (f64::from(j) + 0.5) / f64::from(SS) - s.y;
                        for i in 0..SS {
                            let px =
                                f64::from(x) - 0.5 + (f64::from(i) + 0.5) / f64::from(SS) - s.x;
                            sum += norm * (1.0 + (px * px + py * py) / (alpha * alpha)).powf(-beta);
                        }
                    }
                    img[y as usize * w + x as usize] += s.flux * sum / f64::from(SS * SS);
                }
            }
        }
    }
}

/// Standard normal deviate (Box-Muller on two `NextDouble`s, as the C# helper).
pub fn normal(rng: &mut DotnetRandom) -> f64 {
    let u1 = 1.0 - rng.next_double();
    let u2 = rng.next_double();
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

/// Poisson deviate: Knuth up to λ = 60, normal approximation above.
pub fn poisson(rng: &mut DotnetRandom, lambda: f64) -> f64 {
    if lambda <= 0.0 {
        return 0.0;
    }
    if lambda > 60.0 {
        return (lambda + lambda.sqrt() * normal(rng))
            .round_ties_even()
            .max(0.0);
    }
    let l = (-lambda).exp();
    let mut p = 1.0;
    let mut k = 0;
    loop {
        k += 1;
        p *= rng.next_double();
        if p <= l {
            break;
        }
    }
    f64::from(k - 1)
}

/// erf with |error| < 1.2e-7 (Numerical Recipes erfc Chebyshev approximation).
// The nested Horner form takes rustfmt about 25 s per pass (exponential in the nesting
// depth); every test that includes this module would pay it, so the layout is kept as is.
#[rustfmt::skip]
pub fn erf(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let ans = t
        * (-z * z - 1.265_512_23
            + t * (1.000_023_68
                + t * (0.374_091_96
                    + t * (0.096_784_18
                        + t * (-0.186_288_06
                            + t * (0.278_868_07
                                + t * (-1.135_203_98
                                    + t * (1.488_515_87
                                        + t * (-0.822_152_23 + t * 0.170_872_77)))))))))
            .exp();
    if x >= 0.0 { 1.0 - ans } else { ans - 1.0 }
}
