// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Likely mistakes in the loaded sequence, shown before the start. They block nothing.

use super::{Panel, RunStatus};
use crate::theme::components::{Button, Card, CardVariant, Severity};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_sequencer::advice::AdviceKind;

fn words(kind: AdviceKind, language: Language) -> &'static str {
    language.t(match kind {
        AdviceKind::LightsBeforeSlew => "sequence-advice-lights-before-slew",
        AdviceKind::EndlessLoop => "sequence-advice-endless-loop",
        AdviceKind::AutofocusEveryLight => "sequence-advice-autofocus-every-light",
        AdviceKind::NoMeridianFlip => "sequence-advice-no-meridian-flip",
        AdviceKind::FlipWithoutWindow => "sequence-advice-flip-without-window",
        AdviceKind::DomeClosesOverMount => "sequence-advice-dome-closes-over-mount",
    })
}

impl Panel {
    /// Show the advice until the sequence runs. The name of an item leads to it.
    pub(super) fn advice_card(&mut self, ui: &mut egui::Ui, language: Language) {
        if self.advice.is_empty()
            || self
                .active
                .as_ref()
                .is_none_or(|state| state.status == RunStatus::Running)
        {
            return;
        }
        let root = self.tree.as_ref().map(|tree| tree.value.root.id);
        let mut chosen = None;
        Card::new()
            .fill_width()
            .variant(CardVariant::Emphasis(Severity::Info))
            .show(ui, |ui| {
                // In a small window the sequence itself needs the room.
                let roomy = ui.ctx().content_rect().height() >= 700.0;
                let title = format!(
                    "{} ({})",
                    language.t("sequence-advice-title"),
                    self.advice.len()
                );
                egui::CollapsingHeader::new(title)
                    .id_salt("sequence-advice")
                    .default_open(roomy)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("sequence-advice-list")
                            .max_height((ui.ctx().content_rect().height() * 0.25).max(80.0))
                            .show(ui, |ui| {
                                for advice in &self.advice {
                                    ui.horizontal_wrapped(|ui| {
                                        let name = self.name_of(advice.node);
                                        if Some(advice.node) != root
                                            && !name.is_empty()
                                            && ui.add(Button::secondary(name)).clicked()
                                        {
                                            chosen = Some(advice.node);
                                        }
                                        ui.label(words(advice.kind, language));
                                    });
                                }
                            });
                    });
            });
        if let Some(id) = chosen {
            self.selection = Some(id);
            self.scroll_to_selection();
        }
    }
}
