// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/UniversalPolarAlignmentBase.cs (status frame and movement timeout)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Avalon/UniversalPolarAlignment.cs (StatusRegex)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPA.cs (StatusRegex)

//! The status frame Avalon and OAPA answer to `?`, and how long a move may take.

use std::time::Duration;

use crate::aapa::Report;

const POSITION_TOLERANCE: f32 = 0.01;
const TIMEOUT_FACTOR: f64 = 2.0;
const MINIMUM_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT_GRACE: Duration = Duration::from_secs(5);
const FALLBACK_TIMEOUT: Duration = Duration::from_secs(30);

/// A parsed status frame, positions in controller steps.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    pub(crate) state: String,
    pub(crate) position: [f32; 2],
    pub(crate) version: Option<String>,
    /// What only AAPA reports.
    pub(crate) aapa: Option<Report>,
}

impl Frame {
    /// `<Idle|MPos:0.00,0.00,0.00|...`. With `closed`, the frame must also be complete up to `|>`.
    pub(crate) fn parse(line: &str, closed: bool) -> Option<Self> {
        let (_, body) = line.split_once('<')?;
        let (state, rest) = body.split_once("|MPos:")?;
        // Sub-states such as `Hold:0` belong to the word.
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == ':';
        if state.is_empty() || !state.chars().all(word) {
            return None;
        }
        let (positions, tail) = rest.split_once('|')?;
        let mut numbers = positions.split(',').map(number);
        let position = [numbers.next()??, numbers.next()??];
        numbers.next()??;
        if numbers.next().is_some() {
            return None;
        }
        let fields = match tail.split_once('>') {
            Some(("", _)) => "",
            Some((fields, _)) => match fields.strip_suffix('|') {
                Some(fields) => fields,
                None if closed => return None,
                None => fields,
            },
            None if closed => return None,
            None => tail,
        };
        let version = fields
            .split('|')
            .find_map(|field| field.strip_prefix("V:"))
            .filter(|version| !version.is_empty())
            .map(str::to_owned);
        Some(Self {
            state: state.to_owned(),
            position,
            version,
            aapa: None,
        })
    }

    pub(crate) fn is_idle(&self) -> bool {
        self.state == "Idle"
    }

    /// The controller says that an axis moves.
    pub(crate) fn is_moving(&self) -> bool {
        matches!(self.state.as_str(), "Run" | "Jog" | "Home" | "Homing")
    }

    /// Both axes are within `delta` steps of where they were in `other`.
    pub(crate) fn rests_at(&self, other: &Self, delta: f32) -> bool {
        self.position
            .iter()
            .zip(other.position)
            .all(|(now, then)| (now - then).abs() < delta)
    }
}

/// `[+-]?digits[.digits]`: no exponent, no infinity.
fn number(text: &str) -> Option<f32> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let valid = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    let well_formed = match digits.split_once('.') {
        Some((whole, fraction)) => valid(whole) && valid(fraction),
        None => valid(digits),
    };
    well_formed.then(|| text.parse().ok()).flatten()
}

/// Longest time a move from `start` to `target` steps at `speed` may take.
pub(crate) fn movement_timeout(start: f32, target: f32, speed: u32) -> Duration {
    let distance = (target - start).abs();
    if distance <= POSITION_TOLERANCE {
        return MINIMUM_TIMEOUT;
    }
    if speed == 0 {
        return FALLBACK_TIMEOUT;
    }
    let expected = f64::from(distance) / f64::from(speed) * 60.0;
    Duration::try_from_secs_f64(expected * TIMEOUT_FACTOR)
        .unwrap_or(FALLBACK_TIMEOUT)
        .saturating_add(TIMEOUT_GRACE)
        .max(MINIMUM_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `UniversalPolarAlignmentBaseTest`.
    #[test]
    fn the_timeout_follows_distance_and_speed() {
        let seconds = |target, speed| movement_timeout(0.0, target, speed).as_secs_f64();
        assert!((seconds(220.0, 700) - 42.7143).abs() < 1e-4);
        assert!((seconds(0.001, 1000) - 5.0).abs() < 1e-4);
        assert!((seconds(10.0, 0) - 30.0).abs() < 1e-4);
    }

    #[test]
    fn parses_the_frames_of_both_controllers() {
        let avalon = Frame::parse("<Idle|MPos:1.50,-2.00,0.00|FS:0,0>", false).unwrap();
        assert_eq!(avalon.position, [1.5, -2.0]);
        assert_eq!(avalon.version, None);

        let line = "<Run|MPos:10.00,-3,0.00|T:12,R:1,E:0,S:800.5|V:1.3.3|>";
        let oapa = Frame::parse(line, true).unwrap();
        assert_eq!(oapa.version.as_deref(), Some("1.3.3"));
        assert!(oapa.is_moving());
        assert!(Frame::parse("<Idle|MPos:0.00,0.00,0.00|>", true).is_some());
    }

    #[test]
    fn refuses_what_is_not_a_complete_frame() {
        for line in [
            "ok",
            "",
            "<Idle|MPos:1.0,2.0|>",
            "<Idle|MPos:1.0,x,0.0|>",
            "<Idle|MPos:1e5,0.0,0.0|>",
            "<Idle|MPos:nan,0.0,0.0|>",
            "<|MPos:0.0,0.0,0.0|>",
            "<Idle|MPos:0.00,0.00,0.00|V:1.3",
        ] {
            assert_eq!(Frame::parse(line, true), None, "{line}");
        }
    }
}
