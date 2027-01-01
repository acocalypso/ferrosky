// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Settings area: a list of tasks on the left, one page on the right.

use super::{App, SettingsTab, Update};
use crate::settings_panel::{Context, PAGE_WIDTH, sheet};
use crate::theme::{
    self,
    components::{Card, TitleLevel, title},
};
use crate::ui_preferences::Language;
use eframe::egui;

/// Below this content width the list becomes a choice above the page.
const LIST_FROM: f32 = 640.0;

impl SettingsTab {
    /// Every page in list order.
    pub(crate) const ALL: [Self; 17] = [
        Self::SiteTime,
        Self::Telescope,
        Self::Images,
        Self::Guiding,
        Self::Solvers,
        Self::Planning,
        Self::Planetarium,
        Self::Surveys,
        Self::Notifications,
        Self::Web,
        Self::Instances,
        Self::Mcp,
        Self::Plugins,
        Self::Updates,
        Self::Power,
        Self::Workstation,
        Self::Help,
    ];

    /// The name of the page.
    pub(crate) fn name(self, language: Language) -> &'static str {
        language.t(match self {
            Self::SiteTime => "settings-page-site",
            Self::Telescope => "settings-page-telescope",
            Self::Images => "settings-page-images",
            Self::Guiding => "settings-page-guiding",
            Self::Solvers => "app-plate-solving",
            Self::Planning => "settings-page-planning",
            Self::Planetarium => "settings-page-planetarium",
            Self::Surveys => "settings-page-surveys",
            Self::Notifications => "platform-tab-notifications",
            Self::Web => "settings-page-web",
            Self::Instances => "settings-page-instances",
            Self::Mcp => "settings-page-mcp",
            Self::Plugins => "settings-page-plugins",
            Self::Updates => "settings-page-updates",
            Self::Power => "settings-page-power",
            Self::Workstation => "shell-appearance",
            Self::Help => "shell-help",
        })
    }

    /// The part of the profile the page edits.
    fn sheet(self) -> Option<&'static sheet::Sheet> {
        Some(match self {
            Self::SiteTime => &sheet::SITE,
            Self::Telescope => &sheet::TELESCOPE,
            Self::Images => &sheet::IMAGES,
            Self::Guiding => &sheet::GUIDING,
            Self::Planning => &sheet::PLANNING,
            Self::Planetarium => &sheet::PLANETARIUM,
            Self::Help => &sheet::LOGGING,
            _ => return None,
        })
    }
}

impl App {
    /// How the settings of the profile are shown.
    pub(super) fn settings_context(&self) -> Context<'static> {
        Context {
            connected: self.client.is_some() && self.connection_error.is_none(),
            local: self
                .client
                .as_ref()
                .is_some_and(|client| crate::network::is_local(client.base_url())),
            language: self.interface.language,
            camera: None,
        }
    }

    /// Save and load profile settings, whatever page is open.
    pub(super) fn settings_poll(&mut self, ctx: &egui::Context) {
        let context = self.settings_context();
        if let Some(request) = self.settings.poll(ctx, context)
            && let Some(client) = self.client.clone()
        {
            self.dispatch(ctx, async move {
                Update::Settings(Box::new(request.execute(&client).await))
            });
        }
    }

    pub(super) fn settings_workspace(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let tokens = theme::tokens(ctx);
        if self.settings_tab == SettingsTab::Plugins && !self.features.plugins() {
            self.settings_tab = SettingsTab::default();
        }
        title(ui, TitleLevel::Area, language.t("shell-settings"));
        ui.add_space(tokens.space.inline);
        if ui.available_width() < LIST_FROM {
            let list = egui::ComboBox::from_id_salt("settings-page")
                .selected_text(self.settings_tab.name(language))
                .width(tokens.size.field_width[1])
                .show_ui(ui, |ui| {
                    for tab in self.settings_tabs() {
                        ui.selectable_value(&mut self.settings_tab, tab, tab.name(language));
                    }
                });
            crate::theme::components::named(list.response, language.t("shell-settings"));
        } else {
            egui::Panel::left("settings-pages")
                .exact_size(tokens.size.device_list_width_compact)
                .resizable(false)
                .show_separator_line(false)
                .frame(egui::Frame::NONE)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("settings-page-list")
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.settings_list(ui, language));
                });
        }
        #[allow(clippy::cast_possible_truncation, reason = "a whole number of points")]
        let gap = tokens.space.region as i8;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: gap,
                ..egui::Margin::ZERO
            }))
            .show(ui, |ui| self.settings_page(ctx, ui));
    }

    /// The pages of the list. Plugins needs a Ferrosky that runs them.
    fn settings_tabs(&self) -> impl Iterator<Item = SettingsTab> + use<> {
        let plugins = self.features.plugins();
        SettingsTab::ALL
            .into_iter()
            .filter(move |tab| *tab != SettingsTab::Plugins || plugins)
    }

    fn settings_list(&mut self, ui: &mut egui::Ui, language: Language) {
        let height = theme::tokens(ui.ctx()).size.control_height;
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            for tab in self.settings_tabs() {
                let selected = self.settings_tab == tab;
                let button = egui::Button::selectable(selected, tab.name(language))
                    .min_size(egui::vec2(0.0, height))
                    .right_text("");
                let response = ui.add(button);
                theme::components::focus_ring(ui, &response);
                if response.clicked() {
                    if tab == SettingsTab::Solvers {
                        self.solvers.opened();
                    }
                    self.settings_tab = tab;
                }
            }
        });
    }

    /// Settings > Restart and shut down.
    fn power_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        use crate::platform::power::{Link, Reach};
        let context = self.settings_context();
        let link = Link {
            reach: if !context.connected {
                Reach::Nothing
            } else if self.features.host_power() {
                Reach::Computer
            } else {
                Reach::Ferrosky
            },
            local: context.local,
            busy: self.snapshot.as_ref().is_some_and(|s| s.active_work),
        };
        if let Some(action) = self.power.show(ui, self.interface.language, link)
            && let Some(client) = self.client.clone()
        {
            self.dispatch(
                ctx,
                async move { Update::Power(action.execute(client).await) },
            );
        }
    }

    fn settings_page(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        match self.settings_tab {
            SettingsTab::Notifications => return self.notifications_settings(ctx, ui),
            SettingsTab::Web => return self.web_settings(ctx, ui),
            SettingsTab::Instances => return self.instances_settings(ctx, ui),
            SettingsTab::Surveys => {
                let connected = self.settings_context().connected;
                if let Some(action) = self.surveys.show(ui, language, self.theme, connected)
                    && let Some(client) = self.client.clone()
                {
                    self.dispatch(ctx, async move {
                        Update::Survey(Box::new(action.execute(client).await))
                    });
                }
                return;
            }
            _ => {}
        }
        egui::ScrollArea::vertical()
            .id_salt(("settings-page", self.settings_tab))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(PAGE_WIDTH));
                if self.settings_tab == SettingsTab::Workstation {
                    Card::new()
                        .fill_width()
                        .title(language.t("shell-appearance"))
                        .show(ui, |ui| self.appearance(ctx, ui));
                } else if self.settings_tab == SettingsTab::Help {
                    self.help_settings(ctx, ui);
                } else if self.settings_tab == SettingsTab::Solvers {
                    self.solver_settings(ctx, ui);
                }
                if let Some(sheet) = self.settings_tab.sheet() {
                    let name = self.settings_tab.name(language);
                    let heading = (self.settings_tab != SettingsTab::Help).then_some(name);
                    let mut card = Card::new().fill_width();
                    if let Some(heading) = heading {
                        card = card.title(heading);
                    }
                    let context = self.settings_context();
                    card.show(ui, |ui| self.settings.show(ui, sheet, context));
                }
                if self.settings_tab == SettingsTab::Images {
                    crate::platform::card_gap(ui);
                    let frame = self.capture.frame_size();
                    self.host_load.images_card(ui, language, frame);
                }
                if self.settings_tab == SettingsTab::SiteTime {
                    crate::platform::card_gap(ui);
                    self.site_time_settings(ctx, ui);
                }
                if self.settings_tab == SettingsTab::Plugins {
                    self.plugins_settings(ctx, ui);
                }
                if self.settings_tab == SettingsTab::Updates {
                    self.updates_settings(ctx, ui);
                }
                if self.settings_tab == SettingsTab::Power {
                    self.power_settings(ctx, ui);
                }
                if self.settings_tab == SettingsTab::Mcp {
                    self.mcp_settings(ctx, ui);
                }
            });
    }
}
