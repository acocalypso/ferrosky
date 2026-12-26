// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings pages and the Capture tabs of the milestone 14 platform features.

use super::{App, Area, CaptureTab, SettingsTab, Update};
use crate::theme;
use eframe::egui;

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
