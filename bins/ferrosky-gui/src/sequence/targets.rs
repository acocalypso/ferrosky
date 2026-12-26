// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! "Add target": pick a catalogue object, a saved target or typed coordinates, then add a target
//! block to the sequence or keep the target in the library.

use eframe::egui::{self, RichText};
use ferrosky_proto::Uuid;
use ferrosky_sequencer::{
    Node,
    build::{ExposurePlan, TargetSpec},
};
use serde_json::{Map, Value};

use super::inspector::TargetDraft;
use super::model::RotationSlot;
use super::net::Entry;
use crate::i18n::tr;
use crate::targets::{self, Selection};
use crate::theme::Theme;
use crate::ui_preferences::Language;

/// What the dialog asks the panel to do.
pub(super) enum Action {
    Search(targets::Search),
    /// Add this target block.
    Add(Node),
    /// Point this target block of the sequence at another object.
    Update(Uuid, Change),
    /// Save to the target library.
    Save(TargetSpec),
}

/// New object for an existing target block.
pub(super) struct Change {
    /// Name and J2000 coordinates.
    pub(super) params: Map<String, Value>,
    /// Sky position angle, or `None` to keep the current one.
    pub(super) rotation: Option<f64>,
}

/// A target block of the loaded sequence that can be updated.
pub(super) struct Block {
    pub(super) id: Uuid,
    pub(super) name: String,
    /// Whether it already has coordinates.
    pub(super) positioned: bool,
    pub(super) rotation: RotationSlot,
    /// Reason why it cannot be changed now.
    pub(super) editable: Result<(), String>,
}

/// What the dialog shows besides its own state.
pub(super) struct Context<'a> {
    pub(super) saved: &'a [Entry],
    pub(super) blocks: &'a [Block],
    pub(super) connected: bool,
    /// Reason why adding is not possible.
    pub(super) can_add: &'a Result<(), String>,
}

/// What happens to the chosen object.
#[derive(Clone, Copy, Default, PartialEq)]
enum Destination {
    /// Fill the first target block without coordinates, for example from a template; otherwise
    /// add a new one.
    #[default]
    Auto,
    New,
    Block(Uuid),
}

/// Dialog state.
#[derive(Default)]
pub(super) struct Dialog {
    pub(super) open: bool,
    pub(super) picker: targets::Picker,
    pub(super) draft: TargetDraft,
    library: Option<Uuid>,
    destination: Destination,
}

impl Dialog {
    pub(super) fn open(&mut self) {
        self.destination = Destination::Auto;
        self.open = true;
    }

    /// Choose another object for an existing target block.
    pub(super) fn open_for(&mut self, block: Uuid) {
        self.draft = TargetDraft::default();
        self.library = None;
        self.open();
        self.destination = Destination::Block(block);
    }

    /// Open with a target chosen in another workspace.
    pub(super) fn stage(&mut self, selection: Selection) {
        self.fill(selection);
        self.open();
    }

    fn fill(&mut self, selection: Selection) {
        self.draft = TargetDraft {
            name: selection.name,
            rotation: selection
                .rotation_deg
                .map_or_else(String::new, |angle| angle.to_string()),
            ..TargetDraft::default()
        };
        self.draft
            .set_position(selection.coordinates.ra_deg, selection.coordinates.dec_deg);
        self.library = None;
    }

    fn block<'a>(&self, blocks: &'a [Block]) -> Option<&'a Block> {
        match self.destination {
            Destination::New => None,
            Destination::Block(id) => blocks.iter().find(|block| block.id == id),
            Destination::Auto => blocks
                .iter()
                .find(|block| !block.positioned && block.editable.is_ok()),
        }
    }

    /// Choose between a new target block and one that is already in the sequence.
    fn show_destination(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        blocks: &[Block],
        language: Language,
    ) {
        if blocks.is_empty() {
            return;
        }
        let current = self.block(blocks).map(|block| block.id);
        let title = |index: usize, block: &Block| format!("{}: {}", index + 1, block.name);
        let selected = blocks
            .iter()
            .position(|block| Some(block.id) == current)
            .map_or_else(
                || language.t("sequence-new-target").to_owned(),
                |index| title(index, &blocks[index]),
            );
        egui::ComboBox::from_label(language.t("sequence-use-target-for"))
            .selected_text(selected)
            .truncate()
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(current.is_none(), language.t("sequence-new-target"))
                    .clicked()
                {
                    self.destination = Destination::New;
                }
                for (index, block) in blocks.iter().enumerate() {
                    if ui
                        .selectable_label(current == Some(block.id), title(index, block))
                        .clicked()
                    {
                        self.destination = Destination::Block(block.id);
                    }
                }
            });
        let Some(block) = self.block(blocks) else {
            return;
        };
        let muted = theme.palette().muted;
        let mut hint = |text: String| {
            ui.label(RichText::new(text).small().color(muted));
        };
        hint(language.t("sequence-update-target-keeps-steps").to_owned());
        let angle = self.draft.rotation(language).ok().flatten();
        match (block.rotation, angle) {
            (RotationSlot::Step(Some(current)), None) => hint(tr!(
                language,
                "sequence-update-target-keeps-rotation",
                angle = current
            )),
            (RotationSlot::Missing, Some(_)) => {
                hint(language.t("sequence-update-target-no-rotation").to_owned());
            }
            _ => {}
        }
    }

    fn pick_saved(&mut self, entry: &Entry) {
        self.library = Some(entry.id);
        self.draft = TargetDraft::from_library(&entry.data);
        if self.draft.name.is_empty() {
            self.draft.name.clone_from(&entry.name);
        }
    }

    /// Render the dialog while open.
    #[allow(clippy::too_many_lines, reason = "one dialog layout, top to bottom")]
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        context: &Context<'_>,
        language: Language,
    ) -> Option<Action> {
        let Context {
            saved,
            blocks,
            connected,
            can_add,
        } = *context;
        if !self.open {
            return None;
        }
        let palette = theme.palette();
        let mut action = None;
        let mut closed = false;
        let modal = crate::theme::components::Dialog::new(
            "sequence-add-target",
            crate::theme::components::DialogSize::Medium,
            language.t("sequence-add-target"),
        )
        .show(ctx, |ui, first| {
            crate::theme::components::Dialog::scroll_body(ui, |ui| {
                match self.picker.show(ui, palette, language, connected, true) {
                    Some(targets::Action::Search(search)) => action = Some(Action::Search(search)),
                    Some(targets::Action::Select(target)) => {
                        let target = *target;
                        if let Some(coordinates) = target.coordinates {
                            self.fill(Selection {
                                name: target.name,
                                coordinates,
                                rotation_deg: None,
                            });
                        }
                    }
                    None => {}
                }
                ui.add_space(crate::theme::space(ui).inline);
                if saved.is_empty() {
                    ui.label(
                        RichText::new(language.t("targets-no-saved-targets")).color(palette.muted),
                    );
                } else {
                    let current = self
                        .library
                        .and_then(|id| saved.iter().find(|entry| entry.id == id))
                        .map_or(language.t("sequence-choose-saved-target"), |entry| {
                            entry.name.as_str()
                        });
                    let mut chosen = None;
                    egui::ComboBox::from_label(language.t("sequence-target-library"))
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for entry in saved {
                                if ui
                                    .selectable_label(self.library == Some(entry.id), &entry.name)
                                    .clicked()
                                {
                                    chosen = Some(entry.clone());
                                }
                            }
                        });
                    if let Some(entry) = chosen {
                        self.pick_saved(&entry);
                    }
                }
                ui.add_space(crate::theme::space(ui).inline);
                ui.separator();
                self.show_destination(ui, theme, blocks, language);
                ui.add_space(crate::theme::space(ui).inline);
                self.draft.show(ui, true, language);
                if let Err(reason) = self
                    .block(blocks)
                    .map_or(can_add, |existing| &existing.editable)
                {
                    ui.label(RichText::new(reason).small().color(palette.muted));
                }
            });
            let block = self.draft.block(language);
            let existing = self.block(blocks);
            let allowed = existing.map_or(can_add, |existing| &existing.editable);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        block.is_ok() && allowed.is_ok(),
                        crate::theme::components::Button::primary(language.t(
                            if existing.is_some() {
                                "sequence-update-target"
                            } else {
                                "sequence-add-sequence"
                            },
                        )),
                    )
                    .clicked()
                    && let Ok(block) = &block
                {
                    action = match existing {
                        Some(existing) => self
                            .draft
                            .params(language)
                            .and_then(|params| {
                                let rotation = self.draft.rotation(language)?;
                                Ok(Action::Update(existing.id, Change { params, rotation }))
                            })
                            .ok(),
                        None => Some(Action::Add(block.clone())),
                    };
                    self.open = false;
                }
                if ui
                    .add_enabled(
                        block.is_ok(),
                        egui::Button::new(language.t("sequence-save-library")),
                    )
                    .clicked()
                    && let Ok(spec) = self.draft.spec(ExposurePlan::default(), language)
                {
                    action = Some(Action::Save(spec));
                }
                let close = ui.add(crate::theme::components::Button::secondary(
                    language.t("sequence-close"),
                ));
                if first {
                    close.request_focus();
                }
                closed = close.clicked();
            });
        });
        if modal.close_requested || closed {
            self.open = false;
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::{Coordinates, EpochDto};

    #[test]
    fn staged_catalogue_coordinates_build_a_target_without_retyping() {
        let mut dialog = Dialog::default();
        for (name, ra_deg, dec_deg) in [
            ("ESO311-012", 116.891_874_999_999_98, -41.452_138_888_888_89),
            ("M42", 83.818_666_666_666_64, -5.389_666_666_666_667),
            ("M31", 10.684_708_333, 41.268_75),
            ("Zero", 0.0, 0.0),
            ("Near wrap", 359.999_999, -89.999_999),
        ] {
            dialog.stage(Selection {
                name: name.into(),
                coordinates: Coordinates {
                    ra_deg,
                    dec_deg,
                    epoch: EpochDto::J2000,
                },
                rotation_deg: None,
            });
            assert!(!dialog.draft.ra.contains('?'));
            assert!(dialog.draft.ra.contains('h') && dialog.draft.dec.contains('°'));
            for language in [Language::English, Language::German] {
                let params = dialog.draft.params(language).unwrap();
                assert_eq!(params["target"]["raDeg"], ra_deg);
                assert_eq!(params["target"]["decDeg"], dec_deg);
                assert!(dialog.draft.block(language).is_ok());
            }
            dialog.draft.ra = "12 00 00".into();
            let edited = dialog.draft.params(Language::English).unwrap();
            assert_eq!(edited["target"]["raDeg"], 180.0);
            assert_eq!(edited["target"]["decDeg"], dec_deg);
        }
    }

    #[test]
    fn add_catalogue_target_button_submits_without_a_mount() {
        use crate::test_window::BuildCtxOnly;
        use egui_kittest::{Harness, kittest::Queryable};
        for (name, ra_deg, dec_deg) in [
            ("M42", 83.818_666_666_666_64, -5.389_666_666_666_667),
            ("ESO311-012", 116.891_874_999_999_98, -41.452_138_888_888_89),
        ] {
            let mut dialog = Dialog::default();
            dialog.stage(Selection {
                name: name.into(),
                coordinates: Coordinates {
                    ra_deg,
                    dec_deg,
                    epoch: EpochDto::J2000,
                },
                rotation_deg: None,
            });
            if name == "M42" {
                assert_eq!(dialog.draft.ra, "05h 35m 16.48s");
                assert_eq!(dialog.draft.dec, "-05° 23' 22.80\"");
            }
            let context = Context {
                saved: &[],
                blocks: &[],
                connected: true,
                can_add: &Ok(()),
            };
            let mut added = None;
            let mut initialize = true;
            {
                let mut harness = Harness::builder()
                    .with_size([1260., 720.])
                    .build_ctx(|ctx| {
                        if std::mem::take(&mut initialize) {
                            Theme::Dark.apply(ctx);
                            ctx.request_repaint();
                            return;
                        }
                        if let Some(Action::Add(block)) =
                            dialog.show(ctx, Theme::Dark, &context, Language::English)
                        {
                            added = Some(block);
                        }
                    });
                harness.run_steps(3);
                harness.get_by_label("Add to sequence").click();
                harness.run_steps(3);
            }
            let block = added.unwrap();
            assert_eq!(block.params["name"], name);
            assert_eq!(block.params["target"]["raDeg"], ra_deg);
            assert_eq!(block.params["target"]["decDeg"], dec_deg);
        }
    }

    #[test]
    fn dialog_fills_an_empty_block_or_updates_the_chosen_one_at_the_minimum_window() {
        use crate::test_window::BuildCtxOnly;
        use egui_kittest::{Harness, kittest::Queryable};
        let (first, second) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let block = |id, name: &str, positioned| Block {
            id,
            name: name.into(),
            positioned,
            rotation: RotationSlot::Center,
            editable: Ok(()),
        };
        // (first block has coordinates, opened for a block, button, updated block)
        for (positioned, chosen, button, expected) in [
            (false, None, "Update target", Some(first)),
            (true, None, "Add to sequence", None),
            (true, Some(second), "Update target", Some(second)),
        ] {
            let blocks = [
                block(first, "M 42", positioned),
                block(second, "M 31", true),
            ];
            let mut dialog = Dialog::default();
            let selection = Selection {
                name: "NGC 7000".into(),
                coordinates: Coordinates {
                    ra_deg: 314.7,
                    dec_deg: 44.3,
                    epoch: EpochDto::J2000,
                },
                rotation_deg: Some(30.0),
            };
            if let Some(id) = chosen {
                dialog.open_for(id);
                dialog.fill(selection);
            } else {
                dialog.stage(selection);
            }
            let context = Context {
                saved: &[],
                blocks: &blocks,
                connected: true,
                can_add: &Ok(()),
            };
            let mut result = None;
            let mut initialize = true;
            {
                let mut harness = Harness::builder().with_size([810., 550.]).build_ctx(|ctx| {
                    if std::mem::take(&mut initialize) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                        return;
                    }
                    if let Some(action) = dialog.show(ctx, Theme::Dark, &context, Language::English)
                    {
                        result = Some(action);
                    }
                });
                harness.run_steps(3);
                let button = harness.get_by_label(button);
                assert!(button.rect().bottom() <= 550.0, "{:?}", button.rect());
                button.click();
                harness.run_steps(3);
            }
            match (result.unwrap(), expected) {
                (Action::Update(id, change), Some(expected)) => {
                    assert_eq!(id, expected);
                    assert_eq!(change.params["name"], "NGC 7000");
                    assert_eq!(change.rotation, Some(30.0));
                }
                (Action::Add(block), None) => assert_eq!(block.params["name"], "NGC 7000"),
                _ => panic!("wrong action"),
            }
        }
    }
}
