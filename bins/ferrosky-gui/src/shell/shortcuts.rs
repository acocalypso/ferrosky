// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Keyboard shortcuts of the frame and the shortcut sheet (F1).
//!
//! Esc never stops hardware directly (decision D6): with no popup or dialog open it opens the
//! confirmation for the most recently started action; Shift+Esc or Ctrl+Shift+Esc asks to stop
//! everything.

use super::{Action, Area, Confirm, Safety, Shell};
use crate::i18n::tr;
use crate::theme::components::{Button, Dialog, DialogSize};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui::{self, Key, Modifiers, RichText};

/// Night ceiling step of Ctrl+Shift+Up and Down.
pub(crate) const DIM_STEP: f32 = 0.1;

/// What the shortcuts may do this frame.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Context {
    /// A popup, dialog or connection screen has priority over the workstation.
    pub(crate) overlay: bool,
    /// Night is on (the ceiling keys only act then).
    pub(crate) night: bool,
}

/// Read and consume the frame's shortcuts.
pub(crate) fn read(
    ctx: &egui::Context,
    shell: &Shell,
    safety: &Safety,
    keys: Context,
) -> Vec<Action> {
    let mut actions = Vec::new();
    let command_shift = Modifiers::COMMAND | Modifiers::SHIFT;
    let pressed =
        |modifiers: Modifiers, key: Key| ctx.input_mut(|input| input.consume_key(modifiers, key));
    if pressed(command_shift, Key::N) {
        actions.push(Action::ToggleNight);
    }
    // Windows reserves Ctrl+Shift+Esc for the task manager, so Shift+Esc does the same.
    if (pressed(command_shift, Key::Escape) || pressed(Modifiers::SHIFT, Key::Escape))
        && safety.any()
        && shell.confirm.is_none()
    {
        actions.push(Action::Confirm(Confirm::All));
    }
    if keys.overlay {
        return actions;
    }
    if keys.night {
        if pressed(command_shift, Key::ArrowUp) {
            actions.push(Action::Dim(DIM_STEP));
        }
        if pressed(command_shift, Key::ArrowDown) {
            actions.push(Action::Dim(-DIM_STEP));
        }
    }
    if pressed(command_shift, Key::Tab) {
        actions.push(Action::CycleTab(false));
    } else if pressed(Modifiers::COMMAND, Key::Tab) {
        actions.push(Action::CycleTab(true));
    }
    for area in Area::rail() {
        let key = area
            .digit()
            .and_then(|digit| Key::from_name(&digit.to_string()));
        if key.is_some_and(|key| pressed(Modifiers::COMMAND, key)) {
            actions.push(Action::Open(area));
        }
    }
    if pressed(Modifiers::COMMAND, Key::Comma) {
        actions.push(Action::Open(Area::Settings));
    }
    if pressed(Modifiers::NONE, Key::F1) {
        actions.push(Action::Help);
    }
    // Esc closes an open popup or dialog first; only a bare Esc asks to stop.
    if shell.confirm.is_none()
        && let Some(stop) = shell.most_recent()
        && pressed(Modifiers::NONE, Key::Escape)
    {
        actions.push(Action::Confirm(Confirm::One(stop)));
    }
    actions
}

/// The shortcut sheet; returns `true` when it should close.
pub(crate) fn help(ctx: &egui::Context, language: Language) -> bool {
    let t = theme::tokens(ctx);
    let modifier = super::modifier(ctx, language);
    let rows: Vec<(String, &str)> = vec![
        (
            format!("{modifier}+1 .. {modifier}+0"),
            language.t("shell-open-phase-night"),
        ),
        (format!("{modifier}+,"), language.t("shell-open-settings")),
        (
            tr!(language, "shell-keys-tabs", modifier = modifier),
            language.t("shell-next-previous-tab"),
        ),
        (
            language.t("shell-up-down-enter").to_owned(),
            language.t("shell-move-in-rail-open-area"),
        ),
        (
            "Esc".to_owned(),
            language.t("shell-close-top-layer-otherwise-ask-stop"),
        ),
        (
            tr!(language, "shell-keys-stop-all", modifier = modifier),
            language.t("shell-ask-stop-everything"),
        ),
        (
            tr!(language, "shell-keys-night", modifier = modifier),
            language.t("shell-night-on-off"),
        ),
        (
            tr!(language, "shell-keys-brightness", modifier = modifier),
            language.t("shell-brighter-dimmer-at-night"),
        ),
        (
            tr!(language, "shell-keys-zoom", modifier = modifier),
            language.t("shell-larger-smaller-interface"),
        ),
        ("F1".to_owned(), language.t("shell-this-sheet")),
    ];
    let response = Dialog::new(
        "ferrosky.shortcuts",
        DialogSize::Medium,
        language.t("shell-keyboard-shortcuts"),
    )
    .show(ctx, |ui, first| {
        // Two wrapping columns of at most half the width each, scrolling on small windows, so
        // the long German key names never push the sheet past the window.
        let column = (ui.available_width() - t.space.section) / 2.0;
        Dialog::scroll_body(ui, |ui| {
            egui::Grid::new("ferrosky.shortcuts.grid")
                .num_columns(2)
                .max_col_width(column)
                .spacing(egui::vec2(t.space.section, t.space.stack))
                .show(ui, |ui| {
                    for (keys, what) in &rows {
                        ui.add(egui::Label::new(RichText::new(keys).monospace()).wrap());
                        ui.add(egui::Label::new(*what).wrap());
                        ui.end_row();
                    }
                });
        });
        ui.add_space(t.space.section);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close = ui.add(Button::secondary(language.t("shell-close")));
            if first {
                close.request_focus();
            }
            close.clicked()
        })
        .inner
    });
    response.inner || response.close_requested
}
