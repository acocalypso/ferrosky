// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Time-proportional visit strip with an equivalent text list for keyboard users.
use super::{Language, Preview, Snapshot, Uuid, egui};
use crate::i18n::{SCHEDULER_REJECT_PREFIX, SCHEDULER_WAIT_PREFIX};
use ferrosky_scheduler::{
    planner::{Decision, Outcome, Rejection, WaitReason},
    preview::{PlanEvent, PreviewBlock},
};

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

pub(super) fn why(ui: &mut egui::Ui, l: Language, data: &Snapshot, outcome: &Outcome) {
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
                crate::platform::local_time(*until, "%Y-%m-%d %H:%M")
            ));
        }
        Decision::Done => {
            ui.label(l.t("scheduler-done"));
        }
    }
    ui.collapsing(l.t("scheduler-why"), |ui| {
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
        for row in &outcome.rejections {
            let target = row.target_id.map_or_else(
                || {
                    data.projects
                        .iter()
                        .find(|p| p.project.id == row.project_id)
                        .map_or("—", |p| p.project.name.as_str())
                },
                |id| name(data, id),
            );
            let reason = rejection(l, row.reason);
            ui.label(format!("{target}   {reason}"));
        }
    });
}

pub(super) fn show(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    preview: &Preview,
    sky: Option<&SkyStrip>,
) {
    ui.strong(l.t("scheduler-preview-heading"));
    why(ui, l, data, &preview.first);
    plot(ui, l, data, preview, sky);
    ui.collapsing(l.t("scheduler-visits"), |ui| {
        for block in &preview.blocks {
            let (a, b) = match block {
                PreviewBlock::Visit { start, end, .. } | PreviewBlock::Wait { start, end, .. } => {
                    (*start, *end)
                }
            };
            ui.label(format!(
                "{} - {}",
                crate::platform::local_time(a, "%H:%M:%S"),
                crate::platform::local_time(b, "%H:%M:%S")
            ));
            match block {
                PreviewBlock::Wait { reason, .. } => {
                    ui.label(wait(l, *reason));
                }
                PreviewBlock::Visit {
                    target_id,
                    events,
                    frames,
                    ..
                } => {
                    let count = frames.iter().map(|(_, n)| n).sum::<u32>();
                    ui.strong(format!(
                        "{}   {count} {}",
                        name(data, *target_id),
                        l.t("scheduler-frames")
                    ));
                    for event in events {
                        let (at, label) = match event {
                            PlanEvent::FilterChange(t) => (t, l.t("scheduler-filter-change")),
                            PlanEvent::Refocus(t) => (t, l.t("scheduler-focus")),
                            PlanEvent::MeridianFlip(t) => (t, l.t("scheduler-flip")),
                            PlanEvent::TargetChange(_) => continue,
                        };
                        ui.label(format!(
                            "{} {label}",
                            crate::platform::local_time(*at, "%H:%M:%S")
                        ));
                    }
                }
            }
        }
    });
}

/// Height of the row of visits: the names above, filter changes, focus and flips below.
const BAND: f32 = 44.;

/// The gap before a visit, the name of its target where it fits, and its events.
fn visit(
    ui: &egui::Ui,
    block: egui::Rect,
    name: &str,
    events: &[PlanEvent],
    position: impl Fn(i64) -> f32,
) {
    let tokens = crate::theme::tokens(ui.ctx());
    let colors = tokens.color;
    // Red light draws every block in the same red: only the ground stands out on it.
    let label_ink = if tokens.is_night() {
        colors.ground
    } else {
        colors.on_accent
    };
    ui.painter().vline(
        block.left(),
        block.y_range(),
        egui::Stroke::new(tokens.shape.emphasis, colors.surface),
    );
    let line = |part: f32| block.top() + block.height() * part;
    if block.width() > BAND {
        let margin = crate::theme::space(ui).inline;
        let galley = egui::WidgetText::from(name).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            block.width() - 2. * margin,
            egui::TextStyle::Button,
        );
        let corner = egui::pos2(block.left() + margin, line(0.25) - galley.size().y / 2.);
        ui.painter().galley(corner, galley, label_ink);
    }
    for event in events {
        let (time, label) = match event {
            PlanEvent::FilterChange(t) => (t, "|"),
            PlanEvent::Refocus(t) => (t, "+"),
            PlanEvent::MeridianFlip(t) => (t, "M"),
            PlanEvent::TargetChange(_) => continue,
        };
        ui.painter().text(
            egui::pos2(position(time.as_second()), line(0.75)),
            egui::Align2::CENTER_CENTER,
            label,
            egui::TextStyle::Button.resolve(ui.style()),
            label_ink,
        );
    }
}

fn plot(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    preview: &Preview,
    sky: Option<&SkyStrip>,
) {
    let bounds = |b: &PreviewBlock| match b {
        PreviewBlock::Visit { start, end, .. } | PreviewBlock::Wait { start, end, .. } => {
            (*start, *end)
        }
    };
    let (Some(first), Some(last)) = (preview.blocks.first(), preview.blocks.last()) else {
        return;
    };
    let (start, end) = (bounds(first).0, bounds(last).1);
    let seconds = end.as_second() - start.as_second();
    if seconds <= 0 {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.label(format!(
            "{} - {}",
            crate::platform::local_time(start, "%H:%M"),
            crate::platform::local_time(end, "%H:%M")
        ));
        if sky.is_some() {
            ui.label(l.t("scheduler-sky-key"));
        }
    });
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 52. + BAND),
        egui::Sense::hover(),
    );
    let shape = crate::theme::tokens(ui.ctx()).shape;
    let colors = crate::theme::tokens(ui.ctx()).color;
    let palette = [colors.accent, colors.info, colors.success, colors.warning];
    #[allow(
        clippy::cast_precision_loss,
        reason = "a single night is shorter than 2^24 seconds"
    )]
    let position =
        |t: i64| rect.left() + rect.width() * (t - start.as_second()) as f32 / seconds as f32;
    // One colour per target, so that neighbours differ also inside one project.
    let targets: Vec<Uuid> = data
        .projects
        .iter()
        .flat_map(|stored| &stored.project.targets)
        .map(|target| target.id)
        .collect();
    let band = egui::Rect::from_x_y_ranges(rect.x_range(), (rect.bottom() - BAND)..=rect.bottom());
    if let Some(sky) = sky {
        sky.paint(ui, rect, position);
    }
    for block in &preview.blocks {
        let (a, b) = bounds(block);
        let fill = match block {
            PreviewBlock::Visit { target_id, .. } => {
                palette[targets
                    .iter()
                    .position(|id| id == target_id)
                    .unwrap_or_default()
                    % palette.len()]
            }
            PreviewBlock::Wait { .. } => colors.line,
        };
        let block_rect = egui::Rect::from_x_y_ranges(
            position(a.as_second())..=position(b.as_second()),
            band.y_range(),
        );
        ui.painter().rect_filled(block_rect, 0., fill);
        if let PreviewBlock::Visit {
            events, target_id, ..
        } = block
        {
            visit(ui, block_rect, name(data, *target_id), events, position);
        }
    }
    let now = ferrosky_proto::Timestamp::now().0.as_second();
    if (start.as_second()..=end.as_second()).contains(&now) {
        ui.painter().vline(
            position(now),
            rect.y_range(),
            egui::Stroke::new(shape.emphasis, colors.ink),
        );
    }
}
pub(super) fn rejection(l: Language, reason: Rejection) -> String {
    match reason {
        Rejection::VisibleLater { at } => crate::i18n::tr!(
            l,
            "scheduler-reject-visible-later",
            at = crate::platform::local_time(at, "%Y-%m-%d %H:%M")
        ),
        _ => l
            .t_dynamic(SCHEDULER_REJECT_PREFIX, reason.reason_id())
            .unwrap_or("—")
            .to_owned(),
    }
}

pub(crate) struct SkyStrip {
    samples: Vec<(i64, f64)>,
    darkness: ferrosky_scheduler::interval::IntervalSet,
}

impl SkyStrip {
    pub fn compute(
        site: &ferrosky_scheduler::sky::SiteModel,
        at: ferrosky_proto::Timestamp,
    ) -> Option<Self> {
        use ferrosky_scheduler::sky::{NightContext, moon::moon_sample};
        let night = NightContext::compute(site, at.0).ok()?;
        let mut time = night.night.start;
        let mut samples = Vec::new();
        loop {
            if let Some(moon) = moon_sample(&night, site, time) {
                samples.push((time.as_second(), moon.alt_deg));
            }
            if time >= night.night.end {
                break;
            }
            time = time
                .checked_add(std::time::Duration::from_secs(300))
                .ok()?
                .min(night.night.end);
        }
        Some(Self {
            samples,
            darkness: night.twilight[0].clone(),
        })
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "bounded lunar altitude in screen pixels"
    )]
    fn paint(&self, ui: &egui::Ui, rect: egui::Rect, x: impl Fn(i64) -> f32) {
        let shape = crate::theme::tokens(ui.ctx()).shape;
        let colors = crate::theme::tokens(ui.ctx()).color;
        let mut area = rect;
        area.max.y -= BAND + 2.;
        let painter = ui.painter_at(area);
        painter.rect_filled(area, 0., colors.line_subtle);
        for [start, end] in self.darkness.intervals() {
            let shade = egui::Rect::from_x_y_ranges(
                x(start.as_second())..=x(end.as_second()),
                area.y_range(),
            );
            painter.rect_filled(shade, 0., colors.selection);
        }
        let pos = |(time, alt): (i64, f64)| {
            egui::pos2(x(time), area.bottom() - area.height() * alt as f32 / 90.)
        };
        for pair in self.samples.windows(2) {
            painter.line_segment(
                [pos(pair[0]), pos(pair[1])],
                egui::Stroke::new(shape.emphasis, colors.warning),
            );
        }
    }
}
