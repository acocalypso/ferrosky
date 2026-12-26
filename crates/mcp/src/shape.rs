// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shorter forms of answers that carry more than a model can use: every number in them costs
//! time and money, and hides the few that matter. The full answers stay in the REST API.

use serde_json::{Value, json};

/// What a model reads of a guide step.
const GUIDE_STEP: &[&str] = &[
    "at",
    "raArcsec",
    "decArcsec",
    "raDurationMs",
    "decDurationMs",
    "snr",
    "starsUsed",
    "errorCode",
];

/// A job that succeeded: without the last progress text, which would look like unfinished work,
/// and an autofocus run without its curve and its pictures. True if something was changed.
pub(crate) fn job(answer: &mut Value) -> bool {
    let is = |key: &str, value: &str| answer.get(key).and_then(Value::as_str) == Some(value);
    if !is("state", "succeeded") || answer.get("resources").is_none() {
        return false;
    }
    let autofocus = is("kind", "autofocus.run");
    let Some(job) = answer.as_object_mut() else {
        return false;
    };
    job.remove("progress");
    if autofocus && let Some(result) = job.get_mut("result").and_then(Value::as_object_mut) {
        result.remove("curve");
        result.remove("steps");
    }
    true
}

/// Catalogue objects: the right ascension also in hours, as the mount tools take it, and without
/// the source record that repeats everything.
pub(crate) fn targets(answer: &mut Value) {
    for object in answer.as_array_mut().into_iter().flatten() {
        let Some(object) = object.as_object_mut() else {
            continue;
        };
        object.remove("details");
        if let Some(degrees) = object
            .get("coordinates")
            .and_then(|at| at.get("raDeg"))
            .and_then(Value::as_f64)
            && let Some(at) = object.get_mut("coordinates")
        {
            at["raHours"] = json!(degrees / 15.0);
        }
    }
}

/// The altitude curve of an object in a few numbers: the full samples of a day fill the context of
/// a small model.
pub(crate) fn visibility(answer: &mut Value) {
    let Some(answer) = answer.as_object_mut() else {
        return;
    };
    let Some(Value::Array(curve)) = answer.remove("curve") else {
        return;
    };
    let altitude = |sample: &Value| sample.get("altitudeDeg").and_then(Value::as_f64);
    let short = |degrees: f64| json!((degrees * 10.0).round() / 10.0);
    if let Some(first) = curve.first() {
        answer.insert(
            "now".into(),
            json!({
                "altitudeDeg": altitude(first).map(short),
                "azimuthDeg": first.get("azimuthDeg").and_then(Value::as_f64).map(short),
            }),
        );
    }
    let highest = curve
        .iter()
        .filter_map(|sample| altitude(sample).map(|degrees| (sample, degrees)))
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((sample, degrees)) = highest {
        answer.insert(
            "highest".into(),
            json!({"at": sample.get("at"), "altitudeDeg": short(degrees)}),
        );
    }
    // Two samples per hour; the time without its date is unique within a day.
    let hours: serde_json::Map<String, Value> = curve
        .iter()
        .take(48)
        .step_by(2)
        .filter_map(|sample| {
            let time = sample.get("at")?.as_str()?.get(11..16)?;
            Some((time.to_owned(), short(altitude(sample)?)))
        })
        .collect();
    answer.insert("altitudeDegByHour".into(), Value::Object(hours));
}

/// The history of the guider with the few values per step that say how it went.
pub(crate) fn guide_steps(answer: &mut Value) {
    let steps = answer.get_mut("steps").and_then(Value::as_array_mut);
    for step in steps.into_iter().flatten() {
        if let Some(step) = step.as_object_mut() {
            step.retain(|key, _| GUIDE_STEP.contains(&key.as_str()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_finished_autofocus_keeps_its_result_only() {
        let mut run = json!({
            "kind": "autofocus.run", "state": "succeeded", "resources": ["focuser"],
            "progress": {"message": "point 3 of 9"},
            "result": {"finalPosition": 5, "curve": [1], "steps": [1], "points": [1]}
        });
        assert!(job(&mut run));
        assert_eq!(
            run,
            json!({
                "kind": "autofocus.run", "state": "succeeded", "resources": ["focuser"],
                "result": {"finalPosition": 5, "points": [1]}
            })
        );
    }

    #[test]
    fn other_answers_stay_as_they_are() {
        for mut answer in [
            json!({"kind": "mount.slew", "state": "running", "resources": [], "progress": {}}),
            json!({"state": "succeeded"}),
            json!([1]),
        ] {
            let before = answer.clone();
            assert!(!job(&mut answer));
            assert_eq!(answer, before);
        }
    }

    #[test]
    fn targets_get_hours_and_lose_the_source_record() {
        let mut found =
            json!([{"id": "M 1", "details": {}, "coordinates": {"raDeg": 30.0, "decDeg": 1.0}}]);
        targets(&mut found);
        assert_eq!(
            found,
            json!([{"id": "M 1", "coordinates": {"raDeg": 30.0, "raHours": 2.0, "decDeg": 1.0}}])
        );
    }

    #[test]
    fn a_visibility_curve_becomes_a_few_numbers() {
        let sample = |at: &str, altitude: f64| json!({"at": format!("2026-12-23T{at}:00Z"), "altitudeDeg": altitude, "azimuthDeg": 90.04, "horizonDeg": 0.0});
        let mut answer = json!({"id": "M81", "curve": [
            sample("20:00", 25.43), sample("20:30", 30.0), sample("21:00", 41.26)
        ]});
        visibility(&mut answer);
        assert_eq!(
            answer,
            json!({
                "id": "M81",
                "now": {"altitudeDeg": 25.4, "azimuthDeg": 90.0},
                "highest": {"at": "2026-12-23T21:00:00Z", "altitudeDeg": 41.3},
                "altitudeDegByHour": {"20:00": 25.4, "21:00": 41.3}
            })
        );
    }

    #[test]
    fn guide_steps_are_short() {
        let mut history = json!({"rms": 1, "steps": [{"at": "x", "dx": 1, "snr": 9}]});
        guide_steps(&mut history);
        assert_eq!(history, json!({"rms": 1, "steps": [{"at": "x", "snr": 9}]}));
    }
}
