// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The devices of each instance on the instances page: a line that is always there, a warning
//! when two instances use the same device, and a list to change them.

use super::{Action, Panel, Reading, muted};
use crate::equipment;
use crate::i18n::tr;
use crate::theme::components::{
    Button, Chip, Dialog, DialogSize, Field, Severity, Status, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::instances::{AssignedDeviceDto, DevicesOfInstanceDto, LocalInstanceDto};
use ferrosky_proto::{DeviceDescriptorDto, DeviceKindDto as Kind};

/// The choice of a device for a slot of an instance.
pub(super) struct Choice {
    pub(super) instance: String,
    pub(super) kind: Kind,
    /// The device the instance has now.
    pub(super) current: Option<String>,
    /// What was found; `None` while the search runs.
    pub(super) found: Option<Vec<DeviceDescriptorDto>>,
}

impl Reading {
    fn rig(&self, instance: &str) -> Option<&DevicesOfInstanceDto> {
        self.rigs.iter().find(|rig| rig.instance == instance)
    }
}

/// The name to show for a chosen device.
fn device_name(device: &AssignedDeviceDto, language: Language) -> String {
    if device.kind == Kind::Guider {
        return equipment::guider_name(&device.device_id, language);
    }
    device
        .name
        .clone()
        .unwrap_or_else(|| equipment::readable(&device.device_id))
}

/// Every device in one line, and what two instances use at once.
pub(super) fn summary(
    ui: &mut egui::Ui,
    language: Language,
    reading: &Reading,
    instance: &LocalInstanceDto,
    open: bool,
) {
    let Some(rig) = reading.rig(&instance.name) else {
        return;
    };
    if !rig.known {
        muted(ui, language.t("instances-devices-unknown"));
        return;
    }
    if !open {
        let devices: Vec<String> = rig
            .devices
            .iter()
            .map(|device| {
                let kind = equipment::label(device.kind, language);
                format!("{kind}: {}", device_name(device, language))
            })
            .collect();
        if devices.is_empty() {
            muted(ui, language.t("instances-no-devices"));
        } else {
            muted(ui, devices.join(", "));
        }
    }
    for device in &rig.devices {
        if !device.shared_with.is_empty() {
            let text = tr!(
                language,
                "instances-shared",
                device = device_name(device, language),
                instances = device.shared_with.join(", ")
            );
            status_text(ui, Severity::Warning, text);
        }
    }
}

impl Panel {
    /// The open list of the devices of an instance.
    pub(super) fn devices(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        reading: &Reading,
        instance: &LocalInstanceDto,
        actions: &mut Vec<Action>,
    ) {
        let Some(rig) = reading.rig(&instance.name).filter(|rig| rig.known) else {
            return;
        };
        let name = instance.name.as_str();
        let locked = if rig.assignable {
            None
        } else if instance.managed || instance.main {
            Some("instances-devices-wait")
        } else {
            Some("instances-devices-foreign")
        };
        let mut wanted = None;
        ui.indent(("instance-devices", name), |ui| {
            if let Some(profile) = &rig.profile {
                muted(
                    ui,
                    tr!(language, "instances-profile", profile = profile.as_str()),
                );
            }
            if rig.devices.is_empty() {
                muted(ui, language.t("instances-no-devices"));
            }
            for device in &rig.devices {
                let kind = equipment::label(device.kind, language);
                ui.horizontal_wrapped(|ui| {
                    muted(ui, kind);
                    ui.label(device_name(device, language));
                    if device.connected {
                        ui.add(Chip::new(Status::Done, language.t("instances-connected")));
                    } else if locked.is_none() {
                        let button = Button::quiet(language.t("instances-change")).accessible_name(
                            tr!(language, "instances-change-named", kind = kind, name = name),
                        );
                        if ui.add_enabled(self.working.is_none(), button).clicked() {
                            wanted = Some((device.kind, Some(device.device_id.clone())));
                        }
                    }
                });
            }
            if let Some(locked) = locked {
                muted(ui, language.t(locked));
                return;
            }
            if rig.devices.iter().any(|device| device.connected) {
                muted(ui, language.t("instances-disconnect-first"));
            }
            let free: Vec<(Option<Kind>, &str)> = Kind::ALL
                .into_iter()
                .filter(|kind| !rig.devices.iter().any(|device| device.kind == *kind))
                .map(|kind| (Some(kind), equipment::label(kind, language)))
                .collect();
            if !free.is_empty() {
                let mut kind = None;
                Field::new(language.t("instances-add-device")).choice(ui, &mut kind, &free);
                if let Some(kind) = kind {
                    wanted = Some((kind, None));
                }
            }
            muted(ui, language.t("instances-drivers-own"));
        });
        if let Some((kind, current)) = wanted {
            self.choice = Some(Choice {
                instance: name.to_owned(),
                kind,
                current,
                found: None,
            });
            actions.push(Action::Search(kind));
        }
    }

    /// The devices to choose from, over the window.
    pub(super) fn choose(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        actions: &mut Vec<Action>,
    ) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        let title = tr!(
            language,
            "instances-choose-for",
            kind = equipment::label(choice.kind, language),
            name = choice.instance.as_str()
        );
        let mut answer = None;
        let mut again = false;
        let response = Dialog::new("instances-device", DialogSize::Small, &title).show(
            ctx,
            |ui, first_frame| {
                let own = choice.current.as_deref();
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| {
                        if choice.kind == Kind::Guider {
                            for (id, name) in equipment::guiders(language) {
                                if ui.selectable_label(own == Some(id), name).clicked() {
                                    answer = Some(Some(id.to_owned()));
                                }
                            }
                            return;
                        }
                        let Some(found) = &choice.found else {
                            super::busy(ui, language.t("instances-choose-searching"));
                            return;
                        };
                        if found.is_empty() {
                            ui.label(language.t("instances-choose-none"));
                        }
                        for device in found {
                            let label = equipment::device_label(device, language);
                            let button = egui::Button::selectable(own == Some(&*device.id), label);
                            // Connected elsewhere: the choice would only fail later.
                            let free = device.claimed_by.is_none();
                            if ui.add_enabled(free, button).clicked() {
                                answer = Some(Some(device.id.clone()));
                            }
                            if let Some(owner) = &device.claimed_by {
                                muted(
                                    ui,
                                    tr!(
                                        language,
                                        "instances-in-use",
                                        instance = owner.instance.as_str()
                                    ),
                                );
                            }
                        }
                    });
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    if choice.kind != Kind::Guider {
                        let button = Button::quiet(language.t("instances-choose-search"));
                        again = ui.add_enabled(choice.found.is_some(), button).clicked();
                    }
                    if own.is_some()
                        && ui
                            .add(Button::quiet(language.t("instances-choose-clear")))
                            .clicked()
                    {
                        answer = Some(None);
                    }
                    let cancel = ui.add(Button::secondary(language.t("instances-cancel")));
                    if first_frame {
                        cancel.request_focus();
                    }
                    cancel.clicked()
                })
                .inner
            },
        );
        if again {
            choice.found = None;
            actions.push(Action::Search(choice.kind));
        }
        if let Some(device) = answer {
            let action = Action::Assign {
                name: choice.instance.clone(),
                kind: choice.kind,
                device,
            };
            self.choice = None;
            self.run(action, actions);
        } else if response.inner || response.close_requested {
            self.choice = None;
        }
    }
}
