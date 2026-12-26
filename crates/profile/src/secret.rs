// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Write-only secret settings (API keys, passwords, tokens).
//!
//! A settings field is a secret when its schema carries `"x-ferrosky-secret": true`. Built-in
//! fields get it with `#[schema(schema_with = crate::secret::schema)]`; a plugin that adds a
//! settings section marks its fields the same way in the JSON Schema it contributes. Everything
//! else derives from that one marker: [`secret_pointers`] walks [`ProfileStore::json_schema`],
//! the API replaces values with [`SecretStatus`] placeholders ([`redact`]), merge patches keep a
//! stored value when they carry a placeholder ([`restore_placeholders`]), the diagnostics bundle
//! redacts the same pointers, and the GUI settings form shows "set / not set" with a replace
//! field.
//!
//! Wire rules: reads return `{"set": true}` or `{"set": false}` instead of the string. In a
//! merge patch an absent member or a `{"set": ...}` placeholder keeps the stored value, `null`
//! or `""` clears it and any other string replaces it.
//!
//! [`ProfileStore::json_schema`]: crate::ProfileStore::json_schema

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;
use utoipa::openapi::extensions::ExtensionsBuilder;
use utoipa::openapi::schema::{ObjectBuilder, OneOfBuilder, Schema, Type};

/// Schema extension that marks a write-only secret.
pub const SECRET_EXTENSION: &str = "x-ferrosky-secret";

/// Pointer token that matches every array element in [`secret_pointers`].
pub const ANY_INDEX: &str = "*";

/// What reads return in place of a secret value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretStatus {
    /// Whether a non-empty value is stored.
    pub set: bool,
}

/// Schema of a secret string field: written as a string (`writeOnly`), read as a
/// [`SecretStatus`] (`readOnly`), marked with [`SECRET_EXTENSION`].
#[must_use]
pub fn schema() -> Schema {
    let write = ObjectBuilder::new()
        .schema_type(Type::String)
        .write_only(true)
        .description(Some("New value; \"\" or null clears it"));
    let read = ObjectBuilder::new()
        .schema_type(Type::Object)
        .read_only(true)
        .property("set", ObjectBuilder::new().schema_type(Type::Boolean))
        .required("set")
        .additional_properties(Some(
            utoipa::openapi::schema::AdditionalProperties::FreeForm(false),
        ))
        .description(Some("Returned instead of the value: whether one is stored"));
    OneOfBuilder::new()
        .item(write)
        .item(read)
        .description(Some(
            "Write-only secret. Reads return {\"set\": bool}; in a merge patch a missing member \
             or {\"set\": ...} keeps the stored value, null or \"\" clears it, a string sets it.",
        ))
        .extensions(Some(
            ExtensionsBuilder::new()
                .add(SECRET_EXTENSION, Value::Bool(true))
                .build(),
        ))
        .into()
}

/// JSON Pointers (relative to the settings document) of every secret field, derived from the
/// settings JSON Schema. Array elements appear as [`ANY_INDEX`].
#[must_use]
pub fn secret_pointers() -> &'static [String] {
    static POINTERS: OnceLock<Vec<String>> = OnceLock::new();
    POINTERS.get_or_init(|| pointers_in_schema(&crate::ProfileStore::json_schema()))
}

/// Find the secret pointers of a JSON Schema whose shared definitions are under `$defs`.
#[must_use]
pub fn pointers_in_schema(root: &Value) -> Vec<String> {
    let mut out = Vec::new();
    walk_schema(root, root, &mut String::new(), 0, &mut out);
    out.sort();
    out.dedup();
    out
}

fn walk_schema(root: &Value, node: &Value, path: &mut String, depth: usize, out: &mut Vec<String>) {
    if depth > 32 {
        return;
    }
    if node.get(SECRET_EXTENSION) == Some(&Value::Bool(true)) {
        out.push(path.clone());
        return;
    }
    if let Some(target) = node
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|r| r.strip_prefix('#'))
        .and_then(|r| root.pointer(r))
    {
        walk_schema(root, target, path, depth + 1, out);
    }
    for keyword in ["oneOf", "anyOf", "allOf"] {
        for part in node
            .get(keyword)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            walk_schema(root, part, path, depth + 1, out);
        }
    }
    if let Some(properties) = node.get("properties").and_then(Value::as_object) {
        for (key, child) in properties {
            let len = path.len();
            path.push('/');
            path.push_str(&key.replace('~', "~0").replace('/', "~1"));
            walk_schema(root, child, path, depth + 1, out);
            path.truncate(len);
        }
    }
    if let Some(items) = node.get("items").filter(|items| items.is_object()) {
        let len = path.len();
        path.push('/');
        path.push_str(ANY_INDEX);
        walk_schema(root, items, path, depth + 1, out);
        path.truncate(len);
    }
}

fn tokens(pointer: &str) -> Vec<String> {
    pointer
        .split('/')
        .skip(1)
        .map(|t| t.replace("~1", "/").replace("~0", "~"))
        .collect()
}

/// Call `f` with the concrete pointer and the node of every location matching `pattern`.
fn visit(
    value: &mut Value,
    pattern: &[String],
    at: &mut String,
    f: &mut dyn FnMut(&str, &mut Value),
) {
    let Some((head, tail)) = pattern.split_first() else {
        f(at, value);
        return;
    };
    let len = at.len();
    match value {
        Value::Array(items) if head == ANY_INDEX => {
            for (index, item) in items.iter_mut().enumerate() {
                at.push('/');
                at.push_str(&index.to_string());
                visit(item, tail, at, f);
                at.truncate(len);
            }
        }
        Value::Object(map) => {
            if let Some(child) = map.get_mut(head) {
                at.push('/');
                at.push_str(&head.replace('~', "~0").replace('/', "~1"));
                visit(child, tail, at, f);
                at.truncate(len);
            }
        }
        _ => {}
    }
}

fn for_each_secret(document: &mut Value, mut f: impl FnMut(&str, &mut Value)) {
    for pointer in secret_pointers() {
        visit(document, &tokens(pointer), &mut String::new(), &mut f);
    }
}

fn placeholder(value: &Value) -> Option<SecretStatus> {
    value
        .as_object()
        .filter(|map| map.len() == 1)
        .and_then(|_| serde_json::from_value(value.clone()).ok())
}

/// Replace every secret value of a settings document by its [`SecretStatus`].
pub fn redact(document: &mut Value) {
    for_each_secret(document, |_, node| {
        let set = match &*node {
            Value::String(s) => !s.is_empty(),
            Value::Null => false,
            other => placeholder(other).is_none_or(|status| status.set),
        };
        *node = serde_json::to_value(SecretStatus { set })
            .unwrap_or_else(|_| Value::Object(Map::new()));
    });
}

/// After a merge patch was applied to `document`, put the stored value from `previous` back
/// wherever the patch left a [`SecretStatus`] placeholder (no stored value: empty string).
pub fn restore_placeholders(document: &mut Value, previous: &Value) {
    for_each_secret(document, |pointer, node| {
        if placeholder(node).is_some() {
            *node = previous
                .pointer(pointer)
                .filter(|old| old.is_string())
                .cloned()
                .unwrap_or_else(|| Value::String(String::new()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn settings_secrets_are_found_in_the_schema() {
        assert_eq!(
            secret_pointers(),
            [
                "/webWeather/openWeatherMapApiKey",
                "/webWeather/weatherCompanyApiKey",
                "/webWeather/weatherUndergroundApiKey",
            ]
        );
    }

    #[test]
    fn arrays_and_refs_are_walked() {
        let schema = json!({
            "properties": {"hubs": {"type": "array", "items": {"$ref": "#/$defs/Hub"}}},
            "$defs": {"Hub": {"properties": {"password": {"x-ferrosky-secret": true}}}}
        });
        assert_eq!(pointers_in_schema(&schema), ["/hubs/*/password"]);
        let mut doc = json!({"hubs": [{"password": "a"}, {"password": ""}]});
        let mut seen = Vec::new();
        visit(
            &mut doc,
            &tokens("/hubs/*/password"),
            &mut String::new(),
            &mut |p, _| {
                seen.push(p.to_owned());
            },
        );
        assert_eq!(seen, ["/hubs/0/password", "/hubs/1/password"]);
    }

    #[test]
    fn redact_and_restore() {
        let stored = json!({"webWeather": {
            "openWeatherMapApiKey": "abc",
            "weatherCompanyApiKey": "",
            "weatherUndergroundApiKey": "def",
            "pollIntervalS": 600.0
        }});
        let mut read = stored.clone();
        redact(&mut read);
        assert_eq!(
            read["webWeather"]["openWeatherMapApiKey"],
            json!({"set": true})
        );
        assert_eq!(
            read["webWeather"]["weatherCompanyApiKey"],
            json!({"set": false})
        );
        assert_eq!(read["webWeather"]["pollIntervalS"], 600.0);
        assert!(!read.to_string().contains("abc"));

        let mut merged = read.clone();
        merged["webWeather"]["weatherUndergroundApiKey"] = json!("new");
        restore_placeholders(&mut merged, &stored);
        assert_eq!(merged["webWeather"]["openWeatherMapApiKey"], "abc");
        assert_eq!(merged["webWeather"]["weatherCompanyApiKey"], "");
        assert_eq!(merged["webWeather"]["weatherUndergroundApiKey"], "new");

        let mut absent = json!({"schemaVersion": 3});
        redact(&mut absent);
        assert_eq!(absent, json!({"schemaVersion": 3}));
    }
}
