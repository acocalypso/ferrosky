// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The V-curve: measured steps, the fitted curve and the optimum.

use crate::i18n::tr;
use crate::plot_series::SeriesStyle;
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui;
use egui_plot::{Line, MarkerShape, Plot, PlotPoint, Points, Text, VLine};
use ferrosky_autofocus::{
    fit::{FitCurve, FocusFit},
    run::{FocusStep, Metric},
};

/// Radius of a measured point.
const POINT: f32 = 3.5;
/// Radius of the selection ring, in points.
const RING: f32 = 9.0;

/// What the curve shows.
pub(super) struct Curve<'a> {
    pub(super) language: Language,
    pub(super) theme: Theme,
    pub(super) steps: &'a [FocusStep],
    pub(super) fitted: Option<&'a FitCurve>,
    pub(super) fit: Option<FocusFit>,
    pub(super) metric: Option<Metric>,
    pub(super) selected: Option<u16>,
    pub(super) highlighted: Option<u16>,
}

/// What the user did on the curve this frame.
#[derive(Default)]
pub(super) struct CurveOutput {
    /// The pointer is near this step.
    pub(super) hovered: Option<u16>,
    /// The plot was clicked; the nearest step.
    pub(super) clicked: Option<u16>,
}

/// The step nearest to `x` among screen positions, and its distance.
pub(super) fn nearest(positions: &[(u16, f32)], x: f32) -> Option<(u16, f32)> {
    positions
        .iter()
        .map(|(index, at)| (*index, (at - x).abs()))
        .min_by(|a, b| a.1.total_cmp(&b.1))
}

impl Curve<'_> {
    /// The text a screen reader announces for the curve: count, optimum and selected step.
    fn summary(&self) -> String {
        let l = self.language;
        let count = self.steps.len();
        let mut value = self.fit.map_or_else(
            || tr!(l, "focus-curve-value", count = count),
            |fit| {
                tr!(
                    l,
                    "focus-curve-value-fit",
                    count = count,
                    position = format!("{:.0}", fit.position),
                    quality = l.decimal(fit.r_squared, 3)
                )
            },
        );
        if let Some(step) = self
            .selected
            .and_then(|i| self.steps.iter().find(|s| s.index == i))
        {
            value.push_str(". ");
            value.push_str(&tr!(
                l,
                "focus-curve-selected",
                number = u32::from(step.index) + 1,
                position = step.position
            ));
        }
        value
    }

    /// Draw the plot and report hovering and clicks.
    #[allow(
        clippy::too_many_lines,
        reason = "one plot closure that draws every item"
    )]
    pub(super) fn show(self, ui: &mut egui::Ui) -> CurveOutput {
        let l = self.language;
        let tokens = theme::tokens(ui.ctx());
        let colors = tokens.color;
        let y_axis = match self.metric {
            Some(Metric::Hfr) => l.t("focus-hfr"),
            Some(Metric::Contrast) => l.t("focus-contrast"),
            None => l.t("focus-metric"),
        };
        let measured_style = SeriesStyle::new(self.theme, 0);
        let curve_style = SeriesStyle::new(self.theme, 1);
        let optimum_style = SeriesStyle::new(self.theme, 2);
        let hit = tokens.size.hit_min;
        // The room the central area has, less the page title and the strip below the plot
        // (the central area does not change while the page scrolls).
        let chrome =
            tokens.size.thumb + 3.0 * tokens.size.control_height + 2.0 * tokens.space.stack;
        let plot_height = (crate::shell::work_area(ui.ctx()).height() - chrome)
            .clamp(tokens.size.thumb * 1.5, tokens.size.plot_height * 1.5);
        let mut output = CurveOutput::default();
        let plot = Plot::new("focus-curve")
            .height(plot_height)
            .x_axis_label(l.t("focus-position-axis"))
            .y_axis_label(y_axis)
            .x_axis_formatter(move |mark, _| l.axis(mark))
            .y_axis_formatter(move |mark, _| l.axis(mark))
            // Without a measurement there is nothing to read off, and lines would cross the text.
            .show_grid(!self.steps.is_empty())
            .show_axes(!self.steps.is_empty())
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_drag(false)
            .allow_boxed_zoom(false)
            // Room above the highest point for its step number.
            .set_margin_fraction(egui::vec2(0.05, 0.12))
            .show(ui, |plot| {
                if let Some(curve) = self.fitted {
                    plot.line(
                        Line::new(
                            l.t("focus-fitted-curve"),
                            curve
                                .samples
                                .iter()
                                .map(|s| [s[0], s[1]])
                                .collect::<Vec<_>>(),
                        )
                        .color(colors.chart[1])
                        .style(curve_style.line),
                    );
                }
                if let Some(fit) = self.fit {
                    plot.vline(
                        VLine::new(l.t("focus-fitted-optimum"), fit.position)
                            .color(colors.chart[2])
                            .style(optimum_style.line),
                    );
                    plot.points(
                        Points::new(l.t("focus-fitted-optimum"), vec![[fit.position, fit.value]])
                            .color(colors.chart[2])
                            .shape(MarkerShape::Diamond)
                            .radius(POINT + 2.0),
                    );
                }
                let (kept, rejected): (Vec<_>, Vec<_>) =
                    self.steps.iter().partition(|step| !step.rejected);
                let xy = |steps: &[&FocusStep]| {
                    steps
                        .iter()
                        .map(|step| [f64::from(step.position), step.value])
                        .collect::<Vec<_>>()
                };
                if !kept.is_empty() {
                    plot.points(
                        Points::new(l.t("focus-measurements"), xy(&kept))
                            .color(colors.chart[0])
                            .shape(measured_style.marker)
                            .radius(POINT),
                    );
                }
                if !rejected.is_empty() {
                    plot.points(
                        Points::new(l.t("focus-rejected"), xy(&rejected))
                            .color(colors.chart[0])
                            .shape(MarkerShape::Cross)
                            .radius(POINT),
                    );
                }
                for step in self.steps {
                    plot.text(
                        Text::new(
                            "",
                            PlotPoint::new(f64::from(step.position), step.value),
                            egui::RichText::new(format!("{}", u32::from(step.index) + 1))
                                .small()
                                .color(colors.ink_muted),
                        )
                        .anchor(egui::Align2::CENTER_BOTTOM),
                    );
                }
                for (index, color, radius) in [
                    (self.highlighted, colors.ink, RING * 0.75),
                    (self.selected, colors.marker, RING),
                ] {
                    if let Some(step) = index.and_then(|i| self.steps.iter().find(|s| s.index == i))
                    {
                        plot.points(
                            Points::new("", vec![[f64::from(step.position), step.value]])
                                .color(color)
                                .filled(false)
                                .radius(radius),
                        );
                    }
                }
                let positions: Vec<(u16, f32)> = self
                    .steps
                    .iter()
                    .map(|step| {
                        let at = plot
                            .transform()
                            .position_from_point(&PlotPoint::new(
                                f64::from(step.position),
                                step.value,
                            ))
                            .x;
                        (step.index, at)
                    })
                    .collect();
                if let Some(pointer) = plot.response().hover_pos()
                    && let Some((index, distance)) = nearest(&positions, pointer.x)
                {
                    if distance <= hit {
                        output.hovered = Some(index);
                    }
                    if plot.response().clicked() {
                        output.clicked = Some(index);
                    }
                }
            });
        if self.steps.is_empty() {
            let painter = ui.painter();
            painter.text(
                plot.response.rect.center(),
                egui::Align2::CENTER_CENTER,
                l.t("focus-empty-plot"),
                egui::TextStyle::Body.resolve(ui.style()),
                colors.ink_muted,
            );
        }
        let label = l.t("focus-curve");
        let value = self.summary();
        plot.response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Unknown, true, label);
            info.current_text_value = Some(value.clone());
            info
        });
        output
    }
}

#[cfg(test)]
mod tests {
    use super::nearest;

    #[test]
    fn the_nearest_step_wins_and_ties_pick_the_first() {
        let positions = [(0, 10.0), (1, 50.0), (2, 90.0)];
        assert_eq!(nearest(&positions, 55.0), Some((1, 5.0)));
        assert_eq!(nearest(&positions, 0.0), Some((0, 10.0)));
        assert_eq!(nearest(&positions, 70.0).map(|n| n.0), Some(1));
        assert_eq!(nearest(&[], 5.0), None);
    }
}
