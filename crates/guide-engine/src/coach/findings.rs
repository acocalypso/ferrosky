// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachFindings.cs

//! Creates findings with English fallback messages (UIs render localised texts from the code
//! and parameters).

use super::models::{CoachFinding, CoachSettingChange, coach_codes as c};
use crate::core::clock::Time;
use crate::core::param_value::{ParamMap, ParamValue};

/// Creates a finding. `qualifier` makes the id unique for repeated codes (id = code:qualifier).
#[must_use]
#[allow(clippy::too_many_arguments, reason = "1:1 port of the C# signature")]
pub fn create(
    code: &str,
    step: &str,
    severity: &str,
    timestamp: Time,
    parameters: Option<ParamMap>,
    impact_arcsec: Option<f64>,
    changes: Option<Vec<CoachSettingChange>>,
    qualifier: Option<&str>,
    expires_at: Option<Time>,
) -> CoachFinding {
    let parameters = parameters.unwrap_or_default();
    CoachFinding {
        id: match qualifier {
            None => code.to_owned(),
            Some(q) => format!("{code}:{q}"),
        },
        code: code.to_owned(),
        step: step.to_owned(),
        severity: severity.to_owned(),
        message: message_for(code, &parameters),
        parameters,
        impact_arcsec: impact_arcsec
            .filter(|i| i.is_finite())
            .map(|i| round_digits(i.max(0.0), 3)),
        changes: changes.unwrap_or_default(),
        applied: false,
        timestamp,
        expires_at,
    }
}

/// C# `Math.Round(value, digits)` (banker's rounding of the scaled value).
fn round_digits(value: f64, digits: i32) -> f64 {
    let power10 = 10f64.powi(digits);
    if value.abs() < 1e16 {
        (value * power10).round_ties_even() / power10
    } else {
        value
    }
}

/// English fallback text of a code.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one arm per code, like the C# switch"
)]
pub fn message_for(code: &str, p: &ParamMap) -> String {
    let v = |key: &str| value_text(p, key, "0.##");
    let vf = |key: &str, format: &str| value_text(p, key, format);
    let is_true = |key: &str| p.get(key).and_then(ParamValue::as_bool) == Some(true);
    let not_null = |key: &str| p.get(key).is_some_and(|x| !x.is_null());

    match code {
        c::BUSY => "Another Guiding Coach session is running or the guider is busy.".to_owned(),
        c::NOT_CONNECTED => "The guide camera is not connected.".to_owned(),
        c::NEAR_POLE => format!(
            "The mount points at Dec {}°, too close to the pole: RA guide pulses barely move the star there, so calibration and the RA results would fail. Slew to a declination within ±{}° first, ideally near the celestial equator.",
            vf("declinationDeg", "0.#"),
            vf("maxDeclinationDeg", "0")
        ),
        c::NO_STAR => "No usable guide star was found.".to_owned(),
        c::NO_CALIBRATION => {
            "This step needs a calibration; calibrating was not allowed.".to_owned()
        }
        c::CALIBRATION_FAILED => {
            "Calibration failed; steps that need a calibration were skipped.".to_owned()
        }
        c::STAR_LOST => "The guide star was lost during the measurement.".to_owned(),
        c::NO_PULSE_OUTPUT => {
            "No guide output (mount pulse guiding) is connected.".to_owned()
        }
        c::INTERRUPTED => format!("The session was interrupted ({}).", v("reason")),
        c::CAMERA_ERROR => "The guide camera failed during the camera check.".to_owned(),
        c::INTERNAL => "Internal error in the Guiding Coach.".to_owned(),
        c::CAMERA_RECOMMENDATION => format!(
            "Best camera settings: {} s at gain {} (centroid jitter {}″, SNR {}, {} stars).",
            v("exposureSeconds"),
            v("gain"),
            v("jitterArcsec"),
            vf("snr", "0"),
            v("stars")
        ),
        c::CAMERA_GOOD => format!(
            "The current camera settings are as good as any measured, within the noise (SNR {}, jitter {}″).",
            vf("snr", "0"),
            v("jitterArcsec")
        ),
        c::CAMERA_NO_FEASIBLE => format!(
            "No exposure/gain combination gave an unsaturated star with SNR ≥ 15 ({}).",
            v("reason")
        ),
        c::CAMERA_SNR_LOW => format!(
            "Star SNR is low ({}): centroid noise adds about {}″ RMS. Use a longer exposure, higher gain, darks or focus.",
            vf("snr", "0"),
            v("noiseArcsec")
        ),
        c::CAMERA_SATURATED => format!(
            "The current settings ({} s, gain {}) saturate the guide star; lower gain or exposure.",
            v("exposureSeconds"),
            v("gain")
        ),
        c::CAMERA_DEFOCUSED => format!(
            "Guide stars are large (HFD {} px, {}″): focus the guide camera.",
            vf("hfdPx", "0.0"),
            vf("hfdArcsec", "0.0")
        ),
        c::CAMERA_FEW_STARS => format!(
            "Only {} usable stars: multi-star guiding cannot average the seeing.",
            v("stars")
        ),
        c::CAMERA_NO_DARKS => {
            "No dark library: hot pixels can be mistaken for stars. Build a dark library."
                .to_owned()
        }
        c::DRIFT_SEEING => format!(
            "Seeing (high-frequency star motion) is {}″ RMS ({}); guiding cannot beat this floor.",
            v("rmsArcsec"),
            v("level")
        ),
        c::DRIFT_MIN_MOVE => format!(
            "Suggested min-move from the seeing: RA {} px, Dec {} px.",
            v("raPx"),
            v("decPx")
        ),
        c::DRIFT_PERIODIC_ERROR if is_true("learned") => format!(
            "RA periodic error ±{}″ with a period of {} s{}, learned by Predictive guiding{}; max rate {}″/s.",
            v("amplitudeArcsec"),
            vf("periodSeconds", "0.0"),
            if not_null("wormTeeth") {
                format!(" ({} teeth)", v("wormTeeth"))
            } else {
                String::new()
            },
            if is_true("predicting") {
                ", which corrects it in advance"
            } else {
                ""
            },
            vf("maxRateArcsecPerSec", "0.###")
        ),
        c::DRIFT_PERIODIC_ERROR => {
            if not_null("periodSeconds") {
                format!(
                    "RA periodic error ±{}″ with a period of {} s, max rate {}″/s.",
                    v("amplitudeArcsec"),
                    vf("periodSeconds", "0"),
                    vf("maxRateArcsecPerSec", "0.###")
                )
            } else {
                format!(
                    "RA periodic error about ±{}″ (period longer than the measurement), max rate {}″/s.",
                    v("amplitudeArcsec"),
                    vf("maxRateArcsecPerSec", "0.###")
                )
            }
        }
        c::DRIFT_EXPOSURE_LIMIT => format!(
            "Longest exposure before the RA drift exceeds the seeing: {} s (current exposure {} s).",
            vf("seconds", "0.0"),
            vf("currentSeconds", "0.0")
        ),
        c::DRIFT_POLAR_ALIGNMENT => format!(
            "Polar alignment error about {}′ (Dec drift {}″/min).",
            vf("arcmin", "0.0"),
            v("driftArcsecPerMin")
        ),
        c::DRIFT_WIND => format!(
            "{} % of the frames show sudden jumps (wind, vibration).",
            vf("gustPercent", "0.#")
        ),
        c::DRIFT_DEC_GUIDE_MODE => format!(
            "Dec drifts steadily ({}″/min) and backlash is large ({} ms): guide Dec in one direction only, following the drift (Dec guide mode {}).",
            v("driftArcsecPerMin"),
            vf("backlashMs", "0"),
            v("mode")
        ),
        c::RESPONSE_DEC_BACKLASH if is_true("playModel") => {
            let head = if p.get("playReason").and_then(ParamValue::as_str) == Some("soft") {
                format!(
                    "Dec backlash varies with the preceding move (about {} ms after small corrections, {} ms after a long move)",
                    vf("ms", "0"),
                    vf("largeMoveMs", "0")
                )
            } else {
                format!(
                    "Dec backlash is large (about {} ms at guiding reversals, {} ms after a long move)",
                    vf("ms", "0"),
                    vf("largeMoveMs", "0")
                )
            };
            head + ": the play model tracks the gear inside its play and compensates what is left."
        }
        c::RESPONSE_DEC_BACKLASH if is_true("playModelNeedsPredictive") => format!(
            "Dec backlash at guiding reversals about {} ms ({}″); after a long move {} ms. The play model would fit this backlash but needs the Predictive Dec algorithm.",
            vf("ms", "0"),
            vf("arcsec", "0.0"),
            vf("largeMoveMs", "0")
        ),
        c::RESPONSE_DEC_BACKLASH => format!(
            "Dec backlash at guiding reversals about {} ms ({}″); after a long move {} ms.",
            vf("ms", "0"),
            vf("arcsec", "0.0"),
            vf("largeMoveMs", "0")
        ),
        c::RESPONSE_MIN_PULSE => format!(
            "{} pulses shorter than {} ms hardly move the mount (stiction).",
            v("axis"),
            vf("ms", "0")
        ),
        c::RESPONSE_ASYMMETRY => format!(
            "{} moves asymmetrically (ratio {}).",
            v("axis"),
            v("ratio")
        ),
        c::RESPONSE_RATE_MISMATCH => format!(
            "{} moves at {}× the calibrated rate; recalibrate.",
            v("axis"),
            v("ratio")
        ),
        c::RESPONSE_GOOD => "The mount responds cleanly to guide pulses.".to_owned(),
        c::TRIALS_WINNER => format!(
            "Trial {} guided best: {}″ vs {}″ ({} % better).",
            v("id"),
            v("rmsArcsec"),
            v("baselineRmsArcsec"),
            vf("improvementPercent", "0")
        ),
        c::TRIALS_NO_IMPROVEMENT => format!(
            "The current settings guided best ({}″).",
            v("rmsArcsec")
        ),
        c::TRIALS_NOTHING_TO_TRY => format!(
            "No setting worth a trial; the current settings guided at {}″.",
            v("rmsArcsec")
        ),
        c::TRIALS_CONDITIONS_CHANGED => format!(
            "Conditions changed during the trials (baseline {} % different); the comparison is unreliable.",
            vf("changePercent", "0")
        ),
        c::REPORT_SEEING_LIMITED => format!(
            "Seeing ({}″) dominates the guided RMS ({}″): the settings are fine.",
            v("seeingArcsec"),
            v("guidedArcsec")
        ),
        c::REPORT_MOUNT_LIMITED => format!(
            "The mount contributes {}″ of the guided {}″: see the mount findings.",
            v("mountArcsec"),
            v("guidedArcsec")
        ),
        c::REPORT_NO_IMAGING_SCALE => "Set the imaging camera pixel size and telescope focal length for a grade relative to the image scale.".to_owned(),
        c::HINT_RA_OSCILLATION => format!(
            "RA over-corrects (oscillation index {}): lower RA aggression.",
            v("index")
        ),
        c::HINT_RA_SLUGGISH => format!(
            "RA corrects too little (oscillation index {}, RA RMS {}″): raise RA aggression.",
            v("index"),
            v("rmsRaArcsec")
        ),
        c::HINT_PULSE_LIMITED => format!(
            "{} % of the {} pulses hit the max pulse duration.",
            vf("percent", "0"),
            v("axis")
        ),
        c::HINT_LOW_SNR => format!(
            "The guide star SNR dropped to {} (clouds, dew?).",
            vf("snr", "0")
        ),
        c::HINT_DEC_DRIFT => format!(
            "Dec corrections are one-sided (drift {}″/min, polar alignment about {}′).",
            v("driftArcsecPerMin"),
            vf("arcmin", "0.0")
        ),
        c::HINT_SEEING_BOUND => format!(
            "Guiding RMS ({}″) is close to the seeing floor: nothing to tune.",
            v("rmsArcsec")
        ),
        c::HINT_LONG_EXPOSURE => format!(
            "Guide exposure {} s is long: try {} s, many mounts guide better with shorter exposures.",
            v("exposureSeconds"),
            v("suggestedSeconds")
        ),
        _ => code.to_owned(),
    }
}

/// C# local `V(key, format)`: "?" when missing, "unknown" for null, doubles in the custom
/// format, ints plain, bools yes/no.
fn value_text(p: &ParamMap, key: &str, format: &str) -> String {
    match p.get(key) {
        None => "?".to_owned(),
        Some(ParamValue::Null) => "unknown".to_owned(),
        Some(ParamValue::Double(d)) => format_custom(*d, format),
        Some(ParamValue::Int(i)) => i.to_string(),
        Some(ParamValue::Bool(b)) => if *b { "yes" } else { "no" }.to_owned(),
        Some(ParamValue::String(s)) => s.clone(),
    }
}

/// .NET custom numeric format of the forms `0`, `0.0…` and `0.#…` (invariant culture).
///
/// Like .NET Core 3.0+, the value is first taken to 15 significant digits, then rounded half
/// away from zero to the format's decimals; `#` decimals drop trailing zeros. A negative value
/// keeps its sign even when it rounds to zero ("-0").
pub(crate) fn format_custom(value: f64, format: &str) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let (required, optional) = match format.split_once('.') {
        Some((_, dec)) => (
            dec.chars().filter(|&ch| ch == '0').count(),
            dec.chars().filter(|&ch| ch == '#').count(),
        ),
        None => (0, 0),
    };
    let decimals = required + optional;
    let negative = value.is_sign_negative();

    // 15 significant digits: d.dddddddddddddde±x
    let sci = format!("{:.14e}", value.abs());
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i64 = exp.parse().unwrap_or(0);
    let mut digits: Vec<u8> = mantissa
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    // value = 0.d1d2… × 10^(point), point = digits before the decimal point
    let mut point = exp + 1;
    if digits.iter().all(|&d| d == 0) {
        digits.clear();
        point = 0;
    }

    // round half away from zero at `decimals` places
    let keep = point + i64::try_from(decimals).unwrap_or(i64::MAX);
    if keep < 0 {
        digits.clear();
    } else if let Ok(k) = usize::try_from(keep)
        && k < digits.len()
    {
        let round_up = digits[k] >= 5;
        digits.truncate(k);
        if round_up {
            let mut i = digits.len();
            loop {
                if i == 0 {
                    digits.insert(0, 1);
                    point += 1;
                    break;
                }
                i -= 1;
                if digits[i] == 9 {
                    digits[i] = 0;
                } else {
                    digits[i] += 1;
                    break;
                }
            }
        }
    }

    let digit_at = |pos: i64| -> u8 {
        usize::try_from(pos)
            .ok()
            .and_then(|p| digits.get(p).copied())
            .unwrap_or(0)
    };
    let mut int_part = String::new();
    for pos in 0..point.max(0) {
        int_part.push(char::from(b'0' + digit_at(pos)));
    }
    if int_part.is_empty() {
        int_part.push('0');
    }
    let mut frac: Vec<char> = (0..i64::try_from(decimals).unwrap_or(0))
        .map(|j| char::from(b'0' + digit_at(point + j)))
        .collect();
    let mut droppable = optional;
    while droppable > 0 && frac.last() == Some(&'0') {
        frac.pop();
        droppable -= 1;
    }

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    out.push_str(&int_part);
    if !frac.is_empty() {
        out.push('.');
        out.extend(frac);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_formats_follow_dotnet() {
        assert_eq!(format_custom(1.0, "0.##"), "1");
        assert_eq!(format_custom(1.5, "0.##"), "1.5");
        assert_eq!(format_custom(0.125, "0.##"), "0.13");
        assert_eq!(format_custom(1.005, "0.##"), "1.01");
        assert_eq!(format_custom(2.5, "0"), "3");
        assert_eq!(format_custom(12.34, "0.0"), "12.3");
        assert_eq!(format_custom(9.996, "0.##"), "10");
        assert_eq!(format_custom(0.0004, "0.###"), "0");
        assert_eq!(format_custom(-1.25, "0.#"), "-1.3");
        assert_eq!(format_custom(1234.5678, "0.###"), "1234.568");
        assert_eq!(format_custom(0.0, "0.0"), "0.0");
    }

    #[test]
    fn create_rounds_the_impact_and_builds_the_message() {
        let mut p = ParamMap::new();
        p.insert("reason".into(), "slew".into());
        let f = create(
            c::INTERRUPTED,
            "Drift",
            "problem",
            Time::UNIX_EPOCH,
            Some(p),
            Some(0.123_45),
            None,
            Some("x"),
            None,
        );
        assert_eq!(f.id, "coach.interrupted:x");
        assert_eq!(f.impact_arcsec, Some(0.123));
        assert_eq!(f.message, "The session was interrupted (slew).");
        let g = create(
            "unknown.code",
            "Live",
            "info",
            Time::UNIX_EPOCH,
            None,
            Some(-1.0),
            None,
            None,
            None,
        );
        assert_eq!(g.impact_arcsec, Some(0.0));
        assert_eq!(g.message, "unknown.code");
        assert_eq!(
            message_for(c::INTERRUPTED, &ParamMap::new()),
            "The session was interrupted (?)."
        );
    }
}
