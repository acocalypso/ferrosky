// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachSettingsMap.cs

//! Maps the plugin setting names of coach recommendations to and from [`GuiderSettings`].
//!
//! The C# `ArgumentException`s of `Apply` are the `Err` strings here (same messages).

use std::collections::BTreeMap;

use super::findings::format_custom;
use super::models::CoachSettingChange;
use crate::algorithms::factory;
use crate::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use crate::algorithms::i_backlash_compensation::BacklashModel;
use crate::core::directions::{DecGuideMode, GuideAxis};
use crate::guiding::settings::{AlgorithmSettings, GuiderSettings};

/// Plugin setting names used in [`CoachSettingChange::name`] (C# `CoachSettingNames`,
/// `AdvancedGuiderSetting.Name`).
pub mod coach_setting_names {
    /// Guide exposure, seconds.
    pub const EXPOSURE_SECONDS: &str = "ExposureSeconds";
    /// Camera gain (-1 = driver default).
    pub const GAIN: &str = "Gain";
    /// Binning.
    pub const BINNING: &str = "Binning";
    /// Multi-star guiding on.
    pub const MULTI_STAR: &str = "MultiStar";
    /// RA aggression.
    pub const RA_AGGRESSION: &str = "RaAggression";
    /// RA hysteresis.
    pub const RA_HYSTERESIS: &str = "RaHysteresis";
    /// RA min-move (0 = automatic).
    pub const RA_MIN_MOVE: &str = "RaMinMove";
    /// Dec aggression.
    pub const DEC_AGGRESSION: &str = "DecAggression";
    /// Dec min-move (0 = automatic).
    pub const DEC_MIN_MOVE: &str = "DecMinMove";
    /// Dec guide mode.
    pub const DEC_GUIDE_MODE: &str = "DecGuideMode";
    /// Dec algorithm.
    pub const DEC_ALGORITHM: &str = "DecAlgorithm";
    /// Backlash compensation on.
    pub const BACKLASH_COMPENSATION: &str = "BacklashCompensation";
    /// Backlash pulse, ms.
    pub const BACKLASH_PULSE_MS: &str = "BacklashPulseMs";
    /// Backlash model.
    pub const BACKLASH_MODEL: &str = "BacklashModel";
    /// RA max pulse duration, ms.
    pub const MAX_RA_DURATION_MS: &str = "MaxRaDurationMs";
    /// Dec max pulse duration, ms.
    pub const MAX_DEC_DURATION_MS: &str = "MaxDecDurationMs";

    /// All names.
    pub const ALL: [&str; 16] = [
        EXPOSURE_SECONDS,
        GAIN,
        BINNING,
        MULTI_STAR,
        RA_AGGRESSION,
        RA_HYSTERESIS,
        RA_MIN_MOVE,
        DEC_AGGRESSION,
        DEC_MIN_MOVE,
        DEC_GUIDE_MODE,
        DEC_ALGORITHM,
        BACKLASH_COMPENSATION,
        BACKLASH_PULSE_MS,
        BACKLASH_MODEL,
        MAX_RA_DURATION_MS,
        MAX_DEC_DURATION_MS,
    ];
}

use coach_setting_names as n;

/// C# `Math.Round(value, digits)`: the scaled value rounded half to even (values ≥ 1e16 stay).
#[must_use]
pub(crate) fn round_digits(value: f64, digits: i32) -> f64 {
    let power10 = 10f64.powi(digits);
    if value.abs() < 1e16 {
        (value * power10).round_ties_even() / power10
    } else {
        value
    }
}

/// Invariant-culture text of a number as used in setting values (C# `Format(double)`:
/// `Math.Round(value, 4).ToString("0.####")`).
#[must_use]
pub fn format(value: f64) -> String {
    format_custom(round_digits(value, 4), "0.####")
}

/// C# `Format(int)`.
#[must_use]
pub fn format_int(value: i32) -> String {
    value.to_string()
}

/// C# `Format(bool)`.
#[must_use]
pub fn format_bool(value: bool) -> String {
    if value { "true" } else { "false" }.to_owned()
}

/// Current value of a plugin setting in `s`, `None` for unknown names.
#[must_use]
pub fn get_value(s: &GuiderSettings, name: &str) -> Option<String> {
    Some(match name {
        n::EXPOSURE_SECONDS => format(s.exposure_ms / 1000.0),
        n::GAIN => format_int(s.gain.unwrap_or(-1)),
        n::BINNING => format_int(s.binning),
        n::MULTI_STAR => format_bool(s.multi_star.multi_star_enabled),
        n::RA_AGGRESSION => return format_param(&s.ra_algorithm, GuideAxis::Ra, "aggression"),
        n::RA_HYSTERESIS => return format_param(&s.ra_algorithm, GuideAxis::Ra, "hysteresis"),
        n::RA_MIN_MOVE => format(explicit_min_move(&s.ra_algorithm)),
        n::DEC_AGGRESSION => return format_param(&s.dec_algorithm, GuideAxis::Dec, "aggression"),
        n::DEC_MIN_MOVE => format(explicit_min_move(&s.dec_algorithm)),
        n::DEC_GUIDE_MODE => dec_guide_mode_name(s.dec_guide_mode).to_owned(),
        n::DEC_ALGORITHM => algorithm_name(s.dec_algorithm.kind).to_owned(),
        n::BACKLASH_COMPENSATION => format_bool(s.backlash.enabled),
        n::BACKLASH_PULSE_MS => format_int(s.backlash.pulse_ms),
        n::BACKLASH_MODEL => backlash_model_name(s.backlash.model).to_owned(),
        n::MAX_RA_DURATION_MS => format_int(s.max_ra_duration_ms),
        n::MAX_DEC_DURATION_MS => format_int(s.max_dec_duration_ms),
        _ => return None,
    })
}

/// Numeric value of an algorithm parameter (explicit, else the algorithm's default); `None` when
/// the algorithm has none.
#[must_use]
pub fn get_parameter(a: &AlgorithmSettings, axis: GuideAxis, param: &str) -> Option<f64> {
    if let Some(v) = a.parameters.as_ref().and_then(|p| p.get(param)) {
        return Some(*v);
    }

    factory::create(a.kind, axis)
        .ok()
        .and_then(|alg| alg.try_get_param(param))
}

/// Applies changes (C# `Apply`).
///
/// # Errors
/// The C# `ArgumentException` message for unknown names or invalid values.
pub fn apply<'a>(
    s: &GuiderSettings,
    changes: impl IntoIterator<Item = &'a CoachSettingChange>,
) -> Result<GuiderSettings, String> {
    let mut s = s.clone();
    for c in changes {
        s = apply_one(s, &c.name, &c.value)?;
    }

    Ok(s)
}

/// Applies changes; the error for unknown names or invalid values (C# `TryApply`). Same as
/// [`apply`].
///
/// # Errors
/// See [`apply`].
pub fn try_apply<'a>(
    s: &GuiderSettings,
    changes: impl IntoIterator<Item = &'a CoachSettingChange>,
) -> Result<GuiderSettings, String> {
    apply(s, changes)
}

fn apply_one(mut s: GuiderSettings, name: &str, value: &str) -> Result<GuiderSettings, String> {
    match name {
        n::EXPOSURE_SECONDS => s.exposure_ms = positive(name, value)? * 1000.0,
        n::GAIN => {
            let gain = int(name, value)?;
            s.gain = if gain >= 0 { Some(gain) } else { None };
        }
        n::BINNING => s.binning = 1.max(int(name, value)?),
        n::MULTI_STAR => s.multi_star.multi_star_enabled = boolean(name, value)?,
        n::RA_AGGRESSION => {
            s.ra_algorithm = with_param(&s.ra_algorithm, "aggression", double(name, value)?);
        }
        n::RA_HYSTERESIS => {
            s.ra_algorithm = with_param(&s.ra_algorithm, "hysteresis", double(name, value)?);
        }
        n::RA_MIN_MOVE => s.ra_algorithm = with_min_move(&s.ra_algorithm, double(name, value)?),
        n::DEC_AGGRESSION => {
            s.dec_algorithm = with_param(&s.dec_algorithm, "aggression", double(name, value)?);
        }
        n::DEC_MIN_MOVE => s.dec_algorithm = with_min_move(&s.dec_algorithm, double(name, value)?),
        n::DEC_GUIDE_MODE => {
            s.dec_guide_mode = parse_dec_guide_mode(value)
                .ok_or_else(|| format!("{name}: invalid value '{value}'"))?;
        }
        n::DEC_ALGORITHM => {
            s.dec_algorithm = with_kind(&s.dec_algorithm, parse_algorithm(name, value)?);
        }
        n::BACKLASH_COMPENSATION => s.backlash.enabled = boolean(name, value)?,
        n::BACKLASH_PULSE_MS => s.backlash.pulse_ms = 0.max(int(name, value)?),
        n::BACKLASH_MODEL => {
            s.backlash.model = parse_backlash_model(value)
                .ok_or_else(|| format!("{name}: invalid value '{value}'"))?;
        }
        n::MAX_RA_DURATION_MS => s.max_ra_duration_ms = 1.max(int(name, value)?),
        n::MAX_DEC_DURATION_MS => s.max_dec_duration_ms = 1.max(int(name, value)?),
        _ => return Err(format!("unknown setting '{name}'")),
    }

    Ok(s)
}

fn format_param(a: &AlgorithmSettings, axis: GuideAxis, param: &str) -> Option<String> {
    get_parameter(a, axis, param).map(format)
}

fn explicit_min_move(a: &AlgorithmSettings) -> f64 {
    match a.parameters.as_ref().and_then(|p| p.get("minMove")) {
        Some(&v) if v > 0.0 => v,
        _ => 0.0,
    }
}

fn with_param(a: &AlgorithmSettings, param: &str, value: f64) -> AlgorithmSettings {
    let mut p = a.parameters.clone().unwrap_or_default();
    p.insert(param.to_owned(), value);
    AlgorithmSettings {
        kind: a.kind,
        parameters: Some(p),
    }
}

fn with_min_move(a: &AlgorithmSettings, value: f64) -> AlgorithmSettings {
    let mut p = a.parameters.clone().unwrap_or_default();
    if value > 0.0 {
        p.insert("minMove".to_owned(), value);
    } else {
        // plugin convention: 0 = automatic (smart default from the image scale)
        p.remove("minMove");
    }

    AlgorithmSettings {
        kind: a.kind,
        parameters: Some(p),
    }
}

fn with_kind(a: &AlgorithmSettings, kind: GuideAlgorithmKind) -> AlgorithmSettings {
    if a.kind == kind {
        return a.clone();
    }

    // keep the parameters the new algorithm understands (min-move, aggression)
    let mut p = BTreeMap::new();
    if let Some(old) = &a.parameters {
        for key in ["minMove", "aggression"] {
            if let Some(v) = old.get(key) {
                p.insert(key.to_owned(), *v);
            }
        }
    }

    AlgorithmSettings {
        kind,
        parameters: Some(p),
    }
}

fn parse_algorithm(name: &str, value: &str) -> Result<GuideAlgorithmKind, String> {
    Ok(match value {
        "ResistSwitch" => GuideAlgorithmKind::ResistSwitch,
        "Hysteresis" => GuideAlgorithmKind::Hysteresis,
        "Lowpass2" => GuideAlgorithmKind::Lowpass2,
        "Lowpass" => GuideAlgorithmKind::Lowpass,
        "None" | "Identity" => GuideAlgorithmKind::Identity,
        // what get_value reports for it, so that a session can put a Predictive axis back
        "Predictive" => GuideAlgorithmKind::Predictive,
        _ => return Err(format!("{name}: invalid value '{value}'")),
    })
}

fn algorithm_name(kind: GuideAlgorithmKind) -> &'static str {
    match kind {
        GuideAlgorithmKind::Identity | GuideAlgorithmKind::None => "None",
        _ => kind.name(),
    }
}

/// C# `DecGuideMode.ToString()`.
#[must_use]
pub fn dec_guide_mode_name(mode: DecGuideMode) -> &'static str {
    match mode {
        DecGuideMode::Off => "Off",
        DecGuideMode::Auto => "Auto",
        DecGuideMode::North => "North",
        DecGuideMode::South => "South",
        DecGuideMode::Drift => "Drift",
    }
}

/// C# `BacklashModel.ToString()`.
#[must_use]
pub fn backlash_model_name(model: BacklashModel) -> &'static str {
    match model {
        BacklashModel::Fixed => "Fixed",
        BacklashModel::PlayModel => "PlayModel",
    }
}

/// C# `Enum.TryParse(value, ignoreCase: true)` followed by `Enum.IsDefined`: a member name
/// (case-insensitive) or a defined numeric value, surrounding white space allowed.
fn parse_enum<T: Copy>(value: &str, members: &[(&str, T)]) -> Option<T> {
    let v = trim_dotnet(value);
    if let Some((_, m)) = members
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(v))
    {
        return Some(*m);
    }

    let i: i64 = v.parse().ok()?;
    usize::try_from(i)
        .ok()
        .and_then(|i| members.get(i))
        .map(|(_, m)| *m)
}

fn parse_dec_guide_mode(value: &str) -> Option<DecGuideMode> {
    parse_enum(
        value,
        &[
            ("Off", DecGuideMode::Off),
            ("Auto", DecGuideMode::Auto),
            ("North", DecGuideMode::North),
            ("South", DecGuideMode::South),
            ("Drift", DecGuideMode::Drift),
        ],
    )
}

fn parse_backlash_model(value: &str) -> Option<BacklashModel> {
    parse_enum(
        value,
        &[
            ("Fixed", BacklashModel::Fixed),
            ("PlayModel", BacklashModel::PlayModel),
        ],
    )
}

/// .NET number parsing trims these white-space characters.
fn trim_dotnet(value: &str) -> &str {
    value.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r'))
}

fn double(name: &str, value: &str) -> Result<f64, String> {
    match trim_dotnet(value).parse::<f64>() {
        Ok(d) if d.is_finite() => Ok(d),
        _ => Err(format!("{name}: invalid number '{value}'")),
    }
}

fn positive(name: &str, value: &str) -> Result<f64, String> {
    let d = double(name, value)?;
    if d > 0.0 {
        Ok(d)
    } else {
        Err(format!("{name}: must be positive"))
    }
}

fn int(name: &str, value: &str) -> Result<i32, String> {
    trim_dotnet(value)
        .parse::<i32>()
        .map_err(|_| format!("{name}: invalid integer '{value}'"))
}

fn boolean(name: &str, value: &str) -> Result<bool, String> {
    let v = value.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    if v.eq_ignore_ascii_case("true") {
        Ok(true)
    } else if v.eq_ignore_ascii_case("false") {
        Ok(false)
    } else {
        Err(format!("{name}: invalid boolean '{value}'"))
    }
}
