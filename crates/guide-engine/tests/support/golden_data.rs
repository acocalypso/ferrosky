// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Golden/GoldenData.cs

//! Access to golden results generated from compiled PHD2 sources (PINS
//! `tools/phd2-algo-golden`), copied to `tests/data/phd2-golden.json`.
//!
//! The dev-dependency `serde_json` has `float_roundtrip`, so numbers parse to the same doubles as
//! .NET's `JsonElement.GetDouble`.

use std::sync::OnceLock;

use serde_json::Value;

/// Path of the golden file.
pub const PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/phd2-golden.json");

/// The parsed document (loaded once per test binary).
pub fn root() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| {
        let text = std::fs::read_to_string(PATH).unwrap_or_else(|e| panic!("{PATH}: {e}"));
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{PATH}: {e}"))
    })
}

/// The cases of a section (`algorithms`, `backlash`, `stats`).
pub fn section(name: &str) -> &'static [Value] {
    root()[name]
        .as_array()
        .unwrap_or_else(|| panic!("no section {name}"))
}

/// The case named `name` in `section`.
pub fn case(section_name: &str, name: &str) -> &'static Value {
    section(section_name)
        .iter()
        .find(|c| c["case"].as_str() == Some(name))
        .unwrap_or_else(|| panic!("no case {name} in {section_name}"))
}

/// The case names of a section, in file order.
pub fn case_names(section_name: &str) -> Vec<String> {
    section(section_name).iter().map(|c| c.s("case")).collect()
}

/// A number, also from a string ("NaN", "Infinity", ...), as C# `GoldenData.Num`.
pub fn num(v: &Value) -> f64 {
    match v {
        Value::Number(n) => n.as_f64().unwrap_or_else(|| panic!("not a double: {n}")),
        Value::String(s) => s.parse().unwrap_or_else(|_| panic!("not a number: {s}")),
        other => panic!("not a number: {other}"),
    }
}

/// Typed property access (C# extension methods `D`, `I`, `S`, `B`).
pub trait GoldenExt {
    /// Double property.
    fn d(&self, prop: &str) -> f64;
    /// Int32 property.
    fn i(&self, prop: &str) -> i32;
    /// String property.
    fn s(&self, prop: &str) -> String;
    /// Boolean property.
    fn b(&self, prop: &str) -> bool;
}

impl GoldenExt for Value {
    fn d(&self, prop: &str) -> f64 {
        num(&self[prop])
    }

    fn i(&self, prop: &str) -> i32 {
        self[prop]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or_else(|| panic!("{prop} is not an Int32: {}", self[prop]))
    }

    fn s(&self, prop: &str) -> String {
        self[prop]
            .as_str()
            .unwrap_or_else(|| panic!("{prop} is not a string: {}", self[prop]))
            .to_string()
    }

    fn b(&self, prop: &str) -> bool {
        self[prop]
            .as_bool()
            .unwrap_or_else(|| panic!("{prop} is not a bool: {}", self[prop]))
    }
}
