// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The JSON Schema subset of plugin settings: instruction and trigger settings and the settings
//! section.
//!
//! Supported keywords: `type` (a name or a list of names), `enum`, `const`, `minimum`,
//! `maximum`, `exclusiveMinimum`, `exclusiveMaximum`, `minLength`, `maxLength`, `properties`,
//! `required`, `additionalProperties` (a boolean), `items` (one schema), `minItems`,
//! `maxItems`, `oneOf`, `anyOf`, `default`, and the annotations `title`, `description`,
//! `format`, `examples`, `$comment`, `$schema` and `x-*`. A manifest with any other keyword is
//! refused, so that a rule is never silently ignored.
//!
//! `"x-ferrosky-secret": true` marks a write-only string (settings section only).
//!
//! Messages never contain the checked value, because it may be a secret.

use serde_json::{Map, Value};

use crate::manifest::{ManifestError, invalid};

/// Marks a write-only secret string in a settings section.
pub const SECRET_KEYWORD: &str = "x-ferrosky-secret";
/// Names the fields of an object in the order in which the clients show them. JSON objects have none.
pub const ORDER_KEYWORD: &str = "x-ferrosky-order";

/// Deepest schema nesting accepted in a manifest.
const MAX_DEPTH: usize = 12;

const TYPES: [&str; 7] = [
    "string", "number", "integer", "boolean", "object", "array", "null",
];

/// A value that breaks a rule of its schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaIssue {
    /// JSON Pointer of the offending member, relative to the checked value.
    pub pointer: String,
    /// What is wrong, without the value.
    pub message: String,
}

fn escape(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// Check that a manifest schema uses only the supported subset and that its defaults are valid.
/// `secrets` allows [`SECRET_KEYWORD`].
///
/// # Errors
/// The first unsupported or malformed keyword, with its path below `field`.
pub fn check_schema(field: &str, schema: &Value, secrets: bool) -> Result<(), ManifestError> {
    check_node(field, schema, secrets, 0)
}

#[allow(clippy::too_many_lines)] // One rule per keyword.
fn check_node(
    field: &str,
    schema: &Value,
    secrets: bool,
    depth: usize,
) -> Result<(), ManifestError> {
    let Some(map) = schema.as_object() else {
        return Err(invalid(field, "must be a JSON schema object"));
    };
    if depth > MAX_DEPTH {
        return Err(invalid(field, "is nested too deeply"));
    }
    for (key, value) in map {
        let at = format!("{field}.{key}");
        match key.as_str() {
            "type" => {
                let names: Vec<Option<&str>> = match value {
                    Value::Array(list) if !list.is_empty() => {
                        list.iter().map(Value::as_str).collect()
                    }
                    other => vec![other.as_str()],
                };
                if !names
                    .iter()
                    .all(|name| name.is_some_and(|name| TYPES.contains(&name)))
                {
                    return Err(invalid(at, "must name JSON types"));
                }
            }
            "enum" => {
                if value.as_array().is_none_or(Vec::is_empty) {
                    return Err(invalid(at, "must be a non-empty list"));
                }
            }
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                if !value.is_number() {
                    return Err(invalid(at, "must be a number"));
                }
            }
            "minLength" | "maxLength" | "minItems" | "maxItems" => {
                if value.as_u64().is_none() {
                    return Err(invalid(at, "must be a whole number"));
                }
            }
            "properties" => {
                let Some(properties) = value.as_object() else {
                    return Err(invalid(at, "must be a table"));
                };
                for (name, child) in properties {
                    check_node(&format!("{at}.{name}"), child, secrets, depth + 1)?;
                }
            }
            "required" => {
                if !value
                    .as_array()
                    .is_some_and(|names| names.iter().all(Value::is_string))
                {
                    return Err(invalid(at, "must be a list of names"));
                }
            }
            "additionalProperties" => {
                if !value.is_boolean() {
                    return Err(invalid(at, "must be true or false"));
                }
            }
            "items" => check_node(&at, value, secrets, depth + 1)?,
            "oneOf" | "anyOf" => {
                let Some(parts) = value.as_array().filter(|parts| !parts.is_empty()) else {
                    return Err(invalid(at, "must be a non-empty list"));
                };
                for (index, part) in parts.iter().enumerate() {
                    // A secret must be found without knowing which alternative applies.
                    check_node(&format!("{at}[{index}]"), part, false, depth + 1)?;
                }
            }
            ORDER_KEYWORD => {
                let known = |name: &Value| {
                    name.as_str()
                        .is_some_and(|name| !map["properties"][name].is_null())
                };
                if !map.contains_key("properties")
                    || !value
                        .as_array()
                        .is_some_and(|names| names.iter().all(known))
                {
                    return Err(invalid(at, "must be a list of names from `properties`"));
                }
            }
            SECRET_KEYWORD => {
                if !secrets {
                    return Err(invalid(at, "is not allowed here"));
                }
                if value != &Value::Bool(true) || map.get("type") != Some(&Value::from("string")) {
                    return Err(invalid(at, "must be true, on a `type = \"string\"` field"));
                }
                if ["default", "enum", "const", "examples", "oneOf", "anyOf"]
                    .iter()
                    .any(|key| map.contains_key(*key))
                {
                    return Err(invalid(
                        at,
                        "a secret cannot have fixed values or a default",
                    ));
                }
            }
            "const" | "default" | "title" | "description" | "format" | "examples" | "$comment"
            | "$schema" => {}
            other if other.starts_with("x-") => {}
            _ => return Err(invalid(at, "unsupported schema keyword")),
        }
    }
    if let Some(default) = map.get("default")
        && let Some(issue) = validate(schema, default).first()
    {
        return Err(invalid(
            format!("{field}.default"),
            format!("does not match its schema: {}", issue.message),
        ));
    }
    Ok(())
}

/// Every rule `value` breaks; empty when it is valid.
#[must_use]
pub fn validate(schema: &Value, value: &Value) -> Vec<SchemaIssue> {
    let mut out = Vec::new();
    check_value(schema, value, "", &mut out);
    out
}

fn same(a: &Value, b: &Value) -> bool {
    a == b || a.as_f64().is_some_and(|x| b.as_f64() == Some(x))
}

fn is_type(value: &Value, name: &str) -> bool {
    match name {
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|v| v.fract() == 0.0)
        }
        "boolean" => value.is_boolean(),
        "object" => value.is_object(),
        "array" => value.is_array(),
        "null" => value.is_null(),
        _ => false,
    }
}

#[allow(clippy::too_many_lines)] // One rule per keyword.
fn check_value(schema: &Value, value: &Value, at: &str, out: &mut Vec<SchemaIssue>) {
    let mut issue = |pointer: &str, message: String| {
        out.push(SchemaIssue {
            pointer: pointer.to_owned(),
            message,
        });
    };
    let names: Vec<&str> = match schema.get("type") {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !names.is_empty() && !names.iter().any(|name| is_type(value, name)) {
        issue(at, format!("must be of type {}", names.join(" or ")));
        return;
    }
    if let Some(allowed) = schema.get("enum").and_then(Value::as_array)
        && !allowed.iter().any(|option| same(option, value))
    {
        let options: Vec<String> = allowed.iter().map(Value::to_string).collect();
        issue(at, format!("must be one of {}", options.join(", ")));
    }
    if let Some(expected) = schema.get("const")
        && !same(expected, value)
    {
        issue(at, format!("must be {expected}"));
    }
    if let Some(number) = value.as_f64() {
        let bound = |key: &str| schema.get(key).and_then(Value::as_f64);
        if let Some(limit) = bound("minimum").filter(|limit| number < *limit) {
            issue(at, format!("must be at least {limit}"));
        }
        if let Some(limit) = bound("maximum").filter(|limit| number > *limit) {
            issue(at, format!("must be at most {limit}"));
        }
        if let Some(limit) = bound("exclusiveMinimum").filter(|limit| number <= *limit) {
            issue(at, format!("must be above {limit}"));
        }
        if let Some(limit) = bound("exclusiveMaximum").filter(|limit| number >= *limit) {
            issue(at, format!("must be below {limit}"));
        }
    }
    let mut length = |low: &str, high: &str, len: usize, unit: &str| {
        let len = len as u64;
        let bound = |key: &str| schema.get(key).and_then(Value::as_u64);
        if let Some(limit) = bound(low).filter(|limit| len < *limit) {
            issue(at, format!("needs at least {limit} {unit}"));
        }
        if let Some(limit) = bound(high).filter(|limit| len > *limit) {
            issue(at, format!("may have at most {limit} {unit}"));
        }
    };
    match value {
        Value::String(text) => length("minLength", "maxLength", text.chars().count(), "characters"),
        Value::Array(items) => length("minItems", "maxItems", items.len(), "entries"),
        _ => {}
    }
    if let (Some(items), Some(definition)) = (value.as_array(), schema.get("items")) {
        for (index, item) in items.iter().enumerate() {
            check_value(definition, item, &format!("{at}/{index}"), out);
        }
    }
    if let Some(members) = value.as_object() {
        check_members(schema, members, at, out);
    }
    for (keyword, exact) in [("oneOf", true), ("anyOf", false)] {
        let Some(parts) = schema.get(keyword).and_then(Value::as_array) else {
            continue;
        };
        let matching = parts
            .iter()
            .filter(|part| validate(part, value).is_empty())
            .count();
        if matching == 0 || (exact && matching > 1) {
            out.push(SchemaIssue {
                pointer: at.to_owned(),
                message: "does not match the allowed forms".to_owned(),
            });
        }
    }
}

fn check_members(
    schema: &Value,
    members: &Map<String, Value>,
    at: &str,
    out: &mut Vec<SchemaIssue>,
) {
    let properties = schema.get("properties").and_then(Value::as_object);
    for name in schema
        .get("required")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| !members.contains_key(*name))
    {
        out.push(SchemaIssue {
            pointer: format!("{at}/{}", escape(name)),
            message: "is required".to_owned(),
        });
    }
    for (name, member) in members {
        let pointer = format!("{at}/{}", escape(name));
        if let Some(definition) = properties.and_then(|properties| properties.get(name)) {
            check_value(definition, member, &pointer, out);
        } else if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
            out.push(SchemaIssue {
                pointer,
                message: "is not a known setting".to_owned(),
            });
        }
    }
}

/// `value` with the schema's `default` for every missing member. A missing object is added only
/// when its defaults alone make it valid.
#[must_use]
pub fn with_defaults(schema: &Value, value: &Value) -> Value {
    let (Some(members), Some(properties)) = (
        value.as_object(),
        schema.get("properties").and_then(Value::as_object),
    ) else {
        return value.clone();
    };
    let mut out = members.clone();
    for (name, definition) in properties {
        if let Some(member) = members.get(name) {
            out.insert(name.clone(), with_defaults(definition, member));
        } else if let Some(default) = definition.get("default") {
            out.insert(name.clone(), with_defaults(definition, default));
        } else if definition.get("properties").is_some() {
            let filled = with_defaults(definition, &Value::Object(Map::new()));
            if filled.as_object().is_some_and(|map| !map.is_empty())
                && validate(definition, &filled).is_empty()
            {
                out.insert(name.clone(), filled);
            }
        }
    }
    Value::Object(out)
}

/// The top-level members of `values` that are declared (or allowed) and valid. The rest stems
/// from another version of the schema.
#[must_use]
pub fn valid_members(schema: &Value, values: &Map<String, Value>) -> Map<String, Value> {
    let properties = schema.get("properties").and_then(Value::as_object);
    let open = schema.get("additionalProperties") != Some(&Value::Bool(false));
    values
        .iter()
        .filter(
            |(name, value)| match properties.and_then(|properties| properties.get(*name)) {
                Some(definition) => {
                    validate(definition, &with_defaults(definition, value)).is_empty()
                }
                None => open,
            },
        )
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect()
}

/// JSON Pointers of the secret fields; `*` stands for every list entry.
#[must_use]
pub fn secret_pointers(schema: &Value) -> Vec<String> {
    fn walk(schema: &Value, at: &str, out: &mut Vec<String>) {
        if schema.get(SECRET_KEYWORD) == Some(&Value::Bool(true)) {
            out.push(at.to_owned());
            return;
        }
        for (name, child) in schema
            .get("properties")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            walk(child, &format!("{at}/{}", escape(name)), out);
        }
        if let Some(items) = schema.get("items") {
            walk(items, &format!("{at}/*"), out);
        }
    }
    let mut out = Vec::new();
    walk(schema, "", &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "seconds": {"type": "number", "exclusiveMinimum": 0, "maximum": 60, "default": 5},
                "mode": {"enum": ["fast", "slow"]},
                "key": {"type": "string", "x-ferrosky-secret": true},
                "server": {
                    "type": "object",
                    "properties": {
                        "host": {"type": "string", "minLength": 1},
                        "port": {"type": "integer", "default": 80}
                    },
                    "required": ["host"]
                },
                "tokens": {"type": "array", "maxItems": 2, "items": {
                    "type": "object",
                    "properties": {"value": {"type": "string", "x-ferrosky-secret": true}}
                }}
            },
            "required": ["mode"],
            "additionalProperties": false
        })
    }

    #[test]
    fn valid_values_and_every_rule() {
        let schema = schema();
        check_schema("s", &schema, true).unwrap();
        assert_eq!(
            validate(
                &schema,
                &json!({"seconds": 1, "mode": "fast", "server": {"host": "a", "port": 1.0}})
            ),
            []
        );
        let issues = validate(
            &schema,
            &json!({"seconds": 0, "server": {"host": "", "port": 1.5}, "tokens": [{}, {}, {}],
                    "key": 4711, "extra": 1}),
        );
        let pointers: Vec<&str> = issues.iter().map(|issue| issue.pointer.as_str()).collect();
        for pointer in [
            "/seconds",
            "/server/host",
            "/server/port",
            "/tokens",
            "/key",
            "/extra",
            "/mode",
        ] {
            assert!(pointers.contains(&pointer), "{pointer}: {issues:?}");
        }
        assert!(!format!("{issues:?}").contains("4711"));
        let choice = json!({"oneOf": [{"type": "number"}, {"type": "string"}]});
        assert_eq!(validate(&choice, &json!("x")), []);
        assert_eq!(validate(&choice, &json!(true)).len(), 1);
        assert_eq!(
            validate(&json!({"type": ["string", "null"]}), &Value::Null),
            []
        );
        assert_eq!(validate(&json!({"const": 1}), &json!(2)).len(), 1);
        assert_eq!(validate(&json!({"const": 1}), &json!(1.0)), []);
    }

    #[test]
    fn defaults_fill_missing_members_only() {
        let schema = schema();
        assert_eq!(
            with_defaults(&schema, &json!({"mode": "slow"})),
            json!({"mode": "slow", "seconds": 5})
        );
        assert_eq!(
            with_defaults(&schema, &json!({"seconds": 9, "server": {"host": "h"}})),
            json!({"seconds": 9, "server": {"host": "h", "port": 80}})
        );
    }

    #[test]
    fn members_of_another_schema_version_are_left_out() {
        let values = json!({"seconds": "old text", "mode": "fast", "gone": 1});
        assert_eq!(
            Value::Object(valid_members(&schema(), values.as_object().unwrap())),
            json!({"mode": "fast"})
        );
    }

    #[test]
    fn secrets_are_located() {
        assert_eq!(secret_pointers(&schema()), ["/key", "/tokens/*/value"]);
    }

    #[test]
    fn unsupported_schemas_are_refused() {
        let field = |schema: Value, secrets| {
            check_schema("s", &schema, secrets)
                .expect_err("must fail")
                .field()
                .unwrap()
                .to_owned()
        };
        let property = |definition: Value| json!({"properties": {"a": definition}});
        assert_eq!(
            field(property(json!({"$ref": "#/x"})), true),
            "s.properties.a.$ref"
        );
        assert_eq!(
            field(property(json!({"type": "string", "pattern": "x"})), true),
            "s.properties.a.pattern"
        );
        assert_eq!(field(json!({"type": "text"}), true), "s.type");
        assert_eq!(
            field(property(json!({"type": "integer", "default": "x"})), true),
            "s.properties.a.default"
        );
        let ordered = |order: Value| {
            let field = json!({"type": "string"});
            json!({"properties": {"b": field, "a": field}, "x-ferrosky-order": order})
        };
        check_schema("s", &ordered(json!(["b", "a"])), false).unwrap();
        check_schema("s", &ordered(json!(["b"])), false).unwrap();
        assert_eq!(field(ordered(json!(["c"])), false), "s.x-ferrosky-order");
        assert_eq!(field(ordered(json!("b")), false), "s.x-ferrosky-order");
        let secret = json!({"type": "string", "x-ferrosky-secret": true});
        assert_eq!(
            field(property(secret.clone()), false),
            "s.properties.a.x-ferrosky-secret"
        );
        assert_eq!(
            field(property(json!({"oneOf": [secret]})), true),
            "s.properties.a.oneOf[0].x-ferrosky-secret"
        );
        assert_eq!(
            field(
                property(json!({"type": "string", "x-ferrosky-secret": true, "default": "x"})),
                true
            ),
            "s.properties.a.x-ferrosky-secret"
        );
    }
}
