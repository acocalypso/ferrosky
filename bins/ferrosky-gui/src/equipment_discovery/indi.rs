// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The INDI server and the search for the right driver.

use std::collections::BTreeMap;

use eframe::egui::{self, Button};
use ferrosky_proto::platform::SerialPortDto;
use ferrosky_proto::{IndiDriverDto, IndiServerConfigDto, IndiServerDto, IndiServerMode};

use super::Command;
use crate::i18n::tr;
use crate::theme;
use crate::theme::components::{FieldWidth, Severity, input, number_drag, status_text};
use crate::ui_preferences::Language;

/// Most hits the driver search shows at once.
const SHOWN: usize = 20;
/// Families whose drivers talk USB on their own and never ask for a serial port.
const WITHOUT_PORT: [&str; 3] = ["CCDs", "Detectors", "Agent"];

/// What one load of the panel reads.
pub(super) struct Loaded {
    pub(super) status: IndiServerDto,
    pub(super) drivers: Vec<IndiDriverDto>,
    pub(super) ports: Vec<SerialPortDto>,
}

#[derive(Default)]
pub(super) struct IndiPanel {
    status: Option<IndiServerDto>,
    draft: Option<IndiServerConfigDto>,
    drivers: Vec<IndiDriverDto>,
    ports: Vec<SerialPortDto>,
    query: String,
    pub(super) error: Option<String>,
}

impl IndiPanel {
    pub(super) fn load(&mut self, loaded: Loaded) {
        self.drivers = loaded.drivers;
        self.ports = loaded.ports;
        self.set_status(loaded.status);
    }

    /// Type into the driver search.
    #[cfg(test)]
    pub(super) fn find(&mut self, query: &str) {
        query.clone_into(&mut self.query);
    }

    pub(super) fn set_status(&mut self, status: IndiServerDto) {
        self.draft = Some(
            status
                .configured
                .clone()
                .or_else(|| status.setup.proposal.clone())
                .unwrap_or_else(|| IndiServerConfigDto {
                    mode: IndiServerMode::Remote,
                    host: "127.0.0.1".into(),
                    port: 7624,
                    drivers: Vec::new(),
                    ports: BTreeMap::new(),
                }),
        );
        self.status = Some(status);
        self.error = None;
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        language: Language,
    ) -> Option<Command> {
        if let Some(error) = &self.error {
            status_text(ui, Severity::Danger, error.as_str());
        }
        let again = ui
            .add_enabled(enabled, Button::new(language.t("equipment-search-again")))
            .clicked();
        if enabled && (again || (self.status.is_none() && self.error.is_none())) {
            return Some(Command::Indi);
        }
        let status = self.status.as_ref()?;
        let draft = self.draft.as_mut()?;
        state_ui(ui, status, &self.drivers, language);
        ui.add_enabled_ui(enabled, |ui| {
            if status.managed_supported {
                source_ui(ui, status, draft, language);
            }
            let managed = draft.mode == IndiServerMode::Managed;
            if managed {
                drivers_ui(
                    ui,
                    &self.drivers,
                    &self.ports,
                    &mut self.query,
                    draft,
                    language,
                );
            } else {
                ui.label(language.t("equipment-indi-host"));
                ui.add(input(
                    ui,
                    &mut draft.host,
                    FieldWidth::Default,
                    language.t("equipment-indi-server-host"),
                ));
            }
            ui.horizontal(|ui| {
                let label = ui.label(language.t("equipment-indi-port"));
                ui.add(number_drag(&mut draft.port).range(1..=u16::MAX))
                    .labelled_by(label.id);
            });
            let missing = if managed && !status.setup.server_installed {
                Some("equipment-indi-missing")
            } else if managed && draft.drivers.is_empty() {
                Some("equipment-indi-none-chosen")
            } else {
                None
            };
            if let Some(reason) = missing {
                ui.weak(language.t(reason));
            }
            ui.horizontal_wrapped(|ui| {
                let apply = theme::components::Button::primary(language.t("equipment-indi-apply"));
                let ready = missing.is_none() && !draft.host.trim().is_empty();
                if ui.add_enabled(ready, apply).clicked() {
                    return Some(Command::ApplyIndi(IndiServerConfigDto {
                        host: if managed {
                            "127.0.0.1".into()
                        } else {
                            draft.host.trim().into()
                        },
                        drivers: if managed {
                            draft.drivers.clone()
                        } else {
                            Vec::new()
                        },
                        ports: if managed {
                            draft.ports.clone()
                        } else {
                            BTreeMap::new()
                        },
                        ..draft.clone()
                    }));
                }
                (status.running && ui.button(language.t("equipment-indi-stop")).clicked())
                    .then_some(Command::StopIndi)
            })
            .inner
        })
        .inner
    }
}

/// Whether INDI is installed and running, and what to do when it is not.
fn state_ui(
    ui: &mut egui::Ui,
    status: &IndiServerDto,
    drivers: &[IndiDriverDto],
    language: Language,
) {
    let setup = &status.setup;
    if let Some(active) = status.active.as_ref().filter(|_| status.running) {
        ui.label(tr!(
            language,
            "equipment-indi-running-at",
            host = active.host.as_str(),
            port = active.port
        ));
        ui.label(language.t("equipment-indi-running-hint"));
    } else {
        ui.label(language.t("equipment-indi-stopped"));
    }
    if status.managed_supported && !setup.server_installed {
        status_text(ui, Severity::Warning, language.t("equipment-indi-missing"));
        if let Some(command) = &setup.install_command {
            ui.label(language.t("equipment-indi-install"));
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Label::new(egui::RichText::new(command).monospace()).wrap());
                if ui.button(language.t("equipment-indi-copy")).clicked() {
                    ui.ctx().copy_text(command.clone());
                }
            });
        } else {
            ui.label(language.t("equipment-indi-install-other"));
        }
    }
    if !setup.silent_drivers.is_empty() {
        let names: Vec<&str> = setup
            .silent_drivers
            .iter()
            .map(|id| {
                drivers
                    .iter()
                    .find(|driver| driver.id == *id)
                    .map_or(id.as_str(), |driver| driver.name.as_str())
            })
            .collect();
        let text = tr!(
            language,
            "equipment-indi-silent",
            drivers = names.join(", ")
        );
        status_text(ui, Severity::Warning, text);
    }
    if let Some(port) = setup.other_server_port {
        ui.label(tr!(language, "equipment-indi-other-server", port = port));
    }
}

fn source_ui(
    ui: &mut egui::Ui,
    status: &IndiServerDto,
    draft: &mut IndiServerConfigDto,
    language: Language,
) {
    let other = status.setup.other_server_port;
    ui.label(language.t("equipment-indi-source"));
    ui.horizontal_wrapped(|ui| {
        for (mode, label) in [
            (IndiServerMode::Managed, "equipment-indi-own"),
            (IndiServerMode::Remote, "equipment-indi-existing"),
        ] {
            let chosen = draft.mode == mode;
            if ui.selectable_label(chosen, language.t(label)).clicked() && !chosen {
                draft.mode = mode;
                draft.port = match other {
                    // A second server on this computer needs a port of its own.
                    Some(port) if mode == IndiServerMode::Managed && draft.port == port => port + 1,
                    Some(port) if mode == IndiServerMode::Remote => port,
                    _ => draft.port,
                };
            }
        }
    });
}

/// Drivers whose maker, name, program or any model contains every word of `query`, each with
/// the name that matched; installed ones first.
fn search<'a>(drivers: &'a [IndiDriverDto], query: &str) -> Vec<(&'a IndiDriverDto, &'a str)> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let has = |text: String| {
        let text = text.to_lowercase();
        words.iter().all(|word| text.contains(word))
    };
    let mut hits: Vec<_> = drivers
        .iter()
        .filter_map(|driver| {
            let maker = driver.manufacturer.as_deref().unwrap_or_default();
            driver
                .models
                .iter()
                .find(|model| has(format!("{maker} {model}")))
                .map(String::as_str)
                .or_else(|| {
                    has(format!("{maker} {} {}", driver.name, driver.id))
                        .then_some(driver.name.as_str())
                })
                .map(|title| (driver, title))
        })
        .collect();
    hits.sort_by_key(|(driver, _)| !driver.installed);
    hits
}

fn drivers_ui(
    ui: &mut egui::Ui,
    drivers: &[IndiDriverDto],
    ports: &[SerialPortDto],
    query: &mut String,
    draft: &mut IndiServerConfigDto,
    language: Language,
) {
    let mut add = None;
    for driver in drivers {
        if driver.suggested_for.is_empty() || draft.drivers.contains(&driver.id) {
            continue;
        }
        let devices = driver.suggested_for.join(", ");
        let detail = tr!(
            language,
            "equipment-indi-suggested",
            device = devices.as_str()
        );
        if driver_row(ui, &driver.name, &detail, driver, language) {
            add = Some(driver.id.clone());
        }
    }
    if let Some(id) = possible_ui(ui, drivers, &draft.drivers, language) {
        add = Some(id);
    }
    ui.label(language.t("equipment-indi-search"));
    ui.add(input(
        ui,
        query,
        FieldWidth::Default,
        language.t("equipment-indi-search-hint"),
    ));
    let hits = search(drivers, query);
    if hits.is_empty() && !query.trim().is_empty() {
        ui.label(language.t("equipment-indi-no-match"));
    }
    for (driver, title) in hits.iter().take(SHOWN) {
        if draft.drivers.contains(&driver.id) {
            ui.horizontal_wrapped(|ui| {
                ui.label(*title);
                ui.weak(&driver.id);
                ui.weak(language.t("equipment-indi-already-chosen"));
            });
        } else if driver_row(ui, title, &driver.id, driver, language) {
            add = Some(driver.id.clone());
        }
    }
    if hits.len() > SHOWN {
        ui.weak(tr!(language, "equipment-indi-more", n = hits.len() - SHOWN));
    }
    if let Some(id) = add {
        draft.drivers.push(id);
        query.clear();
    }
    ui.add_space(theme::space(ui).inline);
    if !draft.drivers.is_empty() {
        ui.strong(language.t("equipment-indi-chosen"));
    }
    let mut remove = None;
    for id in &draft.drivers {
        let driver = drivers.iter().find(|driver| driver.id == *id);
        ui.horizontal_wrapped(|ui| {
            ui.label(driver.map_or(id.as_str(), |driver| &driver.name));
            ui.weak(id);
            if ui.button(language.t("equipment-alpaca-remove")).clicked() {
                remove = Some(id.clone());
            }
        });
        let serial = driver.is_some_and(|driver| !WITHOUT_PORT.contains(&driver.family.as_str()));
        if serial && (!ports.is_empty() || draft.ports.contains_key(id)) {
            port_ui(ui, id, ports, &mut draft.ports, language);
        }
    }
    if let Some(id) = remove {
        draft.drivers.retain(|driver| *driver != id);
        draft.ports.remove(&id);
    }
}

/// The drivers of what may be connected through a generic USB serial adapter, as long as none of
/// them is chosen; the one the user adds.
fn possible_ui(
    ui: &mut egui::Ui,
    drivers: &[IndiDriverDto],
    chosen: &[String],
    language: Language,
) -> Option<String> {
    let possible: Vec<_> = drivers
        .iter()
        .filter(|driver| !driver.possible_for.is_empty())
        .collect();
    let devices = &possible.first()?.possible_for;
    if possible.iter().any(|driver| chosen.contains(&driver.id)) {
        return None;
    }
    let devices = devices.join(", ");
    ui.label(tr!(
        language,
        "equipment-indi-possible",
        device = devices.as_str()
    ));
    let mut add = None;
    for driver in possible {
        if driver_row(ui, &driver.name, &driver.id, driver, language) {
            add = Some(driver.id.clone());
        }
    }
    add
}

/// One driver to add; whether its button was clicked.
fn driver_row(
    ui: &mut egui::Ui,
    title: &str,
    detail: &str,
    driver: &IndiDriverDto,
    language: Language,
) -> bool {
    ui.horizontal_wrapped(|ui| {
        ui.label(title);
        ui.weak(detail);
        if driver.installed {
            ui.button(language.t("equipment-alpaca-add")).clicked()
        } else {
            match driver.package.as_deref() {
                Some(package) => ui.weak(tr!(
                    language,
                    "equipment-indi-package-missing",
                    package = package
                )),
                None => ui.weak(language.t("equipment-indi-not-installed")),
            };
            false
        }
    })
    .inner
}

fn port_ui(
    ui: &mut egui::Ui,
    id: &str,
    ports: &[SerialPortDto],
    chosen: &mut BTreeMap<String, String>,
    language: Language,
) {
    let automatic = language.t("equipment-indi-port-automatic");
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(language.t("equipment-indi-serial-port"));
        egui::ComboBox::from_id_salt(("indi-port", id))
            .selected_text(chosen.get(id).map_or(automatic, String::as_str))
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(!chosen.contains_key(id), automatic)
                    .clicked()
                {
                    chosen.remove(id);
                }
                for port in ports {
                    let product = port.product.as_ref().or(port.manufacturer.as_ref());
                    let label = product.map_or_else(
                        || port.name.clone(),
                        |product| format!("{}, {product}", port.name),
                    );
                    let selected = chosen.get(id) == Some(&port.name);
                    if ui.selectable_label(selected, label).clicked() {
                        chosen.insert(id.to_owned(), port.name.clone());
                    }
                }
            })
            .response
            .labelled_by(label.id);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_driver_is_found_by_any_of_its_models() {
        let driver = |id: &str, installed, models: &[&str]| IndiDriverDto {
            id: id.to_owned(),
            name: "iOptron v3".to_owned(),
            family: "Telescopes".to_owned(),
            manufacturer: Some("iOptron".to_owned()),
            version: None,
            installed,
            models: models.iter().map(|&model| model.to_owned()).collect(),
            suggested_for: Vec::new(),
            possible_for: Vec::new(),
            package: None,
        };
        let drivers = [
            driver("indi_ieq_telescope", false, &["iOptron CEM25"]),
            driver(
                "indi_ioptronv3_telescope",
                true,
                &["iOptron CEM26", "iOptron GEM28"],
            ),
        ];
        let titles = |query| -> Vec<&str> {
            search(&drivers, query)
                .into_iter()
                .map(|(_, title)| title)
                .collect()
        };
        assert_eq!(titles("gem28"), ["iOptron GEM28"]);
        assert_eq!(titles("ioptron cem"), ["iOptron CEM26", "iOptron CEM25"]);
        assert_eq!(titles(" "), Vec::<&str>::new());
    }
}
