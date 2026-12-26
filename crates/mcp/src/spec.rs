// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Declarative tool specifications.
//!
//! A [`ToolSpec`] describes one curated tool: its name, input parameters, scope, hints and the
//! [`Plan`] that maps a call to one or more REST operations. The executor in [`crate::exec`] runs
//! every plan; no tool has handler code of its own, except the two that return an image.
//!
//! # Templates
//!
//! The arguments of a [`Step`] are a JSON template. A string `"$name"` is replaced by the tool
//! argument `name`; when the argument is absent the member is left out. `"$name*60"` multiplies a
//! number, and `"$name|kebab"` turns `filter_wheel` into `filter-wheel`. A string `"@key/a/b"` is
//! replaced by the JSON that an earlier step bound as `key` (a JSON pointer into it).

use crate::catalogue::SCHEMA_DIALECT;
use serde_json::{Map, Value, json};

/// Largest `wait_seconds` of a job tool.
pub const MAX_WAIT_SECONDS: u64 = 55;
/// Default `wait_seconds` of a job tool.
pub const DEFAULT_WAIT_SECONDS: u64 = 30;

/// Type of a tool parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A JSON number.
    Num,
    /// A JSON integer.
    Int,
    /// A string.
    Str,
    /// A boolean.
    Bool,
    /// Right ascension in hours: a number or a sexagesimal string (`5:35:17`, `5h35m17s`).
    Ra,
    /// Declination in degrees: a number or a sexagesimal string (`-5:23:28`, `-05°23'28"`).
    Dec,
    /// An array of objects.
    Objects,
}

/// One parameter of a tool.
#[derive(Clone, Debug)]
pub struct Param {
    /// Name.
    pub name: &'static str,
    /// Type.
    pub kind: Kind,
    /// Description for the model.
    pub description: &'static str,
    /// The call must supply it.
    pub required: bool,
    /// Allowed values of a string.
    pub choices: &'static [&'static str],
    /// Smallest value of a number.
    pub min: Option<f64>,
    /// Largest value of a number.
    pub max: Option<f64>,
    /// Value used when the call leaves the parameter out.
    pub default: Option<Value>,
}

impl Param {
    fn new(name: &'static str, kind: Kind, description: &'static str) -> Self {
        Self {
            name,
            kind,
            description,
            required: false,
            choices: &[],
            min: None,
            max: None,
            default: None,
        }
    }

    /// A number.
    #[must_use]
    pub fn num(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Num, description)
    }

    /// An integer.
    #[must_use]
    pub fn int(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Int, description)
    }

    /// A string.
    #[must_use]
    pub fn text(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Str, description)
    }

    /// A boolean.
    #[must_use]
    pub fn flag(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Bool, description)
    }

    /// A string with a fixed set of values.
    #[must_use]
    pub fn choice(
        name: &'static str,
        choices: &'static [&'static str],
        description: &'static str,
    ) -> Self {
        let mut param = Self::new(name, Kind::Str, description);
        param.choices = choices;
        param
    }

    /// Right ascension in hours.
    #[must_use]
    pub fn ra(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Ra, description)
    }

    /// Declination in degrees.
    #[must_use]
    pub fn dec(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Dec, description)
    }

    /// An array of objects.
    #[must_use]
    pub fn objects(name: &'static str, description: &'static str) -> Self {
        Self::new(name, Kind::Objects, description)
    }

    /// The call must supply it.
    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Allowed range of a number.
    #[must_use]
    pub fn range(mut self, min: f64, max: f64) -> Self {
        self.min = Some(min);
        self.max = Some(max);
        self
    }

    /// Value used when the call leaves the parameter out.
    #[must_use]
    pub fn default_value(mut self, value: Value) -> Self {
        self.default = Some(value);
        self
    }

    fn schema(&self) -> Value {
        let mut schema = Map::new();
        match self.kind {
            Kind::Num => {
                schema.insert("type".into(), json!("number"));
            }
            Kind::Int => {
                schema.insert("type".into(), json!("integer"));
            }
            Kind::Str => {
                schema.insert("type".into(), json!("string"));
            }
            Kind::Bool => {
                schema.insert("type".into(), json!("boolean"));
            }
            Kind::Ra | Kind::Dec => {
                schema.insert("type".into(), json!(["number", "string"]));
            }
            Kind::Objects => {
                schema.insert("type".into(), json!("array"));
                schema.insert("items".into(), json!({"type": "object"}));
            }
        }
        schema.insert("description".into(), json!(self.description));
        if !self.choices.is_empty() {
            schema.insert("enum".into(), json!(self.choices));
        }
        if let Some(min) = self.min {
            schema.insert("minimum".into(), json!(min));
        }
        if let Some(max) = self.max {
            schema.insert("maximum".into(), json!(max));
        }
        if let Some(default) = &self.default {
            schema.insert("default".into(), default.clone());
        }
        Value::Object(schema)
    }
}

/// One REST operation call of a plan.
#[derive(Clone, Debug)]
pub struct Step {
    /// `operationId`.
    pub op: &'static str,
    /// Template of the operation's arguments (its parameters, `body` and `waitS`).
    pub args: Value,
    /// Keep the JSON answer under this key for later steps.
    pub bind: Option<&'static str>,
    /// Members of the answer that the result leaves out.
    pub without: &'static [&'static str],
    /// Return only this member of the answer.
    pub only: Option<&'static str>,
    /// Bring the answer into a shorter form.
    pub shape: Option<fn(&mut Value)>,
}

impl Step {
    /// A step without binding.
    #[must_use]
    pub fn new(op: &'static str, args: Value) -> Self {
        Self {
            op,
            args,
            bind: None,
            without: &[],
            only: None,
            shape: None,
        }
    }

    /// Bring the answer into a shorter form.
    #[must_use]
    pub fn shape(mut self, shape: fn(&mut Value)) -> Self {
        self.shape = Some(shape);
        self
    }

    /// Leave out members that are too large for a model.
    #[must_use]
    pub fn without(mut self, keys: &'static [&'static str]) -> Self {
        self.without = keys;
        self
    }

    /// Return only one member of the answer.
    #[must_use]
    pub fn only(mut self, key: &'static str) -> Self {
        self.only = Some(key);
        self
    }

    /// Keep the answer for later steps.
    #[must_use]
    pub fn bind(mut self, key: &'static str) -> Self {
        self.bind = Some(key);
        self
    }
}

/// What a tool does.
#[derive(Clone, Debug)]
pub enum Plan {
    /// One operation.
    One(Step),
    /// One of several operations, chosen by the value of an argument (`true` and `false` for a
    /// boolean).
    Switch {
        /// Argument that chooses.
        arg: &'static str,
        /// Operation per value.
        cases: Vec<(&'static str, Step)>,
        /// Operation when the argument is absent.
        default: Option<Step>,
    },
    /// Several reads, answered as one object with one member per key.
    Merge(Vec<(&'static str, Step)>),
    /// Steps in order; later steps read what earlier ones bound. The last answer is the result.
    Chain(Vec<Step>),
    /// Start an exposure, wait for it, and return the job, the star metrics and a JPEG.
    Capture,
    /// Return an image (the newest one without `id`) with its metrics and a JPEG.
    Image,
    /// Connect the guider when it is not connected, then run the step.
    Guide(Step),
    /// Return a job, waiting for its end up to `wait_seconds`.
    Job,
}

/// Whether a tool may run while a sequence runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// Always.
    None,
    /// Refused with `sequence-running` while a sequence runs, unless `force` is set (admin only).
    Sequence,
}

/// One curated tool.
#[derive(Clone, Debug)]
#[allow(clippy::struct_excessive_bools)] // Independent annotation hints.
pub struct ToolSpec {
    /// Tool name (the PINS name where the meaning matches).
    pub name: &'static str,
    /// Description for the model.
    pub description: &'static str,
    /// Parameters.
    pub params: Vec<Param>,
    /// Scope needed to see and call the tool.
    pub scope: ferrosky_proto::Scope,
    /// `readOnlyHint`.
    pub read_only: bool,
    /// `destructiveHint`.
    pub destructive: bool,
    /// `idempotentHint`.
    pub idempotent: bool,
    /// Sequence guard.
    pub guard: Guard,
    /// The tool starts a job and takes `wait_seconds`.
    pub job: bool,
    /// Default of `wait_seconds` when it differs from [`DEFAULT_WAIT_SECONDS`].
    pub default_wait: Option<u64>,
    /// Refuse callers without a token, whatever scope the daemon gives them.
    pub needs_token: bool,
    /// What the tool does.
    pub plan: Plan,
}

impl ToolSpec {
    /// The JSON Schema of the tool's input.
    #[must_use]
    pub fn input_schema(&self) -> Map<String, Value> {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for param in &self.params {
            properties.insert(param.name.to_owned(), param.schema());
            if param.required {
                required.push(param.name);
            }
        }
        if self.job {
            let default = self.default_wait.unwrap_or(DEFAULT_WAIT_SECONDS);
            properties.insert(
                "wait_seconds".into(),
                json!({
                    "type": "integer",
                    "minimum": 0,
                    "maximum": MAX_WAIT_SECONDS,
                    "default": default,
                    "description": "Seconds to wait for the job to finish. It keeps running after this; poll it with get_job."
                }),
            );
        }
        if self.guard == Guard::Sequence {
            properties.insert(
                "force".into(),
                json!({
                    "type": "boolean",
                    "default": false,
                    "description": "Run although a sequence is running. Needs the admin scope."
                }),
            );
        }
        let mut schema = Map::new();
        schema.insert("$schema".into(), json!(SCHEMA_DIALECT));
        schema.insert("type".into(), json!("object"));
        schema.insert("properties".into(), Value::Object(properties));
        schema.insert("additionalProperties".into(), json!(false));
        if !required.is_empty() {
            schema.insert("required".into(), json!(required));
        }
        schema
    }

    /// Check the arguments of a call, fill in defaults and normalise coordinates. The error
    /// message names the argument and says what is wrong.
    pub fn validate(&self, mut args: Map<String, Value>) -> Result<Map<String, Value>, String> {
        let mut known: Vec<&str> = self.params.iter().map(|p| p.name).collect();
        if self.job {
            known.push("wait_seconds");
        }
        if self.guard == Guard::Sequence {
            known.push("force");
        }
        if let Some(unknown) = args.keys().find(|k| !known.contains(&k.as_str())) {
            return Err(format!(
                "unknown argument `{unknown}` for `{}`; it takes: {}",
                self.name,
                known.join(", ")
            ));
        }
        args.retain(|_, v| !v.is_null());
        for param in &self.params {
            match args.get(param.name) {
                None => {
                    if param.required {
                        return Err(format!("argument `{}` is required", param.name));
                    }
                    if let Some(default) = &param.default {
                        args.insert(param.name.to_owned(), default.clone());
                    }
                }
                Some(value) => {
                    let checked = check(param, value)?;
                    args.insert(param.name.to_owned(), checked);
                }
            }
        }
        if self.job
            && let Some(wait) = args.get("wait_seconds")
        {
            let ok = wait.as_u64().is_some_and(|w| w <= MAX_WAIT_SECONDS);
            if !ok {
                return Err(format!(
                    "`wait_seconds` must be an integer from 0 to {MAX_WAIT_SECONDS}"
                ));
            }
        }
        if let Some(force) = args.get("force")
            && !force.is_boolean()
        {
            return Err("`force` must be a boolean".to_owned());
        }
        Ok(args)
    }
}

fn check(param: &Param, value: &Value) -> Result<Value, String> {
    let name = param.name;
    let wrong = |what: &str| Err(format!("argument `{name}` must be {what}"));
    match param.kind {
        Kind::Num | Kind::Int => {
            let number = if param.kind == Kind::Int {
                match value.as_i64() {
                    Some(n) => n as f64,
                    None => return wrong("an integer"),
                }
            } else {
                match value.as_f64() {
                    Some(n) => n,
                    None => return wrong("a number"),
                }
            };
            range_check(param, number)?;
            Ok(value.clone())
        }
        Kind::Str => {
            let Some(text) = value.as_str() else {
                return wrong("a string");
            };
            if !param.choices.is_empty() && !param.choices.contains(&text) {
                return Err(format!(
                    "argument `{name}` must be one of: {}",
                    param.choices.join(", ")
                ));
            }
            Ok(value.clone())
        }
        Kind::Bool => {
            if value.is_boolean() {
                Ok(value.clone())
            } else {
                wrong("a boolean")
            }
        }
        Kind::Ra => {
            let hours = parse_sexagesimal(value)
                .ok_or_else(|| format!("argument `{name}` must be hours as a number or `h:m:s`"))?;
            if !(0.0..24.0).contains(&hours) {
                return Err(format!("argument `{name}` must be in [0, 24) hours"));
            }
            Ok(json!(hours))
        }
        Kind::Dec => {
            let degrees = parse_sexagesimal(value).ok_or_else(|| {
                format!("argument `{name}` must be degrees as a number or `d:m:s`")
            })?;
            if !(-90.0..=90.0).contains(&degrees) {
                return Err(format!("argument `{name}` must be in [-90, 90] degrees"));
            }
            Ok(json!(degrees))
        }
        Kind::Objects => {
            if value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_object))
            {
                Ok(value.clone())
            } else {
                wrong("an array of objects")
            }
        }
    }
}

fn range_check(param: &Param, number: f64) -> Result<(), String> {
    if param.min.is_some_and(|min| number < min) || param.max.is_some_and(|max| number > max) {
        return Err(format!(
            "argument `{}` must be between {} and {}",
            param.name,
            param
                .min
                .map_or_else(|| "-inf".to_owned(), |m| m.to_string()),
            param
                .max
                .map_or_else(|| "inf".to_owned(), |m| m.to_string()),
        ));
    }
    Ok(())
}

/// Parse a coordinate: a number, or a string of up to three numbers separated by `:`, spaces or
/// the unit letters `h m s d ° ' "`. The sign of the first part applies to the whole value
/// (`-00:30:00` is -0.5).
fn parse_sexagesimal(value: &Value) -> Option<f64> {
    if let Some(number) = value.as_f64() {
        return number.is_finite().then_some(number);
    }
    let text = value.as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    let negative = text.starts_with('-');
    let cleaned: String =
        text.trim_start_matches(['-', '+'])
            .chars()
            .map(|c| match c {
                ':' | 'h' | 'H' | 'm' | 'M' | 's' | 'S' | 'd' | 'D' | '°' | '\'' | '"' | '′'
                | '″' => ' ',
                other => other,
            })
            .collect();
    let parts: Vec<f64> = cleaned
        .split_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<_, _>>()
        .ok()?;
    if parts.is_empty() || parts.len() > 3 || parts.iter().any(|p| !p.is_finite() || *p < 0.0) {
        return None;
    }
    let total = parts[0]
        + parts.get(1).map_or(0.0, |m| m / 60.0)
        + parts.get(2).map_or(0.0, |s| s / 3600.0);
    Some(if negative { -total } else { total })
}

/// Resolve a template against the tool arguments and the values earlier steps bound. Members
/// whose placeholder has no value are left out.
#[must_use]
pub fn resolve(
    template: &Value,
    args: &Map<String, Value>,
    bound: &Map<String, Value>,
) -> Option<Value> {
    match template {
        Value::String(text) => {
            if let Some(name) = text.strip_prefix('$') {
                return placeholder(name, args);
            }
            if let Some(path) = text.strip_prefix('@') {
                let (key, pointer) = path.find('/').map_or((path, ""), |i| path.split_at(i));
                return bound.get(key)?.pointer(pointer).cloned();
            }
            Some(template.clone())
        }
        Value::Object(map) => Some(Value::Object(
            map.iter()
                .filter_map(|(k, v)| resolve(v, args, bound).map(|v| (k.clone(), v)))
                .collect(),
        )),
        Value::Array(items) => Some(Value::Array(
            items
                .iter()
                .filter_map(|v| resolve(v, args, bound))
                .collect(),
        )),
        other => Some(other.clone()),
    }
}

fn placeholder(spec: &str, args: &Map<String, Value>) -> Option<Value> {
    if let Some((name, factor)) = spec.split_once('*') {
        let value = args.get(name)?.as_f64()?;
        let factor: f64 = factor.parse().ok()?;
        return Some(json!(value * factor));
    }
    if let Some((name, filter)) = spec.split_once('|') {
        let value = args.get(name)?;
        return match filter {
            "kebab" => Some(json!(value.as_str()?.replace('_', "-"))),
            _ => None,
        };
    }
    args.get(spec).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec() -> ToolSpec {
        ToolSpec {
            name: "t",
            description: "d",
            params: vec![
                Param::num("exposure_seconds", "e")
                    .required()
                    .range(0.0001, 3600.0),
                Param::choice("action", &["a", "b"], "x"),
                Param::ra("ra", "r"),
                Param::dec("dec", "d"),
                Param::flag("save", "s").default_value(json!(false)),
            ],
            scope: ferrosky_proto::Scope::Control,
            read_only: false,
            destructive: false,
            idempotent: false,
            guard: Guard::Sequence,
            job: true,
            default_wait: None,
            needs_token: false,
            plan: Plan::Capture,
        }
    }

    fn map(value: &Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn schema_lists_parameters_wait_and_force() {
        let schema = spec().input_schema();
        assert_eq!(schema["additionalProperties"], false);
        assert_eq!(schema["required"], json!(["exposure_seconds"]));
        let props = schema["properties"].as_object().unwrap();
        assert_eq!(props["exposure_seconds"]["maximum"], 3600.0);
        assert_eq!(props["action"]["enum"], json!(["a", "b"]));
        assert_eq!(props["wait_seconds"]["default"], 30);
        assert!(props.contains_key("force"));
    }

    #[test]
    fn validates_defaults_ranges_and_unknown_arguments() {
        let ok = spec()
            .validate(map(&json!({"exposure_seconds": 2.0})))
            .unwrap();
        assert_eq!(ok["save"], false);
        assert!(
            spec()
                .validate(map(&json!({})))
                .unwrap_err()
                .contains("required")
        );
        assert!(
            spec()
                .validate(map(&json!({"exposure_seconds": 9999})))
                .unwrap_err()
                .contains("between")
        );
        assert!(
            spec()
                .validate(map(&json!({"exposure_seconds": 1, "action": "c"})))
                .unwrap_err()
                .contains("one of")
        );
        assert!(
            spec()
                .validate(map(&json!({"exposure_seconds": 1, "nope": 1})))
                .unwrap_err()
                .contains("unknown argument")
        );
        assert!(
            spec()
                .validate(map(&json!({"exposure_seconds": 1, "wait_seconds": 99})))
                .is_err()
        );
    }

    #[test]
    fn coordinates_accept_numbers_and_sexagesimal_text() {
        let args =
            |ra: Value, dec: Value| map(&json!({"exposure_seconds": 1, "ra": ra, "dec": dec}));
        let ok = spec()
            .validate(args(json!("5:35:17.3"), json!("-5:23:28")))
            .unwrap();
        assert!((ok["ra"].as_f64().unwrap() - 5.588_138_9).abs() < 1e-6);
        assert!((ok["dec"].as_f64().unwrap() + 5.391_111_1).abs() < 1e-6);
        let ok = spec()
            .validate(args(json!("5h35m17s"), json!("-00:30:00")))
            .unwrap();
        assert!((ok["dec"].as_f64().unwrap() + 0.5).abs() < 1e-9);
        assert!(spec().validate(args(json!(24.0), json!(0))).is_err());
        assert!(spec().validate(args(json!("x"), json!(0))).is_err());
        assert!(spec().validate(args(json!(1), json!(91))).is_err());
    }

    #[test]
    fn templates_drop_absent_members_and_convert() {
        let args = map(&json!({"minutes": 2, "device": "filter_wheel", "ra": 1.5}));
        let bound = map(&json!({"s": {"data": {"x": 1}}}));
        let template = json!({
            "durationS": "$minutes*60",
            "kind": "$device|kebab",
            "gone": "$missing",
            "target": {"raDeg": "$ra*15", "keep": 1},
            "doc": "@s/data",
            "list": ["$minutes", "$missing"]
        });
        assert_eq!(
            resolve(&template, &args, &bound).unwrap(),
            json!({
                "durationS": 120.0,
                "kind": "filter-wheel",
                "target": {"raDeg": 22.5, "keep": 1},
                "doc": {"x": 1},
                "list": [2]
            })
        );
    }
}
