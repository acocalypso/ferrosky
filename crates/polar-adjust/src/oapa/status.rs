// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaControllerStatus.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaCalibrationFeed.cs (IsRunning)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPA.cs (ParseProtocolVersion, ParseMoveCapLimit, ProtocolWarning)

//! The controller's bracketed replies: `<L|phase:moving_x|moves:3|...|>`.

use super::{ALIGNMENT_FIRMWARE, ALIGNMENT_PROTOCOL, LEGACY_MOVE_CAP_LIMIT};
use crate::settings::{BacklashMode, MOVE_CAP};

/// The `key:value` fields of one reply.
pub(crate) struct Fields<'a>(Vec<(&'a str, &'a str)>);

impl<'a> Fields<'a> {
    /// Empty unless `line` is a complete reply of this kind.
    pub(crate) fn parse(line: &'a str, kind: char) -> Self {
        let fields = line
            .trim()
            .strip_prefix('<')
            .and_then(|rest| rest.strip_prefix(kind))
            .and_then(|rest| rest.strip_prefix('|'))
            .and_then(|rest| rest.strip_suffix("|>"));
        Self(
            fields
                .into_iter()
                .flat_map(|fields| fields.split('|'))
                .filter_map(|field| field.split_once(':'))
                .filter(|(key, _)| !key.is_empty())
                .collect(),
        )
    }

    pub(crate) fn get(&self, key: &str) -> Option<&'a str> {
        // The last one wins when a key repeats.
        let mut fields = self.0.iter().rev();
        fields.find(|(known, _)| *known == key).map(|field| field.1)
    }

    /// Digits only, as the firmware prints counters.
    pub(crate) fn number(&self, key: &str) -> Option<u32> {
        let text = self.get(key)?;
        let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        digits.then(|| text.parse().ok()).flatten()
    }
}

/// State of the run on the controller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControllerStatus {
    /// `idle`, `waiting`, `moving_x`, `moving_y`, `calibrating`, `ended`; empty when the reply
    /// was unreadable.
    pub phase: String,
    /// How the run ended, `none` before.
    pub outcome: String,
    /// Moves made so far.
    pub moves: u32,
    /// The controller's explanation.
    pub reason: String,
    /// One sentence for the user.
    pub description: String,
}

impl ControllerStatus {
    pub(crate) fn parse(line: &str) -> Self {
        let fields = Fields::parse(line, 'L');
        let text = |key| fields.get(key).unwrap_or_default().to_owned();
        Self {
            phase: text("phase"),
            outcome: text("outcome"),
            moves: fields.number("moves").unwrap_or(0),
            reason: text("reason"),
            description: describe(line, &fields),
        }
    }

    /// An axis is moving.
    #[must_use]
    pub fn is_moving(&self) -> bool {
        matches!(self.phase.as_str(), "moving_x" | "moving_y")
    }

    /// The controller calibrates.
    #[must_use]
    pub fn is_calibrating(&self) -> bool {
        self.phase == "calibrating"
    }
}

fn describe(line: &str, fields: &Fields<'_>) -> String {
    let Some(phase) = fields.get("phase") else {
        let line = line.trim();
        return if line.is_empty() {
            String::new()
        } else {
            format!("unreadable status: {line}")
        };
    };
    let what = match phase {
        "moving_x" => "moving azimuth".to_owned(),
        "moving_y" => "moving altitude".to_owned(),
        "waiting" => "waiting for a reading".to_owned(),
        "ended" => {
            let outcome = fields.get("outcome").unwrap_or_default();
            format!("ended: {}", outcome.replace('_', " "))
        }
        other => other.to_owned(),
    };
    let moves = fields.get("moves").unwrap_or("0");
    match fields.get("reason") {
        None | Some("") => format!("{what}, {moves} moves"),
        Some(reason) => format!("{what}, {moves} moves - {reason}"),
    }
}

/// What a finished calibration measured, azimuth first.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalibrationResult {
    /// Steps per arcminute.
    pub factors: [f64; 2],
    /// Mean play of the two directions in arcminutes and the mode for it, where measured.
    pub play: [Option<(f64, BacklashMode)>; 2],
}

/// State of the controller's calibration.
#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationReport {
    /// State word, for example `idle`, `probing`, `done` or `failed`.
    pub state: String,
    /// The controller's explanation, or the reply itself when it was unreadable.
    pub reason: String,
    /// The result, once `done` with a factor for both axes.
    pub result: Option<CalibrationResult>,
}

impl CalibrationReport {
    pub(crate) fn parse(line: &str) -> Self {
        let fields = Fields::parse(line, 'K');
        let state = fields.get("state").unwrap_or_default();
        let result = || {
            Some(CalibrationResult {
                factors: [factor(&fields, "x")?, factor(&fields, "y")?],
                play: [play(&fields, "xplay"), play(&fields, "yplay")],
            })
        };
        Self {
            state: state.to_owned(),
            reason: fields.get("reason").unwrap_or(line.trim()).to_owned(),
            result: if state == "done" { result() } else { None },
        }
    }

    /// The calibration is under way.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(
            self.state.as_str(),
            "preloading" | "baseline" | "probing" | "measuring" | "restoring"
        )
    }
}

/// `x:15.02,+1`: steps per arcminute and direction.
fn factor(fields: &Fields<'_>, axis: &str) -> Option<f64> {
    let text = fields.get(axis)?;
    let number = text.split_once(',').map_or(text, |(number, _)| number);
    finite(number).filter(|factor| *factor > 0.0)
}

/// `xplay:4.20,4.35,U`: entering positive, entering negative, mode.
fn play(fields: &Fields<'_>, key: &str) -> Option<(f64, BacklashMode)> {
    let parts: Vec<_> = fields.get(key)?.split(',').collect();
    let &[positive, negative, mode] = parts.as_slice() else {
        return None;
    };
    let positive = finite(positive).filter(|play| *play >= 0.0)?;
    let negative = finite(negative).filter(|play| *play >= 0.0)?;
    let mode = match mode {
        "O" => BacklashMode::Off,
        "S" => BacklashMode::Soft,
        "F" => BacklashMode::Full,
        "U" => BacklashMode::Unidirectional,
        _ => return None,
    };
    Some((f64::midpoint(positive, negative), mode))
}

fn finite(text: &str) -> Option<f64> {
    let value: f64 = text.trim().parse().ok()?;
    value.is_finite().then_some(value)
}

/// `<P|protocol:1|>`; older firmware acknowledges the unknown question with `ok`, which is 0.
pub(crate) fn parse_protocol_version(reply: &str) -> u32 {
    Fields::parse(reply, 'P').number("protocol").unwrap_or(0)
}

/// `<M|max:180|>`; firmware that cannot say stops at 120.
pub(crate) fn parse_move_cap_limit(reply: &str) -> f64 {
    Fields::parse(reply, 'M')
        .get("max")
        .and_then(finite)
        .filter(|limit| *limit >= MOVE_CAP.0)
        .map_or(LEGACY_MOVE_CAP_LIMIT, |limit| limit.min(MOVE_CAP.1))
}

/// What the user is told about a controller that cannot align.
pub(crate) fn protocol_warning(protocol: u32) -> Option<String> {
    (protocol < ALIGNMENT_PROTOCOL).then(|| {
        format!(
            "the controller does not report the OAPA protocol, so it cannot align; hand moves \
             work. An OAPA board needs firmware {ALIGNMENT_FIRMWARE} or later"
        )
    })
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "the values are exact")]
mod tests {
    //! Ports of the reply tests of `OapaControllerAlignsTest` and `OapaTcpLinkTest`.

    use super::*;

    #[test]
    fn the_status_line_becomes_one_sentence() {
        for (line, expected) in [
            (
                "<L|phase:moving_x|outcome:none|source:nina|moves:3|az:-2.10|alt:0.40|plan:-1.60,0.00|reason:Continuing corrections.|>",
                "moving azimuth, 3 moves - Continuing corrections.",
            ),
            (
                "<L|phase:waiting|outcome:none|source:nina|moves:0|az:-|alt:-|plan:0.00,0.00|reason:Waiting for an error measurement|>",
                "waiting for a reading, 0 moves - Waiting for an error measurement",
            ),
            (
                "<L|phase:ended|outcome:finished|source:nina|moves:13|az:-|alt:-|plan:0.00,0.65|reason:Total error 0.70' below tolerance for 2 consecutive solves.|>",
                "ended: finished, 13 moves - Total error 0.70' below tolerance for 2 consecutive solves.",
            ),
            ("ok", "unreadable status: ok"),
            ("", ""),
            ("<L|>", "unreadable status: <L|>"),
        ] {
            assert_eq!(ControllerStatus::parse(line).description, expected);
        }
    }

    #[test]
    fn a_finished_calibration_gives_factors_and_mean_play() {
        let report = CalibrationReport::parse(
            "<K|state:done|x:15.02,+1|y:14.98,-1|xplay:6.10,5.90,U|yplay:0.40,0.60,F|reason:Calibration complete|>",
        );
        assert_eq!(report.reason, "Calibration complete");
        let result = report.result.unwrap();
        assert_eq!(result.factors, [15.02, 14.98]);
        let [Some((x, x_mode)), Some((y, y_mode))] = result.play else {
            panic!("play missing");
        };
        assert!((x - 6.0).abs() < 1e-9 && (y - 0.5).abs() < 1e-9);
        assert_eq!(
            [x_mode, y_mode],
            [BacklashMode::Unidirectional, BacklashMode::Full]
        );
    }

    #[test]
    fn an_unmeasured_or_unreadable_play_gives_nothing() {
        for play in ["-", "1,2", "1,2,Q", "-1,2,F", "nan,1,F"] {
            let line = format!("<K|state:done|x:15.02,+1|y:14.98,-1|xplay:{play}|reason:c|>");
            let result = CalibrationReport::parse(&line).result.unwrap();
            assert_eq!(result.play, [None, None], "{play}");
        }
    }

    #[test]
    fn an_unfinished_or_unreadable_calibration_gives_no_result() {
        for line in [
            "<K|state:failed|x:15.02,+1|y:-|reason:axis Y does not respond|>",
            "<K|state:failed|x:15.02,+1|y:1,+1|xplay:1,2,F|yplay:-|reason:c|>",
            "<K|state:done|x:15.02,+1|y:-|reason:|>",
            "<K|state:idle|x:-|y:-|reason:|>",
            "ok",
            "",
        ] {
            assert_eq!(CalibrationReport::parse(line).result, None, "{line}");
        }
    }

    #[test]
    fn the_protocol_version_is_what_the_device_reports() {
        for (reply, expected) in [
            ("<P|protocol:1|>", 1),
            ("<P|protocol:2|>", 2),
            ("ok", 0),
            ("error", 0),
            ("", 0),
        ] {
            assert_eq!(parse_protocol_version(reply), expected);
        }
        assert_eq!(protocol_warning(1), None);
        assert!(protocol_warning(0).unwrap().contains(ALIGNMENT_FIRMWARE));
    }

    #[test]
    fn the_move_cap_limit_is_what_the_controller_reports_or_120() {
        for (reply, expected) in [
            ("<M|max:180|>", 180.0),
            ("<M|max:240|>", 240.0),
            ("<M|max:999|>", 300.0),
            ("<M|max:nan|>", 120.0),
            ("ok", 120.0),
            ("error", 120.0),
            ("", 120.0),
        ] {
            assert_eq!(parse_move_cap_limit(reply), expected, "{reply}");
        }
    }
}
