// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Building blocks of the Tonight page: value rows, numbered steps and local times.

use crate::theme::components::{Button, Glyph, paint_glyph};
use crate::theme::{self, fonts::style};
use crate::ui_preferences::Language;
use eframe::egui::{self, Align, Layout, RichText, Sense, Stroke, TextStyle, vec2};
use ferrosky_proto::Timestamp;
use jiff::tz::TimeZone;

/// "23:40" in the time zone of this computer.
pub(crate) fn clock(time: Timestamp) -> String {
    clock_in(time, TimeZone::system())
}

pub(super) fn clock_in(time: Timestamp, zone: TimeZone) -> String {
    time.0.to_zoned_datetime(zone).strftime("%H:%M").to_string()
}

/// "180 s", "0,5 s".
pub(crate) fn exposure(seconds: f64, language: Language) -> String {
    let digits = if seconds.fract().abs() < 1e-9 {
        0
    } else if seconds < 0.1 {
        3
    } else {
        1
    };
    format!("{} s", language.decimal(seconds, digits))
}

/// A line of secondary text that wraps.
pub(super) fn muted(ui: &mut egui::Ui, text: &str) {
    let ink = theme::tokens(ui.ctx()).color.ink_muted;
    ui.add(egui::Label::new(RichText::new(text).color(ink)).wrap());
}

/// The one large statement of a card.
pub(super) fn headline(ui: &mut egui::Ui, text: &str) {
    ui.add(
        egui::Label::new(RichText::new(text).text_style(TextStyle::Name(style::TITLE.into())))
            .wrap(),
    );
}

/// A row with a label on the left and its value on the right, below a thin line.
pub(super) fn pair(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let ink = theme::tokens(ui.ctx()).color.ink_muted;
            ui.add(egui::Label::new(RichText::new(value).color(ink)).truncate())
                .on_hover_text(value);
        });
    });
}

/// One step of the first-steps list.
pub(super) struct Step<'a> {
    pub(super) number: usize,
    pub(super) done: bool,
    pub(super) title: &'a str,
    pub(super) detail: &'a str,
    pub(super) button: &'a str,
    /// The next open step carries the main action.
    pub(super) next: bool,
}

impl Step<'_> {
    /// Draw the step; `true` when its button was clicked.
    pub(super) fn show(&self, ui: &mut egui::Ui) -> bool {
        let t = theme::tokens(ui.ctx());
        if self.number > 1 {
            ui.separator();
        }
        ui.horizontal(|ui| {
            let size = t.size.hit_min.min(t.size.chip_height + t.space.inline);
            let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            let painter = ui.painter();
            if self.done {
                let mark = egui::Rect::from_center_size(rect.center(), vec2(size, size) * 0.9);
                paint_glyph(painter, mark, Glyph::Success, t.color.success);
            } else {
                painter.circle_stroke(
                    rect.center(),
                    size / 2.0 - t.shape.line,
                    Stroke::new(t.shape.line, t.color.line),
                );
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    self.number,
                    TextStyle::Name(style::LABEL_STRONG.into()).resolve(ui.style()),
                    t.color.ink,
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let clicked = !self.done
                    && ui
                        .add(if self.next {
                            Button::primary(self.button)
                        } else {
                            Button::secondary(self.button)
                        })
                        .clicked();
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(self.title)
                                .text_style(TextStyle::Name(style::LABEL_STRONG.into())),
                        )
                        .wrap(),
                    );
                    muted(ui, self.detail);
                });
                clicked
            })
            .inner
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposure_times_use_the_decimal_sign_of_the_language() {
        assert_eq!(exposure(180.0, Language::German), "180 s");
        assert_eq!(exposure(0.5, Language::German), "0,5 s");
        assert_eq!(exposure(0.05, Language::English), "0.050 s");
    }

    #[test]
    fn times_are_shown_in_the_zone_of_the_observer() {
        let time = Timestamp("2026-12-22T17:17:00Z".parse().unwrap());
        let zone = TimeZone::fixed(jiff::tz::offset(1));
        assert_eq!(clock_in(time, zone), "18:17");
    }
}
