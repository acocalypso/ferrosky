// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/SimulatedSky.cs

//! The simulated sky: a fixed star field plus the atmosphere (seeing image motion, transparency,
//! occlusions). Pure functions of time; thread-safe.
//!
//! Seeing image motion is modelled per star as piecewise-constant Gaussian noise on cells of
//! `SkySimConfig::seeing_coherence_ms`, split into a component common to all stars and an
//! independent per-star component (`seeing_common_fraction` of the variance is
//! common). The slow layers (`seeing_layers`) add motion common to all stars on cells of their own.
//! Cell values are hashed from (seed, stream, cell index), so evaluation order does not matter.

#![allow(
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "faithful port: literal C# integer conversions"
)]

use std::sync::{Mutex, PoisonError};

use super::config::{SeeingLayer, SimStar, SkyOffset, SkySimConfig, TransparencyWindow};
use super::sim_random::{SimRng, hash};

/// Hash streams of the slow layers (2 per layer), far from the fast ones (0, 1, 16 + 2 per star).
const LAYER_STREAMS: u64 = 0x5EE0_0000;

/// The simulated sky (see the module documentation).
#[derive(Debug)]
pub struct SimulatedSky {
    cell_sec: f64,
    cell_sigma: f64,
    common_weight: f64,
    independent_weight: f64,
    seed: u64,
    added_transparency: Mutex<Vec<TransparencyWindow>>,
    /// The configuration.
    pub config: SkySimConfig,
    /// The star field.
    pub stars: Vec<SimStar>,
}

impl SimulatedSky {
    /// Creates the sky over an explicit star list.
    #[must_use]
    pub fn new(config: SkySimConfig, stars: Vec<SimStar>) -> Self {
        let cell_sec = config.seeing_coherence_ms.max(1.0) / 1000.0;
        let cell_sigma = config.seeing_jitter_arcsec.max(0.0) * (1.0 / cell_sec).sqrt();
        let f = config.seeing_common_fraction.clamp(0.0, 1.0);
        Self {
            cell_sec,
            cell_sigma,
            common_weight: f.sqrt(),
            independent_weight: (1.0 - f).sqrt(),
            seed: i64::from(config.seeing_seed).cast_unsigned(),
            added_transparency: Mutex::new(Vec::new()),
            config,
            stars,
        }
    }

    /// Generates a random star field of `random_star_count` stars uniformly spread
    /// over a sensor of `width` x `height` px (minus `margin_px`, C# default 16),
    /// converted to sky offsets with `sensor_to_sky`. Magnitudes follow a
    /// `N(m) ∝ 10^(0.3 m)` luminosity function between the configured limits.
    pub fn generate_random_field(
        config: &SkySimConfig,
        sensor_to_sky: impl Fn(f64, f64) -> SkyOffset,
        width: i32,
        height: i32,
        margin_px: i32,
    ) -> Vec<SimStar> {
        let mut rng =
            SimRng::from_keys(&[i64::from(config.star_field_seed).cast_unsigned(), 0xF1E1D]);
        let count = usize::try_from(config.random_star_count).unwrap_or(0);
        let mut list = Vec::with_capacity(count);
        let m0 = config.brightest_magnitude;
        let m1 = config.faintest_magnitude.max(m0);
        let k = 0.3 * std::f64::consts::LN_10; // ln(10)·0.3
        for _ in 0..count {
            let x = rng.uniform(f64::from(margin_px), f64::from(width - 1 - margin_px));
            let y = rng.uniform(f64::from(margin_px), f64::from(height - 1 - margin_px));
            // inverse CDF of density ∝ exp(k m) on [m0, m1]
            let u = rng.next_double();
            let mag = if m1 > m0 {
                ((k * m0).exp() + u * ((k * m1).exp() - (k * m0).exp())).ln() / k
            } else {
                m0
            };
            let s = sensor_to_sky(x, y);
            list.push(SimStar::new(s.ra, s.dec, mag));
        }
        list
    }

    /// Adds a transparency change at run time (e.g. clouds injected from a UI); thread-safe.
    pub fn add_transparency_window(&self, window: TransparencyWindow) {
        self.added_transparency
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(window);
    }

    /// Atmospheric transmission (0..1) at time `t`.
    #[must_use]
    pub fn transparency_at(&self, t: f64) -> f64 {
        let added = self
            .added_transparency
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut tr = 1.0;
        for w in self.config.transparency.iter().chain(added.iter()) {
            if t < w.start_sec || t > w.end_sec {
                continue;
            }
            let mut v = w.transmission;
            if w.ramp_sec > 0.0 {
                if t < w.start_sec + w.ramp_sec {
                    v = 1.0 + (w.transmission - 1.0) * (t - w.start_sec) / w.ramp_sec;
                } else if t > w.end_sec - w.ramp_sec {
                    v = 1.0 + (w.transmission - 1.0) * (w.end_sec - t) / w.ramp_sec;
                }
            }
            tr *= v.clamp(0.0, 1.0);
        }
        tr
    }

    /// True when star `star_index` is occluded (flux 0) at time `t`.
    #[must_use]
    pub fn is_occluded(&self, star_index: i32, t: f64) -> bool {
        self.config.occlusions.iter().any(|o| {
            t >= o.start_sec
                && t <= o.end_sec
                && (o.star_index.is_none() || o.star_index == Some(star_index))
        })
    }

    /// Mean seeing displacement of star `star_index` (arcsec on the sky, RA East / Dec North)
    /// averaged over `[t0, t1]`.
    #[must_use]
    pub fn seeing_offset(&self, star_index: i32, t0: f64, mut t1: f64) -> SkyOffset {
        if t1 <= t0 {
            t1 = t0 + 1e-9;
        }
        let mut offset = self.fast_seeing_offset(star_index, t0, t1);
        for (i, layer) in self.config.seeing_layers.iter().enumerate() {
            offset = offset + self.layer_offset(i, layer, t0, t1);
        }
        offset
    }

    // a slow layer, common to all stars: the time-weighted mean of its cells over [t0, t1]
    fn layer_offset(&self, layer: usize, config: &SeeingLayer, t0: f64, t1: f64) -> SkyOffset {
        if config.cell_sec.is_nan()
            || config.cell_sec <= 0.0
            || config.sigma_arcsec.is_nan()
            || config.sigma_arcsec <= 0.0
        {
            return SkyOffset::ZERO;
        }
        let c0 = (t0 / config.cell_sec).floor() as i64;
        let c1 = (t1 / config.cell_sec).floor() as i64;
        let (mut ra, mut dec) = (0.0, 0.0);
        let stream = LAYER_STREAMS + 2 * layer as u64;
        for c in c0..=c1 {
            let w = t1.min((c + 1) as f64 * config.cell_sec) - t0.max(c as f64 * config.cell_sec);
            if w <= 0.0 {
                continue;
            }
            ra += w * hash::gaussian(self.seed, stream, c as u64);
            dec += w * hash::gaussian(self.seed, stream + 1, c as u64);
        }
        let norm = config.sigma_arcsec / (t1 - t0);
        SkyOffset::new(ra * norm, dec * norm)
    }

    fn fast_seeing_offset(&self, star_index: i32, t0: f64, t1: f64) -> SkyOffset {
        if self.cell_sigma <= 0.0 {
            return SkyOffset::ZERO;
        }
        let c0 = (t0 / self.cell_sec).floor() as i64;
        let c1 = (t1 / self.cell_sec).floor() as i64;
        let (mut ra, mut dec) = (0.0, 0.0);
        let star_stream = 16 + 2 * i64::from(star_index) as u64;
        for c in c0..=c1 {
            let a = t0.max(c as f64 * self.cell_sec);
            let b = t1.min((c + 1) as f64 * self.cell_sec);
            if b <= a {
                continue;
            }
            let w = b - a;
            let uc = c as u64;
            ra += w
                * (self.common_weight * hash::gaussian(self.seed, 0, uc)
                    + self.independent_weight * hash::gaussian(self.seed, star_stream, uc));
            dec += w
                * (self.common_weight * hash::gaussian(self.seed, 1, uc)
                    + self.independent_weight * hash::gaussian(self.seed, star_stream + 1, uc));
        }
        let norm = self.cell_sigma / (t1 - t0);
        SkyOffset::new(ra * norm, dec * norm)
    }
}
