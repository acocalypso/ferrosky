// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Synthetic focus runs with a known best position.
//!
//! A star is the seeing disc (a core and a wing Gaussian) convolved with the shadow of the
//! aperture: a disc for a refractor, a ring for a mirror with a central obstruction. The frames
//! carry shot and read noise, a sky gradient, hot pixels and saturated stars. One focuser step
//! is one micrometre.

use ferrosky_autofocus::fit::FocusPoint;
use ferrosky_autofocus::run::{FocusStep, RunOptions};
use ferrosky_autofocus::sweep::{extension, unreliable};
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_image::stars::StarAnalysis;
use std::f64::consts::PI;
use std::time::Duration;

/// Wavelength of the critical focus zone, in micrometres.
const WAVELENGTH_UM: f64 = 0.55;
const PIXEL_UM: f64 = 3.76;
const PEDESTAL: f64 = 500.0;
const SKY: f64 = 800.0;
const READ_NOISE: f64 = 2.5;
const PROFILE_STEP: f64 = 0.1;

/// Small reproducible random source.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut rng = Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x5bd1_e995);
        for _ in 0..4 {
            rng.uniform();
        }
        rng
    }

    pub fn uniform(&mut self) -> f64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11) as f64 / (1_u64 << 53) as f64
    }

    fn normal(&mut self) -> f64 {
        let radius = (-2.0 * (1.0 - self.uniform()).ln()).sqrt();
        radius * (2.0 * PI * self.uniform()).cos()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Telescope {
    pub name: &'static str,
    pub focal_ratio: f64,
    /// Diameter of the central obstruction as a share of the aperture.
    pub obstruction: f64,
    /// Full width at half maximum of a focused star, in pixels.
    pub seeing_px: f64,
}

pub const REFRACTOR: Telescope = Telescope {
    name: "refractor f/5.6",
    focal_ratio: 5.6,
    obstruction: 0.0,
    seeing_px: 2.0,
};
pub const NEWTONIAN: Telescope = Telescope {
    name: "Newtonian f/4, 32 %",
    focal_ratio: 4.0,
    obstruction: 0.32,
    seeing_px: 3.0,
};
pub const CASSEGRAIN: Telescope = Telescope {
    name: "Cassegrain f/7, 38 %",
    focal_ratio: 7.0,
    obstruction: 0.38,
    seeing_px: 5.0,
};

impl Telescope {
    /// Full width of the critical focus zone in focuser steps.
    pub fn focus_zone(&self) -> f64 {
        4.88 * WAVELENGTH_UM * self.focal_ratio.powi(2)
    }

    /// Focuser steps per sample, so that a star at the end of the sweep measures `growth` times
    /// its size in focus.
    pub fn step_size(&self, samples: u8, growth: f64) -> u32 {
        let blur = growth * self.seeing_px * 1.5;
        (blur * self.focal_ratio * PIXEL_UM / f64::from(samples / 2)).round() as u32
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub name: &'static str,
    pub stars: usize,
    /// Electrons of the faintest and the brightest possible star.
    pub flux: (f64, f64),
}

pub const NORMAL: Field = Field {
    name: "normal",
    stars: 120,
    flux: (3e3, 3e6),
};
pub const FAINT: Field = Field {
    name: "faint",
    stars: 25,
    flux: (2.5e3, 2.5e4),
};
pub const CROWDED: Field = Field {
    name: "crowded",
    stars: 1500,
    flux: (1.5e3, 3e6),
};

/// Radial brightness of one star with a total flux of one, and its true sizes.
pub struct Profile {
    samples: Vec<f64>,
    /// Radius that holds half of the flux.
    pub half_flux: f64,
    /// Mean radius weighted with the flux.
    pub mean_radius: f64,
}

/// `exp(-x) I0(x)`, Abramowitz and Stegun 9.8.1 and 9.8.2.
fn bessel_i0e(x: f64) -> f64 {
    if x < 3.75 {
        let t = (x / 3.75).powi(2);
        let series = [
            0.004_581_3,
            0.036_076_8,
            0.265_973_2,
            1.206_749_2,
            3.089_942_4,
            3.515_622_9,
            1.0,
        ];
        series.iter().fold(0.0, |sum, c| sum * t + c) * (-x).exp()
    } else {
        let t = 3.75 / x;
        let series = [
            0.003_923_77,
            -0.016_476_33,
            0.026_355_37,
            -0.020_577_06,
            0.009_162_81,
            -0.001_575_65,
            0.002_253_19,
            0.013_285_92,
            0.398_942_28,
        ];
        series.iter().fold(0.0, |sum, c| sum * t + c) / x.sqrt()
    }
}

impl Profile {
    pub fn new(telescope: &Telescope, defocus_um: f64) -> Self {
        let outer = (defocus_um.abs() / telescope.focal_ratio / PIXEL_UM / 2.0).max(1e-3);
        let inner = outer * telescope.obstruction;
        let core = telescope.seeing_px / 2.3548 * 0.95;
        let gaussians = [(0.8, core), (0.2, 2.2 * core)];
        let end = outer + 6.0 * gaussians[1].1;
        let samples: Vec<f64> = (0..=(end / PROFILE_STEP) as usize)
            .map(|index| {
                let r = index as f64 * PROFILE_STEP;
                gaussians
                    .iter()
                    .map(|(share, sigma)| {
                        let steps = (((outer - inner) / sigma * 8.0) as usize).max(16);
                        let width = (outer - inner) / steps as f64;
                        let sum: f64 = (0..steps)
                            .map(|step| {
                                let rho = inner + (step as f64 + 0.5) * width;
                                let exponent = -(r - rho).powi(2) / (2.0 * sigma * sigma);
                                rho * exponent.exp() * bessel_i0e(r * rho / (sigma * sigma))
                            })
                            .sum();
                        share * sum * width / (sigma * sigma)
                    })
                    .sum::<f64>()
                    / (PI * (outer * outer - inner * inner))
            })
            .collect();
        let ring = |index: usize| {
            let r = index as f64 * PROFILE_STEP;
            samples[index] * 2.0 * PI * r * PROFILE_STEP
        };
        let total: f64 = (0..samples.len()).map(ring).sum();
        let mean_radius = (0..samples.len())
            .map(|index| ring(index) * index as f64 * PROFILE_STEP)
            .sum::<f64>()
            / total;
        let mut sum = 0.0;
        let half = (0..samples.len())
            .find(|index| {
                sum += ring(*index);
                sum >= total / 2.0
            })
            .unwrap();
        Self {
            half_flux: half as f64 * PROFILE_STEP,
            mean_radius,
            samples,
        }
    }

    fn at(&self, radius: f64) -> f64 {
        let place = radius / PROFILE_STEP;
        let index = place as usize;
        if index + 1 >= self.samples.len() {
            return 0.0;
        }
        let share = place - index as f64;
        self.samples[index] * (1.0 - share) + self.samples[index + 1] * share
    }

    fn radius(&self) -> f64 {
        (self.samples.len() - 1) as f64 * PROFILE_STEP
    }
}

/// One night's field in front of one telescope.
pub struct Scene {
    pub telescope: Telescope,
    pub width: usize,
    pub height: usize,
    pub sensor: SensorType,
    /// Position of the best focus.
    pub focus: f64,
    pub stars: Vec<(f64, f64, f64)>,
    hot: Vec<(usize, f64)>,
    seed: u64,
}

impl Scene {
    pub fn new(
        telescope: Telescope,
        field: Field,
        sensor: SensorType,
        (width, height): (usize, usize),
        seed: u64,
    ) -> Self {
        let mut rng = Rng::new(seed);
        let megapixels = (width * height) as f64 / 1.08e6;
        let count = (field.stars as f64 * megapixels).round() as usize;
        let stars = (0..count)
            .map(|_| {
                // Ten times fainter means about six times as many stars.
                let flux = field.flux.0 * (1.0 - rng.uniform()).powf(-1.25);
                (
                    rng.uniform() * width as f64,
                    rng.uniform() * height as f64,
                    flux.min(field.flux.1),
                )
            })
            .collect();
        let hot = (0..(40.0 * megapixels) as usize)
            .map(|_| {
                let index = (rng.uniform() * (width * height) as f64) as usize;
                (index, 1000.0 * (1.0 - rng.uniform()).powf(-1.5))
            })
            .collect();
        Self {
            telescope,
            width,
            height,
            sensor,
            focus: 10_000.0 + rng.uniform() * 100.0,
            stars,
            hot,
            seed,
        }
    }

    pub fn profile(&self, position: i32) -> Profile {
        Profile::new(&self.telescope, f64::from(position) - self.focus)
    }

    /// The picture at a focuser position. The same position gives the same noise.
    pub fn frame(&self, position: i32) -> RawFrame {
        let profile = self.profile(position);
        let (width, height) = (self.width, self.height);
        let mosaic = !matches!(self.sensor, SensorType::Monochrome);
        // Transmission of an RGGB filter for star light and sky.
        let filter = |x: usize, y: usize| match (mosaic, x % 2, y % 2) {
            (false, ..) => 1.0,
            (true, 0, 0) => 0.6,
            (true, 1, 1) => 0.45,
            _ => 0.9,
        };
        let mut light: Vec<f64> = (0..width * height)
            .map(|index| {
                let (x, y) = (index % width, index / width);
                SKY * (1.0 + 0.3 * x as f64 / width as f64 + 0.1 * y as f64 / height as f64)
            })
            .collect();
        let reach = profile.radius().ceil();
        // Focused stars change within a pixel.
        let sub: &[f64] = if profile.half_flux < 4.0 {
            &[-1.0 / 3.0, 0.0, 1.0 / 3.0]
        } else {
            &[0.0]
        };
        let share = 1.0 / (sub.len() * sub.len()) as f64;
        for &(sx, sy, flux) in &self.stars {
            let left = (sx - reach).max(0.0) as usize;
            let top = (sy - reach).max(0.0) as usize;
            let right = ((sx + reach) as usize).min(width - 1);
            let bottom = ((sy + reach) as usize).min(height - 1);
            for y in top..=bottom {
                for x in left..=right {
                    let mut value = 0.0;
                    for v in sub {
                        for u in sub {
                            value += profile.at((x as f64 + u - sx).hypot(y as f64 + v - sy));
                        }
                    }
                    light[y * width + x] += flux * value * share;
                }
            }
        }
        let mut rng = Rng::new(self.seed ^ (u64::from(position.unsigned_abs()) << 20));
        for (index, value) in light.iter_mut().enumerate() {
            *value *= filter(index % width, index / width);
            *value += value.sqrt() * rng.normal() + READ_NOISE * rng.normal() + PEDESTAL;
        }
        for &(index, extra) in &self.hot {
            light[index] += extra;
        }
        let pixels = light
            .iter()
            .map(|value| value.round().clamp(0.0, 65_535.0) as u16)
            .collect();
        RawFrame {
            pixels: Pixels::from_vec(pixels),
            width: width as u32,
            height: height as u32,
            bit_depth: 16,
            sensor_type: self.sensor,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::from_secs(4),
        }
    }

    /// Measure a whole sweep like the autofocus job: with the extension of a one-sided sweep and
    /// without the steps that cannot be trusted. `center` is where the focuser starts.
    pub fn sweep(
        &self,
        options: &RunOptions,
        center: i32,
        detect: &dyn Fn(&RawFrame) -> StarAnalysis,
    ) -> Sweep {
        let mut steps: Vec<FocusStep> = Vec::new();
        let mut analyses = Vec::new();
        let mut planned = options.positions(center, 0, 100_000).unwrap().into_iter();
        while let Some(position) = planned
            .next()
            .or_else(|| extension(&steps, options, 0, 100_000))
        {
            let analysis = detect(&self.frame(position));
            let hfr = analysis.median_hfr_px();
            steps.push(FocusStep {
                index: steps.len() as u16,
                position,
                value: hfr.unwrap_or(0.0),
                star_count: Some(analysis.stars.len() as u32),
                hfr_px: hfr,
                fwhm_px: analysis.median_fwhm_px(),
                exposure_s: 4.0,
                rejected: false,
                preview: None,
            });
            analyses.push(analysis);
        }
        let marks = unreliable(&steps);
        let points = steps
            .iter()
            .zip(&marks)
            .filter(|(_, unreliable)| !**unreliable)
            .map(|(step, _)| FocusPoint {
                position: step.position,
                value: step.value,
            })
            .collect();
        Sweep {
            steps,
            analyses,
            points,
        }
    }
}

/// Everything a sweep measured.
pub struct Sweep {
    pub steps: Vec<FocusStep>,
    pub analyses: Vec<StarAnalysis>,
    /// The steps that take part in the fit.
    pub points: Vec<FocusPoint>,
}
