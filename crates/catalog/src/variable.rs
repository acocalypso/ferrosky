// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/core/variable-stars.js

//! Decode the compact, separately attributed GCVS named-variable layer.

use std::fmt;

use serde_json::{Map, Value, json};

/// A malformed compact variable-star table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableStarError(String);

impl fmt::Display for VariableStarError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VariableStarError {}

fn invalid(index: usize) -> VariableStarError {
    VariableStarError(format!("Invalid variable star row {index}"))
}

/// `^[0-9]{6}[A-Z0-9]?$`
fn valid_number(number: &str) -> bool {
    let bytes = number.as_bytes();
    (bytes.len() == 6 || bytes.len() == 7)
        && bytes[..6].iter().all(u8::is_ascii_digit)
        && bytes
            .get(6)
            .is_none_or(|b| b.is_ascii_digit() || b.is_ascii_uppercase())
}

/// A parenthesized amplitude such as `(  0.026   )`.
fn amplitude(text: &str) -> Option<f64> {
    let inner = text.trim().strip_prefix('(')?.strip_suffix(')')?.trim();
    if inner.is_empty() || !inner.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    inner.parse::<f64>().ok().filter(|value| value.is_finite())
}

/// Decode `{ rows: [[number, name, raDeg, decDeg, type, max, min, band, period, aliases]] }`.
/// `null` decodes to an empty layer.
pub fn decode_variable_stars(data: &Value) -> Result<Vec<Value>, VariableStarError> {
    if data.is_null() {
        return Ok(Vec::new());
    }
    let rows = data
        .get("rows")
        .and_then(Value::as_array)
        .ok_or_else(|| VariableStarError("variableStars must contain compact GCVS rows".into()))?;
    rows.iter()
        .enumerate()
        .map(|(index, row)| decode_row(index, row))
        .collect()
}

fn decode_row(index: usize, row: &Value) -> Result<Value, VariableStarError> {
    let row = row
        .as_array()
        .filter(|row| row.len() >= 4)
        .ok_or_else(|| invalid(index))?;
    let field = |position: usize| row.get(position).filter(|value| !value.is_null());
    let number = field(0)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(index))?;
    let name = field(1)
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let ra = field(2).and_then(Value::as_f64);
    let dec = field(3).and_then(Value::as_f64);
    let (Some(name), Some(ra), Some(dec)) = (name, ra, dec) else {
        return Err(invalid(index));
    };
    if !valid_number(number) || !(0.0..360.0).contains(&ra) || !(-90.0..=90.0).contains(&dec) {
        return Err(invalid(index));
    }
    let id = format!("GCVS {number}");
    let mut star = Map::new();
    star.insert("id".into(), json!(id));
    star.insert("name".into(), json!(name));
    star.insert("raDeg".into(), json!(ra));
    star.insert("decDeg".into(), json!(dec));
    star.insert("frame".into(), json!("J2000"));
    star.insert("type".into(), json!("Variable star"));
    star.insert("catalogueSource".into(), json!("GCVS 5.1"));
    star.insert("catalogueId".into(), json!(id));
    star.insert("searchOnly".into(), json!(true));
    if let Some(aliases) = field(9).filter(|value| crate::jsval::truthy(value)) {
        let list: Vec<&Value> = match aliases {
            Value::Array(list) => list.iter().collect(),
            single => vec![single],
        };
        let aliases: Vec<&Value> = list
            .into_iter()
            .filter(|alias| alias.as_str().is_some_and(|text| text != name))
            .collect();
        star.insert("aliases".into(), json!(aliases));
    }
    if let Some(kind) = field(4).filter(|value| crate::jsval::truthy(value)) {
        star.insert("variabilityType".into(), kind.clone());
    }
    match field(5) {
        Some(Value::Number(maximum)) => {
            star.insert("maxMagnitude".into(), Value::Number(maximum.clone()));
        }
        Some(Value::String(text)) => {
            star.insert("maxMagnitudeText".into(), json!(text));
        }
        _ => {}
    }
    match field(6) {
        Some(Value::Number(minimum)) => {
            star.insert("minMagnitude".into(), Value::Number(minimum.clone()));
        }
        Some(Value::String(text)) => match amplitude(text) {
            Some(value) => {
                star.insert("magnitudeAmplitude".into(), json!(value));
            }
            None => {
                star.insert("minMagnitudeText".into(), json!(text));
            }
        },
        _ => {}
    }
    if let Some(band) = field(7).filter(|value| crate::jsval::truthy(value)) {
        star.insert("magnitudeBand".into(), band.clone());
    }
    if let Some(period) = field(8)
        .and_then(Value::as_f64)
        .filter(|period| *period > 0.0)
    {
        star.insert("periodDays".into(), json!(period));
    }
    Ok(Value::Object(star))
}
