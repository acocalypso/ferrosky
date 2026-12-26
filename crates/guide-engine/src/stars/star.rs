// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stars/Star.cs

//! A measured star and a tracked guide star (PHD2 `Star`, `GuideStar`).
//!
//! T48 ports the data and the state helpers. `Star::find` (PHD2 `Star::Find`) is added by T50 in
//! `star_finder.rs` and `GuideStar::auto_find` in `star_auto_finder.rs`, as inherent `impl`
//! blocks there.

use std::ops::{Deref, DerefMut};

use serde::{Deserialize, Serialize};

use crate::core::guide_point::GuidePoint;

/// Star find mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum StarFindMode {
    /// Centroid (PHD2 default).
    #[default]
    Centroid,
    /// Peak pixel.
    Peak,
}

/// Result of a star find (PHD2 `FindResult`, C# order and values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[repr(i32)]
pub enum StarFindResult {
    /// Found.
    Ok = 0,
    /// Found, but saturated.
    Saturated,
    /// SNR too low.
    LowSnr,
    /// Mass too low.
    LowMass,
    /// HFD too low (hot pixel).
    LowHfd,
    /// HFD too high.
    HighHfd,
    /// Too near the frame edge.
    TooNearEdge,
    /// Mass changed abruptly.
    MassChange,
    /// Not found or not measured.
    #[default]
    Error,
}

impl StarFindResult {
    /// True for `Ok` and `Saturated` (C# static `Star.WasFound(result)`).
    #[must_use]
    pub fn was_found(self) -> bool {
        matches!(self, Self::Ok | Self::Saturated)
    }
}

/// A measured star (port of PHD2 `Star`). `Clone` is the C# copy constructor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Star {
    /// Position; invalid until found.
    pub position: GuidePoint,
    /// Mass (integrated flux above background).
    pub mass: f64,
    /// Signal-to-noise ratio.
    pub snr: f64,
    /// Half-flux diameter, px.
    pub hfd: f64,
    /// Peak pixel value.
    pub peak_value: u16,
    /// Result of the last find.
    pub last_find_result: StarFindResult,
}

impl Default for Star {
    fn default() -> Self {
        Self {
            position: GuidePoint::INVALID,
            mass: 0.0,
            snr: 0.0,
            hfd: 0.0,
            peak_value: 0,
            last_find_result: StarFindResult::Error,
        }
    }
}

impl Star {
    /// A new, invalid star.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// X coordinate.
    #[must_use]
    pub fn x(&self) -> f64 {
        self.position.x
    }

    /// Y coordinate.
    #[must_use]
    pub fn y(&self) -> f64 {
        self.position.y
    }

    /// True when the position is valid.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.position.is_valid
    }

    /// Valid and the last find succeeded.
    #[must_use]
    pub fn was_found(&self) -> bool {
        self.is_valid() && self.last_find_result.was_found()
    }

    /// Marks the star invalid and clears mass/SNR/HFD (PHD2 `Star::Invalidate`). Like PHD2 the
    /// last X/Y are kept so they can still serve as a search hint.
    pub fn invalidate(&mut self) {
        self.mass = 0.0;
        self.snr = 0.0;
        self.hfd = 0.0;
        self.last_find_result = StarFindResult::Error;
        self.position.is_valid = false;
    }

    /// Sets the last find result.
    pub fn set_error(&mut self, error: StarFindResult) {
        self.last_find_result = error;
    }
}

/// A star tracked by the guider (port of PHD2 `GuideStar`); dereferences to its [`Star`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuideStar {
    /// The measurement.
    pub star: Star,
    /// Reference point displacements are measured against.
    pub reference_point: GuidePoint,
    /// Excursion miss counter.
    pub miss_count: i32,
    /// Zero-displacement counter.
    pub zero_count: i32,
    /// Offset from the primary star, set in `AutoFind`.
    pub offset_from_primary: GuidePoint,
    /// True after the star was lost.
    pub was_lost: bool,
}

impl Default for GuideStar {
    fn default() -> Self {
        Self {
            star: Star::default(),
            reference_point: GuidePoint::INVALID,
            miss_count: 0,
            zero_count: 0,
            offset_from_primary: GuidePoint::new(0.0, 0.0),
            was_lost: false,
        }
    }
}

impl From<Star> for GuideStar {
    /// C# `GuideStar(Star s)`: copies the measurement and takes its position as reference point.
    fn from(s: Star) -> Self {
        let reference_point = s.position;
        Self {
            star: s,
            reference_point,
            ..Self::default()
        }
    }
}

impl Deref for GuideStar {
    type Target = Star;

    fn deref(&self) -> &Star {
        &self.star
    }
}

impl DerefMut for GuideStar {
    fn deref_mut(&mut self) -> &mut Star {
        &mut self.star
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidate_keeps_position() {
        let mut s = Star {
            position: GuidePoint::new(5.0, 6.0),
            mass: 10.0,
            snr: 20.0,
            hfd: 2.0,
            peak_value: 100,
            last_find_result: StarFindResult::Ok,
        };
        assert!(s.was_found());
        s.invalidate();
        assert!(!s.was_found());
        assert!((s.x() - 5.0).abs() < f64::EPSILON);
        assert_eq!(s.last_find_result, StarFindResult::Error);
        let g = GuideStar::from(Star {
            position: GuidePoint::new(1.0, 2.0),
            ..Star::default()
        });
        assert_eq!(g.reference_point, GuidePoint::new(1.0, 2.0));
        assert!(g.is_valid());
        assert_eq!(StarFindResult::MassChange as i32, 7);
    }
}
