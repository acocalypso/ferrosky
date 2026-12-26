// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/GuiderState.cs

//! Guider application state.

use serde::{Deserialize, Serialize};

/// Guider application state. The first seven values correspond to PHD2's `AppState` (Stopped,
/// Selected, Calibrating, Guiding, `LostLock`, Paused, Looping); the rest are extensions.
/// Settling is not a state but a flag on top of `Guiding`, as in PHD2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum GuiderState {
    /// Not capturing.
    #[default]
    Stopped,
    /// A star is selected.
    Selected,
    /// Calibrating.
    Calibrating,
    /// Guiding.
    Guiding,
    /// Star lost while guiding.
    LostLock,
    /// Guiding paused.
    Paused,
    /// Looping exposures.
    Looping,
    /// Star lost while guiding for longer than a frame; searching near the last position and then
    /// full frame.
    Reacquiring,
    /// Guiding stopped by a safety protocol or an unrecoverable error; see the last error.
    Failed,
}

impl GuiderState {
    /// The C# enum name (`ToString()`).
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Selected => "Selected",
            Self::Calibrating => "Calibrating",
            Self::Guiding => "Guiding",
            Self::LostLock => "LostLock",
            Self::Paused => "Paused",
            Self::Looping => "Looping",
            Self::Reacquiring => "Reacquiring",
            Self::Failed => "Failed",
        }
    }

    /// PHD2 `AppState` name for the event stream.
    #[must_use]
    pub fn to_phd2_app_state(self) -> &'static str {
        match self {
            Self::Reacquiring => "LostLock",
            Self::Failed => "Stopped",
            s => s.name(),
        }
    }

    /// True while exposures are taken.
    #[must_use]
    pub fn is_capturing(self) -> bool {
        !matches!(self, Self::Stopped | Self::Failed)
    }

    /// Guiding, lost lock, reacquiring or paused.
    #[must_use]
    pub fn is_guiding_active(self) -> bool {
        matches!(
            self,
            Self::Guiding | Self::LostLock | Self::Reacquiring | Self::Paused
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phd2_names() {
        assert_eq!(GuiderState::Reacquiring.to_phd2_app_state(), "LostLock");
        assert_eq!(GuiderState::Failed.to_phd2_app_state(), "Stopped");
        assert_eq!(GuiderState::Looping.to_phd2_app_state(), "Looping");
        assert!(!GuiderState::Failed.is_capturing());
        assert!(GuiderState::Paused.is_guiding_active());
        assert!(!GuiderState::Calibrating.is_guiding_active());
    }
}
