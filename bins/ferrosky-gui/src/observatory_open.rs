// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The "Open the observatory" dialog: one question, one daemon job, one line per step.

use crate::i18n::{client_error_text, problem_text_in};
use crate::theme::{
    self,
    components::{Banner, Button, Chip, Dialog, DialogSize, Severity, Status, dialog_actions},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{
    Job, JobState, ObservatoryStep, ObservatoryStepStatus, OpenObservatoryRequest, Uuid,
};
use std::time::Duration;

/// A dome can take minutes to open, and it is not the only step.
const WAIT: Duration = Duration::from_mins(15);

/// One operation scheduled by the dialog.
pub(crate) struct Request {
    ticket: Uuid,
    command: Command,
}

enum Command {
    /// Ask what the connected devices can do.
    Load,
    Open(OpenObservatoryRequest),
}

/// The answer to one operation.
pub(crate) struct Update {
    ticket: Uuid,
    answer: Answer,
}

enum Answer {
    Can { follow: bool, cool: bool },
    Finished(Box<Job>),
    Failed(String),
}

impl Request {
    /// Ask the daemon, or open and wait for the job.
    pub(crate) async fn execute(self, client: &Client) -> Update {
        let answer = match self.command {
            Command::Load => load(client).await,
            Command::Open(request) => open(client, &request).await,
        };
        Update {
            ticket: self.ticket,
            answer: answer.unwrap_or_else(|error| Answer::Failed(client_error_text(&error))),
        }
    }
}

async fn load(client: &Client) -> Result<Answer, ferrosky_client::ClientError> {
    let (mount, dome, camera) = tokio::try_join!(
        client.mount_state(),
        client.dome_state(),
        client.camera_state()
    )?;
    Ok(Answer::Can {
        follow: mount.connected
            && dome.connected
            && dome.capabilities.is_some_and(|caps| caps.can_slew),
        cool: camera.connected
            && camera
                .capabilities
                .is_some_and(|caps| caps.can_set_temperature),
    })
}

async fn open(
    client: &Client,
    request: &OpenObservatoryRequest,
) -> Result<Answer, ferrosky_client::ClientError> {
    let job = client.observatory_open(request, None).await?;
    let job = if job.state.is_terminal() {
        job
    } else {
        client.wait_job(job.id, WAIT).await?
    };
    Ok(Answer::Finished(Box::new(job)))
}

enum Phase {
    /// The device answers are on the way.
    Load,
    Loading,
    Ask,
    /// The person said yes.
    Start,
    Opening,
    Finished(Box<Job>),
    Failed(String),
}

struct Session {
    ticket: Uuid,
    phase: Phase,
    /// Let the dome follow; `None` when the connected devices cannot.
    follow: Option<bool>,
    /// Cool the camera; `None` when the connected devices cannot.
    cool: Option<bool>,
}

/// The dialog. It exists only while it is open.
#[derive(Default)]
pub(crate) struct Panel {
    session: Option<Session>,
}

impl Panel {
    /// Show the question. Nothing moves before the person answers.
    pub(crate) fn open(&mut self) {
        if self.session.is_none() {
            self.session = Some(Session {
                ticket: Uuid::now_v7(),
                phase: Phase::Load,
                follow: None,
                cool: None,
            });
        }
    }

    /// Whether the dialog is on screen.
    pub(crate) fn is_open(&self) -> bool {
        self.session.is_some()
    }

    /// Close the dialog on a connection change. A running job goes on.
    pub(crate) fn reset(&mut self) {
        self.session = None;
    }

    /// Apply an answer; one for a closed dialog is dropped.
    pub(crate) fn update(&mut self, update: Update) {
        let Some(session) = self
            .session
            .as_mut()
            .filter(|session| session.ticket == update.ticket)
        else {
            return;
        };
        session.phase = match update.answer {
            Answer::Can { follow, cool } => {
                session.follow = follow.then_some(session.follow.unwrap_or(true));
                session.cool = cool.then_some(session.cool.unwrap_or(false));
                Phase::Ask
            }
            Answer::Finished(job) => Phase::Finished(job),
            Answer::Failed(message) => Phase::Failed(message),
        };
    }

    /// Draw the dialog and hand off its next operation.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        connected: bool,
    ) -> Option<Request> {
        let session = self.session.as_mut()?;
        let response = Dialog::new(
            "open-observatory",
            DialogSize::Medium,
            language.t("open-title"),
        )
        .show(ctx, |ui, first| {
            session.draw(ui, language, connected, first)
        });
        if response.close_requested || response.inner {
            self.reset();
            return None;
        }
        if connected { session.request() } else { None }
    }
}

impl Session {
    fn request(&mut self) -> Option<Request> {
        let (command, next) = match self.phase {
            Phase::Load => (Command::Load, Phase::Loading),
            Phase::Start => (
                Command::Open(OpenObservatoryRequest {
                    follow_dome: Some(self.follow == Some(true)),
                    cool_camera: Some(self.cool == Some(true)),
                }),
                Phase::Opening,
            ),
            _ => return None,
        };
        self.phase = next;
        Some(Request {
            ticket: self.ticket,
            command,
        })
    }

    /// True when the person closed the dialog.
    fn draw(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        first: bool,
    ) -> bool {
        let space = theme::tokens(ui.ctx()).space;
        if !connected {
            Banner::new(
                Severity::Warning,
                language.t("session-daemon-unavailable-reconnect-continue"),
            )
            .show(ui);
            ui.add_space(space.inline);
        }
        match &self.phase {
            Phase::Load | Phase::Loading => {
                ui.label(language.t("session-checking-connected-equipment"));
            }
            Phase::Ask | Phase::Start => {
                ui.label(language.t("open-what"));
                ui.add_space(space.inline);
                ui.label(language.t("open-weather"));
                ui.add_space(space.stack);
                if let Some(follow) = &mut self.follow {
                    ui.checkbox(follow, language.t("open-follow"));
                }
                if let Some(cool) = &mut self.cool {
                    ui.checkbox(cool, language.t("open-cool"));
                }
            }
            Phase::Opening => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(language.t("open-running"));
                });
                ui.label(language.t("open-close-leaves-job"));
            }
            Phase::Finished(job) => {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(crate::session_end::steps_height(ui.ctx()))
                    .show(ui, |ui| draw_result(ui, job, language));
            }
            Phase::Failed(message) => {
                Banner::new(Severity::Danger, message).show(ui);
            }
        }
        ui.add_space(space.stack);
        self.actions(ui, language, connected, first)
    }

    fn actions(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        first: bool,
    ) -> bool {
        let close = Button::secondary(language.t("sequence-close"));
        if connected && matches!(self.phase, Phase::Ask) {
            let response =
                dialog_actions(ui, Button::primary(language.t("open-start")), close, first);
            if response.commit.clicked() {
                self.phase = Phase::Start;
            }
            return response.safe.clicked();
        }
        ui.horizontal_wrapped(|ui| {
            let close = ui.add(close);
            if first {
                close.request_focus();
            }
            let again = match &self.phase {
                Phase::Failed(_) => true,
                Phase::Finished(job) => job.state != JobState::Succeeded,
                _ => false,
            };
            if again
                && ui
                    .add_enabled(connected, Button::primary(language.t("session-retry")))
                    .clicked()
            {
                self.phase = Phase::Load;
            }
            close.clicked()
        })
        .inner
    }
}

/// The steps of a finished job: in its result, or beside its error.
fn steps(job: &Job) -> Vec<ObservatoryStep> {
    let value = match (&job.result, &job.error) {
        (Some(result), _) => result.get("steps"),
        (None, Some(error)) => error.extensions.get("steps"),
        (None, None) => None,
    };
    value
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default()
}

fn draw_result(ui: &mut egui::Ui, job: &Job, language: Language) {
    let space = theme::tokens(ui.ctx()).space;
    let steps = steps(job);
    match (&job.error, job.state) {
        (_, JobState::Succeeded) => {
            ui.label(language.t("open-done"));
        }
        (Some(error), _) if steps.is_empty() => {
            Banner::new(Severity::Danger, &problem_text_in(error, language)).show(ui);
        }
        (Some(_), _) => {
            Banner::new(Severity::Danger, language.t("open-failed")).show(ui);
        }
        (None, _) => {
            ui.label(language.t("open-cancelled"));
        }
    }
    ui.add_space(space.inline);
    for step in &steps {
        let (status, state) = match step.status {
            ObservatoryStepStatus::Done => (Status::Done, language.t("session-done")),
            ObservatoryStepStatus::Skipped => (Status::Idle, language.t("sequence-skipped")),
            ObservatoryStepStatus::Failed => {
                (Status::Failed, language.t("session-needs-attention"))
            }
        };
        ui.horizontal_wrapped(|ui| {
            ui.add(Chip::new(status, state));
            ui.label(step_label(&step.step, language));
        });
        if step.status == ObservatoryStepStatus::Failed {
            let why = step
                .reason
                .as_deref()
                .and_then(|reason| language.error_text(reason, &step.reason_args));
            ui.label(why.as_deref().unwrap_or(&step.message));
        }
    }
}

fn step_label(step: &str, language: Language) -> &str {
    match step {
        "check_safety" => language.t("open-step-check-safety"),
        "open_dome" => language.t("open-step-open-dome"),
        "unpark_mount" => language.t("open-step-unpark-mount"),
        "start_tracking" => language.t("open-step-start-tracking"),
        "follow_dome" => language.t("open-follow"),
        "open_cover" => language.t("open-step-open-cover"),
        "cool_camera" => language.t("open-step-cool-camera"),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use crate::theme::{Density, Theme};
    use egui_kittest::{Harness, kittest::Queryable as _};
    use serde_json::json;

    fn harness<'a>(panel: Panel) -> Harness<'a, (Panel, Option<Request>)> {
        let mut styled = false;
        Harness::builder()
            .with_size([810.0, 550.0])
            .build_ctx_state(
                move |ctx, (panel, request): &mut (Panel, Option<Request>)| {
                    if !styled {
                        theme::configure(ctx, Density::Field, true);
                        Theme::Night.apply(ctx);
                        styled = true;
                        ctx.request_repaint();
                        return;
                    }
                    if let Some(next) = panel.show(ctx, Language::English, true) {
                        *request = Some(next);
                    }
                },
                (panel, None),
            )
    }

    fn save(harness: &mut Harness<'_, (Panel, Option<Request>)>, name: &str) {
        if let Some(directory) = std::env::var_os("FERROSKY_RIG_SCREENSHOTS") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            harness
                .render()
                .unwrap()
                .save(directory.join(format!("Night-810x550-{name}.png")))
                .unwrap();
        }
    }

    fn answer(harness: &mut Harness<'_, (Panel, Option<Request>)>, answer: Answer) {
        let (panel, request) = harness.state_mut();
        let ticket = request.take().expect("an operation was requested").ticket;
        panel.update(Update { ticket, answer });
        harness.run_steps(3);
    }

    #[test]
    fn asks_first_offers_what_is_connected_and_shows_the_failed_step() {
        let mut panel = Panel::default();
        panel.open();
        let mut harness = harness(panel);
        harness.run_steps(3);
        assert!(matches!(
            harness.state().1.as_ref().unwrap().command,
            Command::Load
        ));
        answer(
            &mut harness,
            Answer::Can {
                follow: true,
                cool: false,
            },
        );
        assert!(harness.state().1.is_none(), "nothing starts by itself");
        assert!(harness.query_by_label("Also cool the camera").is_none());
        save(&mut harness, "open-observatory");
        harness.get_by_label("Open now").click();
        harness.run_steps(3);
        let Command::Open(request) = &harness.state().1.as_ref().unwrap().command else {
            panic!("the confirmed dialog opens the observatory");
        };
        assert_eq!(request.follow_dome, Some(true));
        assert_eq!(request.cool_camera, Some(false));

        let job: Job = serde_json::from_value(json!({
            "id": Uuid::now_v7(), "kind": "observatory.open", "state": "failed",
            "progress": {"fraction": null, "message": null}, "resources": [],
            "createdAt": "2026-12-23T20:00:00Z", "result": null,
            "error": {
                "type": "about:blank", "title": "x", "status": 500, "code": "driver-error",
                "detail": "x", "instance": null, "reason": "observatory-step-failed",
                "reasonArgs": {"steps": "open_dome"},
                "steps": [
                    {"step": "check_safety", "status": "done", "message": "safe"},
                    {"step": "open_dome", "status": "failed", "message": "The shutter is stuck"}
                ]
            }
        }))
        .unwrap();
        answer(&mut harness, Answer::Finished(Box::new(job)));
        harness.get_by_label("The shutter is stuck");
        save(&mut harness, "open-observatory-failed");
        harness.get_by_label("Retry").click();
        harness.run_steps(3);
        assert!(matches!(
            harness.state().1.as_ref().unwrap().command,
            Command::Load
        ));
    }

    #[test]
    fn a_failed_step_with_a_reason_is_translated() {
        let job: Job = serde_json::from_value(json!({
            "id": Uuid::now_v7(), "kind": "observatory.open", "state": "succeeded",
            "progress": {"fraction": null, "message": null}, "resources": [],
            "createdAt": "2026-12-23T20:00:00Z", "error": null,
            "result": {"steps": [{"step": "open_dome", "status": "failed",
                "message": "raw words of the daemon", "reason": "time-sync-busy"}]}
        }))
        .unwrap();
        let mut panel = Panel::default();
        panel.open();
        panel.session.as_mut().unwrap().phase = Phase::Finished(Box::new(job));
        let mut harness = harness(panel);
        harness.run_steps(4);
        assert!(harness.query_by_label("raw words of the daemon").is_none());
        let said = Language::English
            .error_text("time-sync-busy", &std::collections::BTreeMap::new())
            .unwrap();
        harness.get_by_label(&said);
    }

    #[test]
    fn all_steps_leave_the_buttons_on_the_smallest_screen() {
        let mut panel = Panel::default();
        panel.open();
        let steps: Vec<_> = [
            "check_safety",
            "open_dome",
            "unpark_mount",
            "start_tracking",
            "follow_dome",
            "open_cover",
            "cool_camera",
        ]
        .map(|step| json!({"step": step, "status": "done", "message": "x"}))
        .into();
        let job: Job = serde_json::from_value(json!({
            "id": Uuid::now_v7(), "kind": "observatory.open", "state": "succeeded",
            "progress": {"fraction": null, "message": null}, "resources": [],
            "createdAt": "2026-12-23T20:00:00Z", "result": {"steps": steps}, "error": null
        }))
        .unwrap();
        panel.session.as_mut().unwrap().phase = Phase::Finished(Box::new(job));
        let mut harness = harness(panel);
        harness.run_steps(4);
        save(&mut harness, "open-observatory-done");
        let close = harness.get_by_label("Close").rect();
        assert!(close.bottom() <= 550.0, "{close:?}");
    }
}
