// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Direct Alpaca servers for the current equipment profile.

use crate::i18n::tr;
use crate::theme::components::{FieldWidth, input};
use crate::ui_preferences::Language;
use eframe::egui::{self, Button, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{AlpacaHosts, DeviceKindDto as Kind};

/// Where the servers are shown.
#[derive(Clone, Copy)]
enum Place<'a> {
    /// Under "Add another device", with the Alpaca devices that the search found.
    Servers(&'a [String]),
    /// On the page of a device, whose chooser lists what was found.
    Device(Kind),
}

enum Action {
    Load,
    Save(AlpacaHosts),
}

pub(super) struct Request {
    generation: u64,
    action: Action,
}

pub(super) struct Update {
    generation: u64,
    saved: bool,
    result: Result<AlpacaHosts, String>,
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        let saved = matches!(self.action, Action::Save(_));
        let result = match self.action {
            Action::Load => client.alpaca_hosts().await,
            Action::Save(hosts) => client.set_alpaca_hosts(&hosts).await,
        };
        Update {
            generation: self.generation,
            saved,
            result: result.map_err(|error| {
                error
                    .problem()
                    .map_or_else(|| error.to_string(), crate::i18n::refusal_text)
            }),
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    hosts: Option<AlpacaHosts>,
    draft: String,
    /// Number of the device on the server. Empty: every device that the server lists.
    number: String,
    error: Option<String>,
    loading: bool,
    generation: u64,
    /// The last removed entry and its position, for Undo.
    removed: Option<(usize, String)>,
}

impl Panel {
    pub(super) fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    /// Returns whether the servers changed, so that their devices have to be searched for.
    pub(super) fn apply(&mut self, update: Update) -> bool {
        if self.generation != update.generation {
            return false;
        }
        self.loading = false;
        match update.result {
            Ok(hosts) => {
                self.hosts = Some(hosts);
                self.error = None;
                if update.saved {
                    self.draft.clear();
                    self.number.clear();
                }
                update.saved
            }
            Err(error) => {
                self.error = Some(error);
                self.removed = None;
                false
            }
        }
    }

    /// `discovered` lists Alpaca devices the daemon found on its own in the last scan.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        discovered: &[String],
        language: Language,
    ) -> Option<Request> {
        let heading = language.t("equipment-alpaca-servers");
        self.section(ui, heading, enabled, Place::Servers(discovered), language)
    }

    /// The same servers on the page of a device that the search does not find.
    pub(super) fn show_on_device(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        kind: Kind,
        language: Language,
    ) -> Option<Request> {
        let heading = language.t("equipment-alpaca-not-found");
        self.section(ui, heading, enabled, Place::Device(kind), language)
    }

    fn section(
        &mut self,
        ui: &mut egui::Ui,
        heading: &str,
        enabled: bool,
        place: Place<'_>,
        language: Language,
    ) -> Option<Request> {
        let action = egui::CollapsingHeader::new(heading)
            .show(ui, |ui| self.contents(ui, enabled, place, language))
            .body_returned
            .flatten()?;
        self.loading = true;
        Some(Request {
            generation: self.generation,
            action,
        })
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        place: Place<'_>,
        language: Language,
    ) -> Option<Action> {
        let enabled = enabled && !self.loading;
        if enabled && self.hosts.is_none() && self.error.is_none() {
            return Some(Action::Load);
        }
        if let Place::Servers(discovered) = place {
            ui.label(RichText::new(language.t("equipment-alpaca-found-automatically")).strong());
            if discovered.is_empty() {
                ui.weak(language.t("equipment-alpaca-none-found"));
            } else {
                for name in discovered {
                    ui.label(name);
                }
            }
            ui.add_space(crate::theme::space(ui).stack);
            ui.label(RichText::new(language.t("equipment-alpaca-add-server")).strong());
        }
        if self.loading {
            ui.spinner();
        }
        if let Some(error) = &self.error {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Danger,
                error,
            );
        }
        // Next to "Rescan" a second button of that kind would only confuse.
        if (matches!(place, Place::Servers(_)) || self.error.is_some())
            && ui
                .add_enabled(enabled, Button::new(language.t("equipment-reload")))
                .clicked()
        {
            return Some(Action::Load);
        }
        self.hosts.as_ref()?;
        if let Some(action) = self.undo_line(ui, enabled, language) {
            return Some(action);
        }
        let hosts = self.hosts.as_ref()?;
        let mut remove = None;
        if hosts.urls.is_empty() {
            ui.weak(language.t("equipment-alpaca-no-servers"));
        }
        for (index, url) in hosts.urls.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(url);
                if ui
                    .push_id(index, |ui| {
                        ui.add_enabled(enabled, Button::new(language.t("equipment-alpaca-remove")))
                    })
                    .inner
                    .clicked()
                {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            let mut updated = hosts.clone();
            let url = updated.urls.remove(index);
            self.removed = Some((index, url));
            return Some(Action::Save(updated));
        }
        let url = self.entry(ui, enabled, place, language)?;
        let mut updated = self.hosts.clone()?;
        updated.urls.push(url);
        self.removed = None;
        Some(Action::Save(updated))
    }

    /// The fields for a new server. Returns its address when the user adds it.
    fn entry(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        place: Place<'_>,
        language: Language,
    ) -> Option<String> {
        let class = match place {
            Place::Servers(_) => None,
            Place::Device(kind) => alpaca_class(kind),
        };
        let mut left = false;
        let mut add = false;
        ui.horizontal(|ui| {
            let label = ui.label(language.t("equipment-alpaca-server-address"));
            left |= ui
                .add_enabled(
                    enabled,
                    input(
                        ui,
                        &mut self.draft,
                        FieldWidth::Default,
                        language.t("equipment-alpaca-address-hint"),
                    ),
                )
                .labelled_by(label.id)
                .lost_focus();
            if class.is_none() {
                add = self.add_button(ui, enabled, class, language);
            }
        });
        // A line of its own: in a narrow window the field would leave its label.
        if class.is_some() {
            ui.horizontal(|ui| {
                let label = ui.label(language.t("equipment-alpaca-device-number"));
                left |= ui
                    .add_enabled(
                        enabled,
                        input(
                            ui,
                            &mut self.number,
                            FieldWidth::Narrow,
                            language.t("equipment-alpaca-device-number-hint"),
                        ),
                    )
                    .labelled_by(label.id)
                    .lost_focus();
                self.number.retain(|letter| letter.is_ascii_digit());
                add = self.add_button(ui, enabled, class, language);
            });
        }
        add |= enabled && left && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if class.is_some() {
            ui.weak(language.t("equipment-alpaca-device-number-help"));
        }
        add.then(|| address(&self.draft, class, &self.number))
            .flatten()
    }

    fn add_button(
        &self,
        ui: &mut egui::Ui,
        enabled: bool,
        class: Option<&str>,
        language: Language,
    ) -> bool {
        let ready = enabled && address(&self.draft, class, &self.number).is_some();
        ui.add_enabled(ready, Button::new(language.t("equipment-alpaca-add")))
            .clicked()
    }

    /// "Removed X. Undo" after a removal, until the next change.
    fn undo_line(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        language: Language,
    ) -> Option<Action> {
        let (index, url) = self.removed.clone()?;
        let hosts = self.hosts.as_ref()?;
        let mut undo = false;
        let mut dismiss = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(tr!(
                language,
                "equipment-alpaca-removed",
                url = url.as_str()
            ));
            undo = ui
                .add_enabled(enabled, Button::new(language.t("equipment-alpaca-undo")))
                .clicked();
            dismiss = ui.button(language.t("equipment-alpaca-dismiss")).clicked();
        });
        if dismiss {
            self.removed = None;
        }
        if !undo {
            return None;
        }
        self.removed = None;
        let mut updated = hosts.clone();
        if !updated.urls.contains(&url) {
            updated.urls.insert(index.min(updated.urls.len()), url);
        }
        Some(Action::Save(updated))
    }
}

/// The class of `kind` in the address of an Alpaca device.
fn alpaca_class(kind: Kind) -> Option<&'static str> {
    Some(match kind {
        Kind::Camera | Kind::GuideCamera => "camera",
        Kind::Mount => "telescope",
        Kind::Focuser => "focuser",
        Kind::FilterWheel => "filterwheel",
        Kind::Rotator => "rotator",
        Kind::Dome => "dome",
        Kind::FlatDevice => "covercalibrator",
        Kind::SafetyMonitor => "safetymonitor",
        Kind::Switch => "switch",
        Kind::Weather => "observingconditions",
        Kind::Guider => return None,
    })
}

/// The address to store: the server, or with a number only this device of it.
fn address(server: &str, class: Option<&str>, number: &str) -> Option<String> {
    let server = server.trim();
    if server.is_empty() {
        return None;
    }
    match class {
        Some(class) if !number.is_empty() => {
            let number: u32 = number.parse().ok()?;
            let server = server.trim_end_matches('/');
            Some(format!("{server}/api/v1/{class}/{number}"))
        }
        _ => Some(server.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_makes_the_address_of_one_device() {
        let server = "192.168.1.20:11111";
        let mount = alpaca_class(Kind::Mount);
        for (input, class, number, stored) in [
            (server, mount, "", Some("192.168.1.20:11111")),
            (
                " 192.168.1.20:11111/ ",
                mount,
                "1",
                Some("192.168.1.20:11111/api/v1/telescope/1"),
            ),
            (
                server,
                mount,
                "0",
                Some("192.168.1.20:11111/api/v1/telescope/0"),
            ),
            (server, None, "1", Some("192.168.1.20:11111")),
            (server, mount, "99999999999", None),
            ("  ", mount, "1", None),
        ] {
            assert_eq!(
                address(input, class, number).as_deref(),
                stored,
                "{input} {number}"
            );
        }
    }
}
