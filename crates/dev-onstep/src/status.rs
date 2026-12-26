// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXStatus.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXGotoError.cs

//! The controller status from `:GU#`.
//!
//! Flag characters, then the pulse-guide rate index, the move rate index and the error code as
//! the last three characters, as `OnStepX` 10 writes them.

use ferrosky_core::coords::PierSide;
use ferrosky_equipment::{AlignmentMode, TrackingMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ParkState {
    Unparked,
    Parking,
    Parked,
    Failed,
}

/// Rate compensation, on one axis or both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compensation {
    None,
    Refraction { dual: bool },
    Model { dual: bool },
}

/// The general error in the last character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GeneralError(pub(crate) u8);

impl GeneralError {
    pub(crate) const NONE: Self = Self(0);
    const MOTOR_FAULT: Self = Self(1);

    pub(crate) fn describe(self) -> &'static str {
        match self.0 {
            0 => "none",
            1 => "motor or driver fault",
            2 => "below the lowest altitude",
            3 => "limit switch",
            4 => "declination limit",
            5 => "azimuth limit",
            6 => "under pole limit",
            7 => "meridian limit",
            8 => "sync limit",
            9 => "park failed",
            10 => "goto or sync failed",
            12 => "above the highest altitude",
            13 => "weather sensor not initialized",
            14 => "date, time or site not initialized",
            15 => "memory not initialized",
            _ => "unspecified error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags of one reply"
)]
pub(crate) struct Status {
    /// The reply as received, without the `#`.
    pub(crate) raw: String,
    pub(crate) tracking: bool,
    /// A goto runs. A manual move is not a goto.
    pub(crate) slewing: bool,
    pub(crate) park: ParkState,
    /// Both axes are within the home tolerance.
    pub(crate) at_home: bool,
    /// Moving to home.
    pub(crate) homing: bool,
    /// A pulse runs on either axis; a manual move at 2x or slower shows as one too.
    pub(crate) pulse_guiding: bool,
    pub(crate) manual_move: bool,
    pub(crate) pier_side: PierSide,
    /// The selected rate, also while not tracking.
    pub(crate) rate: TrackingMode,
    pub(crate) compensation: Compensation,
    /// Paused at home during a goto, waiting to continue.
    pub(crate) waiting_at_home: bool,
    pub(crate) alignment: AlignmentMode,
    pub(crate) pulse_rate_index: Option<u8>,
    pub(crate) move_rate_index: Option<u8>,
    pub(crate) error: GeneralError,
}

impl Status {
    /// A reply counts only with one of the park characters and the three trailing characters.
    pub(crate) fn parse(reply: &str) -> Option<Self> {
        let bytes = reply.as_bytes();
        if !reply.is_ascii() || bytes.len() < 4 {
            return None;
        }
        let (flags, tail) = bytes.split_at(bytes.len() - 3);
        let has = |flag: u8| flags.contains(&flag);
        let park = if has(b'P') {
            ParkState::Parked
        } else if has(b'I') {
            ParkState::Parking
        } else if has(b'F') {
            ParkState::Failed
        } else if has(b'p') {
            ParkState::Unparked
        } else {
            return None;
        };
        let digit = |byte: u8| byte.is_ascii_digit().then(|| byte - b'0');
        let dual = !has(b's');
        Some(Self {
            raw: reply.to_owned(),
            tracking: !has(b'n'),
            slewing: !has(b'N'),
            park,
            at_home: has(b'H'),
            homing: has(b'h'),
            pulse_guiding: has(b'G'),
            manual_move: has(b'g'),
            pier_side: if has(b'T') {
                PierSide::East
            } else if has(b'W') {
                PierSide::West
            } else {
                PierSide::Unknown
            },
            rate: if has(b'(') {
                TrackingMode::Lunar
            } else if has(b'O') {
                TrackingMode::Solar
            } else if has(b'k') {
                TrackingMode::King
            } else {
                TrackingMode::Sidereal
            },
            compensation: if has(b'r') {
                Compensation::Refraction { dual }
            } else if has(b't') {
                Compensation::Model { dual }
            } else {
                Compensation::None
            },
            waiting_at_home: has(b'w'),
            alignment: if has(b'E') {
                AlignmentMode::GermanPolar
            } else if has(b'K') {
                AlignmentMode::Polar
            } else if has(b'A') || has(b'L') {
                AlignmentMode::AltAz
            } else {
                AlignmentMode::GermanPolar
            },
            pulse_rate_index: digit(tail[0]),
            move_rate_index: digit(tail[1]),
            error: GeneralError(tail[2].saturating_sub(b'0')),
        })
    }

    /// The pulse-guide rate as a multiple of sidereal.
    pub(crate) fn pulse_rate(&self) -> Option<f64> {
        match self.pulse_rate_index? {
            0 => Some(0.25),
            1 => Some(0.5),
            2 => Some(1.0),
            _ => None,
        }
    }

    /// Why the controller would refuse a guide pulse in this status: limit and initialization
    /// errors only count while the move rate is 1x or slower.
    pub(crate) fn pulse_refusal(&self) -> Option<&'static str> {
        if self.park == ParkState::Parked {
            return Some("the mount is parked");
        }
        if self.slewing {
            // The pulse would end the goto.
            return Some("a goto is running");
        }
        if self.homing {
            return Some("homing is running");
        }
        if self.error == GeneralError::MOTOR_FAULT {
            return Some("motor fault");
        }
        if self.move_rate_index.is_none_or(|index| index >= 3) {
            return None;
        }
        matches!(self.error.0, 2..=7 | 12 | 14 | 15).then(|| self.error.describe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(reply: &str) -> Status {
        Status::parse(reply).unwrap()
    }

    #[test]
    fn a_mount_at_home() {
        let status = parse("nNpEW260");
        assert!(!status.tracking && !status.slewing);
        assert_eq!(status.park, ParkState::Unparked);
        assert_eq!(status.alignment, AlignmentMode::GermanPolar);
        assert_eq!(status.pulse_rate_index, Some(2));
        assert_eq!(status.move_rate_index, Some(6));
        assert_eq!(status.error, GeneralError::NONE);
        assert_eq!(status.raw, "nNpEW260");
    }

    #[test]
    fn tracking_and_slewing() {
        for (reply, tracking, slewing) in [
            ("nNpE260", false, false),
            ("npE260", false, true),
            ("NpE260", true, false),
            ("pE260", true, true),
        ] {
            let status = parse(reply);
            assert_eq!((status.tracking, status.slewing), (tracking, slewing));
        }
    }

    #[test]
    fn park_states() {
        for (reply, park) in [
            ("nNpE260", ParkState::Unparked),
            ("nIE260", ParkState::Parking),
            ("nNPE260", ParkState::Parked),
            ("nNFE260", ParkState::Failed),
        ] {
            assert_eq!(parse(reply).park, park);
        }
    }

    #[test]
    fn rates_and_compensation() {
        for (reply, rate) in [
            ("NpEW260", TrackingMode::Sidereal),
            ("Np(EW260", TrackingMode::Lunar),
            ("NpOEW260", TrackingMode::Solar),
            ("NpkEW260", TrackingMode::King),
        ] {
            assert_eq!(parse(reply).rate, rate);
        }
        for (reply, compensation) in [
            ("NpEW260", Compensation::None),
            ("NprEW260", Compensation::Refraction { dual: true }),
            ("NprsEW260", Compensation::Refraction { dual: false }),
            ("NptEW260", Compensation::Model { dual: true }),
            ("NptsEW260", Compensation::Model { dual: false }),
        ] {
            assert_eq!(parse(reply).compensation, compensation);
        }
    }

    #[test]
    fn mount_types() {
        for (reply, alignment) in [
            ("nNpE260", AlignmentMode::GermanPolar),
            ("nNpK260", AlignmentMode::Polar),
            ("nNpk260", AlignmentMode::GermanPolar),
            ("nNpA260", AlignmentMode::AltAz),
            ("nNpL260", AlignmentMode::AltAz),
        ] {
            assert_eq!(parse(reply).alignment, alignment);
        }
    }

    #[test]
    fn home_pulse_and_move_flags() {
        assert!(parse("nNPHE260").at_home);
        let waiting = parse("NpwET260");
        assert!(waiting.waiting_at_home && !waiting.at_home);
        assert_eq!(waiting.pier_side, PierSide::East);
        let homing = parse("nphET290");
        assert!(homing.homing && homing.slewing && !homing.at_home);
        assert!(parse("NpGEW260").pulse_guiding);
        let manual = parse("NpgET290");
        assert!(manual.manual_move && !manual.slewing && !manual.pulse_guiding);
    }

    #[test]
    fn pier_sides() {
        assert_eq!(parse("nNpET290").pier_side, PierSide::East);
        assert_eq!(parse("nNpEW260").pier_side, PierSide::West);
        assert_eq!(parse("nNphEo290").pier_side, PierSide::Unknown);
    }

    #[test]
    fn trailing_characters_are_not_flags() {
        assert_eq!(Status::parse("nN2P?"), None);
        assert_eq!(parse("nNpE26?").error, GeneralError(15));
        assert_eq!(parse("nNpE261").error, GeneralError(1));
        assert_eq!(parse("nNpE26:").error, GeneralError(10));
        let odd = parse("nNpEx?0");
        assert_eq!((odd.pulse_rate_index, odd.move_rate_index), (None, None));
    }

    #[test]
    fn rejects_a_reply_without_park_state() {
        for reply in ["", "0", "nNE260"] {
            assert_eq!(Status::parse(reply), None);
        }
    }

    #[test]
    fn pulse_refusals() {
        for (reply, reason) in [
            ("nNPEW260", "parked"),
            ("pEW260", "goto"),
            ("NpEW222", "altitude"),
            ("NpEW261", "motor fault"),
            ("NphEW260", "homing"),
        ] {
            assert!(parse(reply).pulse_refusal().unwrap().contains(reason));
        }
        assert_eq!(parse("NpEW262").pulse_refusal(), None);
        assert_eq!(parse("NpEW260").pulse_refusal(), None);
    }
}
