// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! One selected target, sampled off the UI thread. Interval edges come from the planner.

use super::{Language, Uuid, egui};
use ferrosky_proto::Timestamp;
use ferrosky_scheduler::{
    interval::IntervalSet,
    model::Project,
    sky::{
        NightContext, SiteModel, altitude_curve, altitude_limit, moon::moon_sample, target_windows,
    },
};
use std::time::Duration;

pub(crate) struct Chart {
    pub id: Uuid,
    start: i64,
    now: i64,
    end: i64,
    samples: Vec<(i64, f64, f64, Option<f64>)>,
    darkness: IntervalSet,
    available: IntervalSet,
    lunar: IntervalSet,
    meridian: IntervalSet,
    above_max: IntervalSet,
}

impl Chart {
    pub fn compute(site: &SiteModel, project: &Project, id: Uuid, now: Timestamp) -> Option<Self> {
        let target = project.targets.iter().find(|t| t.id == id)?;
        let ctx = NightContext::compute(site, now.0).ok()?;
        let windows = target_windows(&ctx, site, project, target).ok()?;
        let samples = altitude_curve(
            site,
            target.coordinates,
            &ctx.night,
            Duration::from_secs(300),
        )
        .into_iter()
        .map(|(at, alt, az)| {
            let moon = moon_sample(&ctx, site, at).map(|m| m.alt_deg);
            (
                at.as_second(),
                alt,
                altitude_limit(site, &project.constraints, az),
                moon,
            )
        })
        .collect();
        let union = |list: &[(Uuid, IntervalSet)]| {
            list.iter()
                .fold(IntervalSet::empty(), |all, (_, span)| all.union(span))
        };
        let dark = union(&windows.dark);
        let lunar = dark.subtract(&union(&windows.per_goal));
        let meridian = windows.altitude_ok.subtract(&windows.geometry);
        let above_max = if project.constraints.max_altitude_deg.is_some() {
            let mut uncapped = project.clone();
            uncapped.constraints.max_altitude_deg = None;
            target_windows(&ctx, site, &uncapped, target)
                .ok()?
                .altitude_ok
                .subtract(&windows.altitude_ok)
        } else {
            IntervalSet::empty()
        };
        Some(Self {
            id,
            start: ctx.night.start.as_second(),
            now: now.0.as_second(),
            end: ctx.night.end.as_second(),
            samples,
            darkness: ctx.twilight[0].clone(),
            available: windows.usable,
            lunar,
            meridian,
            above_max,
        })
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "one night and bounded altitude mapped to screen coordinates"
    )]
    pub fn show(&self, ui: &mut egui::Ui, l: Language) {
        let shape = crate::theme::tokens(ui.ctx()).shape;
        let colors = crate::theme::tokens(ui.ctx()).color;
        let (outer, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 166.), egui::Sense::hover());
        // The legend and exclusion rows below the plot must keep their space
        // while the plot scrolls offscreen, or tab stops move between frames.
        let rect = egui::Rect::from_min_max(
            outer.min + egui::vec2(34., 8.),
            outer.max - egui::vec2(24., 30.),
        );
        if rect.width() < 80. {
            return;
        }
        let x = |t: i64| {
            rect.left() + rect.width() * (t - self.start) as f32 / (self.end - self.start) as f32
        };
        let y = |alt: f64| rect.bottom() - rect.height() * (alt.clamp(0., 90.) as f32 / 90.);
        let painter = ui.painter_at(outer);
        let font = egui::TextStyle::Small.resolve(ui.style());
        painter.rect_filled(rect, 0., colors.line_subtle);
        for [start, end] in self.darkness.intervals() {
            let band = egui::Rect::from_x_y_ranges(
                x(start.as_second())..=x(end.as_second()),
                rect.y_range(),
            );
            painter.rect_filled(band, 0., colors.selection);
        }
        for height in [0., 30., 60., 90.] {
            painter.hline(
                rect.x_range(),
                y(height),
                egui::Stroke::new(shape.line, colors.line),
            );
            painter.text(
                egui::pos2(rect.left() - 4., y(height)),
                egui::Align2::RIGHT_CENTER,
                format!("{height}°"),
                font.clone(),
                colors.ink_muted,
            );
        }
        for hour in (self.start.div_euclid(10800) + 1)..=self.end.div_euclid(10800) {
            let t = hour * 10800;
            painter.text(
                egui::pos2(x(t), outer.bottom()),
                egui::Align2::CENTER_BOTTOM,
                format!("{:02}", hour.rem_euclid(8) * 3),
                font.clone(),
                colors.ink,
            );
        }
        self.curves(ui, &painter, x, y);
        painter.vline(
            x(self.now),
            rect.y_range(),
            egui::Stroke::new(shape.line, colors.ink),
        );
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(colors.accent, l.t("scheduler-curve"));
            ui.colored_label(colors.ink, l.t("scheduler-limit"));
            ui.colored_label(colors.warning, l.t("scheduler-lunar"));
            ui.label(l.t("scheduler-dark"));
        });
        for (spans, color, label) in [
            (&self.available, colors.success, l.t("scheduler-usable")),
            (&self.lunar, colors.warning, l.t("scheduler-lunar-cut")),
            (&self.meridian, colors.info, l.t("scheduler-geometry")),
            (&self.above_max, colors.danger, l.t("scheduler-high")),
        ] {
            if spans.is_empty() {
                continue;
            }
            for [start, end] in spans.intervals() {
                painter.hline(
                    x(start.as_second())..=x(end.as_second()),
                    rect.bottom() + 6.,
                    egui::Stroke::new(shape.emphasis * 2., color),
                );
                ui.colored_label(
                    color,
                    format!(
                        "{label}  {} - {}",
                        crate::platform::local_time(*start, "%H:%M"),
                        crate::platform::local_time(*end, "%H:%M")
                    ),
                );
            }
        }
        if self.available.is_empty() {
            ui.label(l.t("scheduler-no-window"));
        }
    }
}

impl Chart {
    fn curves(
        &self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        x: impl Fn(i64) -> f32,
        y: impl Fn(f64) -> f32,
    ) {
        let shape = crate::theme::tokens(ui.ctx()).shape;
        let colors = crate::theme::tokens(ui.ctx()).color;
        for pair in self.samples.windows(2) {
            let [(start, alt, limit, moon), (end, next, floor, luna)] = pair else {
                continue;
            };
            let segment = |lo: f64, hi: f64, color, width: f32| {
                if lo >= 0. || hi >= 0. {
                    painter.line_segment(
                        [egui::pos2(x(*start), y(lo)), egui::pos2(x(*end), y(hi))],
                        egui::Stroke::new(width, color),
                    );
                }
            };
            segment(*alt, *next, colors.accent, shape.emphasis);
            if (start - self.start).rem_euclid(900) != 0 {
                segment(*limit, *floor, colors.ink, shape.line);
            }
            if let (Some(lo), Some(hi)) = (moon, luna) {
                segment(*lo, *hi, colors.warning, shape.line);
            }
        }
    }
}
