// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/Directions.cs

//! Guide directions, axes, pier side and the Dec guide modes.

use serde::{Deserialize, Serialize};

/// A guide pulse direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GuideDirection {
    /// North (Dec).
    #[default]
    North,
    /// South (Dec).
    South,
    /// East (RA).
    East,
    /// West (RA).
    West,
}

/// A mount axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GuideAxis {
    /// Right ascension.
    #[default]
    Ra,
    /// Declination.
    Dec,
}

/// Side of the pier the telescope is on (German equatorial mounts).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum PierSide {
    /// Not reported.
    #[default]
    Unknown,
    /// East side.
    East,
    /// West side.
    West,
}

/// Which Dec directions are guided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DecGuideMode {
    /// No Dec guiding.
    #[default]
    Off,
    /// Both directions (PHD2).
    Auto,
    /// North pulses only.
    North,
    /// South pulses only.
    South,
    /// One direction only, the one that counters the measured Dec drift, switching when the drift
    /// reverses; both directions while no clear drift is measured, while settling and while a large
    /// error on the other side is brought back (not in PHD2; see `DecDirectionPolicy`, M7).
    Drift,
}

/// The Dec direction(s) guided in [`DecGuideMode::Drift`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum DecGuideDirection {
    /// Both directions: no clear drift (not yet, or not any more).
    #[default]
    Both,
    /// North pulses only (the drift pushes the other way).
    North,
    /// South pulses only.
    South,
}

impl GuideDirection {
    /// The axis this direction moves.
    #[must_use]
    pub fn axis(self) -> GuideAxis {
        if matches!(self, Self::North | Self::South) {
            GuideAxis::Dec
        } else {
            GuideAxis::Ra
        }
    }

    /// The opposite direction on the same axis.
    #[must_use]
    pub fn opposite(self) -> Self {
        match self {
            Self::North => Self::South,
            Self::South => Self::North,
            Self::East => Self::West,
            Self::West => Self::East,
        }
    }
}

impl PierSide {
    /// The other pier side; `Unknown` stays `Unknown`.
    #[must_use]
    pub fn opposite(self) -> Self {
        match self {
            Self::East => Self::West,
            Self::West => Self::East,
            Self::Unknown => Self::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_and_opposite() {
        assert_eq!(GuideDirection::North.axis(), GuideAxis::Dec);
        assert_eq!(GuideDirection::West.axis(), GuideAxis::Ra);
        assert_eq!(GuideDirection::East.opposite(), GuideDirection::West);
        assert_eq!(GuideDirection::South.opposite(), GuideDirection::North);
        assert_eq!(PierSide::Unknown.opposite(), PierSide::Unknown);
        assert_eq!(PierSide::East.opposite(), PierSide::West);
    }
}
