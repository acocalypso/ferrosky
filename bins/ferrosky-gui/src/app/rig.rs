// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bind the rig work area and its dialogs to the active daemon generation.
//!
//! The Rig lists the user's own devices and shows one of them with its operation and its
//! settings together. Each region scrolls on its own.

use super::{App, Area, Update};
use crate::devices;
use crate::equipment;
use crate::group;
use crate::guiding_controls;
use crate::plugins::PanelId;
use crate::theme::{
    self,
    components::{Button, Card, TitleLevel, title},
};
use crate::ui_preferences::{Change, Language};
use eframe::egui;
use ferrosky_plugin_meta::panel::Placement;
use ferrosky_proto::{
    DeviceKindDto as Kind, DeviceKindDto, DeviceSummaryDto, DevicesSummaryDto, Uuid,
};

mod device_list;
mod device_page;
mod properties;
#[cfg(test)]
mod tests;

use device_list::{Row, RowState};

/// A device whose name is not known yet is saved as `sim:mount` or `ascom:ASCOM.OnStep.Telescope`:
/// show the part people recognize.
fn readable(name: &str) -> String {
    match name.split_once(':') {
        Some(("sim", _)) => "Simulator".to_owned(),
        Some(("ascom", program)) => program
            .trim_start_matches("ASCOM.")
            .split('.')
            .next()
            .unwrap_or(program)
            .to_owned(),
        // The address of the server says more than the number of the device on it.
        Some(("alpaca", server)) => server
            .split_once("://")
            .and_then(|(_, address)| address.split('/').next())
            .map_or_else(|| "Alpaca".to_owned(), |host| format!("Alpaca, {host}")),
        _ => name.to_owned(),
    }
}

/// Below this content width the list shrinks and shows its values in the second line.
const COMPACT: f32 = 800.0;

/// What the Live column shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    /// One device slot.
    Device(Kind),
    /// Add a device, or find devices and servers.
    Add,
    /// A panel of a plugin.
    Plugin(PanelId),
}

/// The Rig page's own state.
#[derive(Default)]
pub(super) struct State {
    /// The page shown; `None` until the first frame picks one.
    page: Option<Page>,
    /// Another part of the app asked to open this device.
    open: Option<Kind>,
    /// The Advanced-only driver properties of the shown device.
    properties: properties::Properties,
    /// The Group tab is shown instead of the devices.
    group_open: bool,
    /// The user is choosing another device for the shown slot.
    choosing: bool,
    /// The Group tab's own state.
    group: group::Panel,
}

impl State {
    /// Forget everything about the previous connection.
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    /// A driver properties reply arrived.
    pub(super) fn apply_properties(
        &mut self,
        kind: Kind,
        result: Result<Vec<ferrosky_proto::DevicePropertyDto>, String>,
    ) {
        self.properties.apply(kind, result);
    }

    /// Open the Rig on its Group tab.
    pub(super) fn open_group(&mut self) {
        self.group_open = true;
    }

    /// Open the Rig on `kind` the next time it is drawn.
    pub(super) fn open_device(&mut self, kind: Kind) {
        self.group_open = false;
        self.open = Some(kind);
    }

    /// The page shown now.
    #[cfg(test)]
    pub(super) fn page(&self) -> Option<Page> {
        self.page
    }
}

/// What the profile bar asked for.
#[derive(Default)]
struct Bar {
    requests: Vec<equipment::Request>,
    end_session: bool,
    open_observatory: bool,
}

/// What the Rig page needs from the daemon snapshot, copied so the page can borrow the app.
pub(super) struct Facts {
    pub(super) devices: DevicesSummaryDto,
    /// Slots with a connect in progress and the job that does it.
    pub(super) connecting: Vec<(Kind, Uuid)>,
    pub(super) controls: devices::ControlState,
    /// A job uses the rig: Disconnect all asks first.
    pub(super) rig_busy: bool,
}

impl App {
    pub(super) fn can_end_session(&self) -> bool {
        self.usable()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| rig_connected(&snapshot.devices))
    }

    /// Whether a device is connected that opening the observatory would move.
    pub(super) fn can_open_observatory(&self) -> bool {
        self.usable()
            && self
                .snapshot
                .as_ref()
                .is_some_and(|snapshot| opens(&snapshot.devices))
    }

    /// Stop a held direction of the pad.
    pub(super) fn rig_release_jog(&mut self, ctx: &egui::Context) {
        if !self.rig_devices.jog_held() {
            return;
        }
        if let Some(request) = self.rig_devices.release_jog()
            && let Some(client) = self.client.clone()
        {
            self.dispatch(ctx, async move {
                Update::RigDevices(Box::pin(request.execute(&client)).await)
            });
        }
    }

    fn rig_facts(&self) -> Option<Facts> {
        let snapshot = self.snapshot.as_ref()?;
        let devices = snapshot.devices.clone();
        let jobs = || snapshot.jobs.iter().filter(|job| !job.state.is_terminal());
        let acquisition = snapshot.imaging.busy
            || jobs().any(|job| matches!(job.kind.as_str(), "sequence.run" | "flats.run"));
        let guiding = guiding_controls::is_active(snapshot.guider.state);
        let mount_job = jobs()
            .find(|job| job.resources.iter().any(|resource| resource == "mount"))
            .map(|job| job.kind.clone());
        let connecting = Kind::ALL
            .into_iter()
            .filter_map(|kind| {
                jobs()
                    .find(|job| connect_job_for(job, kind))
                    .map(|job| (kind, job.id))
            })
            .collect();
        let controls = devices::ControlState {
            online: self.daemon_ready(),
            enabled: self.usable() && !acquisition && !self.session_end.is_open(),
            guiding,
            acquisition,
            mount_job: mount_job.clone(),
            advanced: self.advanced(),
            focus_step: self.equipment.focus_step(),
        };
        Some(Facts {
            devices,
            connecting,
            controls,
            rig_busy: acquisition || guiding || mount_job.is_some(),
        })
    }

    /// The row of the list for `kind`; `None` for a slot the user has no device for.
    fn rig_row(&self, facts: &Facts, kind: Kind, language: Language) -> Option<Row> {
        let summary = equipment::summary(&facts.devices, kind);
        let connecting = facts.connecting.iter().any(|(slot, _)| *slot == kind);
        let saved = self.equipment.saved(kind);
        let state = if summary.faulted {
            RowState::Fault
        } else if summary.connected {
            RowState::Connected
        } else if connecting {
            RowState::Connecting
        } else {
            RowState::Disconnected
        };
        if saved.is_none() && state == RowState::Disconnected {
            return None;
        }
        let value = match state {
            RowState::Connected => self.rig_devices.live(kind, language),
            _ => None,
        };
        Some(Row {
            kind,
            label: equipment::label(kind, language),
            detail: self.rig_device_name(facts, kind, language),
            value: value.unwrap_or_else(|| state.words(language).to_owned()),
            state,
        })
    }

    /// The name of the connected device, else of the one the profile has for the slot.
    fn rig_device_name(&self, facts: &Facts, kind: Kind, language: Language) -> String {
        let summary = equipment::summary(&facts.devices, kind);
        summary
            .name
            .clone()
            .filter(|_| summary.connected)
            .or_else(|| {
                self.equipment
                    .saved(kind)
                    .map(|id| self.equipment.device_name(kind, &id, language))
            })
            .map_or_else(
                || equipment::label(kind, language).to_owned(),
                |name| readable(&name),
            )
    }

    /// Pick the first page: the stored one, else a device that needs attention.
    fn rig_choose_page(&mut self, facts: &Facts) {
        if let Some(kind) = self.rig_state.open.take() {
            self.rig_select(Page::Device(kind), false);
            return;
        }
        // The panel left with its plugin: back to a device.
        if let Some(Page::Plugin(id)) = self.rig_state.page
            && self.plugin_panels.get_mut(id).is_none()
        {
            self.rig_state.page = None;
        }
        if self.rig_state.page.is_some() {
            return;
        }
        // Without devices the page asks for the first one.
        let mut own = self.equipment.configured();
        own.extend(
            Kind::ALL
                .into_iter()
                .filter(|kind| equipment::summary(&facts.devices, *kind).connected),
        );
        let page = Kind::ALL
            .into_iter()
            .find(|kind| equipment::summary(&facts.devices, *kind).faulted)
            .or_else(|| self.interface.rig_device.filter(|kind| own.contains(kind)))
            .or_else(|| Kind::ALL.into_iter().find(|kind| own.contains(kind)));
        // The profile is read a moment after the connection.
        if page.is_none() && self.equipment.active_profile_id().is_none() {
            return;
        }
        self.rig_select(page.map_or(Page::Add, Page::Device), false);
    }

    fn rig_select(&mut self, page: Page, remember: bool) {
        if self.rig_state.page == Some(page) {
            return;
        }
        self.rig_state.page = Some(page);
        if let Page::Device(kind) = page {
            self.equipment.select(kind);
        }
        // The pad left the screen: a stop goes out over the socket, and the daemon's deadman
        // covers a message that never arrives.
        let _ = self.rig_devices.release_jog();
        self.rig_state.choosing = false;
        if remember && let Page::Device(kind) = page {
            self.interface.apply(Change::RigDevice(kind));
            self.rig_remember(Change::RigDevice(kind));
        }
    }

    /// Persist a workstation choice of the Rig page.
    fn rig_remember(&mut self, change: Change) {
        if !self.user_files {
            return;
        }
        let writer = std::sync::Arc::clone(&self.preference_writer);
        let language = self.interface.language;
        let outgoing = self.outgoing.clone();
        let generation = self.generation;
        drop(self.runtime.spawn(async move {
            let _guard = writer.lock().await;
            let result = tokio::task::spawn_blocking(move || {
                crate::ui_preferences::Preferences::save(change)
            })
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| {
                result.map_err(|error| {
                    crate::i18n::tr!(
                        language,
                        "app-save-interface-failed",
                        error = error.to_string()
                    )
                })
            });
            let _ = outgoing.send(super::Message {
                generation,
                update: Update::InterfaceSaved(result),
            });
        }));
    }

    pub(super) fn rig(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let usable = self.usable();
        let Some(facts) = self.rig_facts() else {
            title(ui, TitleLevel::Area, language.t("shell-rig"));
            ui.label(language.t("rig-connect-daemon-manage-equipment"));
            return;
        };
        self.rig_choose_page(&facts);
        let tokens = theme::tokens(ctx);
        let bar = self.rig_bar(ui, &facts, language);
        if self.rig_tabs(ctx, ui, language) {
            self.rig_group(ctx, ui, language);
            self.rig_finish(ctx, device_page::Output::default(), bar);
            return;
        }
        if let Some(kind) = self.equipment.connect_summary(ui, &facts.devices, language) {
            self.rig_select(Page::Device(kind), true);
        }
        if !facts.controls.online {
            crate::theme::components::Banner::new(
                crate::theme::components::Severity::Warning,
                language.t("rig-connection-lost-last-readings-may-be"),
            )
            .show(ui);
        }
        self.equipment_discovery.notices(ui, language);
        let poll = self.rig_devices.tick(&facts.devices, facts.controls.online);
        let Some(page) = self.rig_state.page else {
            ui.spinner();
            self.rig_finish(ctx, device_page::Output::default(), bar);
            return;
        };
        ui.add_space(tokens.space.inline);
        let compact = ui.available_width() < COMPACT;
        let rows: Vec<Row> = Kind::ALL
            .into_iter()
            .filter_map(|kind| self.rig_row(&facts, kind, language))
            .collect();
        let mut chosen = None;
        let listed = !rows.is_empty() || self.plugin_panels.at(Placement::RigTab).next().is_some();
        if listed {
            egui::Panel::left("rig-devices")
                .exact_size(if compact {
                    tokens.size.device_list_width_compact
                } else {
                    tokens.size.device_list_width
                })
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("rig-device-list")
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            chosen = device_list::show(ui, &rows, page, compact, language);
                            let plugin = match page {
                                Page::Plugin(id) => Some(id),
                                _ => None,
                            };
                            if let Some(id) = self.plugin_entries(ui, plugin, language) {
                                chosen = Some(Page::Plugin(id));
                            }
                        });
                });
        }
        let mut live = device_page::Output::default();
        #[allow(clippy::cast_possible_truncation, reason = "a whole number of points")]
        let gap = if listed { tokens.space.inline as i8 } else { 0 };
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: gap,
                ..egui::Margin::ZERO
            }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("rig-page", page_id(page)))
                    .min_scrolled_height(0.0)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if let Page::Plugin(id) = page {
                            self.plugin_panel(ctx, ui, id);
                            return;
                        }
                        Card::new().fill_width().show(ui, |ui| {
                            live = self.device_page(ui, page, &facts, usable, language);
                        });
                    });
            });
        live.devices.extend(poll);
        if let Some(page) = chosen.or(live.open.take()) {
            self.rig_select(page, true);
        }
        self.rig_finish(ctx, live, bar);
    }

    /// The Devices and Group tabs of a rig that works with others; `true` while Group is open.
    fn rig_tabs(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, language: Language) -> bool {
        let grouped = self
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.coordination.as_ref())
            .is_some_and(|data| data.role != ferrosky_proto::InstanceRole::Standalone);
        if !grouped && !self.rig_state.group_open {
            return false;
        }
        let theme = self.theme;
        let mut group_open = self.rig_state.group_open;
        ui.horizontal_wrapped(|ui| {
            for (group, label) in [
                (false, language.t("group-tab-devices")),
                (true, language.t("group-tab-group")),
            ] {
                if theme::tab(ui, theme, group_open == group, label).clicked() {
                    group_open = group;
                }
            }
        });
        if group_open && !self.rig_state.group_open {
            // The pad leaves the screen: stop a held direction.
            self.rig_release_jog(ctx);
        }
        self.rig_state.group_open = group_open;
        group_open
    }

    /// The Group tab.
    fn rig_group(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, language: Language) {
        let view = group_view(
            self.snapshot.as_deref(),
            self.own_instance.as_deref(),
            self.daemon_ready(),
        );
        self.equipment.any_failure(ui);
        match self.rig_state.group.show(ui, &view, language) {
            Some(group::Request::Setup) => {
                self.settings_tab = super::SettingsTab::Instances;
                self.shell.nav.area = Area::Settings;
            }
            Some(request) => self.run_group(ctx, request),
            None => {}
        }
    }

    fn run_group(&self, ctx: &egui::Context, request: group::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Action(request.execute(&client).await)
            });
        }
    }

    /// The banner above Sequence and Capture while the group keeps this rig waiting.
    pub(super) fn group_banner(&mut self, ui: &mut egui::Ui) {
        let view = group_view(
            self.snapshot.as_deref(),
            self.own_instance.as_deref(),
            self.daemon_ready(),
        );
        if group::banner(ui, &view, self.interface.language) {
            self.rig_state.open_group();
            self.shell.nav.area = Area::Rig;
        }
    }

    /// The title row: the profile on the left, everything at once on the right.
    fn rig_bar(&mut self, ui: &mut egui::Ui, facts: &Facts, language: Language) -> Bar {
        let usable = self.usable() && !self.equipment_discovery.busy();
        let connected = rig_connected(&facts.devices);
        let mut out = Bar::default();
        ui.horizontal(|ui| {
            ui.set_min_height(theme::tokens(ui.ctx()).size.control_height);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let all =
                    self.equipment
                        .all_button(ui, &facts.devices, usable, facts.rig_busy, language);
                out.requests.extend(all);
                ui.with_layout(
                    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        title(ui, TitleLevel::Area, language.t("shell-rig"));
                        out.requests
                            .extend(self.equipment.profile_bar(ui, connected, usable, language));
                        if opens(&facts.devices)
                            && ui
                                .add_enabled(usable, Button::quiet(language.t("open-title")))
                                .clicked()
                        {
                            out.open_observatory = true;
                        }
                        if connected
                            && ui
                                .add_enabled(usable, Button::quiet(language.t("rig-end-session")))
                                .clicked()
                        {
                            out.end_session = true;
                        }
                    },
                );
            });
        });
        out
    }

    /// Run what the page asked for.
    fn rig_finish(&mut self, ctx: &egui::Context, live: device_page::Output, bar: Bar) {
        let Bar {
            mut requests,
            end_session,
            open_observatory,
        } = bar;
        requests.extend(live.equipment);
        for request in requests {
            self.equipment_request(ctx, request);
        }
        let usb = self
            .client
            .is_some()
            .then(|| self.equipment_discovery.refresh_usb())
            .flatten();
        for request in live.discovery.into_iter().chain(usb) {
            let Some(client) = self.client.clone() else {
                break;
            };
            self.dispatch(ctx, async move {
                Update::EquipmentDiscovery(Box::new(request.execute(&client).await))
            });
        }
        if let Some(rate) = live.jog_rate {
            self.apply_interface(ctx, Change::JogRate(rate));
        }
        if let Some(client) = self.client.clone() {
            for command in live.devices {
                let client = client.clone();
                self.dispatch(ctx, async move {
                    Update::RigDevices(Box::pin(command.execute(&client)).await)
                });
            }
        }
        if let Some(request) = live.properties
            && let Some(client) = self.client.clone()
        {
            self.dispatch(ctx, async move {
                let (kind, result) = request.execute(&client).await;
                Update::RigProperties(kind, result)
            });
        }
        if live.open_guiding {
            self.shell.nav.area = Area::Guiding;
            self.shell.nav.guiding = crate::shell::GuidingTab::Live;
        }
        if live.run_autofocus {
            self.shell.nav.area = Area::Focus;
        }
        if end_session {
            self.session_end.open();
        }
        if open_observatory {
            self.observatory_open.open();
        }
        if live.guiding_settings {
            self.settings_tab = super::SettingsTab::Guiding;
            self.shell.nav.area = Area::Settings;
        }
    }

    pub(super) fn rig_overlays(&mut self, ctx: &egui::Context) {
        let connected = self.daemon_ready();
        let language = self.interface.language;
        if self.session_end.is_open() {
            if let Some(request) = self.session_end.show(ctx, language, connected)
                && let Some(client) = self.client.clone()
            {
                self.dispatch(ctx, async move {
                    Update::EndSession(Box::new(Box::pin(request.execute(&client)).await))
                });
            }
        } else if self.observatory_open.is_open() {
            if let Some(request) = self.observatory_open.show(ctx, language, connected)
                && let Some(client) = self.client.clone()
            {
                self.dispatch(ctx, async move {
                    Update::OpenObservatory(Box::new(Box::pin(request.execute(&client)).await))
                });
            }
        } else if let Some(request) = self.equipment.profile_dialog(ctx, language, connected) {
            self.equipment_request(ctx, request);
        } else if let Some(request) = self.equipment.disconnect_dialog(ctx, language) {
            self.equipment_request(ctx, request);
        }
        if self.shell.nav.area == Area::Rig && self.rig_state.group_open {
            let view = group_view(
                self.snapshot.as_deref(),
                self.own_instance.as_deref(),
                connected,
            );
            if let Some(request) = self.rig_state.group.overlay(ctx, &view, language) {
                self.run_group(ctx, request);
            }
        }
    }
}

/// Mount, dome or flat panel: what opening the observatory moves.
fn opens(devices: &DevicesSummaryDto) -> bool {
    devices.mount.connected || devices.dome.connected || devices.flat_device.connected
}

/// What the group view reads from the application.
fn group_view<'a>(
    snapshot: Option<&'a crate::network::Snapshot>,
    own: Option<&'a str>,
    online: bool,
) -> group::View<'a> {
    group::View {
        data: snapshot.and_then(|snapshot| snapshot.coordination.as_ref()),
        own,
        now_s: group::now_s(),
        online,
    }
}

/// A stable id part for a page.
fn page_id(page: Page) -> &'static str {
    match page {
        Page::Device(kind) => kind.path(),
        Page::Add => "add",
        Page::Plugin(_) => "plugin",
    }
}

/// Whether `job` is the connect of `kind`: its own `device.connect` job, a guider connect, or a
/// Connect all that has reached the slot.
fn connect_job_for(job: &ferrosky_proto::Job, kind: Kind) -> bool {
    match job.kind.as_str() {
        "device.connect" => job
            .resources
            .iter()
            .any(|resource| *resource == kind.json_name()),
        "guider.connect" => kind == Kind::Guider,
        "equipment.connectAll" => job.progress.message.as_deref() == Some(kind.path()),
        _ => false,
    }
}

pub(super) fn rig_connected(devices: &DevicesSummaryDto) -> bool {
    DeviceKindDto::ALL
        .into_iter()
        .any(|kind| equipment::summary(devices, kind).connected)
}

/// The first device that reports a fault. The top bar opens Rig on it.
pub(super) fn faulted(devices: &DevicesSummaryDto) -> Option<Kind> {
    Kind::ALL
        .into_iter()
        .find(|kind| equipment::summary(devices, *kind).faulted)
}

/// The summary of a slot, for the page header.
pub(super) fn slot(devices: &DevicesSummaryDto, kind: Kind) -> &DeviceSummaryDto {
    equipment::summary(devices, kind)
}
