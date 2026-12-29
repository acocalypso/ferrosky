// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence documents: open a saved sequence, start a new one (empty or from a template), save,
//! and import a N.I.N.A. file with its conversion report.

use crate::theme::components::{Severity, status_text};
use eframe::egui::{self, RichText};
use ferrosky_nina_import::{Disposition, ImportResult};
use ferrosky_proto::Uuid;
use ferrosky_sequencer::store::Collection;

use super::net::Entry;
use crate::i18n::tr;
use crate::theme::Theme;
use crate::ui_preferences::Language;

/// Dialog page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Page {
    #[default]
    Open,
    New,
    Save,
    Import,
}

/// What the dialog asks the panel to do.
#[derive(Debug)]
pub(super) enum Action {
    /// Load a library entry (sequence or template).
    Load(Collection, Uuid, String),
    /// Load an empty sequence.
    New,
    /// Save the active definition into a collection; `replace` overwrites the open entry.
    Save {
        collection: Collection,
        name: String,
        replace: bool,
    },
    Import(String),
    /// Load the imported document.
    OpenImported,
    /// Save the imported document as a sequence.
    SaveImported(String),
}

// Stable IDs identify shipped templates. User documents keep their own names,
// even if they happen to match a shipped title.
fn display_name(entry: &Entry, language: Language) -> &str {
    use ferrosky_sequencer::build::{TEMPLATE_CALIBRATION, TEMPLATE_LRGB, TEMPLATE_SHO};
    if !entry.built_in {
        return &entry.name;
    }
    match entry.id {
        TEMPLATE_LRGB => language.t("sequence-template-lrgb"),
        TEMPLATE_SHO => language.t("sequence-template-sho"),
        TEMPLATE_CALIBRATION => language.t("sequence-template-calibration"),
        _ => &entry.name,
    }
}

/// Dialog state.
#[derive(Default)]
pub(super) struct Dialog {
    pub(super) open: bool,
    pub(super) page: Page,
    selected: Option<Uuid>,
    pub(super) name: String,
    path: String,
    picker: crate::path_picker::Picker,
    pub(super) importing: bool,
    pub(super) imported: Option<Result<Box<ImportResult>, String>>,
}

/// What the dialog needs from the panel.
pub(super) struct Context<'a> {
    pub(super) sequences: &'a [Entry],
    pub(super) templates: &'a [Entry],
    /// Why the active definition cannot be replaced now (a run is active, a request is pending).
    pub(super) can_replace: Result<(), String>,
    /// Name of the saved entry that is open, if any.
    pub(super) source: Option<&'a str>,
    pub(super) busy: bool,
    pub(super) error: Option<&'a str>,
}

impl Dialog {
    pub(super) fn open(&mut self, page: Page) {
        self.picker = crate::path_picker::Picker::default();
        self.open = true;
        self.page = page;
        self.selected = None;
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        context: &Context<'_>,
        language: Language,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        let mut action = None;
        let modal = crate::theme::components::Dialog::new(
            "sequence-documents",
            crate::theme::components::DialogSize::Medium,
            language.t("sequence-sequence-documents"),
        )
        .form(ctx, language.t("sequence-close"), |ui| {
            ui.horizontal(|ui| {
                for (page, id) in [
                    (Page::Open, "sequence-documents-tab-open"),
                    (Page::New, "sequence-documents-tab-new"),
                    (Page::Save, "sequence-documents-tab-save"),
                    (Page::Import, "sequence-documents-tab-import"),
                ] {
                    if crate::theme::tab(ui, theme, self.page == page, language.t(id)).clicked() {
                        self.page = page;
                        self.selected = None;
                    }
                }
            });
            ui.separator();
            action = match self.page {
                Page::Open => self.list(ui, theme, context, Collection::Sequences, language),
                Page::New => self.list(ui, theme, context, Collection::Templates, language),
                Page::Save => self.save(ui, context, language),
                Page::Import => self.import(ui, theme, context, language),
            };
            ui.add_space(crate::theme::space(ui).inline);
        });
        if modal.close_requested {
            self.open = false;
        }
        if matches!(
            action,
            Some(Action::Load(..) | Action::New | Action::OpenImported)
        ) {
            self.open = false;
        }
        action
    }

    fn list(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        context: &Context<'_>,
        collection: Collection,
        language: Language,
    ) -> Option<Action> {
        let palette = theme.palette();
        let entries = if collection == Collection::Sequences {
            context.sequences
        } else {
            context.templates
        };
        let mut action = None;
        if collection == Collection::Templates {
            ui.label(language.t("sequence-start-empty-from-template-active"));
            if ui
                .add_enabled(
                    context.can_replace.is_ok(),
                    egui::Button::new(language.t("sequence-empty-sequence")),
                )
                .clicked()
            {
                action = Some(Action::New);
            }
            ui.add_space(crate::theme::space(ui).inline);
        }
        if entries.is_empty() {
            ui.label(
                RichText::new(if collection == Collection::Sequences {
                    language.t("sequence-no-saved-sequences-yet-use-save-keep")
                } else {
                    language.t("sequence-no-templates-yet-save-sequence-as")
                })
                .color(palette.muted),
            );
        } else {
            egui::ScrollArea::vertical()
                .id_salt(("sequence-documents", collection == Collection::Sequences))
                .max_height(260.0)
                .show(ui, |ui| {
                    for entry in entries {
                        // Built-in templates are read-only: using one loads a copy, and saving
                        // it creates a new entry.
                        let label = if entry.built_in {
                            tr!(
                                language,
                                "sequence-built-in-entry",
                                name = display_name(entry, language)
                            )
                        } else {
                            entry.name.clone()
                        };
                        let button =
                            egui::Button::selectable(self.selected == Some(entry.id), label)
                                .min_size(egui::vec2(ui.available_width(), 32.0));
                        let response = ui.add(button);
                        if response.clicked() {
                            self.selected = Some(entry.id);
                        }
                        if response.double_clicked() && context.can_replace.is_ok() {
                            action = Some(Action::Load(
                                collection,
                                entry.id,
                                display_name(entry, language).to_owned(),
                            ));
                        }
                    }
                });
        }
        if let Err(reason) = &context.can_replace {
            ui.label(RichText::new(reason).small().color(palette.muted));
        }
        let entry = self
            .selected
            .and_then(|id| entries.iter().find(|entry| entry.id == id));
        let label = if collection == Collection::Sequences {
            language.t("sequence-open")
        } else {
            language.t("sequence-use-template")
        };
        if ui
            .add_enabled(
                entry.is_some() && context.can_replace.is_ok(),
                crate::theme::components::Button::primary(label),
            )
            .clicked()
            && let Some(entry) = entry
        {
            action = Some(Action::Load(
                collection,
                entry.id,
                display_name(entry, language).to_owned(),
            ));
        }
        action
    }

    fn save(
        &mut self,
        ui: &mut egui::Ui,
        context: &Context<'_>,
        language: Language,
    ) -> Option<Action> {
        let mut action = None;
        ui.horizontal(|ui| {
            let label = ui.label(language.t("sequence-name"));
            ui.add(
                crate::theme::components::input(
                    ui,
                    &mut self.name,
                    crate::theme::components::FieldWidth::Wide,
                    "",
                )
                .char_limit(super::MAX_NAME),
            )
            .labelled_by(label.id);
        });
        let name = self.name.trim().to_owned();
        if name.is_empty() {
            status_text(
                ui,
                Severity::Warning,
                RichText::new(language.t("sequence-enter-name")).small(),
            );
        }
        if let Some(message) = context.error {
            status_text(ui, Severity::Danger, message);
        }
        let ready = !name.is_empty() && !context.busy;
        ui.horizontal_wrapped(|ui| {
            if let Some(source) = context.source
                && ui
                    .add_enabled(
                        ready,
                        crate::theme::components::Button::primary(language.t("sequence-save")),
                    )
                    .on_hover_text(tr!(language, "sequence-overwrites", name = source))
                    .clicked()
            {
                action = Some(Action::Save {
                    collection: Collection::Sequences,
                    name: name.clone(),
                    replace: true,
                });
            }
            let save_new = language.t("sequence-save-as-new-sequence");
            let button = if context.source.is_some() {
                crate::theme::components::Button::secondary(save_new)
            } else {
                crate::theme::components::Button::primary(save_new)
            };
            if ui.add_enabled(ready, button).clicked() {
                action = Some(Action::Save {
                    collection: Collection::Sequences,
                    name: name.clone(),
                    replace: false,
                });
            }
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(language.t("sequence-save-as-template")),
                )
                .clicked()
            {
                action = Some(Action::Save {
                    collection: Collection::Templates,
                    name: name.clone(),
                    replace: false,
                });
            }
        });
        action
    }

    #[allow(clippy::too_many_lines, reason = "one page layout with the report")]
    fn import(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        context: &Context<'_>,
        language: Language,
    ) -> Option<Action> {
        let palette = theme.palette();
        let mut action = None;
        ui.label(language.t("sequence-convert-n-i-n-advanced-sequence-json-on"));
        let before = self.path.clone();
        ui.add_enabled_ui(!self.importing, |ui| {
            self.picker.field(
                ui,
                language,
                language.t("sequence-sequence-file"),
                &mut self.path,
                crate::path_picker::Kind::Sequence,
                "N.I.N.A. (.json, .xml, .ninaTargetSet)",
            );
        });
        if before != self.path {
            self.imported = None;
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(
                    !self.picker.busy() && !self.path.trim().is_empty() && !self.importing,
                    egui::Button::new(language.t("sequence-convert")),
                )
                .clicked()
            {
                self.importing = true;
                self.imported = None;
                action = Some(Action::Import(self.path.clone()));
            }
            if self.importing {
                ui.spinner();
            }
        });
        match &self.imported {
            None => {}
            Some(Err(error)) => {
                status_text(ui, Severity::Danger, error);
            }
            Some(Ok(result)) => {
                let count = |disposition| {
                    result
                        .report
                        .iter()
                        .filter(|entry| entry.disposition == disposition)
                        .count()
                };
                ui.label(
                    RichText::new(tr!(
                        language,
                        "sequence-import-summary",
                        converted = count(Disposition::Mapped),
                        lossy = count(Disposition::Lossy),
                        unknown = count(Disposition::Unknown),
                    ))
                    .strong(),
                );
                egui::ScrollArea::vertical()
                    .id_salt("import-report")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for entry in result
                            .report
                            .iter()
                            .filter(|entry| entry.disposition != Disposition::Mapped)
                        {
                            let state = match entry.disposition {
                                Disposition::Unknown => language.t("sequence-unknown-disabled-2"),
                                _ => language.t("sequence-settings-dropped"),
                            };
                            let source = entry
                                .source_name
                                .as_deref()
                                .or(entry.source_type.as_deref())
                                .unwrap_or(entry.source_path.as_str());
                            ui.label(
                                RichText::new(tr!(
                                    language,
                                    "sequence-import-entry",
                                    state = state,
                                    source = source
                                ))
                                .strong(),
                            );
                            let mut detail = entry.kind.clone();
                            if !entry.unmapped_fields.is_empty() {
                                detail.push_str("; ");
                                detail.push_str(
                                    &entry
                                        .unmapped_fields
                                        .keys()
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(", "),
                                );
                            }
                            ui.label(RichText::new(detail).small().color(palette.muted));
                        }
                    });
                if let Err(reason) = &context.can_replace {
                    ui.label(RichText::new(reason).small().color(palette.muted));
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            context.can_replace.is_ok(),
                            crate::theme::components::Button::primary(
                                language.t("sequence-open-in-editor"),
                            ),
                        )
                        .clicked()
                    {
                        action = Some(Action::OpenImported);
                    }
                    let name = self.name.trim().to_owned();
                    if ui
                        .add_enabled(
                            !name.is_empty() && !context.busy,
                            egui::Button::new(language.t("sequence-save-library")),
                        )
                        .on_hover_text(language.t("sequence-uses-name-on-save-page"))
                        .clicked()
                    {
                        action = Some(Action::SaveImported(name));
                    }
                });
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_shipped_templates_follow_the_display_language() {
        for template in ferrosky_sequencer::build::builtin_templates() {
            let mut entry = Entry {
                id: template.id,
                name: template.name.to_owned(),
                data: serde_json::Value::Null,
                built_in: true,
            };
            assert_ne!(display_name(&entry, Language::German), template.name);
            assert_eq!(display_name(&entry, Language::English), template.name);
            entry.built_in = false;
            assert_eq!(display_name(&entry, Language::German), template.name);
        }
    }
}
