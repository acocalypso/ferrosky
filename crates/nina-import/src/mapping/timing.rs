// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Translation of N.I.N.A. wait and loop timing fields.

use serde_json::{Map, Value, json};

use super::{Graph, ImportError, Parameters, coordinates, definition};

const CLOCK: &[&str] = &["Hours", "Minutes", "Seconds"];
const CLOCK_WITH_PROVIDER: &[&str] = &[
    "Hours",
    "Minutes",
    "Seconds",
    "SelectedProvider",
    "MinutesOffset",
];
const WAIT_UNTIL: &[&str] = &["Predicate", "PredicateExpression", "PredicateDefinition"];
const ALTITUDE: &[&str] = &[
    "Data",
    "Offset",
    "OffsetExpression",
    "OffsetDefinition",
    "AltitudeOffset",
    "AboveOrBelow",
    "Comparator",
    "Coordinates",
    "Inherited",
    "HasDsoParent",
    "RaExpression",
    "DecExpression",
];
const ILLUMINATION: &[&str] = &[
    "Comparator",
    "UserMoonIllumination",
    "UserMoonIlluminationExpression",
    "UserMoonIlluminationDefinition",
];

/// Map timing inputs and return the source fields already handled.
pub(super) fn parameters<'a>(
    output: &mut Parameters<'a>,
    object: &'a Map<String, Value>,
    graph: &Graph<'a>,
) -> Result<&'static [&'static str], ImportError> {
    let fields = Source { object, graph };
    match output.kind {
        "utility.waitForTime" | "condition.time" => clock(output, &fields),
        "condition.timeSpan" => {
            let Some([hours, minutes, seconds]) = fields.clock_parts(u64::MAX)? else {
                return Ok(&[]);
            };
            if let Some(duration) = hours
                .checked_mul(3600)
                .and_then(|hours| hours.checked_add(minutes * 60 + seconds))
            {
                output.params.insert("durationS".into(), json!(duration));
                return Ok(CLOCK);
            }
            Ok(&[])
        }
        "utility.waitUntil" => {
            if let Some(predicate) =
                fields.expression(&["PredicateExpression", "PredicateDefinition", "Predicate"])?
            {
                output.params.insert("expression".into(), json!(predicate));
                return Ok(WAIT_UNTIL);
            }
            Ok(&[])
        }
        "utility.waitForAltitude"
        | "condition.altitude"
        | "utility.waitUntilAboveHorizon"
        | "condition.aboveHorizon"
        | "utility.waitForSunAltitude"
        | "condition.sunAltitude"
        | "utility.waitForMoonAltitude"
        | "condition.moonAltitude" => altitude(output, &fields),
        "condition.moonIllumination" => illumination(output, &fields),
        _ => Ok(&[]),
    }
}

struct Source<'a, 'g> {
    object: &'a Map<String, Value>,
    graph: &'g Graph<'a>,
}

impl<'a> Source<'a, '_> {
    fn get(&self, field: &str) -> Result<Option<&'a Value>, ImportError> {
        self.object
            .get(field)
            .map(|value| self.graph.resolve(value))
            .transpose()
    }

    fn expression(&self, names: &[&str]) -> Result<Option<&'a str>, ImportError> {
        for field in names {
            if let Some(expr) = self.get(field)?.and_then(definition) {
                return Ok(Some(expr));
            }
        }
        Ok(None)
    }

    fn clock_parts(&self, max_hour: u64) -> Result<Option<[u64; 3]>, ImportError> {
        let part = |name, max| -> Result<Option<u64>, ImportError> {
            Ok(self
                .get(name)?
                .map_or(Some(0), Value::as_u64)
                .filter(|n| *n <= max))
        };
        Ok(part("Hours", max_hour)?
            .zip(part("Minutes", 59)?)
            .zip(part("Seconds", 59)?)
            .map(|((h, m), s)| [h, m, s]))
    }
}

fn clock<'a>(
    output: &mut Parameters<'a>,
    fields: &Source<'a, '_>,
) -> Result<&'static [&'static str], ImportError> {
    if let Some(provider) = fields.get("SelectedProvider")?
        && !provider.is_null()
    {
        if let Some(provider) = solar_clock(provider) {
            let offset = fields
                .get("MinutesOffset")?
                .map_or(Some(0), Value::as_i64)
                .and_then(|offset| i32::try_from(offset).ok());
            if let Some(offset) = offset {
                output.params.insert("provider".into(), json!(provider));
                output.params.insert("offsetMinutes".into(), json!(offset));
                return Ok(CLOCK_WITH_PROVIDER);
            }
            return Ok(&[]);
        }
        if !is_manual_clock(provider) {
            return Ok(&[]);
        }
        // N.I.N.A. rolls the local night over at sunrise. Ferrosky's default is noon.
        output.unmapped.push("SelectedProvider");
    }
    let Some([hours, minutes, seconds]) = fields.clock_parts(23)? else {
        return Ok(&[]);
    };
    output.params.insert(
        "time".into(),
        json!(format!("{hours:02}:{minutes:02}:{seconds:02}")),
    );
    output.params.insert("provider".into(), json!("local"));
    Ok(CLOCK_WITH_PROVIDER)
}

/// Recognize the built-in clock provider that uses an explicit wall time.
pub(super) fn is_manual_clock(provider: &Value) -> bool {
    clock_class(provider) == Some("TimeProvider")
}

fn clock_class(provider: &Value) -> Option<&str> {
    let mut parts = provider.get("$type")?.as_str()?.split(',').map(str::trim);
    let class = parts
        .next()?
        .strip_prefix("NINA.Sequencer.Utility.DateTimeProvider.")?;
    matches!(parts.next(), None | Some("NINA" | "NINA.Sequencer")).then_some(class)
}

fn solar_clock(provider: &Value) -> Option<&'static str> {
    Some(match clock_class(provider)? {
        "SunriseProvider" => "sunrise",
        "SunsetProvider" => "sunset",
        "CivilDawnProvider" => "civilDawn",
        "CivilDuskProvider" => "civilDusk",
        "NauticalDawnProvider" => "nauticalDawn",
        "NauticalDuskProvider" => "nauticalDusk",
        "DawnProvider" => "astronomicalDawn",
        "DuskProvider" => "astronomicalDusk",
        _ => return None,
    })
}

fn altitude<'a>(
    output: &mut Parameters<'a>,
    fields: &Source<'a, '_>,
) -> Result<&'static [&'static str], ImportError> {
    let data = fields.get("Data")?;
    let data_field = |field: &str| {
        data.and_then(|data| data.get(field))
            .map(|value| fields.graph.resolve(value))
            .transpose()
    };
    let limb = match output.kind {
        "utility.waitForSunAltitude" | "condition.sunAltitude" => Some(-0.833),
        "utility.waitForMoonAltitude" | "condition.moonAltitude" => Some(-0.583),
        _ => None,
    };
    let horizon = matches!(
        output.kind,
        "utility.waitUntilAboveHorizon" | "condition.aboveHorizon"
    );
    let default = if limb.is_some() || output.kind == "condition.aboveHorizon" {
        0.0
    } else {
        30.0
    };
    let literal = fields
        .get("Offset")?
        .or(fields.get("AltitudeOffset")?)
        .or(data_field("Offset")?);
    let expr = fields.expression(&["OffsetExpression", "OffsetDefinition", "Offset"])?;
    let Some(threshold) = threshold(expr, literal, default, limb) else {
        return Ok(&[]);
    };

    if limb.is_some() {
        let comparison = data_field("Comparator")?.or(fields.get("Comparator")?);
        let Some(code) = comparison.map_or(Some(3), comparison_code) else {
            return Ok(&[]);
        };
        let comparison = if code == 3 || (code == 4 && output.kind.starts_with("condition.")) {
            "lte"
        } else {
            "gt"
        };
        output.params.insert("comparison".into(), json!(comparison));
    } else {
        if output.kind == "utility.waitForAltitude" {
            let comparison = match fields.get("AboveOrBelow")?.map(Value::as_str) {
                Some(Some("<" | "<=")) => "lte",
                None | Some(Some(">" | ">=")) => "gte",
                _ => return Ok(&[]),
            };
            output.params.insert("comparison".into(), json!(comparison));
        }
        let raw = fields.get("Coordinates")?.or(data_field("Coordinates")?);
        if let Some(target) = target(fields, raw)? {
            output.params.insert("target".into(), target);
        } else if raw.is_some() && !inherited(fields)? {
            output
                .unmapped
                .push(if fields.object.contains_key("Coordinates") {
                    "Coordinates"
                } else {
                    "Data"
                });
        }
    }

    // Unknown additional settings in the serialized view model are kept for review.
    if data.and_then(Value::as_object).is_some_and(|data| {
        data.keys().any(|key| {
            !matches!(
                key.as_str(),
                "$id" | "$type" | "Coordinates" | "Offset" | "Comparator"
            )
        })
    }) {
        output.unmapped.push("Data");
    }
    let key = if horizon { "offsetDeg" } else { "altitudeDeg" };
    output.params.insert(key.into(), threshold);
    Ok(ALTITUDE)
}

fn threshold(
    expr: Option<&str>,
    literal: Option<&Value>,
    default: f64,
    limb: Option<f64>,
) -> Option<Value> {
    let limit = if let Some(expr) = expr {
        if let Ok(value) = expr.parse::<f64>() {
            value
        } else {
            let translated = limb.map_or_else(
                || expr.to_owned(),
                |limb| format!("({expr}) == 0 ? {limb} : ({expr})"),
            );
            return Some(json!({ "expr": translated }));
        }
    } else {
        literal.map_or(Some(default), Value::as_f64)?
    };
    if limit == 0.0 {
        return Some(json!(limb.unwrap_or(limit)));
    }
    (-90.0..=90.0).contains(&limit).then(|| json!(limit))
}

fn inherited(fields: &Source<'_, '_>) -> Result<bool, ImportError> {
    Ok(fields
        .get("HasDsoParent")?
        .or(fields.get("Inherited")?)
        .and_then(Value::as_bool)
        == Some(true))
}

fn target(fields: &Source<'_, '_>, raw: Option<&Value>) -> Result<Option<Value>, ImportError> {
    if inherited(fields)? {
        return Ok(None);
    }
    let Some(mut target) = raw.and_then(coordinates) else {
        return Ok(None);
    };
    if let Some(ra) = fields.expression(&["RaExpression"])? {
        target["raDeg"] = json!({ "expr": format!("({ra}) * 15") });
    }
    if let Some(dec) = fields.expression(&["DecExpression"])? {
        target["decDeg"] = json!({ "expr": dec });
    }
    Ok(Some(target))
}

fn illumination(
    output: &mut Parameters<'_>,
    fields: &Source<'_, '_>,
) -> Result<&'static [&'static str], ImportError> {
    let comparison = match fields.get("Comparator")?.map_or(Some(3), comparison_code) {
        Some(1) => "gte",
        Some(2) => "gt",
        Some(3) => "lte",
        Some(4) => "lt",
        _ => return Ok(&[]),
    };
    let percent = if let Some(expr) = fields.expression(&[
        "UserMoonIlluminationExpression",
        "UserMoonIlluminationDefinition",
        "UserMoonIllumination",
    ])? {
        json!({ "expr": format!("({expr}) / 100.0") })
    } else {
        let Some(percent) = fields
            .get("UserMoonIllumination")?
            .map_or(Some(0.0), Value::as_f64)
            .filter(|value| (0.0..=100.0).contains(value))
        else {
            return Ok(&[]);
        };
        json!(percent / 100.0)
    };
    output.params.insert("illuminationFraction".into(), percent);
    output.params.insert("comparison".into(), json!(comparison));
    Ok(ILLUMINATION)
}

fn comparison_code(value: &Value) -> Option<u64> {
    value.as_u64().filter(|code| *code <= 5).or_else(|| {
        Some(match value.as_str()? {
            "EQUALS" => 0,
            "LESS_THAN" => 1,
            "LESS_THAN_OR_EQUAL" => 2,
            "GREATER_THAN" => 3,
            "GREATER_THAN_OR_EQUAL" => 4,
            "NOT_EQUAL" => 5,
            _ => return None,
        })
    })
}
