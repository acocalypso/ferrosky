// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile management with an explicit confirmation for deletion.

use super::Request;
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Banner, Button, Dialog, DialogSize, Severity, dialog_actions, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{ProfileSummary, Uuid};

#[derive(Clone, Copy, Default)]
enum Operation {
    #[default]
    Choose,
    Rename,
    Duplicate,
    Delete,
}

#[derive(Default)]
pub(super) struct DialogState {
    open: bool,
    selected: Option<Uuid>,
    operation: Operation,
    name: String,
}

impl DialogState {
    pub(super) fn open(&mut self, selected: Option<Uuid>) {
        self.open = true;
        self.selected = selected;
        self.changed();
    }

    pub(super) fn changed(&mut self) {
        self.operation = Operation::Choose;
        self.name.clear();
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        profiles: &[ProfileSummary],
        language: Language,
        enabled: bool,
        error: Option<&str>,
    ) -> Option<Request> {
        if !self.open {
            return None;
        }
        let selected = profiles
            .iter()
            .find(|profile| Some(profile.id) == self.selected);
        let title = match self.operation {
            Operation::Choose => language.t("equipment-manage-profiles"),
            Operation::Rename => language.t("equipment-rename-profile"),
            Operation::Duplicate => language.t("equipment-duplicate-profile"),
            Operation::Delete => language.t("equipment-delete-profile-question"),
        };
        let response = Dialog::new(("rig.profile", title), DialogSize::Medium, title).show(
            ctx,
            |ui, first| {
                if let Some(message) = error {
                    Banner::new(Severity::Danger, message).show(ui);
                }
                match self.operation {
                    Operation::Choose => {
                        self.choose(ui, profiles, selected, language, enabled);
                        None
                    }
                    Operation::Rename | Operation::Duplicate => selected
                        .and_then(|profile| self.name_field(ui, profile, language, enabled, first)),
                    Operation::Delete => selected
                        .and_then(|profile| self.delete(ui, profile, language, enabled, first)),
                }
            },
        );
        if response.close_requested {
            match self.operation {
                Operation::Choose => self.open = false,
                _ => self.changed(),
            }
        }
        response.inner
    }

    fn choose(
        &mut self,
        ui: &mut egui::Ui,
        profiles: &[ProfileSummary],
        selected: Option<&ProfileSummary>,
        language: Language,
        enabled: bool,
    ) {
        ui.add_enabled_ui(enabled, |ui| {
            let label = ui.label(language.t("equipment-profile"));
            egui::ComboBox::from_id_salt("managed-profile")
                .selected_text(
                    selected.map_or(language.t("equipment-choose-profile"), |profile| {
                        profile.name.as_str()
                    }),
                )
                .truncate()
                .show_ui(ui, |ui| {
                    for profile in profiles {
                        let label = if profile.active {
                            tr!(
                                language,
                                "equipment-profile-active",
                                name = profile.name.as_str()
                            )
                        } else {
                            profile.name.clone()
                        };
                        ui.selectable_value(&mut self.selected, Some(profile.id), label);
                    }
                })
                .response
                .labelled_by(label.id);
            if let Some(profile) = selected {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(Button::secondary(language.t("equipment-rename")))
                        .clicked()
                    {
                        self.name.clone_from(&profile.name);
                        self.operation = Operation::Rename;
                    }
                    if ui
                        .add(Button::secondary(language.t("equipment-duplicate")))
                        .clicked()
                    {
                        self.name = tr!(
                            language,
                            "equipment-copy-name",
                            name = profile.name.as_str()
                        );
                        self.operation = Operation::Duplicate;
                    }
                    if ui
                        .add_enabled(
                            !profile.active,
                            Button::danger(language.t("equipment-delete-profile")),
                        )
                        .on_disabled_hover_text(
                            language.t("equipment-choose-inactive-profile-delete-it"),
                        )
                        .clicked()
                    {
                        self.operation = Operation::Delete;
                    }
                });
                if profile.active {
                    status_text(
                        ui,
                        Severity::Info,
                        language.t("equipment-choose-inactive-profile-delete-it"),
                    );
                }
            }
        });
        if ui
            .add(Button::secondary(language.t("import-open")))
            .clicked()
        {
            self.open = false;
            crate::nina_import::request_open(ui.ctx());
        }
        if ui
            .add(Button::secondary(language.t("equipment-close")))
            .clicked()
        {
            self.open = false;
        }
    }

    fn name_field(
        &mut self,
        ui: &mut egui::Ui,
        profile: &ProfileSummary,
        language: Language,
        enabled: bool,
        first: bool,
    ) -> Option<Request> {
        let label = ui.label(language.t("equipment-profile-name"));
        let entry = ui
            .add_enabled(
                enabled,
                crate::theme::components::input(
                    ui,
                    &mut self.name,
                    crate::theme::components::FieldWidth::Default,
                    "",
                ),
            )
            .labelled_by(label.id);
        if first {
            entry.request_focus();
        }
        let rename = matches!(self.operation, Operation::Rename);
        let name = self.name.trim();
        let can_commit = enabled && !name.is_empty() && (!rename || name != profile.name);
        let caption = if rename {
            language.t("equipment-save-name")
        } else {
            language.t("equipment-create-copy")
        };
        let result = ui
            .horizontal_wrapped(|ui| {
                let commit = ui
                    .add_enabled(can_commit, Button::primary(caption))
                    .clicked();
                let cancel = ui
                    .add(Button::secondary(language.t("equipment-back")))
                    .clicked();
                (commit, cancel)
            })
            .inner;
        if result.1 {
            self.changed();
            return None;
        }
        result.0.then(|| {
            if rename {
                Request::Rename(profile.id, name.to_owned())
            } else {
                Request::Duplicate(profile.id, name.to_owned())
            }
        })
    }

    fn delete(
        &mut self,
        ui: &mut egui::Ui,
        profile: &ProfileSummary,
        language: Language,
        enabled: bool,
        first: bool,
    ) -> Option<Request> {
        ui.label(tr!(
            language,
            "equipment-delete-profile-detail",
            name = profile.name.as_str()
        ));
        ui.add_space(theme::tokens(ui.ctx()).space.stack);
        if enabled && !profile.active {
            let actions = dialog_actions(
                ui,
                Button::danger(language.t("equipment-delete-profile")),
                Button::secondary(language.t("equipment-keep-profile")),
                first,
            );
            if actions.safe.clicked() {
                self.changed();
            }
            actions
                .commit
                .clicked()
                .then_some(Request::Delete(profile.id))
        } else {
            if profile.active {
                ui.label(language.t("equipment-active-profile-cannot-be-deleted"));
            }
            if ui
                .add(Button::secondary(language.t("equipment-back")))
                .clicked()
            {
                self.changed();
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DialogState, Language, Operation};
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use eframe::egui;
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_proto::{ProfileSummary, Timestamp, Uuid};

    #[test]
    fn enter_keeps_an_inactive_profile_at_the_confirmation() {
        let id = Uuid::now_v7();
        let entries = [ProfileSummary {
            id,
            name: "Mobile rig".into(),
            description: String::new(),
            active: false,
            created_at: Timestamp::now(),
            last_used_at: None,
        }];
        let state = DialogState {
            open: true,
            selected: Some(id),
            operation: Operation::Delete,
            name: String::new(),
        };
        let mut initialize = true;
        let mut harness = Harness::builder().build_ctx_state(
            |ctx, state| {
                if std::mem::take(&mut initialize) {
                    Theme::Night.apply(ctx);
                    ctx.request_repaint();
                } else {
                    assert!(
                        state
                            .show(ctx, &entries, Language::English, true, None)
                            .is_none()
                    );
                }
            },
            state,
        );
        harness.run();
        assert!(harness.get_by_label("Keep profile").is_focused());
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert!(matches!(harness.state().operation, Operation::Choose));
    }
}
