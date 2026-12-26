// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/PhdAppState.cs

//! PHD2 application states (`AppState` event and `get_app_state`), port of `PhdAppState`.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::GuiderState;

/// A PHD2 application state as reported by the event server.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Phd2AppState {
    /// Idle, no exposures.
    Stopped,
    /// Looping with a selected star.
    Selected,
    /// Calibrating.
    Calibrating,
    /// Guiding.
    Guiding,
    /// The guide star was lost while guiding.
    LostLock,
    /// Guiding is paused.
    Paused,
    /// Looping exposures.
    Looping,
}

impl Phd2AppState {
    /// All states, PINS declaration order.
    pub const ALL: [Self; 7] = [
        Self::Stopped,
        Self::Selected,
        Self::Calibrating,
        Self::Guiding,
        Self::LostLock,
        Self::Paused,
        Self::Looping,
    ];

    /// PHD2 wire name (`Stopped`, `Selected`, ...).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "Stopped",
            Self::Selected => "Selected",
            Self::Calibrating => "Calibrating",
            Self::Guiding => "Guiding",
            Self::LostLock => "LostLock",
            Self::Paused => "Paused",
            Self::Looping => "Looping",
        }
    }

    /// Parse a PHD2 wire name; `None` for unknown values.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    /// The host-level guider state.
    #[must_use]
    pub fn to_guider_state(self) -> GuiderState {
        match self {
            Self::Stopped => GuiderState::Stopped,
            Self::Selected => GuiderState::Selected,
            Self::Calibrating => GuiderState::Calibrating,
            Self::Guiding => GuiderState::Guiding,
            Self::LostLock => GuiderState::LostLock,
            Self::Paused => GuiderState::Paused,
            Self::Looping => GuiderState::Looping,
        }
    }
}

impl fmt::Display for Phd2AppState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        for s in Phd2AppState::ALL {
            assert_eq!(Phd2AppState::parse(s.as_str()), Some(s));
        }
        assert_eq!(Phd2AppState::parse("Bogus"), None);
        assert_eq!(
            Phd2AppState::LostLock.to_guider_state(),
            GuiderState::LostLock
        );
    }
}
