// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The STOP button at the right end of the top bar and the confirmation of the keyboard path.
//! STOP is always active and acts at once on a click; the keyboard path (Esc, Shift+Esc) asks
//! first with the focus on "Keep running".

use super::{Action, Confirm, Safety, Stop};
use crate::i18n::tr;
use crate::theme::components::{Button, Dialog, DialogSize, dialog_actions};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui;

/// Accessible name of the STOP button and label of the confirmation.
pub(crate) fn stop_all_label(language: Language) -> &'static str {
    language.t("shell-stop-all")
}

/// Draw STOP into the row of the top bar. It is painted on a layer above every dialog (a waiting
/// prompt never hides it), except while its own confirmation is open.
pub(crate) fn button(ui: &mut egui::Ui, language: Language, confirming: bool) -> Option<Action> {
    let t = theme::tokens(ui.ctx());
    let modifier = super::modifier(ui.ctx(), language);
    let size = egui::vec2(
        t.size.stop_width,
        t.size.danger_min.max(t.size.control_height),
    );
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let order = if confirming {
        egui::Order::Middle
    } else {
        egui::Order::Tooltip
    };
    egui::Area::new(egui::Id::unique("ferrosky.stop"))
        .order(order)
        .fixed_pos(rect.min)
        .constrain(false)
        .show(ui.ctx(), |ui| {
            ui.set_max_size(size);
            ui.add(
                Button::danger(language.t("shell-stop"))
                    .width(size.x)
                    .min_height(size.y)
                    .accessible_name(stop_all_label(language)),
            )
            .on_hover_text(format!(
                "{} ({})",
                language.t("shell-stop-hint"),
                tr!(language, "shell-keys-stop-all", modifier = modifier)
            ))
            .clicked()
            .then_some(Action::StopAll)
        })
        .inner
}

/// Result of the stop confirmation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    /// Stop now.
    Stop,
    /// Keep running (button, Enter on the focused safe action, Esc or a backdrop click).
    Keep,
}

/// The confirmation the keyboard path opens; `None` while it stays open.
pub(crate) fn confirm(
    ctx: &egui::Context,
    confirm: Confirm,
    safety: &Safety,
    language: Language,
) -> Option<Answer> {
    let t = theme::tokens(ctx);
    let (heading, body, commit) = match confirm {
        Confirm::One(Stop::Exposure) => (
            language.t("shell-abort-exposure-2"),
            match safety.frames_left {
                Some(frames) if frames > 1 => {
                    tr!(language, "shell-frames-not-finished", count = frames)
                }
                _ => language.t("shell-frame-in-progress-lost").to_owned(),
            },
            Stop::Exposure.label(language),
        ),
        Confirm::One(Stop::Mount) => (
            language.t("shell-stop-mount-2"),
            language
                .t("shell-mount-stops-where-it-now-slew-does-not")
                .to_owned(),
            Stop::Mount.label(language),
        ),
        Confirm::One(Stop::Guiding) => (
            language.t("shell-stop-guiding"),
            language
                .t("shell-guiding-stops-exposures-that-running-may")
                .to_owned(),
            Stop::Guiding.label(language),
        ),
        Confirm::One(Stop::Sequence) => (
            language.t("shell-stop-sequence-2"),
            language
                .t("shell-sequence-stops-its-end-area-does-not-run")
                .to_owned(),
            Stop::Sequence.label(language),
        ),
        Confirm::All => (
            language.t("shell-stop-everything"),
            stop_all_list(safety, language),
            stop_all_label(language),
        ),
    };
    let response = Dialog::new("ferrosky.safety.confirm", DialogSize::Small, heading).show(
        ctx,
        |ui, first| {
            ui.add(egui::Label::new(body).wrap());
            ui.add_space(t.space.section);
            dialog_actions(
                ui,
                Button::danger(commit),
                Button::secondary(language.t("shell-keep-running")),
                first,
            )
        },
    );
    if response.inner.commit.clicked() {
        Some(Answer::Stop)
    } else if response.inner.safe.clicked() || response.close_requested {
        Some(Answer::Keep)
    } else {
        None
    }
}

/// "This stops: the exposure (exposing), the mount (slewing)."
fn stop_all_list(safety: &Safety, language: Language) -> String {
    let items: Vec<String> = Stop::ALL
        .into_iter()
        .filter_map(|stop| {
            safety.active[stop.index()]
                .as_deref()
                .map(|detail| format!("{} ({detail})", stop.label(language)))
        })
        .collect();
    tr!(language, "shell-this-runs", items = items.join(", "))
}
