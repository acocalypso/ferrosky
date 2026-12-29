// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The clients check a number against the limits in the JSON Schema before they send it, so the
//! schema has to state the limits the profile store enforces.

use ferrosky_profile::{ProfileStore, Settings};
use serde_json::{Map, Value, json};

/// Not in the settings sheets: the version, and objects a page of their own sends as a whole.
const OWN_EDITORS: &[&str] = &["/schemaVersion", "/indiServer/", "/polarAdjuster/"];

/// Follow `$ref`, and the one real branch of an optional type.
fn resolve<'a>(root: &'a Value, mut at: &'a Value) -> &'a Value {
    loop {
        if let Some(target) = at["$ref"].as_str() {
            at = root.pointer(&target[1..]).unwrap();
        } else if let Some(branch) = at["oneOf"].as_array().and_then(|branches| {
            let mut real = branches.iter().filter(|branch| branch["type"] != "null");
            real.next().filter(|_| real.next().is_none())
        }) {
            at = branch;
        } else {
            return at;
        }
    }
}

fn is(definition: &Value, name: &str) -> bool {
    definition["type"] == name
        || definition["type"]
            .as_array()
            .is_some_and(|types| types.contains(&name.into()))
}

/// Every number of the settings outside of lists, with its definition.
fn numbers(root: &Value, at: &Value, pointer: &str, out: &mut Vec<(String, Value)>) {
    let definition = resolve(root, at);
    if let Some(properties) = definition["properties"].as_object() {
        for (name, property) in properties {
            numbers(root, property, &format!("{pointer}/{name}"), out);
        }
    } else if !OWN_EDITORS.iter().any(|own| pointer.starts_with(own))
        && (is(definition, "integer") || is(definition, "number"))
    {
        out.push((pointer.to_owned(), definition.clone()));
    }
}

fn with(pointer: &str, value: &Value) -> Value {
    let mut document = serde_json::to_value(Settings::default()).unwrap();
    let mut at = &mut document;
    for part in pointer[1..].split('/') {
        if !at.is_object() {
            *at = Value::Object(Map::new());
        }
        at = at
            .as_object_mut()
            .unwrap()
            .entry(part)
            .or_insert(Value::Null);
    }
    *at = value.clone();
    if pointer.starts_with("/dome/") && pointer != "/dome/radiusMm" {
        document["dome"]["radiusMm"] = json!(100_000);
    }
    if pointer == "/guiding/internal/maxHfdPx" {
        document["guiding"]["internal"]["minHfdPx"] = json!(0.1);
    }
    document
}

/// Why the store refuses the value at the pointer.
fn refusal(pointer: &str, value: &Value) -> Option<String> {
    match serde_json::from_value::<Settings>(with(pointer, value)) {
        Err(error) => Some(error.to_string()),
        Ok(settings) => settings
            .validate()
            .into_iter()
            .find(|violation| violation.pointer == pointer)
            .map(|violation| violation.message),
    }
}

#[test]
fn the_schema_states_the_limits_of_every_number() {
    let root = ProfileStore::json_schema();
    let mut found = Vec::new();
    numbers(&root, &root, "", &mut found);
    assert!(found.len() > 100, "{}", found.len());
    let mut wrong = Vec::new();
    for (pointer, definition) in found {
        let step = if is(&definition, "integer") {
            1.0
        } else {
            1e-6
        };
        let number = |value: f64| {
            if is(&definition, "integer") {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "limits are small whole numbers"
                )]
                let whole = value as i64;
                json!(whole)
            } else {
                json!(value)
            }
        };
        for (limit, open, outside, far) in [
            ("minimum", "exclusiveMinimum", -1.0, -1e9),
            ("maximum", "exclusiveMaximum", 1.0, 1e9),
        ] {
            let mut report = |what: &str, value: f64, why: Option<String>| {
                wrong.push(format!(
                    "{pointer} {what} {value}: {}",
                    why.unwrap_or_default()
                ));
            };
            if let Some(edge) = definition[limit].as_f64() {
                // `/autofocus/samples` and the like: a limit may still break another rule.
                if let Some(why) = refusal(&pointer, &number(edge)) {
                    report("refuses its own limit", edge, Some(why));
                }
                let beyond = edge + outside * step;
                if refusal(&pointer, &number(beyond)).is_none() {
                    report("takes more than its limit", beyond, None);
                }
            } else if let Some(edge) = definition[open].as_f64() {
                if refusal(&pointer, &number(edge)).is_none() {
                    report("takes its open limit", edge, None);
                }
                let inside = edge - outside * step;
                if let Some(why) = refusal(&pointer, &number(inside)) {
                    report("refuses a value inside", inside, Some(why));
                }
            } else if let Some(why) = refusal(&pointer, &number(far)) {
                report("states no limit", far, Some(why));
            }
        }
    }
    assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
}

/// Every text of the settings outside of lists that states a longest length.
fn texts(root: &Value, at: &Value, pointer: &str, out: &mut Vec<(String, usize)>) {
    let definition = resolve(root, at);
    if let Some(properties) = definition["properties"].as_object() {
        for (name, property) in properties {
            texts(root, property, &format!("{pointer}/{name}"), out);
        }
    } else if let Some(max) = definition["maxLength"].as_u64() {
        out.push((pointer.to_owned(), usize::try_from(max).unwrap()));
    }
}

#[test]
fn a_text_is_as_long_as_the_schema_says_and_no_longer() {
    let root = ProfileStore::json_schema();
    let mut found = Vec::new();
    texts(&root, &root, "", &mut found);
    assert!(found.len() >= 8, "{found:?}");
    for (pointer, max) in found {
        let text = |length: usize| Value::from("ä".repeat(length));
        assert_eq!(refusal(&pointer, &text(max)), None, "{pointer}");
        assert!(refusal(&pointer, &text(max + 1)).is_some(), "{pointer}");
    }
}
