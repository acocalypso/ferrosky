// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Actual saved frames; counters here never come from the simulated end of the preview.
use super::{Button, FramePage, Language, Request, Uuid, egui};
use ferrosky_scheduler::{
    ledger::{Grade, GradeReason, TargetProgress},
    model::SchedTarget,
    wire::GradeChoice,
};

pub(super) fn goals(
    ui: &mut egui::Ui,
    l: Language,
    id: Uuid,
    target: &SchedTarget,
    progress: &TargetProgress,
) -> Option<Request> {
    let mut op = None;
    for goal in &progress.goals {
        if let Some(plan) = target.goals.iter().find(|p| p.id == goal.goal_id) {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!(
                    "{}  {} s",
                    plan.filter.as_deref().unwrap_or(l.t("scheduler-no-filter")),
                    plan.exposure_s
                ));
                for (title, value) in [
                    (l.t("scheduler-wanted"), goal.wanted),
                    (l.t("scheduler-accepted"), goal.accepted),
                    (l.t("scheduler-rejected"), goal.rejected),
                    (l.t("scheduler-pending"), goal.pending),
                ] {
                    ui.label(format!("{title} {value}"));
                }
                if ui
                    .add_enabled(goal.acquired > 0, Button::quiet(l.t("scheduler-frames")))
                    .clicked()
                {
                    op = Some(Request::Frames(id, goal.goal_id, None));
                }
            });
        }
    }
    op
}

pub(super) fn frames(
    ui: &mut egui::Ui,
    l: Language,
    id: Uuid,
    goal: Uuid,
    page: &FramePage,
) -> Option<Request> {
    let mut op = None;
    for item in &page.frames {
        ui.separator();
        ui.label(
            item.file_name
                .clone()
                .unwrap_or_else(|| item.captured_at.to_string()),
        );
        ui.horizontal_wrapped(|ui| {
            match &item.grade {
                Grade::Pending => {
                    ui.label(l.t("scheduler-pending"));
                }
                Grade::Accepted => {
                    ui.label(l.t("scheduler-accepted"));
                }
                Grade::Rejected { reasons } => {
                    ui.strong(l.t("scheduler-rejected"));
                    for reason in reasons {
                        ui.label(match reason {
                            GradeReason::GuideRms => l.t("scheduler-rms"),
                            GradeReason::StarCount => l.t("scheduler-stars"),
                            GradeReason::Hfr => l.t("scheduler-hfr"),
                            GradeReason::Fwhm => l.t("scheduler-fwhm"),
                            GradeReason::Eccentricity => l.t("scheduler-ecc"),
                            GradeReason::Manual => l.t("scheduler-manual"),
                        });
                    }
                }
            }
            for (name, grade) in [
                (l.t("scheduler-accept"), GradeChoice::Accepted),
                (l.t("scheduler-reject"), GradeChoice::Rejected),
            ] {
                if ui.add(Button::secondary(name)).clicked() {
                    op = Some(Request::Grade(id, goal, item.image_id, grade));
                }
            }
        });
    }
    if let Some(cursor) = &page.next
        && ui.add(Button::secondary(l.t("scheduler-more"))).clicked()
    {
        op = Some(Request::Frames(id, goal, Some(cursor.clone())));
    }
    op
}
