// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Rig switch card.

use std::collections::BTreeMap;

use super::device_card;
use crate::i18n::tr;
use crate::theme::components::{Button, Field, FieldWidth, Readout};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{SwitchChannelDto, SwitchStateDto, SwitchValueRequest};

/// Draft values kept by device and stable channel ID.
#[derive(Default)]
pub(super) struct Panel {
    device_id: Option<String>,
    drafts: BTreeMap<String, f64>,
}

/// Set a specific writable switch channel.
#[derive(Debug, PartialEq)]
pub(super) struct Request {
    id: String,
    value: f64,
}

impl Request {
    /// Apply the setting to the stable channel ID reported by the daemon.
    pub(super) async fn execute(self, client: &Client) -> Result<(), String> {
        client
            .switch_channel(&self.id, &SwitchValueRequest { value: self.value })
            .await
            .map(|_| ())
            .map_err(|e| crate::i18n::client_error_text(&e))
    }
}

impl Panel {
    /// Draw channel values and controls for writable channels.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&SwitchStateDto>,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        let device_id =
            state.and_then(|state| state.device.as_ref().map(|device| device.id.as_str()));
        if self.device_id.as_deref() != device_id {
            self.device_id = device_id.map(str::to_owned);
            self.drafts.clear();
        }
        device_card(ui, state, language, |ui, _, status| {
            if status.channels.is_empty() {
                ui.label(language.t("devices-no-switch-channels-reported"));
            }
            self.drafts
                .retain(|id, _| status.channels.iter().any(|channel| channel.id == *id));
            let mut action = None;
            for channel in &status.channels {
                let selected = ui
                    .push_id(&channel.id, |ui| {
                        self.channel(ui, channel, language, enabled)
                    })
                    .inner;
                action = action.or(selected);
            }
            action
        })
        .flatten()
    }

    fn channel(
        &mut self,
        ui: &mut egui::Ui,
        channel: &SwitchChannelDto,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        let valid_range =
            channel.min.is_finite() && channel.max.is_finite() && channel.min < channel.max;
        let label = format!("{} ({})", channel.name, channel.id);
        let value = language.decimal(channel.value, 3);
        let clicked = ui
            .horizontal_wrapped(|ui| {
                ui.add(
                    Readout::new(&label, &value).unit(channel.unit.as_deref().unwrap_or_default()),
                );
                if !channel.writable {
                    return None;
                }
                if !valid_range {
                    ui.label(language.t("devices-channel-range-unavailable"));
                    return None;
                }
                let mut draft = self
                    .drafts
                    .get(&channel.id)
                    .copied()
                    .unwrap_or(channel.value);
                draft = draft.clamp(channel.min, channel.max);
                ui.add_enabled_ui(enabled, |ui| {
                    let input = Field::new(language.t("devices-new-value"))
                        .width(FieldWidth::Narrow)
                        .number(ui, &mut draft, channel.min..=channel.max, None);
                    if input.changed() {
                        self.drafts.insert(channel.id.clone(), draft);
                    }
                    let name = tr!(
                        language,
                        "devices-set-switch-channel",
                        name = channel.name.as_str(),
                        id = channel.id.as_str()
                    );
                    let change = (channel.min..=channel.max).contains(&draft)
                        && draft.total_cmp(&channel.value).is_ne();
                    ui.add_enabled(
                        change,
                        Button::secondary(language.t("devices-set-switch-value"))
                            .accessible_name(name),
                    )
                    .clicked()
                    .then(|| Request {
                        id: channel.id.clone(),
                        value: draft,
                    })
                })
                .inner
            })
            .inner;
        if clicked.is_some() {
            self.drafts.remove(&channel.id);
        }
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::RunCtx;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};

    fn channel(id: &str, writable: bool) -> SwitchChannelDto {
        SwitchChannelDto {
            id: id.into(),
            name: "Accessory".into(),
            description: String::new(),
            value: 1.0,
            min: 0.0,
            max: 1.0,
            step: Some(1.0),
            unit: None,
            writable,
        }
    }

    #[test]
    fn applies_draft_using_stable_id_and_keeps_read_only_channel_read_only() {
        let output = channel("power", true);
        let input = channel("voltage", false);
        let mut panel = Panel::default();
        panel.drafts.insert(output.id.clone(), 0.0);
        let mut styled = false;
        let mut harness = Harness::new_ui_state(
            move |ui, action| {
                if !styled {
                    Theme::Dark.apply(ui.ctx());
                    styled = true;
                    ui.ctx().request_repaint();
                    return;
                }
                if let Some(request) = panel.channel(ui, &output, Language::English, true) {
                    *action = Some(request);
                }
                assert!(panel.channel(ui, &input, Language::English, true).is_none());
            },
            None::<Request>,
        );
        harness.run();
        assert!(harness.query_by_label("Set Accessory (voltage)").is_none());
        harness.get_by_label("Set Accessory (power)").click();
        harness.run();
        assert_eq!(
            *harness.state(),
            Some(Request {
                id: "power".into(),
                value: 0.0
            })
        );
    }

    #[test]
    fn fresh_telemetry_does_not_create_an_unrequested_draft() {
        let mut panel = Panel::default();
        let mut output = channel("power", true);
        let ctx = egui::Context::default();
        Theme::Dark.apply(&ctx);
        for value in [1.0, 0.0] {
            output.value = value;
            let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    assert!(
                        panel
                            .channel(ui, &output, Language::English, true)
                            .is_none()
                    );
                });
            });
        }
        assert!(panel.drafts.is_empty());
    }
}
