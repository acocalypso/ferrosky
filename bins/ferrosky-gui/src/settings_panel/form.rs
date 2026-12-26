// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Build editable fields from an advertised JSON Schema: the parameters of a sequence item.

use crate::theme::components::{Check, Severity, status_text};
use eframe::egui::{self, RichText};
use serde_json::{Map, Value};

use crate::i18n::tr;
use crate::theme::Palette;
use crate::ui_preferences::Language;

use super::patch::{difference, set_path};

/// Editable fields generated from a JSON Schema and a current document.
pub(crate) struct Form {
    fields: Vec<Field>,
    /// See [`Self::plain`].
    plain: bool,
}

struct Field {
    path: Vec<String>,
    pointer: String,
    title: String,
    /// The schema names the field itself. Only plugins do that.
    named: bool,
    description: String,
    original: Option<Value>,
    schema: Value,
    kind: Kind,
    nullable: bool,
    start: Draft,
    draft: Draft,
}

#[derive(Clone, PartialEq, Eq)]
struct Draft {
    present: bool,
    text: String,
    /// The text is an expression instead of a literal (`Kind::Expression` only).
    expression: bool,
}

enum Kind {
    /// Write-only secret (`x-ferrosky-secret`): the daemon reads back `{"set": bool}` only.
    /// The draft is `present` while a value is stored and not cleared; `text` replaces it.
    Secret,
    Check,
    Choice(Vec<Value>),
    Text,
    Integer,
    Number,
    /// A literal (`Integer`, `Number` or `Text`) or an `{"expr": "..."}` object evaluated by the
    /// daemon at run time. The second member is the literal's schema.
    Expression(Box<Kind>, Value),
    Structured,
}

impl Form {
    /// Sequence item parameters: one flat list. Optional members get a "Set a value" switch,
    /// and clearing it removes the member from the merge patch.
    pub(crate) fn for_params(schema: &Value, params: &Value) -> Self {
        let mut fields = Vec::new();
        let required = required_names(schema);
        for (key, definition) in ordered(schema) {
            let presence = if required.contains(&key.as_str()) {
                Presence::Required
            } else {
                Presence::Optional
            };
            collect(
                schema,
                definition,
                params,
                &mut vec![key.clone()],
                presence,
                &mut fields,
            );
        }
        // Keep the schema order within each group. A short inspector should show
        // the required inputs before the switches for optional overrides.
        // An order that the author of a plugin chose stays.
        if !schema[ORDER].is_array() {
            fields.sort_by_key(|field| field.nullable);
        }
        Self {
            fields,
            plain: false,
        }
    }

    /// The form of a plugin: an empty optional field is left out, without a switch for it, and the
    /// help is below the field.
    pub(crate) fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    /// Whether the form has no fields at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// Whether any field differs from the document the form was built from.
    pub(crate) fn dirty(&self) -> bool {
        self.fields.iter().any(Field::edited)
    }

    /// Return every field to the document's value.
    pub(crate) fn discard(&mut self) {
        for field in &mut self.fields {
            field.draft.clone_from(&field.start);
        }
    }

    /// RFC 7396 merge patch of the edited fields, or the first field error.
    pub(crate) fn changes(&self, language: Language) -> Result<Value, String> {
        let mut patch = Value::Object(Map::new());
        for field in self.fields.iter().filter(|field| field.edited()) {
            let value = field.value(language).map_err(|error| {
                tr!(
                    language,
                    "settings-field-error",
                    field = field.title(language),
                    error = error
                )
            })?;
            if let Some(changes) =
                difference(field.original.as_ref().unwrap_or(&Value::Null), &value)
            {
                set_path(&mut patch, &field.path, changes);
            }
        }
        Ok(patch)
    }

    /// Render the fields. `errors` holds daemon validation messages by JSON pointer.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        errors: &[(String, String)],
        language: Language,
    ) {
        for field in &mut self.fields {
            let id = ui.make_persistent_id(&field.pointer);
            ui.push_id(id, |ui| {
                if self.plain && matches!(field.kind, Kind::Text | Kind::Integer | Kind::Number) {
                    field.draft.present = !field.nullable || !field.draft.text.is_empty();
                }
                field.show(ui, palette, errors, language, self.plain);
            });
            ui.add_space(crate::theme::space(ui).inline / 2.0);
        }
    }
}

pub(super) fn resolve<'a>(
    root: &'a Value,
    mut schema: &'a Value,
) -> (&'a Value, bool, Option<&'a str>) {
    let mut nullable = false;
    let mut description = None;
    for _ in 0..16 {
        description = description.or_else(|| schema["description"].as_str());
        nullable |= has_type(schema, "null") || schema["nullable"] == true;
        if let Some(reference) = schema["$ref"]
            .as_str()
            .and_then(|path| path.strip_prefix('#'))
            && let Some(target) = root.pointer(reference)
        {
            schema = target;
            continue;
        }
        if let Some(part) = ["allOf", "oneOf", "anyOf"].into_iter().find_map(|keyword| {
            schema[keyword]
                .as_array()
                .filter(|parts| parts.len() == 1)
                .and_then(|parts| parts.first())
        }) {
            schema = part;
            continue;
        }
        if let Some(parts) = schema["oneOf"]
            .as_array()
            .or_else(|| schema["anyOf"].as_array())
            && parts.len() == 2
            && let Some(null) = parts.iter().position(|part| has_type(part, "null"))
        {
            nullable = true;
            schema = &parts[1 - null];
            continue;
        }
        break;
    }
    (schema, nullable, description)
}

fn has_type(schema: &Value, name: &str) -> bool {
    let ty = &schema["type"];
    ty.as_str() == Some(name)
        || ty
            .as_array()
            .is_some_and(|options| options.iter().any(|option| option == name))
}

/// How an absent member is treated.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Presence {
    /// A required item parameter.
    Required,
    /// An optional item parameter: it can be left out.
    Optional,
}

fn required_names(schema: &Value) -> Vec<&str> {
    schema["required"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn collect(
    root: &Value,
    raw: &Value,
    document: &Value,
    path: &mut Vec<String>,
    presence: Presence,
    out: &mut Vec<Field>,
) {
    let (definition, nullable, description) = resolve(root, raw);
    if path.len() > 16 || raw["readOnly"] == true || definition["readOnly"] == true {
        return;
    }
    let secret = is_secret(definition);
    // An optional section with secrets is still shown field by field, so that its secrets
    // get the "set / not set" control instead of a JSON editor.
    if !secret
        && (!nullable || has_secret(root, definition, 0))
        && definition["properties"].is_object()
    {
        let required = required_names(definition);
        for (key, child) in ordered(definition) {
            let child_presence = if required.contains(&key.as_str()) {
                Presence::Required
            } else {
                Presence::Optional
            };
            path.push(key.clone());
            collect(root, child, document, path, child_presence, out);
            path.pop();
        }
        return;
    }
    let nullable = nullable || presence == Presence::Optional;
    let mut pointer = String::new();
    for key in path.iter() {
        pointer.push('/');
        pointer.push_str(&escaped(key));
    }
    let kind = if secret {
        Kind::Secret
    } else {
        Kind::from_schema(definition)
    };
    let original = document.pointer(&pointer).cloned();
    let present = if secret {
        original.as_ref().is_some_and(|value| value["set"] == true)
    } else {
        !nullable || original.as_ref().is_some_and(|value| !value.is_null())
    };
    let text = kind.text(
        original.as_ref().filter(|value| !value.is_null()),
        definition,
    );
    let expression = matches!(kind, Kind::Expression(..))
        && original
            .as_ref()
            .is_some_and(|value| value.get("expr").is_some());
    let nullable = nullable && !secret;
    let start = Draft {
        present,
        text,
        expression,
    };
    let name = path.last().map_or("", String::as_str);
    let own = definition["title"].as_str().filter(|own| !own.is_empty());
    let made = || {
        path.get(1..).filter(|parts| !parts.is_empty()).map_or_else(
            || label(name),
            |parts| {
                parts
                    .iter()
                    .map(|part| label(part))
                    .collect::<Vec<_>>()
                    .join(" / ")
            },
        )
    };
    let title = own.map_or_else(made, str::to_owned);
    out.push(Field {
        path: path.clone(),
        pointer,
        title,
        named: own.is_some(),
        description: description.unwrap_or_default().to_owned(),
        original,
        schema: definition.clone(),
        kind,
        nullable,
        start: start.clone(),
        draft: start,
    });
}

fn is_secret(schema: &Value) -> bool {
    schema["x-ferrosky-secret"] == true
}

/// Names the members of an object in the order that the author of a plugin wants.
const ORDER: &str = "x-ferrosky-order";

/// The members of an object schema: first those in [`ORDER`], then the others.
fn ordered(schema: &Value) -> Vec<(&String, &Value)> {
    let mut members: Vec<_> = schema["properties"]
        .as_object()
        .into_iter()
        .flatten()
        .collect();
    if let Some(order) = schema[ORDER].as_array() {
        members.sort_by_key(|(key, _)| {
            order
                .iter()
                .position(|name| name == key.as_str())
                .unwrap_or(order.len())
        });
    }
    members
}

/// Whether an object schema has a secret member (following references, bounded depth).
fn has_secret(root: &Value, schema: &Value, depth: usize) -> bool {
    depth < 8
        && schema["properties"].as_object().is_some_and(|properties| {
            properties.values().any(|child| {
                let (child, _, _) = resolve(root, child);
                is_secret(child) || has_secret(root, child, depth + 1)
            })
        })
}

fn escaped(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

fn label(key: &str) -> String {
    let mut result = String::new();
    for (index, ch) in key.chars().enumerate() {
        if matches!(ch, '-' | '_') {
            result.push(' ');
        } else if index == 0 {
            result.extend(ch.to_uppercase());
        } else {
            if ch.is_uppercase() && result.chars().last().is_some_and(char::is_lowercase) {
                result.push(' ');
            }
            result.push(ch);
        }
    }
    result
}

/// The literal member of a `oneOf: [literal, {"expr": string}]` numeric parameter.
fn expression_literal(schema: &Value) -> Option<&Value> {
    let parts = schema["oneOf"]
        .as_array()
        .or_else(|| schema["anyOf"].as_array())?;
    if parts.len() != 2 {
        return None;
    }
    let expression = parts.iter().position(|part| {
        part["properties"]["expr"].is_object()
            && part["required"]
                .as_array()
                .is_some_and(|names| names.iter().any(|name| name == "expr"))
    })?;
    Some(&parts[1 - expression])
}

impl Kind {
    fn from_schema(schema: &Value) -> Self {
        if let Some(literal) = expression_literal(schema) {
            let kind = Self::from_schema(literal);
            if matches!(kind, Self::Integer | Self::Number | Self::Text) {
                return Self::Expression(Box::new(kind), literal.clone());
            }
            return Self::Structured;
        }
        if let Some(options) = schema["enum"].as_array() {
            Self::Choice(
                options
                    .iter()
                    .filter(|value| !value.is_null())
                    .cloned()
                    .collect(),
            )
        } else if has_type(schema, "boolean") {
            Self::Check
        } else if has_type(schema, "string") {
            Self::Text
        } else if has_type(schema, "integer") {
            Self::Integer
        } else if has_type(schema, "number") {
            Self::Number
        } else {
            Self::Structured
        }
    }

    fn text(&self, value: Option<&Value>, schema: &Value) -> String {
        match (self, value) {
            (Self::Secret, _) => String::new(),
            (Self::Expression(literal, literal_schema), Some(value)) => value
                .get("expr")
                .and_then(Value::as_str)
                .map_or_else(|| literal.text(Some(value), literal_schema), str::to_owned),
            (Self::Check, _) => value.and_then(Value::as_bool).unwrap_or(false).to_string(),
            (Self::Text, _) => value.and_then(Value::as_str).unwrap_or_default().to_owned(),
            (Self::Choice(options), _) => value
                .or_else(|| options.first())
                .map_or_else(String::new, Value::to_string),
            (Self::Structured, Some(value)) => {
                serde_json::to_string_pretty(value).unwrap_or_default()
            }
            (Self::Structured, None) => {
                if has_type(schema, "object") || schema["properties"].is_object() {
                    "{}".to_owned()
                } else {
                    "[]".to_owned()
                }
            }
            (_, Some(value)) => value.to_string(),
            (_, None) => String::new(),
        }
    }
}

impl Field {
    fn edited(&self) -> bool {
        self.draft != self.start
    }

    fn value(&self, language: Language) -> Result<Value, String> {
        if !self.draft.present {
            return Ok(Value::Null);
        }
        let text = &self.draft.text;
        let value = match &self.kind {
            Kind::Expression(..) if self.draft.expression => {
                if text.trim().is_empty() {
                    return Err(language.t("settings-enter-expression").to_owned());
                }
                return Ok(serde_json::json!({ "expr": text.trim() }));
            }
            Kind::Expression(literal, literal_schema) => {
                let value = parse_literal(literal, text, language)?;
                validate(literal_schema, &value, language)?;
                return Ok(value);
            }
            Kind::Secret if text.is_empty() => {
                return Ok(self.original.clone().unwrap_or(Value::Null));
            }
            Kind::Check => Value::Bool(text == "true"),
            Kind::Secret | Kind::Text => Value::String(text.clone()),
            Kind::Choice(_) => serde_json::from_str(text)
                .map_err(|_| language.t("settings-choose-value-from-list").to_owned())?,
            Kind::Integer | Kind::Number => parse_literal(&self.kind, text, language)?,
            Kind::Structured => serde_json::from_str(text).map_err(|error| {
                tr!(
                    language,
                    "settings-enter-valid-json",
                    error = error.to_string()
                )
            })?,
        };
        validate(&self.schema, &value, language)?;
        Ok(value)
    }

    /// The message id of a known field title; other fields show the title made from the key.
    fn title_id(&self) -> Option<&'static str> {
        Some(match self.pointer.as_str() {
            "/gain" => "settings-field-camera-gain",
            "/camera" | "/capture/camera" => "settings-field-camera",
            "/exposureS" | "/capture/exposureS" => "settings-field-exposure-s",
            "/capture" => "settings-field-capture",
            "/capture/binning" | "/binning" => "settings-field-capture-binning",
            "/type" => "settings-field-type",
            "/readoutMode" => "settings-field-default-readout",
            "/subframe" | "/capture/subframe" => "settings-field-subframe",
            "/save" => "settings-field-save",
            "/targetName" => "settings-field-target-name",
            "/target/raDeg" => "settings-field-target-ra-deg",
            "/target/decDeg" => "settings-field-target-dec-deg",
            "/target/epoch" => "settings-field-target-epoch",
            "/target" => "settings-field-target",
            "/count" => "settings-field-count",
            "/durationS" => "settings-field-duration-s",
            "/timeoutS" => "settings-field-timeout-s",
            "/maxWaitS" => "settings-field-max-wait-s",
            "/timeS" => "settings-field-time-s",
            "/hours" => "settings-field-hours",
            "/minutes" => "settings-field-minutes",
            "/seconds" => "settings-field-seconds",
            "/time" => "settings-field-time",
            "/mode" => "settings-field-mode",
            "/kind" => "settings-field-kind",
            "/deviceId" => "settings-field-device-id",
            "/profileId" => "settings-field-profile-id",
            "/reconnect" => "settings-field-reconnect",
            "/enabled" => "settings-field-enabled",
            "/channel" => "settings-field-channel",
            "/value" => "settings-field-value",
            "/expression" => "settings-field-expression",
            "/comparison" => "settings-field-comparison",
            "/initialPosition" => "settings-field-initial-position",
            "/delta" => "settings-field-delta",
            "/absolute" => "settings-field-absolute",
            "/targetC" => "settings-field-target-c",
            "/deltaC" => "settings-field-delta-c",
            "/usbLimit" => "settings-field-usb-limit",
            "/applyFocusOffset" => "settings-field-apply-focus-offset",
            "/slot" => "settings-field-slot",
            "/forceCalibration" => "settings-field-force-calibration",
            "/settle" => "settings-field-settle",
            "/settleSeconds" => "settings-field-settle-seconds",
            "/raOnly" => "settings-field-ra-only",
            "/sync" => "settings-field-sync",
            "/maxAttempts" => "settings-field-max-attempts",
            "/toleranceArcsec" => "settings-field-tolerance-arcsec",
            "/toleranceArcmin" => "settings-field-tolerance-arcmin",
            "/positionAngleDeg" => "settings-field-position-angle-deg",
            "/rotationToleranceDeg" => "settings-field-rotation-tolerance-deg",
            "/angleDeg" => "settings-field-angle-deg",
            "/altitudeDeg" | "/altAz/altDeg" => "settings-field-altitude-deg",
            "/azimuthDeg" | "/altAz/azDeg" => "settings-field-azimuth-deg",
            "/brightness" => "settings-field-brightness",
            "/minBrightness" => "settings-field-min-brightness",
            "/maxBrightness" => "settings-field-max-brightness",
            "/minExposureS" => "settings-field-min-exposure-s",
            "/maxExposureS" => "settings-field-max-exposure-s",
            "/keepPanelClosed" => "settings-field-keep-panel-closed",
            "/coverConfirmed" => "settings-field-cover-confirmed",
            "/dither" => "settings-field-dither-sky-flats",
            "/targetFraction" => "settings-field-target-fraction",
            "/toleranceFraction" => "settings-field-tolerance-fraction",
            "/options" => "settings-field-options",
            "/provider" => "settings-field-provider",
            "/templateId" => "settings-field-template-id",
            "/commandId" => "settings-field-command-id",
            _ => return None,
        })
    }

    /// The localized field title.
    fn title(&self, language: Language) -> &str {
        self.title_id()
            .filter(|_| !self.named)
            .map_or(self.title.as_str(), |id| language.t(id))
    }

    #[allow(clippy::too_many_lines, reason = "one arm per field kind")]
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        errors: &[(String, String)],
        language: Language,
        plain: bool,
    ) {
        let heading = ui.label(RichText::new(self.title(language)).strong());
        let heading_id = heading.id;
        // The daemon describes its fields in English. Beside a translated title that would be a
        // mix of languages; a plugin's own text is all there is, so it stays.
        let translated = !self.named && self.title_id().is_some();
        if !plain && !self.description.is_empty() && (!translated || language == Language::English)
        {
            heading.on_hover_text(&self.description);
        }
        let empty_is_absent =
            plain && matches!(self.kind, Kind::Text | Kind::Integer | Kind::Number);
        if matches!(self.kind, Kind::Secret) {
            self.show_secret(ui, palette, language);
        } else if self.nullable && !empty_is_absent {
            ui.checkbox(&mut self.draft.present, language.t("settings-set-value"));
        }
        ui.add_enabled_ui(self.draft.present || empty_is_absent, |ui| {
            match &self.kind {
                Kind::Secret => {}
                Kind::Check => {
                    let mut checked = self.draft.text == "true";
                    if ui
                        .add(Check::new(&mut checked, language.t("settings-enabled")))
                        .changed()
                    {
                        self.draft.text = checked.to_string();
                    }
                }
                Kind::Choice(options) => {
                    let selected = options
                        .iter()
                        .find(|value| value.to_string() == self.draft.text);
                    let choice =
                        |value: &Value| value.as_str().map_or_else(|| value.to_string(), label);
                    egui::ComboBox::from_id_salt("choice")
                        .selected_text(
                            selected.map_or_else(
                                || language.t("settings-choose-value").to_owned(),
                                choice,
                            ),
                        )
                        .show_ui(ui, |ui| {
                            for item in options {
                                ui.selectable_value(
                                    &mut self.draft.text,
                                    item.to_string(),
                                    choice(item),
                                );
                            }
                        })
                        .response
                        .labelled_by(heading_id);
                }
                Kind::Structured => {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.draft.text)
                            .code_editor()
                            .desired_rows(3),
                    )
                    .labelled_by(heading_id);
                }
                Kind::Expression(..) => {
                    ui.horizontal(|ui| {
                        let hint = if self.draft.expression {
                            language.t("settings-example-camera-temperaturec-2")
                        } else {
                            ""
                        };
                        let mut edit = crate::theme::components::input(
                            ui,
                            &mut self.draft.text,
                            crate::theme::components::FieldWidth::Default,
                            "",
                        )
                        .hint_text(hint);
                        if self.draft.expression {
                            edit = edit.code_editor();
                        }
                        ui.add(edit).labelled_by(heading_id);
                        ui.toggle_value(
                            &mut self.draft.expression,
                            language.t("settings-expression"),
                        )
                        .on_hover_text(
                            language.t("settings-evaluate-formula-when-item-runs-instead"),
                        );
                    });
                }
                Kind::Text | Kind::Integer | Kind::Number => {
                    ui.add(crate::theme::components::input(
                        ui,
                        &mut self.draft.text,
                        crate::theme::components::FieldWidth::Default,
                        "",
                    ))
                    .labelled_by(heading_id);
                }
            }
        });
        if plain && !self.description.is_empty() {
            ui.label(
                RichText::new(&self.description)
                    .small()
                    .color(palette.muted),
            );
        }
        if let Some(error) = errors.iter().find_map(|(pointer, message)| {
            (pointer == &self.pointer
                || pointer
                    .strip_prefix(&self.pointer)
                    .is_some_and(|tail| tail.starts_with('/')))
            .then_some(message)
        }) {
            status_text(ui, Severity::Danger, RichText::new(error).small());
        } else if self.edited()
            && let Err(error) = self.value(language)
        {
            status_text(ui, Severity::Danger, RichText::new(error).small());
        }
    }
}

impl Field {
    /// "Set / not set" status with a masked replace field and a clear button; the stored value
    /// is never shown (the daemon does not return it).
    fn show_secret(&mut self, ui: &mut egui::Ui, palette: Palette, language: Language) {
        ui.horizontal(|ui| {
            match (self.start.present, self.draft.present) {
                (_, false) if self.start.present => {
                    status_text(
                        ui,
                        Severity::Warning,
                        language.t("settings-will-be-cleared"),
                    );
                }
                (true, _) => {
                    ui.label(RichText::new(language.t("settings-set")).color(palette.accent));
                }
                (false, _) => {
                    ui.label(RichText::new(language.t("settings-not-set")).color(palette.muted));
                }
            }
            if self.start.present && self.draft.present && self.draft.text.is_empty() {
                if ui.button(language.t("settings-clear")).clicked() {
                    self.draft.present = false;
                }
            } else if self.start.present
                && !self.draft.present
                && ui.button(language.t("settings-keep")).clicked()
            {
                self.draft.present = true;
            }
        });
        let hint = if self.start.present {
            language.t("settings-new-value-replace-it")
        } else {
            language.t("settings-enter-value")
        };
        let edit = ui.add(
            crate::theme::components::input(
                ui,
                &mut self.draft.text,
                crate::theme::components::FieldWidth::Default,
                "",
            )
            .password(true)
            .hint_text(hint),
        );
        if edit.changed() {
            // Typing a replacement undoes a pending clear; erasing it again keeps the value.
            self.draft.present = !self.draft.text.is_empty() || self.start.present;
        }
    }
}

fn parse_literal(kind: &Kind, text: &str, language: Language) -> Result<Value, String> {
    match kind {
        Kind::Integer => text
            .trim()
            .parse::<i64>()
            .map(Value::from)
            .or_else(|_| text.trim().parse::<u64>().map(Value::from))
            .map_err(|_| language.t("settings-enter-whole-number").to_owned()),
        Kind::Number => {
            let decimal;
            let number = if language == Language::German && text.contains(',') {
                decimal = text.replace(',', ".");
                decimal.as_str()
            } else {
                text
            };
            number
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite())
                .map(Value::from)
                .ok_or_else(|| language.t("settings-enter-finite-number").to_owned())
        }
        _ => Ok(Value::String(text.to_owned())),
    }
}

pub(super) fn validate(schema: &Value, value: &Value, language: Language) -> Result<(), String> {
    let ty = &schema["type"];
    let type_options = ty
        .as_array()
        .map_or_else(|| vec![ty], |items| items.iter().collect());
    if !type_options.into_iter().any(|name| match name.as_str() {
        Some("boolean") => value.is_boolean(),
        Some("string") => value.is_string(),
        Some("integer") => value.as_i64().is_some() || value.as_u64().is_some(),
        Some("number") => value.is_number(),
        Some("array") => value.is_array(),
        Some("object") => value.is_object(),
        Some("null") => value.is_null(),
        _ => true,
    }) {
        return Err(tr!(
            language,
            "settings-expected-type",
            kind = ty.as_str().unwrap_or("other")
        ));
    }
    if schema["enum"]
        .as_array()
        .is_some_and(|options| !options.contains(value))
    {
        return Err(language.t("settings-choose-value-from-list").to_owned());
    }
    if let Some(value) = value.as_f64() {
        if let Some(min) = schema["minimum"].as_f64()
            && value < min
        {
            return Err(tr!(
                language,
                "settings-value-at-least",
                min = min.to_string()
            ));
        }
        if let Some(max) = schema["maximum"].as_f64()
            && value > max
        {
            return Err(tr!(
                language,
                "settings-value-at-most",
                max = max.to_string()
            ));
        }
        if let Some(min) = schema["exclusiveMinimum"].as_f64()
            && value <= min
        {
            return Err(tr!(language, "settings-value-above", min = min.to_string()));
        }
        if let Some(max) = schema["exclusiveMaximum"].as_f64()
            && value >= max
        {
            return Err(tr!(language, "settings-value-below", max = max.to_string()));
        }
    }
    if let Some(text) = value.as_str() {
        let size = text.chars().count() as u64;
        if let Some(min) = schema["minLength"].as_u64()
            && size < min
        {
            return Err(tr!(
                language,
                "settings-characters-at-least",
                min = min.to_string()
            ));
        }
        if let Some(max) = schema["maxLength"].as_u64()
            && size > max
        {
            return Err(tr!(
                language,
                "settings-characters-at-most",
                max = max.to_string()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_exposure_edit_limits_patch_to_the_selected_field() {
        use egui_kittest::{Harness, kittest::Queryable};
        let schema = json!({
            "properties":{"capture":{"type":"object","properties":{
                "exposureS":{"type":"number","exclusiveMinimum":0},
                "binning":{"type":"integer","minimum":1}
            },"required":["exposureS"]}},"required":["capture"]
        });
        let params = json!({"capture":{"exposureS":0.5,"binning":2}});
        let mut h = Harness::new_ui_state(
            |ui, form: &mut Form| {
                form.show(
                    ui,
                    crate::theme::Theme::Night.palette(),
                    &[],
                    Language::German,
                );
            },
            Form::for_params(&schema, &params),
        );
        h.run_steps(3);
        h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Belichtungszeit (s)")
            .click();
        h.run_steps(3);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.run_steps(2);
        h.event(egui::Event::Text("1,25".into()));
        h.run_steps(3);
        assert_eq!(
            h.state().changes(Language::German).unwrap(),
            json!({"capture":{"exposureS":1.25}})
        );
        h.state_mut().discard();
        assert_eq!(h.state().changes(Language::German).unwrap(), json!({}));
    }

    #[test]
    fn decimal_comma_is_local_to_german_numeric_literals() {
        let schema = json!({"properties":{"exposureS":{"type":"number","exclusiveMinimum":0}}});
        let mut form = Form::for_params(&schema, &json!({"exposureS":0.5}));
        for text in ["0,75", "0.75"] {
            field(&mut form, "/exposureS").draft.text = text.into();
            assert_eq!(
                form.changes(Language::German).unwrap(),
                json!({"exposureS":0.75})
            );
        }
        for text in ["0,7.5", "0,7,5", "NaN", "-0,1"] {
            field(&mut form, "/exposureS").draft.text = text.into();
            assert!(
                form.changes(Language::German)
                    .unwrap_err()
                    .starts_with("Belichtungszeit (s): Gib")
            );
        }
        field(&mut form, "/exposureS").draft.text = "0,75".into();
        assert!(form.changes(Language::English).is_err());
    }

    fn field<'a>(form: &'a mut Form, pointer: &str) -> &'a mut Field {
        form.fields
            .iter_mut()
            .find(|field| field.pointer == pointer)
            .unwrap()
    }

    #[test]
    fn exposure_precedes_optional_fields_with_its_unit_and_preserves_wire_names() {
        let schema = json!({"properties":{"binning":{"type":"integer"},"exposureS":{"type":"number"},"camera":{"type":"string"}},"required":["exposureS"]});
        let form = Form::for_params(&schema, &json!({"exposureS":0.5}));
        let first = form.fields.first().unwrap();
        assert_eq!(first.pointer, "/exposureS");
        assert_eq!(first.title(Language::German), "Belichtungszeit (s)");
        assert_eq!(first.title(Language::English), "Exposure (s)");
        assert!(!form.dirty());
    }

    #[test]
    fn the_author_of_a_plugin_decides_the_order() {
        let text = json!({"type": "string"});
        let schema = json!({
            "properties": {"a": text, "b": text, "c": text, "d": {
                "type": "object", "properties": {"x": text, "y": text},
                "required": ["x", "y"], "x-ferrosky-order": ["y", "x"]
            }},
            "required": ["a", "d"],
            "x-ferrosky-order": ["c", "d", "a"]
        });
        let form = Form::for_params(&schema, &json!({}));
        let order: Vec<_> = form.fields.iter().map(|f| f.pointer.as_str()).collect();
        assert_eq!(order, ["/c", "/d/y", "/d/x", "/a", "/b"]);
    }

    #[test]
    fn references_nullable_fields_and_ranges_generate_narrow_patches() {
        let schema = json!({
            "properties": {
                "camera": {"oneOf": [{"$ref": "#/$defs/Camera", "description": "Camera settings"}]}
            },
            "$defs": {
                "Camera": {"type": "object", "properties": {
                    "binning": {"type": "integer", "minimum": 1, "maximum": 16},
                    "gain": {"oneOf": [{"type": "null"}, {"type": "number", "minimum": 0.0}]},
                    "auto": {"type": "boolean", "readOnly": true}
                }}
            }
        });
        let document = json!({"camera": {"binning": 2, "gain": 20.0, "auto": true}});
        let mut form = Form::for_params(&schema, &document);
        assert_eq!(form.fields.len(), 2);
        assert!(!form.dirty());
        field(&mut form, "/camera/binning").draft.text = "20".to_owned();
        assert!(
            form.changes(Language::English)
                .unwrap_err()
                .contains("at most 16")
        );
        field(&mut form, "/camera/binning").draft.text = "4".to_owned();
        field(&mut form, "/camera/gain").draft.present = false;
        assert_eq!(
            form.changes(Language::English).unwrap(),
            json!({"camera": {"binning": 4, "gain": null}})
        );
        form.discard();
        assert_eq!(form.changes(Language::English).unwrap(), json!({}));
    }

    #[test]
    fn secrets_show_status_and_patch_only_on_replace_or_clear() {
        let secret = json!({"x-ferrosky-secret": true, "oneOf": [
            {"type": "string", "writeOnly": true},
            {"type": "object", "readOnly": true, "properties": {"set": {"type": "boolean"}}}
        ]});
        let schema = json!({
            "properties": {"webWeather": {"oneOf": [{"type": "null"}, {"$ref": "#/$defs/Web"}]}},
            "$defs": {"Web": {"type": "object", "properties": {
                "apiKey": secret, "otherKey": secret, "pollIntervalS": {"type": "number"}
            }}}
        });
        let document = json!({"webWeather": {
            "apiKey": {"set": true}, "otherKey": {"set": false}, "pollIntervalS": 600.0
        }});
        let mut form = Form::for_params(&schema, &document);
        assert_eq!(form.fields.len(), 3);
        assert!(field(&mut form, "/webWeather/apiKey").start.present);
        assert!(!field(&mut form, "/webWeather/otherKey").start.present);
        assert_eq!(field(&mut form, "/webWeather/apiKey").draft.text, "");
        assert_eq!(form.changes(Language::English).unwrap(), json!({}));
        field(&mut form, "/webWeather/apiKey").draft.present = false;
        let other = field(&mut form, "/webWeather/otherKey");
        other.draft.text = "new-key".to_owned();
        other.draft.present = true;
        assert_eq!(
            form.changes(Language::English).unwrap(),
            json!({"webWeather": {"apiKey": null, "otherKey": "new-key"}})
        );
        // An absent optional section still gets one field per member.
        let mut empty = Form::for_params(&schema, &json!({}));
        assert!(!field(&mut empty, "/webWeather/apiKey").start.present);
        assert_eq!(empty.fields.len(), 3);
    }
}
