// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Toasts: short results of actions, stacked at the bottom right. At most
//! three show; information and success leave by themselves, warnings and errors stay until
//! dismissed or replaced by a newer result.

use crate::theme::components::{Banner, Severity};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui;
use std::time::{Duration, Instant};

/// How long information and success toasts stay.
const LINGER: Duration = Duration::from_secs(6);
/// Toasts shown at once.
const MAX: usize = 3;

struct Toast {
    id: u64,
    severity: Severity,
    text: String,
    shown: Instant,
}

/// The toast stack.
#[derive(Default)]
pub(crate) struct Toasts {
    items: Vec<Toast>,
    next: u64,
}

impl Toasts {
    /// Show `text` with `severity`; the same text again only refreshes its time.
    pub(crate) fn push(&mut self, severity: Severity, text: impl Into<String>) {
        let text = text.into();
        if let Some(existing) = self
            .items
            .iter_mut()
            .find(|toast| toast.text == text && toast.severity == severity)
        {
            existing.shown = Instant::now();
            return;
        }
        self.next += 1;
        self.items.push(Toast {
            id: self.next,
            severity,
            text,
            shown: Instant::now(),
        });
        if self.items.len() > MAX {
            self.items.remove(0);
        }
    }

    /// Show a failure.
    pub(crate) fn error(&mut self, text: impl Into<String>) {
        self.push(Severity::Danger, text);
    }

    /// Remove everything.
    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }

    /// The newest failure, if one is shown.
    #[cfg(test)]
    pub(crate) fn last_error(&self) -> Option<&str> {
        self.items
            .iter()
            .rev()
            .find(|toast| toast.severity == Severity::Danger)
            .map(|toast| toast.text.as_str())
    }

    /// Draw the stack `bottom` points above the window's lower edge.
    pub(crate) fn show(&mut self, ctx: &egui::Context, language: Language, bottom: f32) {
        let now = Instant::now();
        self.items.retain(|toast| {
            matches!(toast.severity, Severity::Warning | Severity::Danger)
                || now.duration_since(toast.shown) < LINGER
        });
        if self.items.is_empty() {
            return;
        }
        if self
            .items
            .iter()
            .any(|toast| matches!(toast.severity, Severity::Info | Severity::Success))
        {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        let t = theme::tokens(ctx);
        let mut dismissed = None;
        egui::Area::new(egui::Id::unique("ferrosky.toasts"))
            .order(egui::Order::Foreground)
            .anchor(
                egui::Align2::RIGHT_BOTTOM,
                egui::vec2(-t.space.region, -bottom - t.space.stack),
            )
            .show(ctx, |ui| {
                ui.set_width(t.size.dialog_width[0]);
                for toast in self.items.iter().rev() {
                    let shown = Banner::new(toast.severity, &toast.text)
                        .dismiss(language.t("shell-dismiss"))
                        .show(ui);
                    if shown.dismissed {
                        dismissed = Some(toast.id);
                    }
                    ui.add_space(t.space.inline);
                }
            });
        if let Some(id) = dismissed {
            self.items.retain(|toast| toast.id != id);
        }
    }
}
