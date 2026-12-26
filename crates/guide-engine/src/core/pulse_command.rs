// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/PulseCommand.cs

//! A guide pulse to be issued on a [`PulseOutput`](super::hardware::PulseOutput).

use serde::{Deserialize, Serialize};

use super::directions::GuideDirection;

/// A guide pulse to be issued on a [`PulseOutput`](super::hardware::PulseOutput).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PulseCommand {
    /// Pulse direction.
    pub direction: GuideDirection,
    /// Duration, ms.
    pub duration_ms: i32,
}

impl PulseCommand {
    /// A pulse command.
    #[must_use]
    pub const fn new(direction: GuideDirection, duration_ms: i32) -> Self {
        Self {
            direction,
            duration_ms,
        }
    }
}
