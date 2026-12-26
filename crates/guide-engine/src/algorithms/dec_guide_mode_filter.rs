// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/DecGuideModeFilter.cs (PHD2 src/scope.cpp a6c02722)

//! Port of `Algorithms/DecGuideModeFilter.cs`: applies the Dec guide mode to a Dec pulse. As in
//! PHD2 `Scope::MoveAxis` the mode only affects algorithm-result and deduced (dead-reckoning)
//! moves; calibration, recovery and manual moves pass through unchanged.

use crate::core::directions::{DecGuideMode, GuideAxis, GuideDirection};

/// True when the mode permits a Dec move in `direction`. [`DecGuideMode::Drift`] permits both
/// like Auto: the direction it picks is applied by the axis corrector's `drift_dec_direction`.
#[must_use]
pub fn allows(mode: DecGuideMode, direction: GuideDirection) -> bool {
    if direction.axis() != GuideAxis::Dec {
        return true;
    }
    !(mode == DecGuideMode::Off
        || (direction == GuideDirection::South && mode == DecGuideMode::North)
        || (direction == GuideDirection::North && mode == DecGuideMode::South))
}

/// Returns the duration to issue: 0 when the mode forbids the direction and the move is an
/// algorithm/deduced move, otherwise `duration_ms`. RA directions are never filtered.
#[must_use]
pub fn apply(
    mode: DecGuideMode,
    direction: GuideDirection,
    duration_ms: i32,
    is_algorithm_or_deduced_move: bool,
) -> i32 {
    if !is_algorithm_or_deduced_move {
        return duration_ms;
    }
    if allows(mode, direction) {
        duration_ms
    } else {
        0
    }
}
