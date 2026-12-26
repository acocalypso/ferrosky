// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/MoveOptions.cs (PHD2 src/mount.h a6c02722)

//! Mount move option bits (PHD2 `MountMoveOptionBits`).

use std::ops::{BitAnd, BitOr, BitOrAssign};

use serde::{Deserialize, Serialize};

/// Mount move option bits (PHD2 `MountMoveOptionBits`, C# `[Flags] enum MoveOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct MoveOptions(pub u32);

impl MoveOptions {
    /// No option.
    pub const NONE: Self = Self(0);
    /// Filter the move through the guide algorithm.
    pub const ALGO_RESULT: Self = Self(1 << 0);
    /// Use the guide algorithm to deduce the move (paused or star lost).
    pub const ALGO_DEDUCE: Self = Self(1 << 1);
    /// Use backlash compensation for this move.
    pub const USE_BLC: Self = Self(1 << 2);
    /// Show the move on graphs / include in statistics.
    pub const GRAPH: Self = Self(1 << 3);
    /// Manual move: allowed even when guiding output is disabled.
    pub const MANUAL: Self = Self(1 << 4);
    /// PHD2 `MOVEOPTS_CALIBRATION_MOVE`.
    pub const CALIBRATION_MOVE: Self = Self::NONE;
    /// PHD2 `MOVEOPTS_GUIDE_STEP`.
    pub const GUIDE_STEP: Self = Self(Self::ALGO_RESULT.0 | Self::USE_BLC.0 | Self::GRAPH.0);
    /// PHD2 `MOVEOPTS_DEDUCED_MOVE`.
    pub const DEDUCED_MOVE: Self = Self(Self::ALGO_DEDUCE.0 | Self::USE_BLC.0 | Self::GRAPH.0);
    /// PHD2 `MOVEOPTS_RECOVERY_MOVE` (fast recenter after dither/calibration).
    pub const RECOVERY_MOVE: Self = Self::USE_BLC;
    /// PHD2 `MOVEOPTS_AO_BUMP`.
    pub const AO_BUMP: Self = Self::USE_BLC;

    /// True when every bit of `flag` is set (C# `HasFlag`).
    #[must_use]
    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    /// True when any bit of `flags` is set (C# `(o & flags) != 0`).
    #[must_use]
    pub const fn intersects(self, flags: Self) -> bool {
        self.0 & flags.0 != 0
    }
}

impl BitOr for MoveOptions {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for MoveOptions {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for MoveOptions {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phd2_values() {
        assert_eq!(MoveOptions::GUIDE_STEP.0, 13);
        assert_eq!(MoveOptions::DEDUCED_MOVE.0, 14);
        assert_eq!(MoveOptions::RECOVERY_MOVE.0, 4);
        assert!(MoveOptions::GUIDE_STEP.contains(MoveOptions::USE_BLC));
        assert!(!MoveOptions::GUIDE_STEP.contains(MoveOptions::MANUAL));
        assert!(MoveOptions::NONE.contains(MoveOptions::CALIBRATION_MOVE));
        assert!((MoveOptions::MANUAL | MoveOptions::GRAPH).intersects(MoveOptions::GRAPH));
    }
}
