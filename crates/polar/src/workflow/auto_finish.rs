// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54 PolarAlignment/Instructions/AutoFinishGate.cs

//! Consecutive measurement confirmations for automatic completion.

/// Requires consecutive below-tolerance measurements before completing alignment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoFinishGate {
    required_consecutive: u32,
    consecutive: u32,
}

impl AutoFinishGate {
    /// Require this many consecutive confirmations.
    #[must_use]
    pub const fn new(required_consecutive: u32) -> Self {
        Self {
            required_consecutive,
            consecutive: 0,
        }
    }

    /// Number of consecutive confirmations. A pending confirmation holds corrections.
    #[must_use]
    pub const fn consecutive(&self) -> u32 {
        self.consecutive
    }

    /// Number of confirmations required to finish alignment.
    #[must_use]
    pub const fn required_consecutive(&self) -> u32 {
        self.required_consecutive
    }

    /// Register a stable measurement and report whether automatic completion is confirmed.
    pub fn register(&mut self, below_tolerance: bool) -> bool {
        self.consecutive = if below_tolerance {
            self.consecutive.saturating_add(1)
        } else {
            0
        };
        self.consecutive >= self.required_consecutive
    }
}
