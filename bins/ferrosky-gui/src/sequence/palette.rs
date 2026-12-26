// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Searchable list of addable item types, generated from `GET /sequencer/item-types` so that
//! plugin types appear without GUI changes.

use std::collections::HashMap;

use eframe::egui::{self, RichText};
use ferrosky_sequencer::registry::{Availability, ItemCategory, ItemType};

use super::{labels, model};
use crate::i18n::tr;
use crate::theme::Palette;
use crate::ui_preferences::Language;

/// One palette entry.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub(super) kind: String,
    pub(super) name: String,
    pub(super) category: ItemCategory,
    /// Palette section from the registry (`groupName`), such as "Imaging".
    pub(super) group: String,
    /// Why the daemon cannot run this type.
    pub(super) unavailable: Option<String>,
}

/// Drag payload of a palette entry.
#[derive(Clone, Debug)]
pub(super) struct NewItem(pub(super) String);

/// Display order of the category groups.
pub(super) const GROUPS: [ItemCategory; 4] = [
    ItemCategory::Instruction,
    ItemCategory::Container,
    ItemCategory::Trigger,
    ItemCategory::Condition,
];

pub(super) fn group_name(category: ItemCategory, language: Language) -> &'static str {
    match category {
        ItemCategory::Instruction => language.t("sequence-instructions"),
        ItemCategory::Container => language.t("sequence-blocks"),
        ItemCategory::Trigger => language.t("sequence-triggers"),
        ItemCategory::Condition => language.t("sequence-conditions"),
    }
}

/// Addable types matching `query`, grouped by category and sorted by name. Every word of the
/// query must appear in the display name, the kind or the category name.
pub(super) fn filter(
    types: &HashMap<String, ItemType>,
    query: &str,
    language: Language,
) -> Vec<Choice> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut choices: Vec<Choice> = types
        .values()
        .filter(|item| !model::structural(&item.kind))
        .filter(|item| {
            if words.is_empty() {
                return true;
            }
            let haystack = [
                &item.display_name,
                item.kind.as_str(),
                &item.group_name,
                group_name(item.category, Language::English),
                labels::item(item, language),
                labels::group(item, language),
                group_name(item.category, language),
            ]
            .join(" ")
            .to_lowercase();
            words.iter().all(|word| haystack.contains(word.as_str()))
        })
        .map(|item| Choice {
            kind: item.kind.clone(),
            name: labels::item(item, language).to_owned(),
            category: item.category,
            group: labels::group(item, language).to_owned(),
            unavailable: match &item.availability {
                Availability::Available => None,
                Availability::Unavailable { reason } => Some(reason.clone()),
            },
        })
        .collect();
    choices.sort_by(|a, b| {
        let group = |choice: &Choice| GROUPS.iter().position(|g| *g == choice.category);
        group(a)
            .cmp(&group(b))
            .then_with(|| a.group.to_lowercase().cmp(&b.group.to_lowercase()))
            .then_with(|| a.unavailable.is_some().cmp(&b.unavailable.is_some()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    choices
}

/// Palette state.
#[derive(Default)]
pub(super) struct View {
    pub(super) query: String,
    /// Keyboard highlight among the enabled results.
    pub(super) highlight: usize,
    /// Move keyboard focus to the search field on the next frame.
    pub(super) focus: bool,
}

impl View {
    /// Render the palette. Returns the kind to add when one was chosen.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        types: &HashMap<String, ItemType>,
        can_add: bool,
        language: Language,
    ) -> Option<String> {
        let search = ui.add(
            crate::theme::components::input(
                ui,
                &mut self.query,
                crate::theme::components::FieldWidth::Default,
                language.t("sequence-search-items-ctrl-k"),
            )
            .desired_width(f32::INFINITY),
        );
        if std::mem::take(&mut self.focus) {
            search.request_focus();
        }
        if search.changed() {
            self.highlight = 0;
        }
        let choices = filter(types, &self.query, language);
        let enabled: Vec<&Choice> = choices
            .iter()
            .filter(|choice| choice.unavailable.is_none())
            .collect();
        let mut chosen = None;
        if search.has_focus() {
            ui.input_mut(|input| {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    self.highlight = (self.highlight + 1).min(enabled.len().saturating_sub(1));
                }
                if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    self.highlight = self.highlight.saturating_sub(1);
                }
            });
        }
        if search.lost_focus()
            && ui.input(|input| input.key_pressed(egui::Key::Enter))
            && can_add
            && let Some(choice) = enabled.get(self.highlight)
        {
            chosen = Some(choice.kind.clone());
        }
        let highlighted = enabled
            .get(self.highlight)
            .map(|choice| choice.kind.as_str());
        if types.is_empty() {
            ui.label(
                RichText::new(language.t("sequence-loading-item-catalogue")).color(palette.muted),
            );
            return None;
        }
        if choices.is_empty() {
            ui.label(
                RichText::new(tr!(
                    language,
                    "sequence-no-item-matches",
                    query = self.query.trim()
                ))
                .color(palette.muted),
            );
            if ui.button(language.t("sequence-clear-search")).clicked() {
                self.query.clear();
            }
            return None;
        }
        egui::ScrollArea::vertical()
            .id_salt("sequence-palette")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let mut current: Option<(ItemCategory, &str)> = None;
                for choice in &choices {
                    let section = (choice.category, choice.group.as_str());
                    if current != Some(section) {
                        current = Some(section);
                        ui.add_space(crate::theme::space(ui).inline / 2.0);
                        let title = if choice.group.is_empty() {
                            group_name(choice.category, language).to_owned()
                        } else {
                            format!(
                                "{} / {}",
                                group_name(choice.category, language),
                                choice.group
                            )
                        };
                        ui.label(RichText::new(title).small().strong().color(palette.muted));
                    }
                    if let Some(kind) = entry(
                        ui,
                        palette,
                        choice,
                        can_add,
                        search.has_focus() && highlighted == Some(&choice.kind),
                        language,
                    ) {
                        chosen = Some(kind);
                    }
                }
            });
        chosen
    }
}

fn entry(
    ui: &mut egui::Ui,
    palette: Palette,
    choice: &Choice,
    can_add: bool,
    highlighted: bool,
    language: Language,
) -> Option<String> {
    let available = choice.unavailable.is_none();
    let mut chosen = None;
    let button = egui::Button::selectable(highlighted, choice.name.as_str())
        .truncate()
        .sense(egui::Sense::click_and_drag())
        .frame_when_inactive(false)
        .min_size(egui::vec2(
            ui.available_width(),
            crate::theme::tokens(ui.ctx()).size.tree_row,
        ));
    let response = ui.add_enabled(available && can_add, button);
    if response.clicked() {
        chosen = Some(choice.kind.clone());
    }
    response.dnd_set_drag_payload(NewItem(choice.kind.clone()));
    let tip = match &choice.unavailable {
        Some(reason) => tr!(
            language,
            "sequence-palette-unavailable-tooltip",
            kind = choice.kind.as_str(),
            reason = reason.as_str()
        ),
        None => tr!(
            language,
            "sequence-palette-tooltip",
            kind = choice.kind.as_str()
        ),
    };
    response
        .on_hover_text(tip)
        .on_disabled_hover_text(choice.unavailable.as_deref().unwrap_or_default());
    if let Some(reason) = &choice.unavailable {
        ui.label(RichText::new(reason).small().color(palette.muted));
    }
    chosen
}
