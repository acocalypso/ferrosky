// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The user's own name for the device of a slot, with the way back to the name of its driver.

use super::{Panel, Request, summary};
use crate::i18n::tr;
use crate::theme;
use crate::theme::components::{Button, Field, FieldWidth};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{DeviceKindDto as Kind, DevicesSummaryDto};
use std::collections::BTreeMap;

/// Longest own name the daemon takes.
const MAX_CHARS: usize = 64;

/// Own names by device id and the name the user is typing.
#[derive(Default)]
pub(super) struct Names {
    /// `None` until the daemon has answered; an older daemon has no names.
    known: Option<BTreeMap<String, String>>,
    /// Device id and text.
    draft: Option<(String, String)>,
}

impl Names {
    pub(super) fn loaded(&mut self, names: Option<BTreeMap<String, String>>) {
        self.known = names.or(self.known.take());
    }

    pub(super) fn saved(&mut self, names: BTreeMap<String, String>) {
        self.known = Some(names);
        self.draft = None;
    }

    pub(super) fn of(&self, id: &str) -> Option<&str> {
        self.known.as_ref()?.get(id).map(String::as_str)
    }
}

impl Panel {
    /// The field for the own name of the device of `kind`; nothing without a device.
    pub(crate) fn own_name(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        devices: &DevicesSummaryDto,
        usable: bool,
        language: Language,
    ) -> Option<Request> {
        // The guider choices are programs of Ferrosky, not devices.
        if kind == Kind::Guider || self.names.known.is_none() {
            return None;
        }
        let device = summary(devices, kind);
        let id = (device.device_id.clone())
            .filter(|_| device.connected)
            .or_else(|| self.saved(kind))?;
        let own = self.names.of(&id).map(str::to_owned);
        let mut text = match &self.names.draft {
            Some((edited, text)) if *edited == id => text.clone(),
            _ => own.clone().unwrap_or_default(),
        };
        let driver = device.name.as_deref().filter(|_| device.connected);
        let field = Field::new(language.t("equipment-own-name"))
            .hint(driver.unwrap_or_default())
            .help(language.t("equipment-own-name-help"))
            .width(FieldWidth::Wide)
            .text(ui, &mut text);
        if field.changed() {
            text = text.chars().take(MAX_CHARS).collect();
            self.names.draft = Some((id.clone(), text.clone()));
        }
        let entered = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let ready = usable && !self.pending;
        let wanted = text.trim();
        let changed = !wanted.is_empty() && own.as_deref() != Some(wanted);
        let mut request = None;
        ui.horizontal_wrapped(|ui| {
            let save = Button::secondary(language.t("equipment-own-name-save"));
            if (ui.add_enabled(ready && changed, save).clicked()) || (entered && ready && changed) {
                request = Some(Request::Name(kind, id.clone(), Some(wanted.to_owned())));
            }
            if own.is_some() {
                let reset = Button::secondary(language.t("equipment-own-name-reset"));
                if ui.add_enabled(ready, reset).clicked() {
                    request = Some(Request::Name(kind, id.clone(), None));
                }
            }
        });
        if let Some(driver) = driver.filter(|_| own.is_some()) {
            ui.weak(tr!(language, "equipment-own-name-driver", name = driver));
        }
        ui.add_space(theme::space(ui).stack);
        self.issue(request)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Panel, Update};
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable as _};
    use std::cell::RefCell;

    fn camera(connected: bool) -> DevicesSummaryDto {
        let slots = Kind::ALL.into_iter().map(|kind| {
            let slot = serde_json::json!({"kind": kind, "connected": false, "deviceId": null,
                "name": null, "state": null, "faulted": false});
            (kind.json_name().clone(), slot)
        });
        let mut devices: DevicesSummaryDto =
            serde_json::from_value(serde_json::Value::Object(slots.collect())).unwrap();
        devices.camera.connected = connected;
        devices.camera.name = Some("ZWO ASI2600MM Pro".into());
        devices.camera.device_id = Some("zwo:1".into());
        devices
    }

    #[test]
    fn a_connected_device_gets_an_own_name_and_loses_it_again() {
        let sent = RefCell::new(Vec::new());
        let mut panel = Panel::default();
        panel.names.loaded(Some(BTreeMap::new()));
        let devices = camera(true);
        let mut harness = Harness::builder().with_size([500.0, 400.0]).build_ui(|ui| {
            if let Some(Request::Name(kind, id, name)) =
                panel.own_name(ui, Kind::Camera, &devices, true, Language::English)
            {
                // The daemon answers with all names.
                let names = name.iter().map(|name| (id.clone(), name.clone())).collect();
                panel.apply(Update::Names(names));
                sent.borrow_mut().push((kind, id, name));
            }
        });
        harness.run();
        assert!(harness.query_by_label("Use the driver's name").is_none());
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .focus();
        harness.run();
        harness
            .get_by_role(egui::accesskit::Role::TextInput)
            .type_text("Main camera");
        harness.run();
        harness.get_by_label("Save name").click();
        harness.run();
        assert_eq!(
            sent.borrow().last(),
            Some(&(Kind::Camera, "zwo:1".into(), Some("Main camera".into())))
        );
        harness.get_by_label_contains("ZWO ASI2600MM Pro");
        harness.get_by_label("Use the driver's name").click();
        harness.run();
        assert_eq!(
            sent.borrow().last(),
            Some(&(Kind::Camera, "zwo:1".into(), None))
        );
    }

    #[test]
    fn an_own_name_names_a_device_that_no_search_has_found() {
        let mut panel = Panel::default();
        assert_eq!(
            panel.device_name(Kind::Camera, "zwo:1", Language::English),
            "zwo:1"
        );
        let names = BTreeMap::from([("zwo:1".to_owned(), "Main camera".to_owned())]);
        panel.names.loaded(Some(names));
        assert_eq!(
            panel.device_name(Kind::Camera, "zwo:1", Language::English),
            "Main camera"
        );
    }
}
