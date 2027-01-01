// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Where the panels of plugins appear: beside the devices of the Rig, beside the image in
//! Capture, and on a page of the plugin's own, which has an entry in the rail.

use super::{App, CaptureTab, SettingsTab, Update};
use crate::plugins::{self, PanelId, PluginKey};
use crate::shell::Action;
use crate::theme::{
    self,
    components::{Banner, Severity, TitleLevel, focus_ring, title},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_plugin_meta::panel::Placement;

/// From this width Capture has room for the panels beside the image; below it they get a tab.
const BESIDE_IMAGE_FROM: f32 = 1200.0;

impl App {
    /// Read the panels after a new connection and after every change of a plugin.
    pub(super) fn plugin_poll(&mut self, ctx: &egui::Context) {
        if self.connection_error.is_none()
            && let Some(client) = self.client.clone()
            && self.plugin_panels.due()
        {
            self.dispatch(ctx, async move {
                Update::PluginPanels(plugins::load(client).await)
            });
        }
    }

    /// Draw one panel and run what it asks for.
    pub(super) fn plugin_panel(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, id: PanelId) {
        let ready = self.client.is_some() && self.connection_error.is_none();
        let (theme, language) = (self.theme, self.interface.language);
        let Some(view) = self.plugin_panels.get_mut(id) else {
            return;
        };
        let mut requests = view.show(ui, theme, language, ready);
        if ready {
            requests.extend(view.due(ctx));
        }
        let plugin = view.plugin().to_owned();
        for request in requests {
            let Some(client) = self.client.clone() else {
                return;
            };
            let plugin = plugin.clone();
            self.dispatch(ctx, async move {
                Update::PluginPanel(id, request.execute(&client, &plugin).await)
            });
        }
    }

    fn plugin_panels_at(&self, place: Placement) -> Vec<PanelId> {
        self.plugin_panels.at(place).map(|(id, _)| id).collect()
    }

    /// Draw every panel of a place, one below the other.
    fn plugin_stack(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, place: Placement) {
        let panels = self.plugin_panels_at(place);
        self.plugin_list(ctx, ui, panels);
    }

    fn plugin_list(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, panels: Vec<PanelId>) {
        for (index, id) in panels.into_iter().enumerate() {
            if index > 0 {
                crate::platform::card_gap(ui);
            }
            self.plugin_panel(ctx, ui, id);
        }
    }

    /// The own page of a plugin. It stays open while the plugin restarts.
    pub(super) fn plugin_page(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, key: PluginKey) {
        title(ui, TitleLevel::Area, self.plugin_panels.page_name(key));
        ui.add_space(theme::tokens(ctx).space.inline);
        let panels = self.plugin_panels.page(key);
        if panels.is_empty() {
            let language = self.interface.language;
            let answer = Banner::new(Severity::Info, language.t("plugins-page-gone"))
                .action(language.t("plugins-page-manage"))
                .show(ui);
            if answer.action {
                self.shell_action(ctx, Action::Settings(SettingsTab::Plugins));
            }
            return;
        }
        egui::ScrollArea::vertical()
            .id_salt(("plugin-page", key))
            .auto_shrink([false, false])
            .show(ui, |ui| self.plugin_list(ctx, ui, panels));
    }

    /// The entries of plugins below the devices of the Rig. Returns the one that was chosen.
    pub(super) fn plugin_entries(
        &self,
        ui: &mut egui::Ui,
        selected: Option<PanelId>,
        language: Language,
    ) -> Option<PanelId> {
        let mut entries = self.plugin_panels.at(Placement::RigTab).peekable();
        entries.peek()?;
        let tokens = theme::tokens(ui.ctx());
        ui.add_space(tokens.space.inline);
        title(ui, TitleLevel::Section, language.t("plugins-from-plugins"));
        let mut chosen = None;
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            for (id, view) in entries {
                let button = egui::Button::selectable(selected == Some(id), view.title())
                    .truncate()
                    .min_size(egui::vec2(0.0, tokens.size.control_height))
                    .right_text("");
                let response = ui.add(button).on_hover_text(view.name());
                focus_ring(ui, &response);
                if response.clicked() {
                    chosen = Some(id);
                }
            }
        });
        chosen
    }

    /// The panels beside the image, where the window is wide enough.
    pub(super) fn plugins_beside_image(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if !self.has_image_panels() || ui.available_width() < BESIDE_IMAGE_FROM {
            return;
        }
        let tokens = theme::tokens(ctx);
        #[allow(clippy::cast_possible_truncation, reason = "a whole number of points")]
        let gap = tokens.space.region as i8;
        egui::Panel::right("plugin-image-panels")
            .exact_size(tokens.size.side_panel_width)
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: gap,
                ..egui::Margin::ZERO
            }))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.plugin_stack(ctx, ui, Placement::ImagingSide);
                    });
            });
    }

    fn has_image_panels(&self) -> bool {
        self.plugin_panels
            .at(Placement::ImagingSide)
            .next()
            .is_some()
    }

    /// Whether Capture needs a tab for the panels.
    pub(super) fn plugins_need_a_tab(&self, ui: &egui::Ui) -> bool {
        self.has_image_panels() && ui.available_width() < BESIDE_IMAGE_FROM
    }

    /// The Plugins tab of Capture.
    pub(super) fn plugins_capture_tab(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        debug_assert_eq!(self.capture_tab, CaptureTab::Plugins);
        egui::ScrollArea::vertical()
            .id_salt("plugin-capture-tab")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.plugin_stack(ctx, ui, Placement::ImagingSide);
            });
    }

    /// Settings > Plugins.
    pub(super) fn plugins_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let ready = self.client.is_some() && self.connection_error.is_none();
        let language = self.interface.language;
        for action in self.plugin_manager.show(ui, language, ready) {
            if let Some(client) = self.client.clone() {
                self.dispatch(ctx, async move {
                    Update::PluginManager(Box::new(action.execute(client).await))
                });
            }
        }
    }
}
