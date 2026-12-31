// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings pages and the Capture tabs of the milestone 14 platform features.

use super::{App, Area, CaptureTab, SettingsTab, Update};
use crate::theme;
use eframe::egui;

/// The address of the instance on `port` of the same computer.
fn sibling(address: &str, port: u16) -> Option<String> {
    let mut url: reqwest::Url = address.parse().ok()?;
    url.set_port(Some(port)).ok()?;
    Some(url.to_string())
}

impl App {
    fn platform_ready(&self) -> bool {
        self.client.is_some() && self.connection_error.is_none()
    }

    /// Settings > Notifications.
    pub(super) fn notifications_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        if self.features.known() && self.features.notification_kinds().is_empty() {
            crate::platform::notifications::unavailable(ui, language);
            return;
        }
        let ready = self.platform_ready();
        let kinds = self.features.notification_kinds().to_vec();
        for action in self.notifications.show(ui, language, ready, &kinds) {
            if let Some(client) = self.client.clone() {
                self.dispatch(ctx, async move {
                    Update::Notifications(Box::new(action.execute(client).await))
                });
            }
        }
    }

    /// Settings > Site and time.
    pub(super) fn site_time_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let ready = self.platform_ready();
        let programs = self.features.planetariums().to_vec();
        for action in self.site_sync.show(ui, language, ready, &programs) {
            if let Some(client) = self.client.clone() {
                self.dispatch(ctx, async move {
                    Update::SiteSync(Box::new(action.execute(client).await))
                });
            }
        }
    }

    /// The notice about a wrong clock, above every page but the settings, which show the clock.
    pub(super) fn clock_notice(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if !self.platform_ready() {
            return;
        }
        for action in self.site_sync.clock_notice(ui, self.interface.language) {
            if let Some(client) = self.client.clone() {
                self.dispatch(ctx, async move {
                    Update::SiteSync(Box::new(action.execute(client).await))
                });
            }
        }
    }

    /// Settings > Web interface.
    pub(super) fn web_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let ready = self.platform_ready();
        let local = self
            .client
            .as_ref()
            .is_some_and(|client| crate::network::is_local(client.base_url()));
        for action in self.web.show(ui, language, ready, local) {
            if let Some(client) = self.client.clone() {
                self.dispatch(ctx, async move {
                    Update::Web(Box::new(action.execute(client).await))
                });
            }
        }
    }

    /// Settings > Instances and group.
    pub(super) fn instances_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let ready = self.platform_ready();
        for action in self.instances.show(ui, language, ready) {
            if action == crate::platform::instances::Action::ShowDevices {
                self.instances.shown_devices();
                self.shell.nav.area = Area::Rig;
                continue;
            }
            self.run_instances(ctx, action);
        }
    }

    fn run_instances(&self, ctx: &egui::Context, action: crate::platform::instances::Action) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                let device = crate::remote::this_computer();
                Update::Instances(Box::new(action.execute(client, device).await))
            });
        }
    }

    /// Keep the instance switch in the top bar up to date.
    pub(super) fn instances_poll(&mut self, ctx: &egui::Context) {
        if self.platform_ready()
            && self.client.is_some()
            && let Some(action) = self.instances.watch(ctx)
        {
            self.run_instances(ctx, action);
        }
    }

    /// Go to another instance, chosen in the top bar.
    pub(super) fn switch_instance(&mut self, ctx: &egui::Context, port: u16) {
        if self.daemon_ready()
            && let Some(action) = self.instances.open(port)
        {
            self.run_instances(ctx, action);
        }
    }

    /// Go to another instance on the computer of this one. A desktop daemon stays leased, so it
    /// keeps running with the instances it started.
    pub(super) fn open_instance(
        &mut self,
        ctx: &egui::Context,
        door: crate::platform::instances::Door,
    ) {
        if door.main && self.leased() {
            self.connect_local(ctx);
            return;
        }
        let Some(address) = sibling(&self.address, door.access.port) else {
            return;
        };
        let Some(client) = door.access.client else {
            // It was not started by Ferrosky and asks for its own password.
            self.connect_remote(ctx, &address, String::new());
            return;
        };
        self.credential = Some(crate::remote::RemoteConnection {
            address: address.clone(),
            token: client.token,
        });
        self.address = address;
        self.token.clear();
        self.opened_at = std::time::Instant::now();
        self.reconnect(ctx);
    }

    /// This window holds the lease of a desktop daemon.
    fn leased(&self) -> bool {
        self.link == super::Link::Local
            && self
                .local
                .as_ref()
                .is_some_and(|local| local.lease.is_some())
    }

    /// The window shows another instance than the desktop daemon it holds.
    pub(super) fn at_sibling(&self) -> bool {
        self.leased()
            && self.credential.is_some()
            && self
                .local
                .as_ref()
                .is_some_and(|local| !super::same_address(&local.address, &self.address))
    }

    /// Return to the main instance when the one shown does not come back, for example because it
    /// was stopped.
    pub(super) fn leave_silent_instance(&mut self, ctx: &egui::Context) {
        const PATIENCE: std::time::Duration = std::time::Duration::from_secs(20);
        if !self.at_sibling() || self.connection_error.is_none() {
            return;
        }
        let heard = self.snapshot_at.unwrap_or(self.opened_at);
        if heard.max(self.opened_at).elapsed() < PATIENCE {
            return;
        }
        self.connect_local(ctx);
        let text = self.interface.language.t("instances-gone").to_owned();
        self.instances
            .tell(crate::theme::components::Severity::Warning, text.clone());
        self.notice = Some(text);
    }

    /// Settings > MCP.
    pub(super) fn mcp_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let ready = self.platform_ready();
        for action in self.mcp.show(ui, language, ready, &self.address) {
            if let Some(client) = self.client.clone() {
                self.dispatch(
                    ctx,
                    async move { Update::Mcp(action.execute(client).await) },
                );
            }
        }
    }

    /// Read the load of the computer that runs Ferrosky: often while it is on the screen, now and
    /// then for the warning about a full disk.
    pub(super) fn host_load_poll(&mut self, ctx: &egui::Context) {
        if !self.platform_ready() {
            return;
        }
        let live = self.interface.show_load
            || (self.shell.nav.area == Area::Settings && self.settings_tab == SettingsTab::Images);
        if self.host_load.due(ctx, live)
            && let Some(client) = self.client.clone()
        {
            self.dispatch(ctx, async move {
                Update::Load(client.system_metrics().await.ok().map(Box::new))
            });
        }
    }

    /// The tabs of Capture: the frames, the course of the night, the tilt inspector, the live
    /// stack, and the panels of plugins in a narrow window. Returns whether another tab took the whole workspace.
    pub(super) fn capture_tabs(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) -> bool {
        let language = self.interface.language;
        let mut tabs = vec![
            (CaptureTab::Frames, language.t("platform-capture-frames")),
            (CaptureTab::Night, language.t("capture-tab-night")),
            (CaptureTab::Tilt, language.t("capture-tab-tilt")),
        ];
        if self.features.livestack() {
            tabs.push((CaptureTab::LiveStack, language.t("platform-capture-live")));
        }
        if self.plugins_need_a_tab(ui) {
            tabs.push((CaptureTab::Plugins, language.t("settings-page-plugins")));
        }
        if !tabs.iter().any(|(tab, _)| *tab == self.capture_tab) {
            self.capture_tab = CaptureTab::Frames;
        }
        ui.horizontal_wrapped(|ui| {
            for (tab, label) in tabs {
                if theme::tab(ui, self.theme, self.capture_tab == tab, label).clicked() {
                    self.capture_tab = tab;
                }
            }
        });
        match self.capture_tab {
            CaptureTab::Frames => return false,
            CaptureTab::Night => {
                if self.capture.show_night(ui, self.theme, language) {
                    self.capture_tab = CaptureTab::Frames;
                }
                return true;
            }
            CaptureTab::Tilt => {
                self.capture.show_tilt(ui, language);
                return true;
            }
            CaptureTab::LiveStack => {}
            CaptureTab::Plugins => {
                self.plugins_capture_tab(ctx, ui);
                return true;
            }
        }
        self.livestack.offer_target(self.target_name.as_deref());
        let tokens = theme::tokens(ctx);
        let ready = self.platform_ready();
        for action in self.livestack.show(ui, language, ready, &tokens) {
            if let Some(client) = self.client.clone() {
                self.dispatch(ctx, async move {
                    Update::Livestack(Box::new(action.execute(client).await))
                });
            }
        }
        true
    }
}
