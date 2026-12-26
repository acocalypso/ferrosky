// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/DitherOffsetSelector.cs

//! Dither offset selection. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/DitherOffsetSelector.cs`.
//!
//! The direct guider dithers around the original pointing: each dither picks a new target
//! offset (normally distributed distance with σ = the dither amount, clamped to ±3σ, at a random
//! angle) and moves from the previous target to it. Candidates that move less than the minimum
//! are rejected; after [`MAX_SELECTION_ATTEMPTS`] a deterministic fallback is used.

use std::f64::consts::PI;

use ferrosky_guide_engine::simulation::dotnet_random::DotnetRandom;

/// Candidates tried before the fallback (C# `MaxSelectionAttempts`).
pub const MAX_SELECTION_ATTEMPTS: usize = 100;

/// A dither target offset from the original pointing, pixels (C# `DitherOffset`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DitherOffset {
    /// West–east (RA) offset, pixels.
    pub west_east_pixels: f64,
    /// North–south (Dec) offset, pixels.
    pub north_south_pixels: f64,
}

impl DitherOffset {
    /// An offset of `west_east_pixels` and `north_south_pixels`.
    #[must_use]
    pub const fn new(west_east_pixels: f64, north_south_pixels: f64) -> Self {
        Self {
            west_east_pixels,
            north_south_pixels,
        }
    }
}

/// Produces a candidate offset for a dither amount (pixels).
pub type CandidateFactory = Box<dyn FnMut(f64) -> DitherOffset + Send>;

/// Chooses dither targets (C# `DitherOffsetSelector`).
pub struct DitherOffsetSelector {
    candidate_factory: CandidateFactory,
}

impl std::fmt::Debug for DitherOffsetSelector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DitherOffsetSelector")
            .finish_non_exhaustive()
    }
}

impl Default for DitherOffsetSelector {
    fn default() -> Self {
        Self::new()
    }
}

impl DitherOffsetSelector {
    /// A selector drawing random candidates (C# `new Random()`).
    #[must_use]
    pub fn new() -> Self {
        let mut random = DotnetRandom::from_entropy();
        Self::with_factory(Box::new(move |px| generate_candidate(px, &mut random)))
    }

    /// A selector drawing candidates from `factory` (tests).
    #[must_use]
    pub fn with_factory(factory: CandidateFactory) -> Self {
        Self {
            candidate_factory: factory,
        }
    }

    /// The next target from `previous`: a candidate that moves at least the (normalised)
    /// minimum, else the fallback. With `ra_only` the north–south offset stays.
    pub fn select_offset(
        &mut self,
        previous: DitherOffset,
        dither_pixels: f64,
        minimum_dither_pixels: f64,
        ra_only: bool,
    ) -> DitherOffset {
        let minimum = normalize_minimum(dither_pixels, minimum_dither_pixels);
        for _ in 0..MAX_SELECTION_ATTEMPTS {
            let mut candidate = (self.candidate_factory)(dither_pixels);
            if ra_only {
                candidate =
                    DitherOffset::new(candidate.west_east_pixels, previous.north_south_pixels);
            }
            if meets_minimum(previous, candidate, minimum, ra_only) {
                return candidate;
            }
        }
        generate_fallback(previous, minimum, ra_only)
    }
}

/// The minimum within `0..=dither_pixels` (C# `NormalizeMinimum`): NaN and non-positive give 0,
/// too large values the dither amount.
#[must_use]
pub fn normalize_minimum(dither_pixels: f64, minimum_dither_pixels: f64) -> f64 {
    let maximum = if dither_pixels.is_finite() && dither_pixels > 0.0 {
        dither_pixels
    } else {
        0.0
    };
    if minimum_dither_pixels.is_nan() || minimum_dither_pixels <= 0.0 {
        return 0.0;
    }
    if minimum_dither_pixels == f64::INFINITY || minimum_dither_pixels > maximum {
        return maximum;
    }
    minimum_dither_pixels
}

/// Standard normal deviate (Box–Muller, as Accord's `NormalDistribution.Random`).
fn standard_normal(random: &mut DotnetRandom) -> f64 {
    let u1 = 1.0 - random.next_double();
    let u2 = random.next_double();
    (-2.0 * u1.ln()).sqrt() * (2.0 * PI * u2).cos()
}

fn generate_candidate(dither_pixels: f64, random: &mut DotnetRandom) -> DitherOffset {
    let angle = random.next_double() * PI;
    let distance = (standard_normal(random) * dither_pixels)
        .clamp(-3.0 * dither_pixels.abs(), 3.0 * dither_pixels.abs());
    DitherOffset::new(distance * angle.cos(), distance * angle.sin())
}

fn meets_minimum(
    previous: DitherOffset,
    candidate: DitherOffset,
    minimum: f64,
    ra_only: bool,
) -> bool {
    let we = candidate.west_east_pixels - previous.west_east_pixels;
    if ra_only {
        return we.abs() >= minimum;
    }
    let ns = candidate.north_south_pixels - previous.north_south_pixels;
    we.hypot(ns) >= minimum
}

fn generate_fallback(previous: DitherOffset, minimum: f64, ra_only: bool) -> DitherOffset {
    if minimum <= 0.0 {
        return previous;
    }
    if ra_only {
        let direction = if previous.west_east_pixels > 0.0 {
            -1.0
        } else {
            1.0
        };
        return DitherOffset::new(
            previous.west_east_pixels + direction * minimum,
            previous.north_south_pixels,
        );
    }
    let distance = previous.west_east_pixels.hypot(previous.north_south_pixels);
    if distance == 0.0 {
        return DitherOffset::new(minimum, 0.0);
    }
    DitherOffset::new(
        previous.west_east_pixels - minimum * previous.west_east_pixels / distance,
        previous.north_south_pixels - minimum * previous.north_south_pixels / distance,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixed(seq: Vec<DitherOffset>) -> DitherOffsetSelector {
        let mut i = 0;
        DitherOffsetSelector::with_factory(Box::new(move |_| {
            let o = seq[i % seq.len()];
            i += 1;
            o
        }))
    }

    #[test]
    fn normalize_minimum_clamps() {
        assert!(normalize_minimum(5.0, f64::NAN).abs() < f64::EPSILON);
        assert!(normalize_minimum(5.0, -1.0).abs() < f64::EPSILON);
        assert!((normalize_minimum(5.0, 7.0) - 5.0).abs() < f64::EPSILON);
        assert!((normalize_minimum(5.0, f64::INFINITY) - 5.0).abs() < f64::EPSILON);
        assert!((normalize_minimum(5.0, 2.0) - 2.0).abs() < f64::EPSILON);
        assert!(normalize_minimum(f64::NAN, 2.0).abs() < f64::EPSILON);
    }

    #[test]
    fn rejects_candidates_below_the_minimum() {
        let mut s = fixed(vec![
            DitherOffset::new(0.5, 0.0),
            DitherOffset::new(3.0, 4.0),
        ]);
        let o = s.select_offset(DitherOffset::default(), 5.0, 2.0, false);
        assert_eq!(o, DitherOffset::new(3.0, 4.0));
    }

    #[test]
    fn ra_only_keeps_north_south() {
        let mut s = fixed(vec![DitherOffset::new(3.0, 4.0)]);
        let o = s.select_offset(DitherOffset::new(0.0, 1.5), 5.0, 0.0, true);
        assert_eq!(o, DitherOffset::new(3.0, 1.5));
    }

    #[test]
    fn falls_back_after_the_attempts() {
        let mut s = fixed(vec![DitherOffset::new(0.0, 0.0)]);
        assert_eq!(
            s.select_offset(DitherOffset::default(), 5.0, 2.0, false),
            DitherOffset::new(2.0, 0.0)
        );
        // towards the origin
        let mut s = fixed(vec![DitherOffset::new(3.0, 4.0)]);
        assert_eq!(
            s.select_offset(DitherOffset::new(3.0, 4.0), 5.0, 2.5, false),
            DitherOffset::new(1.5, 2.0)
        );
        // RA only: away from the sign of the previous offset
        let mut s = fixed(vec![DitherOffset::new(1.0, 0.0)]);
        assert_eq!(
            s.select_offset(DitherOffset::new(1.0, 0.0), 5.0, 2.0, true),
            DitherOffset::new(-1.0, 0.0)
        );
        // no minimum: the previous offset
        let mut s = fixed(vec![DitherOffset::new(0.0, 0.0)]);
        let prev = DitherOffset::new(1.0, 1.0);
        assert_eq!(
            s.select_offset(prev, 5.0, 0.0, false),
            DitherOffset::new(0.0, 0.0)
        );
        assert_eq!(generate_fallback(prev, 0.0, false), prev);
    }

    #[test]
    fn random_candidates_stay_within_three_sigma() {
        let mut s = DitherOffsetSelector::new();
        let mut prev = DitherOffset::default();
        for _ in 0..500 {
            let o = s.select_offset(prev, 2.0, 0.5, false);
            assert!(o.west_east_pixels.hypot(o.north_south_pixels) <= 6.0 + 1e-9);
            assert!(
                (o.west_east_pixels - prev.west_east_pixels)
                    .hypot(o.north_south_pixels - prev.north_south_pixels)
                    >= 0.5 - 1e-9
            );
            prev = o;
        }
    }
}
