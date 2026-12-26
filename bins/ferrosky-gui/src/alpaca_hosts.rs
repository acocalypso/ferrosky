// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Direct Alpaca servers for the current equipment profile.

use crate::i18n::tr;
use crate::ui_preferences::Language;
use eframe::egui::{self, Button, RichText};
use ferrosky_client::Client;
use ferrosky_proto::AlpacaHosts;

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
                    .and_then(|problem| problem.extensions.get("errors"))
                    .and_then(|errors| errors.pointer("/0/message"))
                    .and_then(serde_json::Value::as_str)
                    .map_or_else(|| error.to_string(), str::to_owned)
            }),
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    hosts: Option<AlpacaHosts>,
    draft: String,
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

    pub(super) fn apply(&mut self, update: Update) {
        if self.generation != update.generation {
            return;
        }
        self.loading = false;
        match update.result {
            Ok(hosts) => {
                self.hosts = Some(hosts);
                self.error = None;
                if update.saved {
                    self.draft.clear();
                }
            }
            Err(error) => self.error = Some(error),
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
        let action = egui::CollapsingHeader::new(language.t("equipment-alpaca-servers"))
            .show(ui, |ui| self.contents(ui, enabled, discovered, language))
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
        discovered: &[String],
        language: Language,
    ) -> Option<Action> {
        let enabled = enabled && !self.loading;
        if enabled && self.hosts.is_none() && self.error.is_none() {
            return Some(Action::Load);
        }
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
        if ui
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
        let mut add = false;
        ui.horizontal(|ui| {
            let label = ui.label(language.t("equipment-alpaca-server-address"));
            let response = ui
                .add_enabled(
                    enabled,
                    crate::theme::components::input(
                        ui,
                        &mut self.draft,
                        crate::theme::components::FieldWidth::Default,
                        language.t("equipment-alpaca-address-hint"),
                    ),
                )
                .labelled_by(label.id);
            add = ui
                .add_enabled(
                    enabled && !self.draft.trim().is_empty(),
                    Button::new(language.t("equipment-alpaca-add")),
                )
                .clicked()
                || enabled
                    && response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter))
                    && !self.draft.trim().is_empty();
        });
        if add {
            let mut updated = hosts.clone();
            updated.urls.push(self.draft.trim().to_owned());
            self.removed = None;
            return Some(Action::Save(updated));
        }
        if !hosts.urls.is_empty() {
            ui.label(RichText::new(language.t("equipment-alpaca-rescan-hint")).small());
        }
        None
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
