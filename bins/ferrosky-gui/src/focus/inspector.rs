// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The inspector of the selected step: preview with detected stars, readouts and a move action.

use super::strip::{Preview, Previews};
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, Readout, TitleLevel, title},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_autofocus::run::{FocusStep, StepStar};
use ferrosky_proto::Uuid;

/// Segments of a dotted star circle.
const DOT_SEGMENTS: usize = 24;
/// Longest edge of the drawn preview, in points.
const MAX_EDGE: f32 = 512.0;

/// Below this width the dialog stacks the preview above the readouts.
const SIDE_BY_SIDE: f32 = 560.0;

/// What the inspector needs for one step.
pub(super) struct Inspector<'a> {
    pub(super) language: Language,
    pub(super) run: Option<Uuid>,
    pub(super) step: Option<&'a FocusStep>,
    /// "Move focuser here" may be pressed.
    pub(super) can_move: bool,
    /// The title is drawn by a dialog around the inspector.
    pub(super) titled: bool,
    /// The steps before and after this one in position order, for the dialog's buttons.
    pub(super) neighbours: (Option<u16>, Option<u16>),
}

/// What the user asked for in the inspector.
#[derive(Default)]
pub(super) struct Output {
    /// "Move focuser here" was pressed: the position.
    pub(super) move_to: Option<i64>,
    /// Previous or Next was pressed: the step to select.
    pub(super) select: Option<u16>,
}

impl Inspector<'_> {
    /// Draw the inspector and return what was pressed.
    pub(super) fn show(self, ui: &mut egui::Ui, previews: &mut Previews) -> Output {
        let l = self.language;
        let Some(step) = self.step else {
            ui.weak(l.t("focus-inspector-empty"));
            return Output::default();
        };
        if !self.titled {
            title(
                ui,
                TitleLevel::Section,
                &tr!(
                    l,
                    "focus-inspector-title",
                    number = u32::from(step.index) + 1
                ),
            );
        }
        let mut output = Output::default();
        if self.titled && ui.available_width() >= SIDE_BY_SIDE {
            // The dialog is short: readouts and buttons sit beside the picture.
            let total = ui.available_width();
            let picture = (total * 0.58).min(MAX_EDGE);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(picture);
                    self.preview(ui, previews, step);
                });
                ui.add_space(crate::theme::space(ui).stack);
                ui.vertical(|ui| {
                    self.readouts(ui, step);
                    ui.add_space(crate::theme::space(ui).inline);
                    output = self.actions(ui, step);
                });
            });
        } else {
            self.preview(ui, previews, step);
            ui.add_space(crate::theme::space(ui).inline);
            self.readouts(ui, step);
            ui.add_space(crate::theme::space(ui).inline);
            output = self.actions(ui, step);
        }
        output
    }

    fn readouts(&self, ui: &mut egui::Ui, step: &FocusStep) {
        let l = self.language;
        ui.horizontal_wrapped(|ui| {
            ui.add(Readout::new(
                l.t("focus-position"),
                &step.position.to_string(),
            ));
            if let Some(hfr) = step.hfr_px {
                ui.add(
                    Readout::new(l.t("focus-hfr"), &l.decimal(hfr, 2)).unit(l.t("focus-unit-px")),
                );
            } else {
                ui.add(Readout::new(
                    l.t("focus-contrast"),
                    &l.decimal(step.value, 4),
                ));
            }
            if let Some(fwhm) = step.fwhm_px {
                ui.add(
                    Readout::new(l.t("focus-fwhm"), &l.decimal(fwhm, 2)).unit(l.t("focus-unit-px")),
                );
            }
            if let Some(stars) = step.star_count {
                ui.add(Readout::new(l.t("focus-stars"), &stars.to_string()));
            }
            ui.add(
                Readout::new(l.t("focus-exposure"), &l.decimal(step.exposure_s, 2))
                    .unit(l.t("focus-unit-seconds")),
            );
        });
    }

    /// "Move focuser here", and in the dialog Previous and Next.
    fn actions(&self, ui: &mut egui::Ui, step: &FocusStep) -> Output {
        let l = self.language;
        let mut output = Output::default();
        let pressed = ui
            .add_enabled(self.can_move, Button::secondary(l.t("focus-move-here")))
            .clicked();
        if !self.can_move {
            ui.weak(l.t("focus-move-here-busy"));
        }
        if pressed {
            output.move_to = Some(i64::from(step.position));
        }
        if self.titled {
            ui.horizontal_wrapped(|ui| {
                let (before, after) = self.neighbours;
                if ui
                    .add_enabled(
                        before.is_some(),
                        Button::secondary(l.t("focus-previous-step")),
                    )
                    .clicked()
                {
                    output.select = before;
                }
                if ui
                    .add_enabled(after.is_some(), Button::secondary(l.t("focus-next-step")))
                    .clicked()
                {
                    output.select = after;
                }
            });
        }
        output
    }

    fn preview(&self, ui: &mut egui::Ui, previews: &mut Previews, step: &FocusStep) {
        let l = self.language;
        let Some(run) = self.run else {
            return;
        };
        if step.star_count == Some(0) {
            ui.weak(l.t("focus-no-stars-detail"));
        }
        let texture = previews.texture(ui.ctx(), run, step.index).cloned();
        if let Some(texture) = texture {
            let tokens = theme::tokens(ui.ctx());
            let natural = texture.resolution_vec2();
            let room = ui.available_width().min(MAX_EDGE);
            let scale = (room / natural.x.max(1.0)).min(room / natural.y.max(1.0));
            let (rect, response) = ui.allocate_exact_size(natural * scale, egui::Sense::hover());
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::Role::Image,
                    true,
                    tr!(
                        l,
                        "focus-inspector-title",
                        number = u32::from(step.index) + 1
                    ),
                )
            });
            let painter = ui.painter();
            painter.image(
                texture.id(),
                rect,
                egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
                tokens.color.texture_tint(),
            );
            let sensor_scale = step.preview.map_or(1.0, |info| info.scale);
            if let Some(Some(stars)) = previews.stars(run, step.index) {
                draw_stars(painter, rect, scale, sensor_scale, stars, &tokens);
            }
            return;
        }
        match previews.state(run, step.index) {
            Some(Preview::Expired) => {
                ui.weak(l.t("focus-preview-expired"));
            }
            _ if step.preview.is_none() => {
                ui.weak(l.t("focus-preview-none"));
            }
            _ => {
                ui.weak(l.t("focus-preview-loading"));
            }
        }
    }
}

fn draw_stars(
    painter: &egui::Painter,
    image: egui::Rect,
    display_scale: f32,
    sensor_scale: f32,
    stars: &[StepStar],
    tokens: &theme::Tokens,
) {
    let stroke = egui::Stroke::new(tokens.shape.line, tokens.color.marker);
    for star in stars {
        let center = image.min + egui::vec2(star.x, star.y) * display_scale;
        let radius = 2.0 * star.hfr_px * sensor_scale * display_scale;
        if star.used {
            painter.circle_stroke(center, radius, stroke);
        } else {
            let ring: Vec<egui::Pos2> = (0..=DOT_SEGMENTS)
                .map(|segment| {
                    let angle = segment as f32 / DOT_SEGMENTS as f32 * std::f32::consts::TAU;
                    center + egui::vec2(angle.cos(), angle.sin()) * radius
                })
                .collect();
            painter.extend(egui::Shape::dotted_line(
                &ring,
                tokens.color.marker,
                (radius * std::f32::consts::TAU / 14.0).max(tokens.shape.line * 2.0),
                tokens.shape.line,
            ));
        }
    }
}
