// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Coach findings and session messages in the user's language, from the daemon's stable codes
//! and parameters. Unknown codes and missing values keep the daemon's English text.

use crate::i18n::tr;
use crate::ui_preferences::Language;
use serde_json::Value;
use std::collections::BTreeMap;

/// Parameters of a coach text, as sent by the daemon.
type Params = BTreeMap<String, Value>;

/// The text of the daemon code `code`, or `None` when it cannot be shown in full.
pub(super) fn coach_text(language: Language, code: &str, params: &Params) -> Option<String> {
    let p = Values { language, params };
    session(&p, code)
        .or_else(|| camera(&p, code))
        .or_else(|| drift(&p, code))
        .or_else(|| response(&p, code))
        .or_else(|| results(&p, code))
        .or_else(|| hint(&p, code))
        .or_else(|| step(&p, code))
}

/// The translated text of `code`, else the daemon's `message`.
pub(super) fn localized(
    language: Language,
    code: Option<&str>,
    params: &Params,
    message: Option<&str>,
) -> Option<String> {
    code.and_then(|code| coach_text(language, code, params))
        .or_else(|| message.map(str::to_owned))
}

/// Access to the parameters, formatted like the daemon's number formats.
struct Values<'a> {
    language: Language,
    params: &'a Params,
}

impl Values<'_> {
    /// A parameter with `min` to `max` decimals; strings are translated when known.
    fn range(&self, key: &str, min: usize, max: usize) -> Option<String> {
        match self.params.get(key)? {
            Value::Number(number) => {
                let mut text = self.language.decimal(number.as_f64()?, max);
                for _ in min..max {
                    if text.ends_with('0') {
                        text.pop();
                    }
                }
                if text.ends_with(['.', ',']) {
                    text.pop();
                }
                Some(text)
            }
            Value::String(word) => Some(
                value_word(self.language, key, word).map_or_else(|| word.clone(), str::to_owned),
            ),
            _ => None,
        }
    }

    /// Up to two decimals (`0.##`).
    fn v(&self, key: &str) -> Option<String> {
        self.range(key, 0, 2)
    }

    /// No decimals (`0`).
    fn int(&self, key: &str) -> Option<String> {
        self.range(key, 0, 0)
    }

    /// Exactly one decimal (`0.0`).
    fn one(&self, key: &str) -> Option<String> {
        self.range(key, 1, 1)
    }

    fn is_true(&self, key: &str) -> bool {
        self.params.get(key).and_then(Value::as_bool) == Some(true)
    }
}

/// The word for a string parameter; `None` keeps it as sent.
fn value_word(language: Language, key: &str, value: &str) -> Option<&'static str> {
    let id = match (key, value) {
        ("level", "good") => "coach-value-level-good",
        ("level", "average") => "coach-value-level-average",
        ("level", "poor") => "coach-value-level-poor",
        ("axis", "Ra") => "coach-value-axis-Ra",
        ("axis", "Dec") => "coach-value-axis-Dec",
        ("mode", "Drift") => "coach-value-mode-Drift",
        ("mode", "Auto") => "coach-value-mode-Auto",
        ("mode", "North") => "coach-value-mode-North",
        ("mode", "South") => "coach-value-mode-South",
        ("direction", "North") => "coach-value-direction-North",
        ("direction", "South") => "coach-value-direction-South",
        ("direction", "East") => "coach-value-direction-East",
        ("direction", "West") => "coach-value-direction-West",
        ("mode", "Off") => "coach-value-mode-Off",
        ("reason", "guiding") => "coach-value-reason-guiding",
        ("reason", "dither") => "coach-value-reason-dither",
        ("reason", "stopped") => "coach-value-reason-stopped",
        ("reason", "slew") => "coach-value-reason-slew",
        ("reason", "trackingOff") => "coach-value-reason-trackingOff",
        ("reason", "disconnect") => "coach-value-reason-disconnect",
        ("reason", "error") => "coach-value-reason-error",
        ("reason", "saturated") => "coach-value-reason-saturated",
        ("reason", "lowSnr") => "coach-value-reason-lowSnr",
        ("reason", "noStar") => "coach-value-reason-noStar",
        _ => return None,
    };
    Some(language.t(id))
}

/// Session and step messages (`coach.*`).
fn session(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    let text = match code {
        "coach.busy" => l.t("coach-finding-coach-busy"),
        "coach.notConnected" => l.t("coach-finding-coach-notConnected"),
        "coach.noStar" => l.t("coach-finding-coach-noStar"),
        "coach.noCalibration" => l.t("coach-finding-coach-noCalibration"),
        "coach.calibrationFailed" => l.t("coach-finding-coach-calibrationFailed"),
        "coach.starLost" => l.t("coach-finding-coach-starLost"),
        "coach.noPulseOutput" => l.t("coach-finding-coach-noPulseOutput"),
        "coach.cameraError" => l.t("coach-finding-coach-cameraError"),
        "coach.internal" => l.t("coach-finding-coach-internal"),
        "coach.nearPole" => {
            return Some(tr!(
                l,
                "coach-finding-coach-nearPole",
                declinationDeg = p.range("declinationDeg", 0, 1)?,
                maxDeclinationDeg = p.int("maxDeclinationDeg")?,
            ));
        }
        "coach.interrupted" => {
            return Some(tr!(
                l,
                "coach-finding-coach-interrupted",
                reason = p.v("reason")?
            ));
        }
        _ => return None,
    };
    Some(text.to_owned())
}

/// Camera check (`camera.*`).
fn camera(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    Some(match code {
        "camera.recommendation" => tr!(
            l,
            "coach-finding-camera-recommendation",
            exposureSeconds = p.v("exposureSeconds")?,
            gain = p.v("gain")?,
            jitterArcsec = p.v("jitterArcsec")?,
            snr = p.int("snr")?,
            stars = p.v("stars")?,
        ),
        "camera.good" => tr!(
            l,
            "coach-finding-camera-good",
            snr = p.int("snr")?,
            jitterArcsec = p.v("jitterArcsec")?,
        ),
        "camera.noFeasible" => tr!(
            l,
            "coach-finding-camera-noFeasible",
            reason = p.v("reason")?
        ),
        "camera.snrLow" => tr!(
            l,
            "coach-finding-camera-snrLow",
            snr = p.int("snr")?,
            noiseArcsec = p.v("noiseArcsec")?,
        ),
        "camera.saturated" => tr!(
            l,
            "coach-finding-camera-saturated",
            exposureSeconds = p.v("exposureSeconds")?,
            gain = p.v("gain")?,
        ),
        "camera.defocused" => tr!(
            l,
            "coach-finding-camera-defocused",
            hfdPx = p.one("hfdPx")?,
            hfdArcsec = p.one("hfdArcsec")?,
        ),
        "camera.fewStars" => tr!(l, "coach-finding-camera-fewStars", stars = p.v("stars")?),
        "camera.noDarks" => l.t("coach-finding-camera-noDarks").to_owned(),
        _ => return None,
    })
}

/// Drift measurement (`drift.*`).
fn drift(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    Some(match code {
        "drift.seeing" => tr!(
            l,
            "coach-finding-drift-seeing",
            rmsArcsec = p.v("rmsArcsec")?,
            level = p.v("level")?,
        ),
        "drift.minMove" => tr!(
            l,
            "coach-finding-drift-minMove",
            raPx = p.v("raPx")?,
            decPx = p.v("decPx")?,
        ),
        "drift.periodicError" => periodic_error(p)?,
        "drift.exposureLimit" => tr!(
            l,
            "coach-finding-drift-exposureLimit",
            seconds = p.one("seconds")?,
            currentSeconds = p.one("currentSeconds")?,
        ),
        "drift.polarAlignment" => tr!(
            l,
            "coach-finding-drift-polarAlignment",
            arcmin = p.one("arcmin")?,
            driftArcsecPerMin = p.v("driftArcsecPerMin")?,
        ),
        "drift.wind" => tr!(
            l,
            "coach-finding-drift-wind",
            gustPercent = p.range("gustPercent", 0, 1)?,
        ),
        "drift.decGuideMode" => tr!(
            l,
            "coach-finding-drift-decGuideMode",
            driftArcsecPerMin = p.v("driftArcsecPerMin")?,
            backlashMs = p.int("backlashMs")?,
            mode = p.v("mode")?,
        ),
        _ => return None,
    })
}

/// The learned, measured and longer-than-measured forms of the periodic error.
fn periodic_error(p: &Values<'_>) -> Option<String> {
    let l = p.language;
    let amplitude = p.v("amplitudeArcsec")?;
    let rate = p.range("maxRateArcsecPerSec", 0, 3)?;
    if p.is_true("learned") {
        let teeth = p.v("wormTeeth").map_or_else(String::new, |teeth| {
            format!(
                " {}",
                tr!(
                    l,
                    "coach-finding-drift-periodicError-teeth",
                    wormTeeth = teeth
                )
            )
        });
        let predicting = if p.is_true("predicting") {
            l.t("coach-finding-drift-periodicError-predicting")
        } else {
            ""
        };
        return Some(tr!(
            l,
            "coach-finding-drift-periodicError-learned",
            amplitudeArcsec = amplitude,
            periodSeconds = p.one("periodSeconds")?,
            teeth = teeth,
            predicting = predicting,
            maxRateArcsecPerSec = rate,
        ));
    }
    Some(match p.int("periodSeconds") {
        Some(period) => tr!(
            l,
            "coach-finding-drift-periodicError-period",
            amplitudeArcsec = amplitude,
            periodSeconds = period,
            maxRateArcsecPerSec = rate,
        ),
        None => tr!(
            l,
            "coach-finding-drift-periodicError-noPeriod",
            amplitudeArcsec = amplitude,
            maxRateArcsecPerSec = rate,
        ),
    })
}

/// Mount response (`response.*`).
fn response(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    Some(match code {
        "response.decBacklash" => backlash(p)?,
        "response.minPulse" => tr!(
            l,
            "coach-finding-response-minPulse",
            axis = p.v("axis")?,
            ms = p.int("ms")?,
        ),
        "response.asymmetry" => tr!(
            l,
            "coach-finding-response-asymmetry",
            axis = p.v("axis")?,
            ratio = p.v("ratio")?,
        ),
        "response.rateMismatch" => tr!(
            l,
            "coach-finding-response-rateMismatch",
            axis = p.v("axis")?,
            ratio = p.v("ratio")?,
        ),
        "response.good" => l.t("coach-finding-response-good").to_owned(),
        _ => return None,
    })
}

/// The four forms of the Dec backlash finding.
fn backlash(p: &Values<'_>) -> Option<String> {
    let l = p.language;
    let ms = p.int("ms")?;
    let long = p.int("largeMoveMs")?;
    if p.is_true("playModel") {
        let soft = p.params.get("playReason").and_then(Value::as_str) == Some("soft");
        return Some(if soft {
            tr!(
                l,
                "coach-finding-response-decBacklash-soft",
                ms = ms,
                largeMoveMs = long
            )
        } else {
            tr!(
                l,
                "coach-finding-response-decBacklash-large",
                ms = ms,
                largeMoveMs = long
            )
        });
    }
    let arcsec = p.one("arcsec")?;
    Some(if p.is_true("playModelNeedsPredictive") {
        tr!(
            l,
            "coach-finding-response-decBacklash-needsPredictive",
            ms = ms,
            arcsec = arcsec,
            largeMoveMs = long,
        )
    } else {
        tr!(
            l,
            "coach-finding-response-decBacklash-plain",
            ms = ms,
            arcsec = arcsec,
            largeMoveMs = long,
        )
    })
}

/// Trials and report (`trials.*`, `report.*`).
fn results(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    Some(match code {
        "trials.winner" => tr!(
            l,
            "coach-finding-trials-winner",
            id = p.v("id")?,
            rmsArcsec = p.v("rmsArcsec")?,
            baselineRmsArcsec = p.v("baselineRmsArcsec")?,
            improvementPercent = p.int("improvementPercent")?,
        ),
        "trials.noImprovement" => tr!(
            l,
            "coach-finding-trials-noImprovement",
            rmsArcsec = p.v("rmsArcsec")?,
        ),
        "trials.nothingToTry" => tr!(
            l,
            "coach-finding-trials-nothingToTry",
            rmsArcsec = p.v("rmsArcsec")?,
        ),
        "trials.conditionsChanged" => tr!(
            l,
            "coach-finding-trials-conditionsChanged",
            changePercent = p.int("changePercent")?,
        ),
        "report.seeingLimited" => tr!(
            l,
            "coach-finding-report-seeingLimited",
            seeingArcsec = p.v("seeingArcsec")?,
            guidedArcsec = p.v("guidedArcsec")?,
        ),
        "report.mountLimited" => tr!(
            l,
            "coach-finding-report-mountLimited",
            mountArcsec = p.v("mountArcsec")?,
            guidedArcsec = p.v("guidedArcsec")?,
        ),
        "report.noImagingScale" => l.t("coach-finding-report-noImagingScale").to_owned(),
        _ => return None,
    })
}

/// Live hints (`hint.*`).
fn hint(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    Some(match code {
        "hint.raOscillation" => tr!(l, "coach-finding-hint-raOscillation", index = p.v("index")?),
        "hint.raSluggish" => tr!(
            l,
            "coach-finding-hint-raSluggish",
            index = p.v("index")?,
            rmsRaArcsec = p.v("rmsRaArcsec")?,
        ),
        "hint.pulseLimited" => tr!(
            l,
            "coach-finding-hint-pulseLimited",
            percent = p.int("percent")?,
            axis = p.v("axis")?,
        ),
        "hint.lowSnr" => tr!(l, "coach-finding-hint-lowSnr", snr = p.int("snr")?),
        "hint.decDrift" => tr!(
            l,
            "coach-finding-hint-decDrift",
            driftArcsecPerMin = p.v("driftArcsecPerMin")?,
            arcmin = p.one("arcmin")?,
        ),
        "hint.seeingBound" => tr!(
            l,
            "coach-finding-hint-seeingBound",
            rmsArcsec = p.v("rmsArcsec")?,
        ),
        "hint.longExposure" => tr!(
            l,
            "coach-finding-hint-longExposure",
            exposureSeconds = p.v("exposureSeconds")?,
            suggestedSeconds = p.v("suggestedSeconds")?,
        ),
        _ => return None,
    })
}

/// What a running step does at the moment (`coach_detail_codes`).
fn step(p: &Values<'_>, code: &str) -> Option<String> {
    let l = p.language;
    Some(match code {
        "calibrating" => l.t("coach-detail-calibrating").to_owned(),
        "camera.combination" => {
            // The daemon sends -1 for the gain the camera chooses itself.
            let gain = p
                .params
                .get("gain")
                .and_then(Value::as_i64)
                .filter(|gain| *gain >= 0);
            tr!(
                l,
                "coach-detail-camera",
                exposureSeconds = p.range("exposureSeconds", 0, 3)?,
                gain = gain.map_or_else(
                    || l.t("coach-detail-gain-default").to_owned(),
                    |gain| tr!(l, "coach-detail-gain", gain = gain.to_string())
                ),
                index = p.int("index")?,
                total = p.int("total")?,
            )
        }
        "drift.measuring" => l.t("coach-detail-drift").to_owned(),
        "response.backlash" => l.t("coach-detail-backlash").to_owned(),
        "response.pulses" => match (p.v("direction"), p.int("ms")) {
            (Some(direction), Some(ms)) => {
                tr!(l, "coach-detail-pulses", direction = direction, ms = ms)
            }
            _ => l.t("coach-detail-pulses-any").to_owned(),
        },
        "trial.settling" => tr!(l, "coach-detail-trial-settling", id = p.v("id")?),
        "trial.running" => tr!(l, "coach-detail-trial-running", id = p.v("id")?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `coach_codes` of the guide engine.
    const CODES: &[&str] = &[
        "coach.busy",
        "coach.notConnected",
        "coach.nearPole",
        "coach.noStar",
        "coach.noCalibration",
        "coach.calibrationFailed",
        "coach.starLost",
        "coach.noPulseOutput",
        "coach.interrupted",
        "coach.cameraError",
        "coach.internal",
        "camera.recommendation",
        "camera.good",
        "camera.noFeasible",
        "camera.snrLow",
        "camera.saturated",
        "camera.defocused",
        "camera.fewStars",
        "camera.noDarks",
        "drift.seeing",
        "drift.minMove",
        "drift.periodicError",
        "drift.exposureLimit",
        "drift.polarAlignment",
        "drift.wind",
        "drift.decGuideMode",
        "response.decBacklash",
        "response.minPulse",
        "response.asymmetry",
        "response.rateMismatch",
        "response.good",
        "trials.winner",
        "trials.noImprovement",
        "trials.conditionsChanged",
        "trials.nothingToTry",
        "report.seeingLimited",
        "report.mountLimited",
        "report.noImagingScale",
        "hint.raOscillation",
        "hint.raSluggish",
        "hint.pulseLimited",
        "hint.lowSnr",
        "hint.decDrift",
        "hint.seeingBound",
        "hint.longExposure",
    ];

    fn params(value: Value) -> Params {
        serde_json::from_value(value).expect("object")
    }

    /// Every parameter any code reads.
    fn all_params() -> Params {
        let names = "declinationDeg maxDeclinationDeg exposureSeconds gain jitterArcsec snr stars \
            noiseArcsec hfdPx hfdArcsec rmsArcsec raPx decPx amplitudeArcsec periodSeconds \
            maxRateArcsecPerSec seconds currentSeconds arcmin driftArcsecPerMin gustPercent \
            backlashMs ms arcsec largeMoveMs ratio id baselineRmsArcsec improvementPercent \
            changePercent seeingArcsec guidedArcsec mountArcsec index rmsRaArcsec percent \
            suggestedSeconds";
        let mut all: Params = names
            .split_whitespace()
            .map(|name| (name.to_owned(), json!(2)))
            .collect();
        all.extend(params(
            json!({"reason": "slew", "level": "good", "axis": "Ra", "mode": "Drift"}),
        ));
        all
    }

    fn german(code: &str, value: Value) -> String {
        coach_text(Language::German, code, &params(value)).expect("text")
    }

    #[test]
    fn every_code_has_a_complete_text_in_both_languages() {
        for language in Language::ALL {
            for code in CODES {
                let text = coach_text(language, code, &all_params())
                    .unwrap_or_else(|| panic!("no text for {code}"));
                assert!(!text.contains(['{', '}']), "{code}: {text}");
            }
        }
    }

    #[test]
    fn numbers_and_words_follow_the_language() {
        assert!(
            german("camera.defocused", json!({"hfdPx": 5, "hfdArcsec": 12.34}))
                .contains("HFD 5,0 px, 12,3″")
        );
        assert!(
            german(
                "drift.seeing",
                json!({"rmsArcsec": 0.987, "level": "average"})
            )
            .contains("0,99″ RMS (mittel)")
        );
        assert!(german("coach.interrupted", json!({"reason": "slew"})).contains("(Schwenk)"));
        assert!(german("coach.interrupted", json!({"reason": "new"})).contains("(new)"));
        assert!(german("drift.wind", json!({"gustPercent": 10})).starts_with("10 %"));
    }

    #[test]
    fn periodic_error_variants() {
        let learned = german(
            "drift.periodicError",
            json!({"amplitudeArcsec": 4.5, "periodSeconds": 478.6, "maxRateArcsecPerSec": 0.0123,
                "learned": true, "wormTeeth": 180, "predicting": true}),
        );
        assert!(
            learned.contains("478,6 s (180 Zähne), gelernt"),
            "{learned}"
        );
        assert!(learned.contains("vorab korrigiert; maximale Rate 0,012″/s"));
        let bare = german(
            "drift.periodicError",
            json!({"amplitudeArcsec": 4.5, "periodSeconds": 478, "maxRateArcsecPerSec": 0.01,
                "learned": true, "wormTeeth": null, "predicting": false}),
        );
        assert!(!bare.contains("Zähne") && !bare.contains("vorab"), "{bare}");
        let measured =
            json!({"amplitudeArcsec": 4.5, "periodSeconds": 478.6, "maxRateArcsecPerSec": 0.01});
        assert!(german("drift.periodicError", measured).contains("479 s"));
        let open =
            json!({"amplitudeArcsec": 4.5, "periodSeconds": null, "maxRateArcsecPerSec": 0.01});
        assert!(german("drift.periodicError", open).contains("länger als die Messung"));
    }

    #[test]
    fn backlash_variants() {
        let text = |extra: Value| {
            let mut all = params(json!({"ms": 1200, "largeMoveMs": 2000, "arcsec": 3}));
            all.extend(params(extra));
            coach_text(Language::German, "response.decBacklash", &all).expect("text")
        };
        assert!(text(json!({"playModel": true, "playReason": "soft"})).contains("vorherigen"));
        assert!(text(json!({"playModel": true, "playReason": "large"})).contains("ist groß"));
        assert!(text(json!({"playModelNeedsPredictive": true})).contains("Predictive"));
        assert!(text(json!({})).contains("(3,0″)"));
    }

    #[test]
    fn a_running_step_is_named_in_german() {
        let show = |code, value| coach_text(Language::German, code, &params(value)).unwrap();
        let camera = json!({"exposureSeconds": 0.5, "gain": -1, "index": 2, "total": 6});
        assert_eq!(
            show("camera.combination", camera),
            "Einstellung 2 von 6: 0,5 s, Gain der Kamera"
        );
        let pulse = json!({"direction": "West", "ms": 400});
        assert_eq!(
            show("response.pulses", pulse),
            "Impulse von 400 ms nach West"
        );
        assert_eq!(show("response.pulses", json!({})), "Korrekturimpulse");
        for code in ["calibrating", "drift.measuring", "response.backlash"] {
            assert_ne!(show(code, json!({})), "");
        }
        for code in ["trial.settling", "trial.running"] {
            assert!(show(code, json!({"id": "T1"})).contains("T1"));
        }
    }

    #[test]
    fn unknown_codes_and_missing_values_keep_the_daemon_text() {
        let show =
            |code, value| localized(Language::German, Some(code), &params(value), Some("daemon"));
        assert_eq!(show("new.code", json!({})).as_deref(), Some("daemon"));
        assert_eq!(
            show("drift.minMove", json!({"raPx": 0.2})).as_deref(),
            Some("daemon")
        );
        assert_eq!(
            show("camera.snrLow", json!({"snr": null, "noiseArcsec": 1})).as_deref(),
            Some("daemon")
        );
        assert_eq!(
            localized(Language::German, None, &Params::new(), None),
            None
        );
    }
}
