// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What only the driver of a device knows, in Advanced mode: `GET /devices/{kind}/properties`.
//! What can be changed has a control and takes effect at once, the rest is a list of values.

use crate::i18n::tr;
use crate::settings_panel::{choose, labelled};
use crate::theme::{
    self,
    components::{
        Button, Check, FieldWidth, Severity, focus_ring, input, parse_number, status_text,
    },
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{DeviceKindDto as Kind, DevicePropertyDto, PropertyTypeDto as Type};
use serde_json::{Map, Value};

/// A request to the driver, to perform on the application runtime.
pub(in crate::app) struct Request {
    kind: Kind,
    /// What to change; `None` reads.
    change: Option<(String, Value)>,
}

impl Request {
    /// Read or change the properties off the UI thread.
    pub(super) async fn execute(
        self,
        client: &Client,
    ) -> (Kind, Result<Vec<DevicePropertyDto>, String>) {
        let result = match self.change {
            None => client.device_properties(self.kind).await,
            Some(change) => {
                client
                    .patch_device_properties(self.kind, &Map::from_iter([change]))
                    .await
            }
        };
        let result = result
            .map(|page| page.items)
            .map_err(|error| crate::i18n::client_error_text(&error));
        (self.kind, result)
    }
}

/// The properties of one slot.
#[derive(Default)]
pub(super) struct Properties {
    kind: Option<Kind>,
    items: Vec<DevicePropertyDto>,
    /// Asked for since the slot was shown.
    asked: bool,
    /// A request is out.
    waiting: bool,
    error: Option<String>,
    /// The text being typed and the name of its property.
    draft: Option<(String, String)>,
    /// The property whose typed value cannot be sent, and why.
    refused: Option<(String, String)>,
}

impl Properties {
    /// A reply arrived; replies for a slot that is no longer shown are dropped.
    pub(super) fn apply(&mut self, kind: Kind, result: Result<Vec<DevicePropertyDto>, String>) {
        if self.kind != Some(kind) {
            return;
        }
        self.waiting = false;
        self.error = None;
        match result {
            Ok(items) => self.items = items,
            Err(error) => self.error = Some(error),
        }
    }

    /// Draw the section, which is missing when the driver has nothing to add. Returns what to ask
    /// the driver.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        language: Language,
    ) -> Option<Request> {
        if self.kind != Some(kind) {
            *self = Self {
                kind: Some(kind),
                ..Self::default()
            };
        }
        let mut read = !std::mem::replace(&mut self.asked, true);
        let mut change = None;
        if !self.items.is_empty() || self.error.is_some() {
            ui.add_space(theme::space(ui).inline);
            egui::CollapsingHeader::new(language.t("rig-driver-properties"))
                .id_salt(("rig-driver-properties", kind.path()))
                .show_unindented(ui, |ui| {
                    if let Some(error) = &self.error {
                        status_text(ui, Severity::Danger, error);
                    }
                    ui.add_enabled_ui(!self.waiting, |ui| {
                        change = self.controls(ui, language);
                    });
                    self.values(ui, language);
                    read |= ui
                        .add_enabled(
                            !self.waiting,
                            Button::quiet(language.t("rig-properties-refresh")),
                        )
                        .clicked();
                });
        }
        (read || change.is_some()).then(|| {
            self.waiting = true;
            Request { kind, change }
        })
    }

    /// What can be changed.
    fn controls(&mut self, ui: &mut egui::Ui, language: Language) -> Option<(String, Value)> {
        let mut change = None;
        let mut first = true;
        for item in self.items.iter().filter(|item| item.writable) {
            if !std::mem::take(&mut first) {
                ui.separator();
            }
            let value = ui
                .push_id(&item.name, |ui| {
                    let value = control(ui, item, &mut self.draft, &mut self.refused, language);
                    if let Some((_, why)) =
                        self.refused.as_ref().filter(|(name, _)| *name == item.name)
                    {
                        status_text(ui, Severity::Danger, why);
                    }
                    value
                })
                .inner;
            if let Some(value) = value {
                self.refused = None;
                change = Some((item.name.clone(), value));
            }
        }
        change
    }

    /// What can only be read.
    fn values(&self, ui: &mut egui::Ui, language: Language) {
        let mut fixed = self.items.iter().filter(|item| !item.writable).peekable();
        if fixed.peek().is_none() {
            return;
        }
        let tokens = theme::tokens(ui.ctx());
        ui.add_space(tokens.space.inline);
        egui::Grid::new("rig-properties-grid")
            .num_columns(2)
            .spacing([tokens.space.stack, tokens.space.inline])
            .show(ui, |ui| {
                for item in fixed {
                    let name = egui::RichText::new(&item.label).color(tokens.color.ink_muted);
                    ui.add(egui::Label::new(name).wrap());
                    ui.add(egui::Label::new(value_text(item, language)).wrap());
                    ui.end_row();
                }
            });
    }
}

/// The control of one writable property. Returns the new value.
fn control(
    ui: &mut egui::Ui,
    item: &DevicePropertyDto,
    draft: &mut Option<(String, String)>,
    refused: &mut Option<(String, String)>,
    language: Language,
) -> Option<Value> {
    if item.type_ == Type::Boolean {
        let mut on = item.value == true;
        return ui
            .add(Check::new(&mut on, &item.label))
            .changed()
            .then(|| on.into());
    }
    if let Some(choices) = item.choices.as_ref().filter(|choices| !choices.is_empty()) {
        let options: Vec<(Value, &str)> = choices
            .iter()
            .map(|choice| (choice.clone(), choice.as_str().unwrap_or("?")))
            .collect();
        return labelled(ui, &item.label, None, |ui, label| {
            choose(ui, &item.name, &options, &item.value, label)
        });
    }
    let numeric = matches!(item.type_, Type::Integer | Type::Number);
    let range = match (item.min, item.max) {
        (Some(min), Some(max)) if numeric && min < max => Some(format!(
            "{} - {}",
            number(min, language),
            number(max, language)
        )),
        _ => None,
    };
    let stored = match &item.value {
        Value::Number(value) => value
            .as_f64()
            .map_or_else(|| value.to_string(), |value| number(value, language)),
        Value::String(text) => text.clone(),
        _ => String::new(),
    };
    labelled(ui, &item.label, range.as_deref(), |ui, label| {
        if let Some(unit) = item.unit.as_deref().filter(|unit| !unit.is_empty()) {
            ui.label(unit);
        }
        let mut text = draft
            .as_ref()
            .filter(|(name, _)| *name == item.name)
            .map_or_else(|| stored.clone(), |(_, text)| text.clone());
        let width = if numeric {
            FieldWidth::Narrow
        } else {
            FieldWidth::Default
        };
        let response = ui.add(input(ui, &mut text, width, ""));
        let response = match label {
            Some(label) => response.labelled_by(label),
            None => response,
        };
        focus_ring(ui, &response);
        if response.changed() {
            *draft = Some((item.name.clone(), text.clone()));
            *refused = None;
        }
        if !response.lost_focus() {
            return None;
        }
        if text == stored || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            (*draft, *refused) = (None, None);
            return None;
        }
        if !numeric {
            *draft = None;
            return Some(text.into());
        }
        // The text stays in the field until it is a value the driver takes.
        let value = match typed(item, &text, range.as_deref(), language) {
            Ok(value) => value,
            Err(why) => {
                *refused = Some((item.name.clone(), why));
                return None;
            }
        };
        *draft = None;
        if item.type_ == Type::Integer {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a whole number after rounding"
            )]
            return Some((value.round() as i64).into());
        }
        Some(value.into())
    })
}

/// The typed number, or why the driver would not take it.
fn typed(
    item: &DevicePropertyDto,
    text: &str,
    range: Option<&str>,
    language: Language,
) -> Result<f64, String> {
    let value =
        parse_number(text).ok_or_else(|| language.t("settings-enter-finite-number").to_owned())?;
    let low = item.min.is_some_and(|min| value < min);
    let high = item.max.is_some_and(|max| value > max);
    match range {
        _ if !low && !high => Ok(value),
        Some(range) => Err(tr!(language, "rig-property-range", range = range)),
        None if low => Ok(item.min.unwrap_or(value)),
        None => Ok(item.max.unwrap_or(value)),
    }
}

/// A number without needless decimals.
fn number(value: f64, language: Language) -> String {
    let text = format!("{}", (value * 1e6).round() / 1e6);
    match language {
        Language::German => text.replace('.', ","),
        Language::English => text,
    }
}

/// The value with its unit.
fn value_text(item: &DevicePropertyDto, language: Language) -> String {
    let value = match &item.value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => language.t("rig-property-yes").to_owned(),
        Value::Bool(false) => language.t("rig-property-no").to_owned(),
        Value::Null => "-".to_owned(),
        Value::Number(value) => value
            .as_f64()
            .map_or_else(|| value.to_string(), |value| number(value, language)),
        other => other.to_string(),
    };
    match &item.unit {
        Some(unit) if !unit.is_empty() => format!("{value} {unit}"),
        _ => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(value: Value, unit: Option<&str>) -> DevicePropertyDto {
        DevicePropertyDto {
            name: "gain".into(),
            label: "Gain".into(),
            type_: Type::Number,
            value,
            writable: true,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: unit.map(str::to_owned),
        }
    }

    #[test]
    fn values_show_with_their_unit_and_words_for_booleans() {
        let l = Language::English;
        assert_eq!(value_text(&item(json!(120), Some("%")), l), "120 %");
        assert_eq!(value_text(&item(json!("fast"), None), l), "fast");
        assert_eq!(value_text(&item(json!(true), None), l), "Yes");
        assert_eq!(value_text(&item(Value::Null, None), l), "-");
        assert_eq!(value_text(&item(json!(0.5), None), Language::German), "0,5");
    }

    #[test]
    fn a_number_the_driver_cannot_take_is_refused_with_the_range() {
        let l = Language::English;
        let mut gain = item(json!(50), None);
        (gain.min, gain.max) = (Some(0.0), Some(100.0));
        assert_eq!(typed(&gain, "70", Some("0 - 100"), l), Ok(70.0));
        assert!(
            typed(&gain, "101", Some("0 - 100"), l)
                .unwrap_err()
                .contains("0 - 100")
        );
        assert!(typed(&gain, "much", Some("0 - 100"), l).is_err());
    }

    #[test]
    fn a_reply_for_another_slot_is_dropped_and_a_refusal_keeps_the_values() {
        let mut properties = Properties {
            kind: Some(Kind::Camera),
            waiting: true,
            ..Properties::default()
        };
        properties.apply(Kind::Focuser, Ok(Vec::new()));
        assert!(properties.waiting);
        properties.apply(Kind::Camera, Ok(vec![item(json!(1), None)]));
        assert!(!properties.waiting);
        properties.apply(Kind::Camera, Err("busy".into()));
        assert_eq!(properties.items.len(), 1);
        assert_eq!(properties.error.as_deref(), Some("busy"));
    }
}
