// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The coming night as a chart: how high the planned targets and the Moon stand, which target
//! is recorded when, and the same visits as a table.
use super::{Language, Preview, Snapshot, Uuid, egui};
use crate::i18n::{SCHEDULER_REJECT_PREFIX, SCHEDULER_WAIT_PREFIX, tr};
use crate::platform::local_time;
use eframe::egui::{Color32, RichText};
use ferrosky_scheduler::{
    interval::IntervalSet,
    planner::{Decision, Outcome, Rejection, WaitReason},
    preview::{PlanEvent, PreviewBlock},
    sky::SiteModel,
};
use jiff::Timestamp;

/// Visits and waits shorter than this many seconds are no line of the table.
const SHORT_WAIT: i64 = 300;
/// With more planned targets than this, a curve is drawn only during the visits of its target.
const WHOLE_CURVES: usize = 6;

fn name(data: &Snapshot, id: Uuid) -> &str {
    data.projects
        .iter()
        .flat_map(|p| &p.project.targets)
        .find(|t| t.id == id)
        .map_or("—", |t| t.name.as_str())
}
fn wait(l: Language, reason: WaitReason) -> &'static str {
    l.t_dynamic(SCHEDULER_WAIT_PREFIX, reason.reason_id())
        .unwrap_or("—")
}
fn bounds(block: &PreviewBlock) -> (Timestamp, Timestamp) {
    match block {
        PreviewBlock::Visit { start, end, .. } | PreviewBlock::Wait { start, end, .. } => {
            (*start, *end)
        }
    }
}

/// The targets of the plan in the order of their first visit.
pub(super) fn planned(preview: &Preview) -> Vec<Uuid> {
    let mut ids = Vec::new();
    for block in &preview.blocks {
        if let PreviewBlock::Visit { target_id, .. } = block
            && !ids.contains(target_id)
        {
            ids.push(*target_id);
        }
    }
    ids
}

/// Full local hours between two times, every `step` hours of the clock.
pub(super) fn hours(start: i64, end: i64, step: i64) -> Vec<(i64, String)> {
    // Time zones differ from UTC by whole quarters of an hour.
    const QUARTER: i64 = 900;
    let mut ticks = Vec::new();
    for quarter in (start.div_euclid(QUARTER) + 1)..=end.div_euclid(QUARTER) {
        let Ok(at) = Timestamp::from_second(quarter * QUARTER) else {
            continue;
        };
        let clock = local_time(at, "%H:%M");
        if let Some(hour) = clock.strip_suffix(":00")
            && hour.parse::<i64>().is_ok_and(|hour| hour % step == 0)
        {
            ticks.push((quarter * QUARTER, clock));
        }
    }
    ticks
}

/// What the scheduler does right now, and why.
pub(super) fn live(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    outcome: &Outcome,
    planned: &[Uuid],
) {
    match &outcome.decision {
        Decision::Exposure {
            target_name,
            exposure_s,
            filter,
            ..
        } => {
            let title = if outcome.continued {
                l.t("scheduler-continue")
            } else {
                l.t("scheduler-next")
            };
            ui.strong(format!(
                "{title}  {target_name}   {}  {exposure_s} s",
                filter.as_deref().unwrap_or_default()
            ));
        }
        Decision::Wait { reason, until, .. } => {
            ui.strong(format!(
                "{}  {} {}",
                wait(l, *reason),
                l.t("scheduler-until"),
                local_time(*until, "%Y-%m-%d %H:%M")
            ));
        }
        Decision::Done => {
            ui.label(l.t("scheduler-done"));
        }
    }
    if outcome.scores.is_empty() && outcome.rejections.is_empty() {
        return;
    }
    ui.collapsing(l.t("scheduler-why"), |ui| {
        scores(ui, l, data, outcome);
        let mut seen = Vec::new();
        for row in &outcome.rejections {
            // The plan of the night already says when these get their turn.
            if matches!(row.reason, Rejection::VisibleLater { .. })
                && row.target_id.is_some_and(|id| planned.contains(&id))
            {
                continue;
            }
            let target = row.target_id.map_or_else(
                || {
                    data.projects
                        .iter()
                        .find(|p| p.project.id == row.project_id)
                        .map_or("—", |p| p.project.name.as_str())
                },
                |id| name(data, id),
            );
            let line = format!("{target}   {}", rejection(l, row.reason));
            // Several exposure goals of one target often fail for the same reason.
            if !seen.contains(&line) {
                ui.label(&line);
                seen.push(line);
            }
        }
    });
}

fn scores(ui: &mut egui::Ui, l: Language, data: &Snapshot, outcome: &Outcome) {
    for row in &outcome.scores {
        ui.strong(format!(
            "{}   {}%",
            name(data, row.target_id),
            l.decimal(row.total * 100., 1)
        ));
        ui.horizontal_wrapped(|ui| {
            for (title, value) in [
                (l.t("scheduler-priority"), row.priority),
                (l.t("scheduler-progress"), row.percent_complete),
                (l.t("scheduler-setting"), row.setting_soonest),
                (l.t("scheduler-meridian"), row.meridian_window),
                (l.t("scheduler-sticky"), row.stickiness),
                (l.t("scheduler-moon"), row.moon_tolerance),
            ] {
                ui.label(format!("{title} {}", l.decimal(value, 2)));
            }
        });
    }
}

/// The simulated night: summary, chart, table of the visits and the targets without a turn.
pub(super) fn show(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    preview: &Preview,
    sky: Option<&SkyStrip>,
) {
    let plan = Plan {
        l,
        data,
        preview,
        sky,
        targets: planned(preview),
    };
    plan.summary(ui);
    plan.chart(ui);
    if plan.targets.is_empty() {
        ui.label(l.t("scheduler-night-nothing"));
    }
    plan.table(ui);
    plan.left_out(ui);
}

struct Plan<'a> {
    l: Language,
    data: &'a Snapshot,
    preview: &'a Preview,
    sky: Option<&'a SkyStrip>,
    targets: Vec<Uuid>,
}

/// Maps a time and an altitude into the chart.
struct Scale {
    sky: egui::Rect,
    start: i64,
    end: i64,
}

impl Scale {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a single night is shorter than 2^24 seconds"
    )]
    fn x(&self, at: i64) -> f32 {
        let part = (at - self.start) as f32 / (self.end - self.start) as f32;
        self.sky.left() + self.sky.width() * part.clamp(0., 1.)
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "bounded altitude in screen pixels"
    )]
    fn y(&self, altitude: f64) -> f32 {
        self.sky.bottom() - self.sky.height() * (altitude.clamp(0., 90.) as f32 / 90.)
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "a single night is shorter than 2^24 seconds"
    )]
    fn time(&self, x: f32) -> i64 {
        let part = ((x - self.sky.left()) / self.sky.width()).clamp(0., 1.);
        self.start + (part * (self.end - self.start) as f32) as i64
    }

    /// The parts of a sampled altitude curve above the horizon and inside the chart.
    fn curve(&self, samples: &[(i64, f64)], from: i64, to: i64) -> Vec<Vec<egui::Pos2>> {
        let (from, to) = (from.max(self.start), to.min(self.end));
        let mut lines = vec![Vec::new()];
        let mut push = |at: i64, altitude: f64| {
            if altitude >= 0. {
                if let Some(line) = lines.last_mut() {
                    line.push(egui::pos2(self.x(at), self.y(altitude)));
                }
            } else if lines.last().is_some_and(|line| !line.is_empty()) {
                lines.push(Vec::new());
            }
        };
        if let Some(altitude) = altitude_at(samples, from) {
            push(from, altitude);
        }
        for (at, altitude) in samples {
            if (from + 1..to).contains(at) {
                push(*at, *altitude);
            }
        }
        if let Some(altitude) = altitude_at(samples, to) {
            push(to, altitude);
        }
        lines.retain(|line| line.len() > 1);
        lines
    }
}

/// Linear between the samples.
#[allow(
    clippy::cast_precision_loss,
    reason = "samples are minutes apart, far below 2^52 seconds"
)]
fn altitude_at(samples: &[(i64, f64)], at: i64) -> Option<f64> {
    samples.windows(2).find_map(|pair| {
        let [(a, low), (b, high)] = pair else {
            return None;
        };
        (*a..=*b).contains(&at).then(|| {
            let part = if a == b {
                0.
            } else {
                (at - a) as f64 / (b - a) as f64
            };
            low + part * (high - low)
        })
    })
}

impl Plan<'_> {
    /// From dusk to dawn, and every visit.
    fn range(&self) -> Option<(i64, i64)> {
        let mut spans: Vec<(Timestamp, Timestamp)> = self
            .preview
            .blocks
            .iter()
            .filter(|block| matches!(block, PreviewBlock::Visit { .. }))
            .map(bounds)
            .collect();
        if let Some(sky) = self.sky {
            spans.extend(sky.dusk.intervals().iter().map(|[a, b]| (*a, *b)));
        }
        if spans.is_empty() {
            spans.extend(self.preview.blocks.iter().map(bounds));
        }
        let start = spans.iter().map(|span| span.0).min()?.as_second();
        let end = spans.iter().map(|span| span.1).max()?.as_second();
        (end > start).then_some((start, end))
    }

    fn color(&self, ui: &egui::Ui, id: Uuid) -> Color32 {
        let tokens = crate::theme::tokens(ui.ctx());
        let colors = tokens.color;
        let at = self.targets.iter().position(|t| *t == id);
        let palette = [
            colors.chart[0],
            colors.chart[1],
            colors.chart[2],
            colors.success,
        ];
        // A name is readable on the two brighter reds only.
        let usable = if tokens.is_night() { 2 } else { palette.len() };
        palette[at.unwrap_or_default() % usable]
    }

    fn summary(&self, ui: &mut egui::Ui) {
        let l = self.l;
        let frames: u32 = self
            .preview
            .blocks
            .iter()
            .map(|block| match block {
                PreviewBlock::Visit { frames, .. } => frames.iter().map(|(_, n)| n).sum(),
                PreviewBlock::Wait { .. } => 0,
            })
            .sum();
        let clock = |at: &Timestamp| local_time(*at, "%H:%M");
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = crate::theme::space(ui).section;
            if !self.targets.is_empty() {
                ui.strong(tr!(
                    l,
                    "scheduler-night-targets",
                    count = self.targets.len()
                ));
                ui.strong(tr!(l, "scheduler-night-frames", count = frames));
            }
            let Some(sky) = self.sky else {
                return;
            };
            match sky.darkness.intervals() {
                [] => ui.label(l.t("scheduler-night-bright")),
                [first, .., last] | [first @ last] => ui.label(tr!(
                    l,
                    "scheduler-night-dark",
                    from = clock(&first[0]),
                    to = clock(&last[1])
                )),
            };
            let night = if sky.darkness.is_empty() {
                &sky.dusk
            } else {
                &sky.darkness
            };
            let up = night.intersect(&sky.moon_up);
            if up.is_empty() {
                ui.label(l.t("scheduler-night-moon-down"));
            }
            for [start, end] in up.intervals() {
                // The Moon may be up before and after the dark hours: only say what is known.
                let rises = night.intervals().iter().all(|span| span[0] != *start);
                let sets = night.intervals().iter().all(|span| span[1] != *end);
                let (from, to) = (clock(start), clock(end));
                ui.label(match (rises, sets) {
                    (true, true) => tr!(l, "scheduler-night-moon", from = from, to = to),
                    (true, false) => tr!(l, "scheduler-night-moon-from", from = from),
                    (false, true) => tr!(l, "scheduler-night-moon-until", to = to),
                    (false, false) => l.t("scheduler-night-moon-all").to_owned(),
                });
            }
        });
    }

    fn chart(&self, ui: &mut egui::Ui) {
        const SKY: f32 = 150.;
        const BAND: f32 = 44.;
        let Some((start, end)) = self.range() else {
            return;
        };
        let tokens = crate::theme::tokens(ui.ctx());
        let (shape, colors) = (tokens.shape, tokens.color);
        let font = egui::TextStyle::Small.resolve(ui.style());
        let line = ui.text_style_height(&egui::TextStyle::Small);
        let (outer, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), line * 1.5 + SKY + BAND),
            egui::Sense::hover(),
        );
        let margin = line * 2.5;
        if outer.width() < margin * 4. {
            return;
        }
        let area = egui::Rect::from_min_size(
            outer.min + egui::vec2(margin, line / 2.),
            egui::vec2(outer.width() - margin * 1.5, SKY),
        );
        let scale = Scale {
            sky: area,
            start,
            end,
        };
        let band =
            egui::Rect::from_x_y_ranges(area.x_range(), area.bottom()..=area.bottom() + BAND);
        let painter = ui.painter_at(outer);
        painter.rect_filled(area, 0., colors.line_subtle);
        if let Some(sky) = self.sky {
            for [from, to] in sky.darkness.intervals() {
                painter.rect_filled(
                    egui::Rect::from_x_y_ranges(
                        scale.x(from.as_second())..=scale.x(to.as_second()),
                        area.y_range(),
                    ),
                    0.,
                    dark_sky(&colors),
                );
            }
        }
        let grid = egui::Stroke::new(shape.line, colors.line);
        for altitude in [0., 30., 60., 90.] {
            painter.hline(area.x_range(), scale.y(altitude), grid);
            painter.text(
                egui::pos2(area.left() - line / 3., scale.y(altitude)),
                egui::Align2::RIGHT_CENTER,
                format!("{altitude}°"),
                font.clone(),
                colors.ink_muted,
            );
        }
        let hour_width =
            area.width() / (f32::from(u8::try_from((end - start) / 3600).unwrap_or(24))).max(1.);
        let step = [1_u8, 2, 3, 6]
            .into_iter()
            .find(|step| hour_width * f32::from(*step) > line * 4.)
            .unwrap_or(12);
        for (at, label) in hours(start, end, i64::from(step)) {
            painter.vline(scale.x(at), area.bottom()..=band.bottom() + line / 4., grid);
            painter.vline(
                scale.x(at),
                area.y_range(),
                egui::Stroke::new(shape.line, colors.line_subtle),
            );
            painter.text(
                egui::pos2(scale.x(at), outer.bottom()),
                egui::Align2::CENTER_BOTTOM,
                label,
                font.clone(),
                colors.ink,
            );
        }
        self.visits(ui, &painter, &scale, band);
        self.moon(ui, &painter, &scale);
        let now = ferrosky_proto::Timestamp::now().0.as_second();
        let now = (start..=end).contains(&now).then_some(now);
        if let Some(now) = now {
            painter.vline(
                scale.x(now),
                area.top()..=band.bottom(),
                egui::Stroke::new(shape.emphasis, colors.ink),
            );
        }
        self.legend(ui, now.is_some());
        if let Some(pointer) = response
            .hover_pos()
            .filter(|p| area.union(band).contains(*p))
        {
            painter.vline(pointer.x, area.top()..=band.bottom(), grid);
            response.on_hover_ui_at_pointer(|ui| self.reading(ui, scale.time(pointer.x)));
        }
    }

    /// The altitude of each planned target, thick while it is recorded, above a row that names
    /// the visits.
    fn visits(&self, ui: &egui::Ui, painter: &egui::Painter, scale: &Scale, band: egui::Rect) {
        let tokens = crate::theme::tokens(ui.ctx());
        let (shape, colors) = (tokens.shape, tokens.color);
        // Red light draws every block in the same red: only the ground stands out on it.
        let label_ink = if tokens.is_night() {
            colors.ground
        } else {
            colors.on_accent
        };
        let curves: &[(Uuid, Vec<(i64, f64)>)] = self.sky.map_or(&[], |sky| &sky.curves);
        if self.targets.len() <= WHOLE_CURVES {
            for (id, samples) in curves {
                for line in scale.curve(samples, scale.start, scale.end) {
                    painter.line(line, egui::Stroke::new(shape.line, self.color(ui, *id)));
                }
            }
        }
        painter.rect_filled(band, 0., colors.line_subtle);
        for block in &self.preview.blocks {
            let PreviewBlock::Visit {
                target_id, events, ..
            } = block
            else {
                continue;
            };
            let (from, to) = bounds(block);
            let (from, to) = (from.as_second(), to.as_second());
            let color = self.color(ui, *target_id);
            if let Some((_, samples)) = curves.iter().find(|(id, _)| id == target_id) {
                for line in scale.curve(samples, from, to) {
                    painter.line(line, egui::Stroke::new(shape.emphasis * 2., color));
                }
            }
            let rect = egui::Rect::from_x_y_ranges(scale.x(from)..=scale.x(to), band.y_range());
            painter.rect_filled(rect, 0., color);
            painter.vline(
                rect.left(),
                rect.y_range(),
                egui::Stroke::new(shape.emphasis, colors.raised),
            );
            let row = |part: f32| rect.top() + rect.height() * part;
            if rect.width() > band.height() {
                let margin = crate::theme::space(ui).inline;
                let galley = egui::WidgetText::from(
                    RichText::new(name(self.data, *target_id)).color(label_ink),
                )
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Truncate),
                    rect.width() - 2. * margin,
                    egui::TextStyle::Button,
                );
                let corner = egui::pos2(rect.left() + margin, row(0.3) - galley.size().y / 2.);
                painter.galley(corner, galley, label_ink);
            }
            for event in events {
                if let Some((mark, at)) = Mark::of(event) {
                    let center = egui::pos2(scale.x(at.as_second()), row(0.78));
                    mark.paint(painter, center, band.height() / 10., label_ink);
                }
            }
        }
    }

    /// Dashed and named on the line itself, so it differs from a target in red light too.
    fn moon(&self, ui: &egui::Ui, painter: &egui::Painter, scale: &Scale) {
        let Some(sky) = self.sky else {
            return;
        };
        let tokens = crate::theme::tokens(ui.ctx());
        let lines = scale.curve(&sky.moon, scale.start, scale.end);
        for line in &lines {
            dashed(painter, line, &tokens);
        }
        let peak = lines
            .iter()
            .flatten()
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .copied();
        if let Some(peak) = peak {
            let galley = painter.layout_no_wrap(
                self.l.t("scheduler-moon-line").to_owned(),
                egui::TextStyle::Small.resolve(ui.style()),
                tokens.color.ink,
            );
            let size = galley.size();
            let left = (peak.x - size.x / 2.).clamp(
                scale.sky.left(),
                (scale.sky.right() - size.x).max(scale.sky.left()),
            );
            let above = peak.y - size.y - tokens.space.inline / 2.;
            let top = if above < scale.sky.top() {
                peak.y + tokens.space.inline / 2.
            } else {
                above
            };
            painter.galley(egui::pos2(left, top), galley, tokens.color.ink);
        }
    }

    /// Only what the chart shows.
    fn legend(&self, ui: &mut egui::Ui, now: bool) {
        let l = self.l;
        let tokens = crate::theme::tokens(ui.ctx());
        let (colors, shape) = (tokens.color, tokens.shape);
        let has = |wanted: Mark| {
            self.preview.blocks.iter().any(|block| match block {
                PreviewBlock::Visit { events, .. } => events
                    .iter()
                    .any(|event| Mark::of(event).is_some_and(|(mark, _)| mark == wanted)),
                PreviewBlock::Wait { .. } => false,
            })
        };
        let entry = |ui: &mut egui::Ui, text: &str, paint: &dyn Fn(&egui::Painter, egui::Rect)| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = tokens.space.inline / 2.;
                let height = ui.text_style_height(&egui::TextStyle::Small);
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(height * 1.6, height), egui::Sense::hover());
                paint(ui.painter(), rect);
                ui.label(RichText::new(text).small());
            });
        };
        ui.horizontal_wrapped(|ui| {
            if let Some(sky) = self.sky {
                if !sky.curves.is_empty() {
                    entry(ui, l.t("scheduler-key-curve"), &|painter, rect| {
                        let stroke = egui::Stroke::new(shape.emphasis * 2., colors.ink);
                        painter.hline(rect.x_range(), rect.center().y, stroke);
                    });
                }
                if !sky.moon_up.is_empty() {
                    entry(ui, l.t("scheduler-lunar"), &|painter, rect| {
                        dashed(painter, &[rect.left_center(), rect.right_center()], &tokens);
                    });
                }
                if !sky.darkness.is_empty() {
                    entry(ui, l.t("scheduler-key-dark"), &|painter, rect| {
                        painter.rect_filled(rect, 0., dark_sky(&colors));
                        painter.rect_stroke(
                            rect,
                            0.,
                            egui::Stroke::new(shape.line, colors.line),
                            egui::StrokeKind::Inside,
                        );
                    });
                }
            }
            for (mark, key) in [
                (Mark::Focus, l.t("scheduler-focus")),
                (Mark::Flip, l.t("scheduler-flip")),
            ] {
                if has(mark) {
                    entry(ui, key, &|painter, rect| {
                        mark.paint(painter, rect.center(), rect.height() / 3., colors.ink);
                    });
                }
            }
            if now {
                entry(ui, l.t("scheduler-key-now"), &|painter, rect| {
                    let stroke = egui::Stroke::new(shape.emphasis, colors.ink);
                    painter.vline(rect.center().x, rect.y_range(), stroke);
                });
            }
        });
    }

    /// The values under the pointer.
    fn reading(&self, ui: &mut egui::Ui, at: i64) {
        if let Ok(time) = Timestamp::from_second(at) {
            ui.strong(local_time(time, "%H:%M"));
            for block in &self.preview.blocks {
                let (from, to) = bounds(block);
                if !(from..to).contains(&time) {
                    continue;
                }
                match block {
                    PreviewBlock::Visit { target_id, .. } => {
                        ui.label(tr!(
                            self.l,
                            "scheduler-key-recording",
                            target = name(self.data, *target_id)
                        ));
                    }
                    PreviewBlock::Wait { reason, .. } => {
                        ui.label(wait(self.l, *reason));
                    }
                }
            }
        }
        let Some(sky) = self.sky else {
            return;
        };
        let moon = (self.l.t("scheduler-moon-line"), &sky.moon);
        let targets = sky.curves.iter().take(WHOLE_CURVES);
        for (name, samples) in targets
            .map(|(id, samples)| (name(self.data, *id), samples))
            .chain([moon])
        {
            if let Some(altitude) = altitude_at(samples, at) {
                ui.label(format!("{name}   {altitude:.0}°"));
            }
        }
    }

    /// Every visit as a row; this is also how keyboard and screen reader get at the night.
    fn table(&self, ui: &mut egui::Ui) {
        let muted = crate::theme::tokens(ui.ctx()).color.ink_muted;
        for block in &self.preview.blocks {
            let (from, to) = bounds(block);
            let time = format!(
                "{} - {}",
                local_time(from, "%H:%M"),
                local_time(to, "%H:%M")
            );
            match block {
                PreviewBlock::Wait { reason, .. } => {
                    if to.as_second() - from.as_second() >= SHORT_WAIT {
                        row(ui, &time, None, wait(self.l, *reason), "", muted);
                    }
                }
                PreviewBlock::Visit {
                    target_id,
                    frames,
                    events,
                    ..
                } => row(
                    ui,
                    &time,
                    Some(self.color(ui, *target_id)),
                    name(self.data, *target_id),
                    &self.details(*target_id, frames, events),
                    muted,
                ),
            }
        }
    }

    /// `40 x L 120 s, 20 x R 120 s. Meridian flip 23:05.`
    fn details(&self, target: Uuid, frames: &[(Uuid, u32)], events: &[PlanEvent]) -> String {
        let goals = self
            .data
            .projects
            .iter()
            .flat_map(|p| &p.project.targets)
            .find(|t| t.id == target)
            .map_or(&[][..], |t| &t.goals);
        let mut parts: Vec<String> = frames
            .iter()
            .map(|(id, count)| {
                goals.iter().find(|goal| goal.id == *id).map_or_else(
                    || tr!(self.l, "scheduler-night-frames", count = *count),
                    |goal| {
                        let filter = goal.filter.as_deref().unwrap_or_default();
                        let gap = if filter.is_empty() { "" } else { " " };
                        format!("{count} × {filter}{gap}{} s", goal.exposure_s)
                    },
                )
            })
            .collect();
        for event in events {
            if let Some((Mark::Flip, at)) = Mark::of(event) {
                parts.push(format!(
                    "{} {}",
                    self.l.t("scheduler-flip"),
                    local_time(at, "%H:%M")
                ));
            }
        }
        parts.join(", ")
    }

    /// Switched-on targets that get no visit, each with one reason.
    fn left_out(&self, ui: &mut egui::Ui) {
        let l = self.l;
        let mut rows = Vec::new();
        for stored in &self.data.projects {
            let project = &stored.project;
            if !project.enabled {
                continue;
            }
            for target in &project.targets {
                if !target.enabled || self.targets.contains(&target.id) {
                    continue;
                }
                let rejections = &self.preview.first.rejections;
                let reason = rejections
                    .iter()
                    .filter(|row| {
                        row.project_id == project.id
                            && row.target_id.is_none_or(|id| id == target.id)
                    })
                    .min_by_key(|row| row.goal_id.is_some())
                    .map(|row| row.reason);
                // The first decision says why not at dusk; for the whole night these four mean
                // that other targets took the time.
                let text = match reason {
                    None
                    | Some(
                        Rejection::VisibleLater { .. }
                        | Rejection::Outscored
                        | Rejection::Twilight
                        | Rejection::Unsafe,
                    ) => l.t("scheduler-night-no-turn").to_owned(),
                    Some(reason) => rejection(l, reason),
                };
                rows.push((target.name.as_str(), text));
            }
        }
        if rows.is_empty() {
            return;
        }
        egui::CollapsingHeader::new(tr!(l, "scheduler-night-left-out", count = rows.len()))
            .id_salt("left-out")
            .default_open(rows.len() <= 4)
            .show(ui, |ui| {
                for (name, reason) in rows {
                    ui.label(format!("{name}   {reason}"));
                }
            });
    }
}

/// One line of the table: time, colour and name in columns, the rest behind or below them.
fn row(
    ui: &mut egui::Ui,
    time: &str,
    color: Option<Color32>,
    title: &str,
    details: &str,
    muted: Color32,
) {
    let tokens = crate::theme::tokens(ui.ctx());
    let height = ui.text_style_height(&egui::TextStyle::Body);
    let full = ui.available_width();
    // Times are digits, so one width fits every row.
    let time_width = height * 6.;
    let wide = full > height * 26.;
    let swatch = |ui: &mut egui::Ui| {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(height * 0.7, height), egui::Sense::hover());
        if let Some(color) = color {
            ui.painter()
                .rect_filled(rect.shrink2(egui::vec2(0., height * 0.15)), 0., color);
        }
    };
    let title = || {
        if color.is_some() {
            RichText::new(title).strong()
        } else {
            RichText::new(title).color(muted)
        }
    };
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = tokens.space.inline;
        ui.allocate_ui_with_layout(
            egui::vec2(time_width, height),
            egui::Layout::left_to_right(egui::Align::TOP),
            |ui| {
                ui.set_min_width(time_width);
                ui.label(time);
            },
        );
        swatch(ui);
        if wide && !details.is_empty() {
            let width = full * 0.3;
            ui.allocate_ui_with_layout(
                egui::vec2(width, height),
                egui::Layout::left_to_right(egui::Align::TOP),
                |ui| {
                    ui.set_min_width(width);
                    ui.add(egui::Label::new(title()).truncate());
                },
            );
            ui.add(egui::Label::new(details).wrap());
        } else {
            ui.vertical(|ui| {
                ui.add(egui::Label::new(title()).wrap());
                if !details.is_empty() {
                    ui.add(egui::Label::new(details).wrap());
                }
            });
        }
    });
}

/// Events worth a mark; filter changes are too many and stand in the table as frames per filter.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mark {
    Focus,
    Flip,
}

impl Mark {
    fn of(event: &PlanEvent) -> Option<(Self, Timestamp)> {
        match event {
            PlanEvent::Refocus(at) => Some((Self::Focus, *at)),
            PlanEvent::MeridianFlip(at) => Some((Self::Flip, *at)),
            PlanEvent::FilterChange(_) | PlanEvent::TargetChange(_) => None,
        }
    }

    fn paint(self, painter: &egui::Painter, center: egui::Pos2, radius: f32, color: Color32) {
        match self {
            Self::Focus => {
                painter.circle_filled(center, radius * 0.7, color);
            }
            Self::Flip => {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        center - egui::vec2(0., radius * 1.3),
                        center + egui::vec2(radius * 1.3, 0.),
                        center + egui::vec2(0., radius * 1.3),
                        center - egui::vec2(radius * 1.3, 0.),
                    ],
                    color,
                    egui::Stroke::NONE,
                ));
            }
        }
    }
}

/// The fill of the dark hours: darker than the twilight around it in every theme.
pub(super) fn dark_sky(colors: &crate::theme::tokens::Colors) -> Color32 {
    let light = |c: Color32| c.r().max(c.g()).max(c.b());
    if light(colors.ground) < light(colors.line_subtle) {
        colors.ground
    } else {
        colors.marker.gamma_multiply(0.2)
    }
}

fn dashed(painter: &egui::Painter, points: &[egui::Pos2], tokens: &crate::theme::tokens::Tokens) {
    let stroke = egui::Stroke::new(tokens.shape.emphasis, tokens.color.ink);
    let dash = tokens.space.inline;
    painter.extend(egui::Shape::dashed_line(points, stroke, dash, dash * 0.75));
}

pub(super) fn rejection(l: Language, reason: Rejection) -> String {
    match reason {
        Rejection::VisibleLater { at } => tr!(
            l,
            "scheduler-reject-visible-later",
            at = local_time(at, "%Y-%m-%d %H:%M")
        ),
        _ => l
            .t_dynamic(SCHEDULER_REJECT_PREFIX, reason.reason_id())
            .unwrap_or("—")
            .to_owned(),
    }
}

/// Sun, Moon and the planned targets over the night of a preview.
pub(crate) struct SkyStrip {
    moon: Vec<(i64, f64)>,
    moon_up: IntervalSet,
    /// Astronomical darkness.
    darkness: IntervalSet,
    /// The Sun more than 6 degrees below the horizon.
    dusk: IntervalSet,
    curves: Vec<(Uuid, Vec<(i64, f64)>)>,
}

impl SkyStrip {
    /// `projects` supplies the coordinates of the targets that `preview` visits.
    pub fn compute(
        site: &SiteModel,
        preview: &Preview,
        projects: &[ferrosky_scheduler::store::StoredProject],
    ) -> Option<Self> {
        use ferrosky_scheduler::sky::{NightContext, altitude_curve, moon::moon_sample};
        let step = std::time::Duration::from_secs(600);
        // In the morning the preview already shows the coming night.
        let blocks = &preview.blocks;
        let first = blocks
            .iter()
            .find(|block| matches!(block, PreviewBlock::Visit { .. }))
            .or(blocks.first());
        let at = first.map_or_else(|| ferrosky_proto::Timestamp::now().0, |b| bounds(b).0);
        let night = NightContext::compute(site, at).ok()?;
        let mut time = night.night.start;
        let mut moon = Vec::new();
        loop {
            if let Some(sample) = moon_sample(&night, site, time) {
                moon.push((time.as_second(), sample.alt_deg));
            }
            if time >= night.night.end {
                break;
            }
            time = time.checked_add(step).ok()?.min(night.night.end);
        }
        let curves = planned(preview)
            .into_iter()
            .filter_map(|id| {
                let target = projects
                    .iter()
                    .flat_map(|p| &p.project.targets)
                    .find(|t| t.id == id)?;
                let samples = altitude_curve(site, target.coordinates, &night.night, step)
                    .into_iter()
                    .map(|(at, altitude, _)| (at.as_second(), altitude))
                    .collect();
                Some((id, samples))
            })
            .collect();
        Some(Self {
            moon,
            moon_up: night.moon_up.clone(),
            darkness: night.twilight[0].clone(),
            dusk: night.twilight[2].clone(),
            curves,
        })
    }
}
