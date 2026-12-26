// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Session steps, guidance text and the completed-session actions.

use super::{Command, Language, adjuster::reason_text};
use crate::theme::components::{Banner, Button, Card, Chip, Severity, Status};
use eframe::egui;
use ferrosky_proto::polar::{
    PolarEndReason, PolarMethod, PolarSessionDto, PolarSessionStatus, PolarStep,
};

pub(super) enum Next {
    Focus,
    Targets,
    Restart,
}

/// Below this window height the status line drops its card to leave room for the view.
const COMPACT_BELOW_HEIGHT: f32 = 760.0;

/// Whether the window is short enough that the view takes priority over decoration.
pub(super) fn compact(ctx: &egui::Context) -> bool {
    ctx.content_rect().height() < COMPACT_BELOW_HEIGHT
}

pub(super) fn active(
    ui: &mut egui::Ui,
    session: &PolarSessionDto,
    motors: bool,
    may_control: bool,
    l: Language,
) -> Option<Command> {
    if compact(ui.ctx()) {
        controls(ui, session, motors, may_control, l)
    } else {
        Card::new()
            .show(ui, |ui| controls(ui, session, motors, may_control, l))
            .inner
    }
}

fn controls(
    ui: &mut egui::Ui,
    session: &PolarSessionDto,
    motors: bool,
    may_control: bool,
    l: Language,
) -> Option<Command> {
    let paused = session.status == PolarSessionStatus::Paused;
    let (label, command) = if paused {
        (l.t("guiding-resume"), Command::Resume)
    } else {
        (l.t("guiding-pause"), Command::Pause)
    };
    let pressed = ui
        .horizontal_wrapped(|ui| {
            let (status, step) = step_label(session, l);
            ui.add(Chip::new(status, step).max_width(ui.available_width()));
            let pause = ui
                .add_enabled(may_control, Button::secondary(label))
                .clicked();
            let stop = ui
                .add_enabled(may_control, Button::danger(l.t("polar-stop-alignment")))
                .clicked();
            if stop {
                Some(Command::Stop)
            } else {
                pause.then_some(command)
            }
        })
        .inner;
    guidance(ui, session, motors, l);
    pressed
}

pub(super) fn result(ui: &mut egui::Ui, session: &PolarSessionDto, l: Language) -> Option<Next> {
    let ended = session.ended.as_ref();
    let result = ended.map(|end| (end.reason, end.achieved));
    let success = result == Some((PolarEndReason::Completed, true));
    let title = match result {
        Some((PolarEndReason::Completed, true)) => l.t("polar-alignment-complete"),
        Some((PolarEndReason::Cancelled, _)) => l.t("polar-alignment-stopped"),
        Some((PolarEndReason::Failed, _)) => l.t("polar-alignment-failed"),
        _ => l.t("polar-alignment-ended"),
    };
    if let Some(ended) = ended
        && let Some(error) = &ended.error
    {
        let text = reason_text(
            ended.error_reason.as_ref(),
            &ended.error_reason_args,
            error,
            l,
        );
        Banner::new(Severity::Danger, &text).show(ui);
    }
    let status = match result {
        Some((PolarEndReason::Completed, true)) => Status::Done,
        Some((PolarEndReason::Failed, _)) => Status::Failed,
        _ => Status::Idle,
    };
    ui.horizontal_wrapped(|ui| {
        ui.add(Chip::new(status, title));
        let mut next = None;
        if success {
            if ui.add(Button::primary(l.t("polar-next-focus"))).clicked() {
                next = Some(Next::Focus);
            }
            if ui
                .add(Button::secondary(l.t("polar-next-choose-target")))
                .clicked()
            {
                next = Some(Next::Targets);
            }
        }
        if ui.add(Button::quiet(l.t("polar-new-alignment"))).clicked() {
            next = Some(Next::Restart);
        }
        next
    })
    .inner
}

fn step_label(session: &PolarSessionDto, l: Language) -> (Status, &'static str) {
    if session.status == PolarSessionStatus::Paused {
        return (Status::NeedsYou, l.t("polar-paused"));
    }
    if session
        .progress
        .as_ref()
        .is_some_and(|p| p.status == "waitingForManualRotation")
    {
        return (Status::NeedsYou, l.t("polar-manual-rotation"));
    }
    let pole = session.method == PolarMethod::Pole;
    let (status, label) = match session.step {
        PolarStep::Measuring1 if pole => (Status::Running, l.t("polar-reference-1-2")),
        PolarStep::Measuring2 if pole => (Status::Running, l.t("polar-reference-2-2")),
        PolarStep::Measuring1 => (Status::Running, l.t("polar-reference-1-3")),
        PolarStep::Measuring2 => (Status::Running, l.t("polar-reference-2-3")),
        PolarStep::Measuring3 => (Status::Running, l.t("polar-reference-3-3")),
        PolarStep::Adjusting => (Status::NeedsYou, l.t("polar-live-adjustment")),
        PolarStep::Verifying => (Status::Running, l.t("polar-verifying-alignment")),
        PolarStep::Finished => (Status::Running, l.t("polar-finishing-alignment")),
    };
    (status, label)
}

fn guidance(ui: &mut egui::Ui, session: &PolarSessionDto, motors: bool, l: Language) {
    let progress = session.progress.as_ref();
    let detail = if session.status == PolarSessionStatus::Paused {
        l.t("polar-resume-when-you-ready-another")
    } else {
        match progress.map(|p| p.status.as_str()) {
            Some("measuring") => l.t("polar-capturing-solving-reference-frame"),
            Some("retryingReference") => l.t("polar-retrying-reference-frame"),
            Some("settling") => l.t("polar-wait-mount-settle"),
            Some("slewingToStart") => l.t("polar-slewing-starting-position"),
            Some("rotatingRa") => l.t("polar-rotating-ra-axis"),
            Some("shortRotation") => l.t("polar-measured-ra-rotation-was-shorter-than"),
            Some("waitingForManualRotation") if session.method == PolarMethod::Pole => {
                l.t("polar-rotate-ra-axis-at-pole")
            }
            Some("waitingForManualRotation") => l.t("polar-rotate-ra-axis-next-position"),
            Some("captureFailed") => l.t("polar-capture-plate-solve-failed-retrying"),
            _ if motors && session.step == PolarStep::Adjusting => l.t("polar-adjuster-hands-off"),
            _ if session.step == PolarStep::Adjusting => {
                l.t("polar-use-mount-knobs-move-marked-star")
            }
            _ if session.step == PolarStep::Verifying => {
                l.t("polar-hold-mount-still-while-alignment")
            }
            _ => "",
        }
    };
    if !detail.is_empty() {
        ui.label(detail);
    }
    if session.status == PolarSessionStatus::Running
        && let Some(fraction) = progress.and_then(|p| p.fraction)
        && (0.0..=1.0).contains(&fraction)
    {
        let width = ui
            .available_width()
            .min(crate::theme::tokens(ui.ctx()).size.field_width[0]);
        crate::theme::components::progress_width(ui, fraction as f32, None, Some(width));
    }
}
