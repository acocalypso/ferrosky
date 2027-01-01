// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The device page: header, live controls and settings of the chosen slot, or the page that adds
//! a device.

use super::device_list::{IMAGING, OBSERVATORY};
use super::{Facts, Page, properties, slot};
use crate::app::App;
use crate::devices;
use crate::equipment;
use crate::equipment_discovery;
use crate::settings_panel::{Context, PAGE_WIDTH, sheet};
use crate::theme::{
    self,
    components::{Button, Chip, Glyph, Status, TitleLevel, title},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::DeviceKindDto as Kind;

/// Content width from which operation and settings stand side by side.
const TWO_COLUMNS_FROM: f32 = 640.0;

/// Characters from which a device name stands above its kind and state.
const LONG_NAME: usize = 24;

/// What the page asks the Rig to do after the frame.
#[derive(Default)]
pub(in crate::app) struct Output {
    /// Equipment panel requests (connect, disconnect, rescan, ...).
    pub(super) equipment: Vec<equipment::Request>,
    /// Device commands and polls.
    pub(super) devices: Vec<devices::Request>,
    /// A discovery request.
    pub(super) discovery: Option<equipment_discovery::Request>,
    /// The user chose another jog rate.
    pub(super) jog_rate: Option<usize>,
    /// Show another page of the Rig.
    pub(super) open: Option<Page>,
    /// Go to Settings > Guiding.
    pub(super) guiding_settings: bool,
    /// Go to Guiding > Live.
    pub(super) open_guiding: bool,
    /// Go to the Focus view.
    pub(super) run_autofocus: bool,
    /// Read or change the driver properties of a slot.
    pub(super) properties: Option<properties::Request>,
}

impl App {
    /// Draw `page`.
    pub(super) fn device_page(
        &mut self,
        ui: &mut egui::Ui,
        page: Page,
        facts: &Facts,
        usable: bool,
        language: Language,
    ) -> Output {
        let mut output = Output::default();
        let kind = match page {
            Page::Device(kind) => kind,
            Page::Add => {
                self.add_device(ui, facts, usable, language, &mut output);
                return output;
            }
            // The Rig draws the panel of a plugin itself.
            Page::Plugin(_) => return output,
        };
        let summary = slot(&facts.devices, kind);
        let connecting = facts
            .connecting
            .iter()
            .find(|(slot, _)| *slot == kind)
            .map(|(_, job)| *job);
        let known = summary.connected || self.equipment.saved(kind).is_some();
        // A connected device shows its live controls; the device choice opens on request.
        let choosing =
            !summary.connected && (!known || self.rig_state.choosing || connecting.is_some());
        self.header(
            ui,
            kind,
            facts,
            (connecting.is_some(), choosing, known),
            usable,
            &mut output,
            language,
        );
        // The controls of a connected device show its fault themselves.
        if !summary.connected {
            let fault = self.equipment.fault(ui, kind, &facts.devices, language);
            output.equipment.extend(fault);
        }
        if choosing {
            let request =
                self.equipment
                    .connector(ui, &facts.devices, connecting, usable, language);
            if request.as_ref().is_some_and(equipment::Request::connects) {
                self.rig_state.choosing = false;
            }
            output.equipment.extend(request);
            // The guider has fixed choices and no search.
            if kind != Kind::Guider && connecting.is_none() {
                let free = usable && !self.equipment.busy();
                output.discovery = self
                    .equipment_discovery
                    .show_alpaca(ui, free, kind, language);
            }
        } else {
            self.equipment.failure(ui, kind);
        }
        let space = theme::space(ui);
        // A table of filters needs the whole width.
        if ui.available_width() >= TWO_COLUMNS_FROM
            && kind != Kind::FilterWheel
            && summary.connected
        {
            ui.columns(2, |columns| {
                self.controls(&mut columns[0], kind, facts, language, &mut output);
                self.device_settings(&mut columns[1], kind, facts, usable, language, &mut output);
            });
        } else {
            if summary.connected {
                self.controls(ui, kind, facts, language, &mut output);
                ui.add_space(space.stack);
                ui.separator();
            }
            ui.add_space(space.inline);
            ui.scope(|ui| {
                ui.set_max_width(ui.available_width().min(PAGE_WIDTH));
                self.device_settings(ui, kind, facts, usable, language, &mut output);
            });
        }
        self.properties_section(ui, kind, summary.connected, language, &mut output);
        output
    }

    /// What the device does now and its commands.
    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        facts: &Facts,
        language: Language,
        output: &mut Output,
    ) {
        if self.rig_devices.has_page(kind) {
            let page = self
                .rig_devices
                .show_kind(ui, kind, language, &facts.controls);
            output.devices = page.requests;
            output.jog_rate = page.jog_rate;
            output.run_autofocus = page.run_autofocus;
        }
        if matches!(kind, Kind::GuideCamera | Kind::Guider) {
            ui.add_space(theme::space(ui).inline);
            output.open_guiding = ui
                .add(Button::secondary(language.t("rig-open-guiding")))
                .clicked();
        }
    }

    /// The part of the profile that belongs to the device.
    fn device_settings(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        facts: &Facts,
        usable: bool,
        language: Language,
        output: &mut Output,
    ) {
        let named = self
            .equipment
            .own_name(ui, kind, &facts.devices, usable, language);
        output.equipment.extend(named);
        title(ui, TitleLevel::Section, language.t(sheet::heading(kind)));
        if kind == Kind::Guider
            && ui
                .add(Button::secondary(language.t("rig-guiding-settings")))
                .clicked()
        {
            output.guiding_settings = true;
        }
        let context = Context {
            camera: self.rig_devices.camera_caps(kind),
            ..self.settings_context()
        };
        ui.push_id(("rig-settings", kind), |ui| {
            self.settings.show(ui, sheet::device(kind), context);
        });
    }

    /// The kinds the user has no device for yet, then the servers that provide devices.
    fn add_device(
        &mut self,
        ui: &mut egui::Ui,
        facts: &Facts,
        usable: bool,
        language: Language,
        output: &mut Output,
    ) {
        let own = |kind: Kind| {
            slot(&facts.devices, kind).connected || self.equipment.saved(kind).is_some()
        };
        let first = !Kind::ALL.into_iter().any(own);
        title(
            ui,
            TitleLevel::Section,
            language.t(if first {
                "rig-add-first"
            } else {
                "rig-add-title"
            }),
        );
        ui.label(language.t("rig-add-hint"));
        self.equipment.any_failure(ui);
        let space = theme::space(ui);
        for (heading, kinds) in [
            (language.t("rig-group-imaging"), IMAGING),
            (language.t("rig-group-observatory"), OBSERVATORY),
        ] {
            if kinds.into_iter().all(own) {
                continue;
            }
            ui.add_space(space.stack);
            ui.strong(heading);
            ui.horizontal_wrapped(|ui| {
                for kind in kinds.into_iter().filter(|kind| !own(*kind)) {
                    let button = Button::secondary(equipment::label(kind, language))
                        .glyph(Glyph::of_device(kind));
                    if ui.add(button).clicked() {
                        output.open = Some(Page::Device(kind));
                    }
                }
            });
        }
        ui.add_space(space.stack);
        let connected = Kind::ALL
            .into_iter()
            .any(|kind| slot(&facts.devices, kind).connected);
        let why = self.occupied().or_else(|| {
            (connected && !self.equipment_discovery.practising())
                .then_some("equipment-practice-connected")
        });
        output.discovery =
            self.equipment_discovery
                .practice(ui, why.map(|why| language.t(why)), language);
        egui::CollapsingHeader::new(language.t("rig-add-network"))
            .id_salt("rig-add-network")
            .show(ui, |ui| {
                let alpaca_found = self.equipment.alpaca_found();
                let discovery = self.equipment_discovery.show(
                    ui,
                    usable && !self.equipment.busy(),
                    &alpaca_found,
                    language,
                );
                output.discovery = output.discovery.take().or(discovery);
                let context = self.settings_context();
                self.settings.show(ui, &sheet::COMBINED, context);
            });
    }

    /// The state chip of a device page: its mark and words.
    fn state_words(
        faulted: bool,
        connected: bool,
        connecting: bool,
        language: Language,
    ) -> (Status, &'static str) {
        if faulted {
            (Status::Failed, language.t("rig-state-fault"))
        } else if connected {
            (Status::Done, language.t("rig-state-connected"))
        } else if connecting {
            (Status::Running, language.t("rig-state-connecting"))
        } else {
            (Status::Offline, language.t("rig-state-disconnected"))
        }
    }

    /// What only the driver knows, for a connected device in Advanced mode.
    fn properties_section(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        connected: bool,
        language: Language,
        output: &mut Output,
    ) {
        if !connected {
            // The next driver may offer other values: read them again.
            self.rig_state.properties = super::properties::Properties::default();
        }
        if !connected || !self.advanced() {
            return;
        }
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width().min(PAGE_WIDTH));
            output.properties = self.rig_state.properties.show(ui, kind, language);
        });
    }

    /// The device's name and state on the left; choose, connect and disconnect on the right.
    #[allow(clippy::too_many_arguments, reason = "one caller")]
    fn header(
        &mut self,
        ui: &mut egui::Ui,
        kind: Kind,
        facts: &Facts,
        (connecting, choosing, known): (bool, bool, bool),
        usable: bool,
        output: &mut Output,
        language: Language,
    ) {
        let tokens = theme::tokens(ui.ctx());
        let summary = slot(&facts.devices, kind);
        let (faulted, connected) = (summary.faulted, summary.connected);
        let free = usable && !self.equipment.busy();
        let name = self.rig_device_name(facts, kind, language);
        let label = equipment::label(kind, language);
        ui.horizontal(|ui| {
            ui.set_min_height(tokens.size.control_height);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if connected {
                    let disconnect = Button::secondary(language.t("equipment-disconnect"));
                    if ui.add_enabled(free, disconnect).clicked() {
                        output
                            .equipment
                            .extend(self.equipment.ask_disconnect(kind, facts.rig_busy));
                    }
                } else if known && !choosing {
                    let connect = Button::primary(language.t("equipment-connect"));
                    if ui.add_enabled(free, connect).clicked() {
                        output.equipment.extend(self.equipment.reconnect(kind));
                    }
                }
                // Changing a device in use would end what runs with it.
                if known
                    && !choosing
                    && !(connected && facts.rig_busy)
                    && ui
                        .add_enabled(free, Button::secondary(language.t("rig-other-device")))
                        .clicked()
                {
                    self.rig_state.choosing = true;
                    if connected {
                        output.equipment.extend(self.equipment.disconnect(kind));
                    }
                }
                let state = (known || connecting)
                    .then(|| Self::state_words(faulted, connected, connecting, language));
                let details = |ui: &mut egui::Ui| {
                    if name != label {
                        ui.weak(label);
                    }
                    if let Some((state, words)) = state {
                        ui.add(Chip::new(state, words));
                    }
                };
                let row = egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true);
                // A long name has lines of its own; the rest follows below.
                if name.chars().count() > LONG_NAME {
                    ui.vertical(|ui| {
                        title(ui, TitleLevel::Section, &name);
                        ui.horizontal_wrapped(details);
                    });
                } else {
                    ui.with_layout(row, |ui| {
                        title(ui, TitleLevel::Section, &name);
                        details(ui);
                    });
                }
            });
        });
        ui.add_space(tokens.space.inline);
    }
}
