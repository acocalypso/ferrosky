// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Advanced-only "Driver properties" section of a device page: what the daemon exposes at
//! `GET /devices/{kind}/properties`, read-only. Changing a value stays on the API
//! (`PATCH /devices/{kind}/properties`) until a schema form is designed.

use crate::theme::{
    self,
    components::{Button, Severity, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{DeviceKindDto as Kind, DevicePropertyDto};

/// What is known about the properties of the shown device.
#[derive(Default)]
pub(super) enum Load {
    /// Not asked for yet.
    #[default]
    Idle,
    /// The request is out.
    Loading,
    /// The driver's properties.
    Ready(Vec<DevicePropertyDto>),
    /// The request failed.
    Failed(String),
}

/// The properties of one slot.
#[derive(Default)]
pub(super) struct Properties {
    kind: Option<Kind>,
    load: Load,
}

impl Properties {
    /// A reply arrived; replies for a slot that is no longer shown are dropped.
    pub(super) fn apply(&mut self, kind: Kind, result: Result<Vec<DevicePropertyDto>, String>) {
        if self.kind == Some(kind) {
            self.load = match result {
                Ok(items) => Load::Ready(items),
                Err(error) => Load::Failed(error),
            };
        }
    }

    /// Draw the collapsed section; returns the slot to read when the user opened it or pressed
    /// Refresh.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        language: Language,
    ) -> Option<Kind> {
        if self.kind != Some(kind) {
            *self = Self {
                kind: Some(kind),
                load: Load::Idle,
            };
        }
        let mut fetch = false;
        let header = egui::CollapsingHeader::new(language.t("rig-driver-properties"))
            .id_salt(("rig-driver-properties", kind.path()))
            .default_open(false)
            .show(ui, |ui| {
                self.body(ui, language, &mut fetch);
            });
        if header.header_response.clicked() && matches!(self.load, Load::Idle) {
            fetch = true;
        }
        if header.fully_open() && matches!(self.load, Load::Idle) {
            fetch = true;
        }
        if fetch {
            self.load = Load::Loading;
            return Some(kind);
        }
        None
    }

    fn body(&self, ui: &mut egui::Ui, language: Language, fetch: &mut bool) {
        let tokens = theme::tokens(ui.ctx());
        match &self.load {
            Load::Idle | Load::Loading => {
                ui.weak(language.t("rig-properties-loading"));
            }
            Load::Failed(error) => {
                status_text(ui, Severity::Danger, error);
            }
            Load::Ready(items) if items.is_empty() => {
                ui.weak(language.t("rig-properties-none"));
            }
            Load::Ready(items) => {
                ui.weak(language.t("rig-properties-read-only"));
                egui::Grid::new("rig-properties-grid")
                    .num_columns(3)
                    .spacing([tokens.space.stack, tokens.space.inline])
                    .show(ui, |ui| {
                        for item in items {
                            ui.label(&item.label);
                            ui.label(egui::RichText::new(value_text(item, language)).monospace());
                            ui.weak(if item.writable {
                                language.t("rig-property-writable")
                            } else {
                                language.t("rig-property-locked")
                            });
                            ui.end_row();
                        }
                    });
            }
        }
        if !matches!(self.load, Load::Loading)
            && ui
                .add(Button::secondary(language.t("rig-properties-refresh")))
                .clicked()
        {
            *fetch = true;
        }
    }
}

/// The value with its unit.
fn value_text(item: &DevicePropertyDto, language: Language) -> String {
    let value = match &item.value {
        serde_json::Value::String(text) => text.clone(),
        serde_json::Value::Bool(true) => language.t("rig-property-yes").to_owned(),
        serde_json::Value::Bool(false) => language.t("rig-property-no").to_owned(),
        serde_json::Value::Null => "-".to_owned(),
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
    use ferrosky_proto::PropertyTypeDto;

    fn item(value: serde_json::Value, unit: Option<&str>) -> DevicePropertyDto {
        DevicePropertyDto {
            name: "gain".into(),
            label: "Gain".into(),
            type_: PropertyTypeDto::Number,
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
        assert_eq!(
            value_text(&item(serde_json::json!(120), Some("%")), l),
            "120 %"
        );
        assert_eq!(
            value_text(&item(serde_json::json!("fast"), None), l),
            "fast"
        );
        assert_eq!(value_text(&item(serde_json::json!(true), None), l), "Yes");
        assert_eq!(value_text(&item(serde_json::Value::Null, None), l), "-");
    }

    #[test]
    fn a_reply_for_another_slot_is_dropped() {
        let mut properties = Properties {
            kind: Some(Kind::Camera),
            load: Load::Loading,
        };
        properties.apply(Kind::Focuser, Ok(Vec::new()));
        assert!(matches!(properties.load, Load::Loading));
        properties.apply(Kind::Camera, Ok(Vec::new()));
        assert!(matches!(properties.load, Load::Ready(_)));
    }
}
