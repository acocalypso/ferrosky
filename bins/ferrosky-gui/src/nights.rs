// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence > Night reports: what a night brought, what its time went into and which frames
//! need a look before stacking.

#[cfg(test)]
mod tests;
mod view;

use crate::i18n::{client_error_text, tr};
use crate::platform::{muted, when};
use crate::theme::components::{
    Banner, Button, Dialog, DialogSize, Severity, dialog_actions, status_text,
};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::{Client, job_result};
use ferrosky_proto::{
    NotificationJobResult, ReportLanguage, ReportSendRequest, ReportSummary, SessionReport, Uuid,
};
use std::path::PathBuf;

/// Nights in the list, the most one request returns.
const NIGHTS: u32 = 365;

/// One operation for the network runtime.
#[derive(Debug)]
pub(crate) enum Request {
    /// The list, and whether messages can be sent at all.
    List,
    /// One night with its pictures.
    Open(Uuid),
    /// Save the page where the user wants it.
    Save(Uuid, String, ReportLanguage),
    Send(Uuid),
    Delete(Uuid),
    /// End the open session now.
    Close,
}

/// A night with everything the view draws.
pub(crate) struct Night {
    report: SessionReport,
    pictures: Vec<Option<egui::ColorImage>>,
}

/// The answer to a [`Request`].
pub(crate) enum Reply {
    List(Result<(Vec<ReportSummary>, bool), String>),
    Opened(Uuid, Result<Box<Night>, String>),
    /// `None` when the user closed the file dialog.
    Saved(Result<Option<PathBuf>, String>),
    Sent(Result<(usize, usize), String>),
    Deleted(Uuid, Result<(), String>),
    Closed(Result<Uuid, String>),
}

impl Request {
    pub(crate) async fn execute(self, client: &Client) -> Reply {
        let text = |error: ferrosky_client::ClientError| client_error_text(&error);
        match self {
            Self::List => Reply::List(
                async {
                    let reports = client.session_reports(Some(NIGHTS), None).await?;
                    let channels = client.notification_channels().await?;
                    let sends = channels.items.iter().any(|channel| channel.enabled);
                    Ok((reports.items, sends))
                }
                .await
                .map_err(text),
            ),
            Self::Open(id) => Reply::Opened(id, open(client, id).await.map_err(text)),
            Self::Save(id, name, language) => Reply::Saved(save(client, id, name, language).await),
            Self::Send(id) => Reply::Sent(
                client
                    .run_job(
                        &format!("/notifications/reports/{id}/send"),
                        &ReportSendRequest { channel_ids: None },
                        crate::platform::JOB_WAIT,
                    )
                    .await
                    .and_then(|job| job_result::<NotificationJobResult>(&job))
                    .map(|result| (result.delivered.len(), result.failed.len()))
                    .map_err(text),
            ),
            Self::Delete(id) => {
                Reply::Deleted(id, client.delete_session_report(id).await.map_err(text))
            }
            Self::Close => Reply::Closed(
                client
                    .close_session_report()
                    .await
                    .map(|report| report.id)
                    .map_err(text),
            ),
        }
    }
}

async fn open(client: &Client, id: Uuid) -> Result<Box<Night>, ferrosky_client::ClientError> {
    let report = client.session_report(id).await?;
    let mut pictures = Vec::new();
    for (index, target) in report.details.iter().flat_map(|d| &d.targets).enumerate() {
        // A picture that cannot be read leaves the rest of the report readable.
        pictures.push(if target.picture {
            match client.session_report_picture(id, index).await {
                Ok(jpeg) => crate::network::decode_preview(jpeg).await.ok(),
                Err(_) => None,
            }
        } else {
            None
        });
    }
    Ok(Box::new(Night { report, pictures }))
}

async fn save(
    client: &Client,
    id: Uuid,
    name: String,
    language: ReportLanguage,
) -> Result<Option<PathBuf>, String> {
    let page = client
        .session_report_page(id, language)
        .await
        .map_err(|error| client_error_text(&error))?;
    tokio::task::spawn_blocking(move || {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("HTML", &["html"])
            .set_file_name(name)
            .save_file()
        else {
            return Ok(None);
        };
        std::fs::write(&path, page)
            .map(|()| Some(path))
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

/// A question before something that cannot be taken back.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Question {
    Delete(Uuid),
    Close,
}

/// State of the view.
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent parts of the view and of its requests"
)]
#[derive(Default)]
pub(crate) struct Panel {
    pub(crate) open: bool,
    list: Option<Vec<ReportSummary>>,
    /// A channel exists that takes messages.
    sends: bool,
    chosen: Option<Uuid>,
    shown: Option<view::Shown>,
    question: Option<Question>,
    pending: bool,
    stale: bool,
    error: Option<String>,
    notice: Option<(Severity, String)>,
    language: Language,
}

impl Panel {
    /// A report was stored.
    pub(crate) fn poke(&mut self) {
        self.stale = true;
    }

    /// Take the answer to a request.
    pub(crate) fn apply(&mut self, reply: Reply) {
        self.pending = false;
        let l = self.language;
        match reply {
            Reply::List(Ok((list, sends))) => {
                self.error = None;
                self.sends = sends;
                if !list.iter().any(|r| Some(r.id) == self.chosen) {
                    self.chosen = list.first().map(|r| r.id);
                }
                self.list = Some(list);
            }
            Reply::Opened(id, Ok(night)) => {
                self.error = None;
                if self.chosen == Some(id) {
                    self.shown = Some(view::Shown::new(night.report, night.pictures));
                }
            }
            Reply::Saved(Ok(None)) => {}
            Reply::Saved(Ok(Some(path))) => {
                let text = tr!(l, "nights-saved", path = path.display().to_string());
                self.notice = Some((Severity::Success, text));
            }
            Reply::Sent(Ok((delivered, failed))) => {
                let severity = if failed == 0 {
                    Severity::Success
                } else {
                    Severity::Warning
                };
                let text = tr!(
                    l,
                    "platform-report-sent",
                    delivered = delivered,
                    failed = failed
                );
                self.notice = Some((severity, text));
            }
            Reply::Deleted(id, Ok(())) => {
                self.stale = true;
                if let Some(list) = &mut self.list {
                    // The next older night follows, at the end the one before.
                    let at = list.iter().position(|r| r.id == id).unwrap_or(0);
                    list.retain(|r| r.id != id);
                    self.chosen = list.get(at).or(list.last()).map(|r| r.id);
                }
                self.shown = None;
            }
            Reply::Closed(Ok(id)) => {
                self.stale = true;
                self.chosen = Some(id);
                self.notice = Some((Severity::Success, l.t("platform-report-closed").to_owned()));
            }
            Reply::List(Err(error)) | Reply::Opened(_, Err(error)) => self.error = Some(error),
            Reply::Saved(Err(error))
            | Reply::Sent(Err(error))
            | Reply::Deleted(_, Err(error))
            | Reply::Closed(Err(error)) => self.notice = Some((Severity::Danger, error)),
        }
    }

    /// Draw the view and return the request to run.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        language: Language,
    ) -> Option<Request> {
        self.language = language;
        let mut request = None;
        self.bar(ui, language, &mut request);
        if let Some((severity, text)) = &self.notice {
            status_text(ui, *severity, text.as_str());
        }
        if let Some(error) = &self.error {
            let retry = Banner::new(Severity::Danger, error)
                .action(language.t("nights-retry"))
                .show(ui);
            if retry.action {
                self.error = None;
                self.stale = true;
            }
        }
        if self.pending && self.shown.is_none() {
            crate::platform::busy(ui, language.t("nights-loading"));
        }
        if self.list.as_ref().is_some_and(Vec::is_empty) {
            ui.label(language.t("nights-empty"));
            muted(ui, language.t("nights-empty-hint"));
        }
        if let Some(shown) = &mut self.shown {
            shown.show(ui, theme, language);
        }
        self.questions(ui.ctx(), language, &mut request);
        if request.is_none() && !self.pending && self.error.is_none() {
            let missing = self.chosen.filter(|id| {
                self.shown
                    .as_ref()
                    .is_none_or(|shown| shown.report().id != *id)
            });
            if self.list.is_none() || self.stale {
                self.stale = false;
                request = Some(Request::List);
            } else if let Some(id) = missing {
                self.shown = None;
                request = Some(Request::Open(id));
            }
        }
        if request.is_some() {
            self.pending = true;
            ui.ctx().request_repaint();
        }
        request
    }

    /// The choice of the night and what can be done with it.
    fn bar(&mut self, ui: &mut egui::Ui, l: Language, request: &mut Option<Request>) {
        let list = self.list.as_deref().unwrap_or_default();
        let at = list.iter().position(|r| Some(r.id) == self.chosen);
        let mut chosen = self.chosen;
        ui.horizontal_wrapped(|ui| {
            if let Some(at) = at {
                let size = egui::vec2(
                    (ui.available_width() * 0.6).clamp(200.0, 560.0),
                    theme::tokens(ui.ctx()).size.control_height,
                );
                let combo = ui
                    .allocate_ui(size, |ui| {
                        egui::ComboBox::from_id_salt("night-choice")
                            .width(size.x)
                            .truncate()
                            .selected_text(name(&list[at]))
                            .show_ui(ui, |ui| {
                                for report in list {
                                    let name = name(report);
                                    ui.selectable_value(&mut chosen, Some(report.id), name);
                                }
                            })
                    })
                    .inner;
                crate::theme::components::named(combo.response, l.t("nights-choice"));
                for (step, label) in [
                    (Some(at + 1).filter(|n| *n < list.len()), "nights-older"),
                    (at.checked_sub(1), "nights-newer"),
                ] {
                    let label = l.t(label);
                    if ui
                        .add_enabled(step.is_some(), Button::secondary(label))
                        .clicked()
                    {
                        chosen = step.map(|step| list[step].id);
                    }
                }
            }
        });
        if chosen != self.chosen {
            self.chosen = chosen;
            self.notice = None;
            self.error = None;
        }
        let ready = !self.pending;
        ui.horizontal_wrapped(|ui| {
            if let Some(shown) = self.shown.as_ref().filter(|_| at.is_some()) {
                let id = shown.report().id;
                if ui
                    .add_enabled(ready, Button::primary(l.t("nights-save")))
                    .on_hover_text(l.t("nights-save-hint"))
                    .clicked()
                {
                    let language = match l.code() {
                        "de" => ReportLanguage::De,
                        _ => ReportLanguage::En,
                    };
                    *request = Some(Request::Save(id, shown.file_name(), language));
                }
                if ui
                    .add_enabled(ready && self.sends, Button::secondary(l.t("nights-send")))
                    .clicked()
                {
                    *request = Some(Request::Send(id));
                }
                if ui
                    .add_enabled(ready, Button::secondary(l.t("nights-delete")))
                    .clicked()
                {
                    self.question = Some(Question::Delete(id));
                }
            }
            if ui
                .add_enabled(ready, Button::quiet(l.t("platform-report-close")))
                .on_hover_text(l.t("platform-report-close-hint"))
                .clicked()
            {
                self.question = Some(Question::Close);
            }
        });
        if request.is_some() {
            self.notice = None;
        }
        if at.is_some() && !self.sends && self.list.is_some() {
            muted(ui, l.t("platform-report-send-needs"));
        }
    }

    fn questions(&mut self, ctx: &egui::Context, l: Language, request: &mut Option<Request>) {
        let Some(question) = self.question else {
            return;
        };
        let (title, text, confirm, keep) = match question {
            Question::Delete(_) => (
                "nights-delete-title",
                "nights-delete-text",
                "nights-delete",
                "nights-keep",
            ),
            Question::Close => (
                "platform-report-close-ask",
                "platform-report-close-hint",
                "platform-report-close",
                "platform-report-keep-open",
            ),
        };
        let mut commit = false;
        let mut safe = false;
        let dialog =
            Dialog::new("night-question", DialogSize::Small, l.t(title)).show(ctx, |ui, first| {
                ui.label(l.t(text));
                let actions = dialog_actions(
                    ui,
                    if matches!(question, Question::Delete(_)) {
                        Button::danger(l.t(confirm))
                    } else {
                        Button::primary(l.t(confirm))
                    },
                    Button::secondary(l.t(keep)),
                    first,
                );
                commit = actions.commit.clicked();
                safe = actions.safe.clicked();
            });
        if commit {
            *request = Some(match question {
                Question::Delete(id) => Request::Delete(id),
                Question::Close => Request::Close,
            });
            self.notice = None;
        }
        if commit || safe || dialog.close_requested {
            self.question = None;
        }
    }
}

/// A night in the list: when it began and its targets.
fn name(report: &ReportSummary) -> String {
    let date = when(report.opened_at);
    if report.targets.is_empty() {
        date
    } else {
        format!("{date}, {}", report.targets.join(", "))
    }
}
