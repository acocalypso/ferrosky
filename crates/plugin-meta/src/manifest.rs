// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The plugin manifest (`plugin.toml`) and the validation helpers shared with the catalogue.

use std::collections::{BTreeMap, BTreeSet};

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::schema::check_schema;

/// Device kinds a plugin may ask for (wire names, as in `permissions.devices`).
pub const DEVICE_KINDS: [&str; 11] = [
    "camera",
    "mount",
    "focuser",
    "filterWheel",
    "rotator",
    "guider",
    "dome",
    "switch",
    "weather",
    "flatPanel",
    "safety",
];

/// A manifest or catalogue validation failure. `field` names the offending field with a dotted
/// path, for example `permissions.routes[0].path`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    /// The TOML or JSON text could not be parsed into the expected shape.
    #[error("cannot parse: {0}")]
    Parse(String),
    /// A field has an invalid value.
    #[error("{field}: {reason}")]
    Invalid {
        /// Dotted path of the field.
        field: String,
        /// What is wrong with it.
        reason: String,
    },
}

impl ManifestError {
    /// The dotted path of the offending field, if the error is about a field.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::Invalid { field, .. } => Some(field),
            Self::Parse(_) => None,
        }
    }
}

pub(crate) fn invalid(field: impl Into<String>, reason: impl Into<String>) -> ManifestError {
    ManifestError::Invalid {
        field: field.into(),
        reason: reason.into(),
    }
}

/// The highest API scope a plugin asks for. Ordered `Read < Control < Admin`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum PluginScope {
    /// Read-only API access.
    Read,
    /// Device actions, captures, jobs.
    Control,
    /// Settings writes and administration; official plugins only.
    Admin,
}

/// An API route a plugin wants to call, with the scope it needs there.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RoutePermission {
    /// Route path prefix, starting with `/`.
    pub path: String,
    /// Scope needed for the route.
    pub scope: PluginScope,
}

/// What the plugin may do beyond its scope. The user grants or cuts these at install time.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Permissions {
    /// Outbound network access (informational; the plugin runs as the user).
    pub network: bool,
    /// Read access to the camera frame stream (shared-memory ring).
    pub frame_stream: bool,
    /// Device kinds the plugin controls, from [`DEVICE_KINDS`].
    pub devices: Vec<String>,
    /// API routes the plugin calls.
    pub routes: Vec<RoutePermission>,
}

/// A sequencer instruction contributed by a plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstructionDecl {
    /// Instruction kind, unique among the plugin's instructions and triggers (`[a-z0-9._-]`).
    pub kind: String,
    /// Display name.
    pub name: String,
    /// One-line description.
    #[serde(default)]
    pub description: String,
    /// JSON schema (an object schema in the [subset](crate::schema)) of the instruction's
    /// settings; `null` when it has none.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub settings: Value,
}

/// A sequencer trigger contributed by a plugin.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TriggerDecl {
    /// Trigger kind, unique among the plugin's instructions and triggers (`[a-z0-9._-]`).
    pub kind: String,
    /// Display name.
    pub name: String,
    /// One-line description.
    #[serde(default)]
    pub description: String,
    /// JSON schema (an object schema in the [subset](crate::schema)) of the trigger's settings;
    /// `null` when it has none.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub settings: Value,
}

/// The plugin's section in the settings schema.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSection {
    /// Section title; defaults to the plugin name.
    #[serde(default)]
    pub title: Option<String>,
    /// JSON schema (an object schema in the [subset](crate::schema)) of the settings.
    pub schema: Value,
}

/// Extension points a plugin contributes.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Extensions {
    /// Sequencer instructions.
    pub instructions: Vec<InstructionDecl>,
    /// Sequencer triggers.
    pub triggers: Vec<TriggerDecl>,
    /// Settings section.
    pub settings: Option<SettingsSection>,
    /// Declarative UI panels ([`crate::panel`]). Kept as written, so a client also sees items
    /// this version does not know.
    pub panels: Vec<Value>,
}

/// The parsed `plugin.toml`. See the [crate documentation](crate) for a full example.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    /// Plugin id, `[a-z0-9-]{3,40}`. The `ferrosky-` prefix is reserved for official plugins.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Plugin version (semver).
    pub version: String,
    /// SPDX licence expression.
    pub license: String,
    /// Authors, at least one.
    pub authors: Vec<String>,
    /// Source repository (https URL).
    pub repository: String,
    /// Semver range of Ferrosky versions the plugin supports.
    pub ferrosky: String,
    /// Plugin protocol version the plugin speaks.
    pub protocol: u32,
    /// Executable per target triple, relative to the package root.
    pub entry: BTreeMap<String, String>,
    /// Highest API scope the plugin asks for.
    pub scope: PluginScope,
    /// Extra permissions.
    #[serde(default)]
    pub permissions: Permissions,
    /// Extension points.
    #[serde(default)]
    pub extensions: Extensions,
}

impl PluginManifest {
    /// Parses a `plugin.toml` text. Does not validate; call [`PluginManifest::validate`].
    ///
    /// # Errors
    /// [`ManifestError::Parse`] when the text is not valid TOML of the expected shape.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        toml::from_str(text).map_err(|e| ManifestError::Parse(e.to_string()))
    }

    /// Parses and validates a `plugin.toml` text for a non-official plugin.
    ///
    /// # Errors
    /// A parse or validation error.
    pub fn parse_validated(text: &str) -> Result<Self, ManifestError> {
        let m = Self::parse(text)?;
        m.validate()?;
        Ok(m)
    }

    /// Validates a third-party manifest (the `ferrosky-` id prefix is rejected).
    ///
    /// # Errors
    /// The first rule that fails, naming the field.
    pub fn validate(&self) -> Result<(), ManifestError> {
        self.validate_for(false)
    }

    /// Validates the manifest; `official` allows the `ferrosky-` id prefix and the `admin` scope.
    ///
    /// # Errors
    /// The first rule that fails, naming the field.
    pub fn validate_for(&self, official: bool) -> Result<(), ManifestError> {
        check_id("id", &self.id, official)?;
        if self.name.trim().is_empty() || self.name.len() > 80 {
            return Err(invalid("name", "must be 1 to 80 characters"));
        }
        Version::parse(&self.version).map_err(|e| invalid("version", e.to_string()))?;
        check_license("license", &self.license)?;
        if self.authors.is_empty() || self.authors.iter().any(|a| a.trim().is_empty()) {
            return Err(invalid("authors", "needs at least one non-empty author"));
        }
        check_https("repository", &self.repository)?;
        check_range("ferrosky", &self.ferrosky)?;
        if self.protocol == 0 {
            return Err(invalid("protocol", "must be at least 1"));
        }
        if self.entry.is_empty() {
            return Err(invalid("entry", "needs at least one target"));
        }
        for (target, path) in &self.entry {
            let field = format!("entry.{target}");
            if target.is_empty()
                || !target
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
            {
                return Err(invalid("entry", format!("bad target triple `{target}`")));
            }
            check_rel_path(&field, path)?;
        }
        if self.scope == PluginScope::Admin && !official {
            return Err(invalid(
                "scope",
                "admin is allowed for official plugins only",
            ));
        }
        self.validate_permissions()?;
        self.validate_extensions()
    }

    fn validate_permissions(&self) -> Result<(), ManifestError> {
        let mut seen = BTreeSet::new();
        for (i, d) in self.permissions.devices.iter().enumerate() {
            let field = format!("permissions.devices[{i}]");
            if !DEVICE_KINDS.contains(&d.as_str()) {
                return Err(invalid(field, format!("unknown device kind `{d}`")));
            }
            if !seen.insert(d) {
                return Err(invalid(field, format!("duplicate device kind `{d}`")));
            }
        }
        for (i, r) in self.permissions.routes.iter().enumerate() {
            let field = format!("permissions.routes[{i}]");
            if !r.path.starts_with('/')
                || r.path.contains("..")
                || r.path.contains('\\')
                || r.path.chars().any(char::is_whitespace)
            {
                return Err(invalid(
                    format!("{field}.path"),
                    "must start with `/` and contain no `..`, backslash or whitespace",
                ));
            }
            if r.scope > self.scope {
                return Err(invalid(
                    format!("{field}.scope"),
                    "is higher than the manifest scope",
                ));
            }
        }
        Ok(())
    }

    fn validate_extensions(&self) -> Result<(), ManifestError> {
        let ext = &self.extensions;
        let mut kinds = BTreeSet::new();
        for (i, d) in ext.instructions.iter().enumerate() {
            let base = format!("extensions.instructions[{i}]");
            check_decl(&base, &d.kind, &d.name, &d.settings, &mut kinds)?;
        }
        // Both become the sequence kind `plugin.<id>.<kind>`, so they share one name space.
        for (i, d) in ext.triggers.iter().enumerate() {
            let base = format!("extensions.triggers[{i}]");
            check_decl(&base, &d.kind, &d.name, &d.settings, &mut kinds)?;
        }
        if let Some(s) = &ext.settings {
            check_object_schema("extensions.settings.schema", &s.schema, false)?;
            check_schema("extensions.settings.schema", &s.schema, true)?;
        }
        crate::panel::parse_panels("extensions.panels", &ext.panels).map(|_| ())
    }

    /// The entry executable (relative path) for a target triple, if the plugin ships one.
    #[must_use]
    pub fn entry_for(&self, target: &str) -> Option<&str> {
        self.entry.get(target).map(String::as_str)
    }

    /// The parsed plugin version.
    ///
    /// # Errors
    /// The `version` field is not valid semver.
    pub fn parsed_version(&self) -> Result<Version, ManifestError> {
        Version::parse(&self.version).map_err(|e| invalid("version", e.to_string()))
    }
}

fn check_decl(
    base: &str,
    kind: &str,
    name: &str,
    settings: &Value,
    seen: &mut BTreeSet<String>,
) -> Result<(), ManifestError> {
    let ok = !kind.is_empty()
        && kind.len() <= 64
        && kind.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if !ok {
        return Err(invalid(
            format!("{base}.kind"),
            "must be 1 to 64 characters of [a-z0-9._-]",
        ));
    }
    if !seen.insert(kind.to_owned()) {
        return Err(invalid(
            format!("{base}.kind"),
            format!("duplicate kind `{kind}`"),
        ));
    }
    if name.trim().is_empty() {
        return Err(invalid(format!("{base}.name"), "must not be empty"));
    }
    check_object_schema(&format!("{base}.settings"), settings, true)?;
    if settings.is_null() {
        return Ok(());
    }
    check_schema(&format!("{base}.settings"), settings, false)
}

fn check_object_schema(field: &str, v: &Value, allow_null: bool) -> Result<(), ManifestError> {
    match v {
        Value::Null if allow_null => Ok(()),
        Value::Object(o) => match o.get("type") {
            None => Ok(()),
            Some(Value::String(t)) if t == "object" => Ok(()),
            Some(_) => Err(invalid(
                field,
                "a settings schema must have `type = \"object\"`",
            )),
        },
        _ => Err(invalid(field, "must be a JSON schema object")),
    }
}

/// Ids that would collide with the static routes `/plugins/catalog` and `/plugins/install`.
const RESERVED_IDS: [&str; 2] = ["catalog", "install"];

/// Checks a plugin id: `[a-z0-9-]{3,40}`, none of [`RESERVED_IDS`], no `ferrosky-` prefix unless `official`.
pub(crate) fn check_id(field: &str, id: &str, official: bool) -> Result<(), ManifestError> {
    let ok = (3..=40).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if !ok {
        return Err(invalid(field, "must be 3 to 40 characters of [a-z0-9-]"));
    }
    if id.starts_with('-') || id.ends_with('-') {
        return Err(invalid(field, "must not start or end with `-`"));
    }
    if RESERVED_IDS.contains(&id) {
        return Err(invalid(field, format!("`{id}` is a reserved name")));
    }
    if id.starts_with("ferrosky-") && !official {
        return Err(invalid(
            field,
            "the `ferrosky-` prefix is reserved for official plugins",
        ));
    }
    Ok(())
}

/// Checks an https URL with a host.
pub(crate) fn check_https(field: &str, url: &str) -> Result<(), ManifestError> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| invalid(field, "must be an https URL"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid(field, "must be a valid https URL"));
    }
    Ok(())
}

/// Checks a semver range.
pub(crate) fn check_range(field: &str, range: &str) -> Result<(), ManifestError> {
    VersionReq::parse(range)
        .map(|_| ())
        .map_err(|e| invalid(field, e.to_string()))
}

/// Light syntactic check of an SPDX expression (identifiers, `AND`, `OR`, `WITH`, parentheses).
pub(crate) fn check_license(field: &str, expr: &str) -> Result<(), ManifestError> {
    let bad = || invalid(field, "must be an SPDX licence expression");
    if expr.trim().is_empty() || expr.len() > 200 {
        return Err(bad());
    }
    let spaced = expr.replace('(', " ( ").replace(')', " ) ");
    let mut depth = 0i32;
    let mut expect_operand = true;
    for tok in spaced.split_whitespace() {
        match tok {
            "(" if expect_operand => depth += 1,
            ")" if !expect_operand => {
                depth -= 1;
                if depth < 0 {
                    return Err(bad());
                }
            }
            "AND" | "OR" | "WITH" if !expect_operand => expect_operand = true,
            t if expect_operand
                && t != "("
                && t != ")"
                && !matches!(t, "AND" | "OR" | "WITH")
                && t.bytes().all(|b| {
                    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+' | b':')
                }) =>
            {
                expect_operand = false;
            }
            _ => return Err(bad()),
        }
    }
    if depth != 0 || expect_operand {
        return Err(bad());
    }
    Ok(())
}

/// Checks a relative path inside a package: no absolute path, drive, backslash, `.` or `..`.
pub(crate) fn check_rel_path(field: &str, path: &str) -> Result<(), ManifestError> {
    if path.is_empty() {
        return Err(invalid(field, "must not be empty"));
    }
    if path.starts_with('/') || path.contains('\\') || path.contains(':') {
        return Err(invalid(
            field,
            "must be a relative path with `/` separators",
        ));
    }
    if path
        .split('/')
        .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Err(invalid(
            field,
            "must not contain empty, `.` or `..` components",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const EXAMPLE: &str = r#"
id = "lucky-capture"
name = "Lucky Capture"
version = "0.1.0"
license = "MPL-2.0"
authors = ["Jane Doe <jane@example.org>"]
repository = "https://github.com/jane/lucky-capture"
ferrosky = ">=0.1, <0.2"
protocol = 1
scope = "control"

[entry]
x86_64-pc-windows-msvc = "bin/lucky-capture.exe"
x86_64-unknown-linux-gnu = "bin/lucky-capture"

[permissions]
network = false
frameStream = true
devices = ["camera", "filterWheel"]
routes = [{ path = "/api/v1/captures", scope = "control" }]

[[extensions.instructions]]
kind = "lucky.record"
name = "Record video"
description = "Records a SER video."
settings = { type = "object", properties = { seconds = { type = "number", minimum = 1 } } }

[[extensions.triggers]]
kind = "lucky.seeing"
name = "Seeing drops"

[extensions.settings]
title = "Lucky Capture"
schema = { type = "object", properties = { outputDir = { type = "string" } } }

[[extensions.panels]]
id = "main"
title = "Lucky Capture"
placement = "toolsPage"
items = [{ type = "text", text = "Records planets." }]
"#;

    fn example() -> PluginManifest {
        PluginManifest::parse(EXAMPLE).expect("parse")
    }

    fn field_of(m: &PluginManifest) -> String {
        m.validate()
            .expect_err("must fail")
            .field()
            .unwrap_or("")
            .to_owned()
    }

    #[test]
    fn example_parses_and_validates() {
        let m = example();
        m.validate().expect("valid");
        assert_eq!(
            m.entry_for("x86_64-unknown-linux-gnu"),
            Some("bin/lucky-capture")
        );
        assert_eq!(m.entry_for("riscv64"), None);
        assert!(m.permissions.frame_stream);
        assert_eq!(m.extensions.instructions.len(), 1);
        assert_eq!(m.extensions.panels.len(), 1);
    }

    #[test]
    fn round_trips_through_toml_and_json() {
        let m = example();
        let t = toml::to_string(&m).expect("toml");
        assert_eq!(PluginManifest::parse(&t).expect("reparse"), m);
        let j = serde_json::to_string(&m).expect("json");
        assert_eq!(
            serde_json::from_str::<PluginManifest>(&j).expect("rejson"),
            m
        );
    }

    #[test]
    fn parse_errors_are_typed() {
        let e = PluginManifest::parse("id = 3").expect_err("bad");
        assert!(matches!(e, ManifestError::Parse(_)));
        assert_eq!(e.field(), None);
    }

    #[test]
    fn id_rules() {
        for bad in [
            "ab",
            "Upper-case",
            "has_underscore",
            "-lead",
            "trail-",
            "ferrosky-x",
            "catalog",
            "install",
        ] {
            let mut m = example();
            m.id = bad.into();
            assert_eq!(field_of(&m), "id", "{bad}");
        }
        let mut m = example();
        m.id = "a".repeat(41);
        assert_eq!(field_of(&m), "id");
        m.id = "ferrosky-lucky".into();
        m.validate_for(true).expect("official may use the prefix");
    }

    #[test]
    fn scalar_rules() {
        type Case = (&'static str, Box<dyn Fn(&mut PluginManifest)>);
        let cases: Vec<Case> = vec![
            ("name", Box::new(|m| m.name = " ".into())),
            ("version", Box::new(|m| m.version = "1.x".into())),
            ("license", Box::new(|m| m.license = "MIT OR".into())),
            ("license", Box::new(|m| m.license = String::new())),
            ("authors", Box::new(|m| m.authors.clear())),
            (
                "repository",
                Box::new(|m| m.repository = "http://x.org/a".into()),
            ),
            ("ferrosky", Box::new(|m| m.ferrosky = "not a range".into())),
            ("protocol", Box::new(|m| m.protocol = 0)),
            ("entry", Box::new(|m| m.entry.clear())),
            (
                "entry.x86_64-unknown-linux-gnu",
                Box::new(|m| {
                    m.entry
                        .insert("x86_64-unknown-linux-gnu".into(), "../evil".into());
                }),
            ),
            (
                "entry.x86_64-unknown-linux-gnu",
                Box::new(|m| {
                    m.entry
                        .insert("x86_64-unknown-linux-gnu".into(), "/abs".into());
                }),
            ),
            ("scope", Box::new(|m| m.scope = PluginScope::Admin)),
        ];
        for (field, f) in cases {
            let mut m = example();
            f(&mut m);
            assert_eq!(field_of(&m), field);
        }
    }

    #[test]
    fn license_expressions() {
        for ok in [
            "MIT",
            "MIT OR Apache-2.0",
            "(MIT OR Apache-2.0) AND BSD-3-Clause",
            "GPL-2.0+ WITH Classpath-exception-2.0",
        ] {
            check_license("license", ok).expect(ok);
        }
        for bad in ["", "MIT AND", "OR MIT", "(MIT", "MIT)", "MIT Apache", "M!T"] {
            assert!(check_license("license", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn permission_rules() {
        let mut m = example();
        m.permissions.devices.push("telescope".into());
        assert_eq!(field_of(&m), "permissions.devices[2]");
        let mut m = example();
        m.permissions.devices.push("camera".into());
        assert_eq!(field_of(&m), "permissions.devices[2]");
        let mut m = example();
        m.permissions.routes[0].path = "api".into();
        assert_eq!(field_of(&m), "permissions.routes[0].path");
        let mut m = example();
        m.permissions.routes[0].scope = PluginScope::Admin;
        assert_eq!(field_of(&m), "permissions.routes[0].scope");
    }

    #[test]
    fn extension_rules() {
        let mut m = example();
        m.extensions.instructions[0].kind = "Bad Kind".into();
        assert_eq!(field_of(&m), "extensions.instructions[0].kind");
        let mut m = example();
        let dup = m.extensions.instructions[0].clone();
        m.extensions.instructions.push(dup);
        assert_eq!(field_of(&m), "extensions.instructions[1].kind");
        let mut m = example();
        m.extensions.triggers[0].kind = m.extensions.instructions[0].kind.clone();
        assert_eq!(field_of(&m), "extensions.triggers[0].kind");
        let mut m = example();
        m.extensions.triggers[0].name.clear();
        assert_eq!(field_of(&m), "extensions.triggers[0].name");
        let mut m = example();
        m.extensions.instructions[0].settings = serde_json::json!({"type": "string"});
        assert_eq!(field_of(&m), "extensions.instructions[0].settings");
        let mut m = example();
        m.extensions.settings = Some(SettingsSection {
            title: None,
            schema: Value::Null,
        });
        assert_eq!(field_of(&m), "extensions.settings.schema");
        let mut m = example();
        m.extensions.panels.push(Value::Bool(true));
        assert_eq!(field_of(&m), "extensions.panels[1]");
    }

    #[test]
    fn minimal_manifest_has_defaults() {
        let m = PluginManifest::parse(
            r#"
id = "tiny-one"
name = "Tiny"
version = "1.0.0"
license = "MIT"
authors = ["a"]
repository = "https://example.org/x"
ferrosky = "*"
protocol = 1
scope = "read"
[entry]
x86_64-unknown-linux-gnu = "tiny"
"#,
        )
        .expect("parse");
        m.validate().expect("valid");
        assert_eq!(m.permissions, Permissions::default());
        assert_eq!(m.extensions.instructions.len(), 0);
    }
}
