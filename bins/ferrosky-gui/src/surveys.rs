// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offline DSS2 management for the connected host.
use crate::{
    theme::components::{Button, Card, Severity, status_text},
    ui_preferences::Language,
};
use eframe::egui;
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{Job, JobState, SurveyStatus, Uuid};
use std::time::{Duration, Instant};

pub(crate) enum Action {
    Read,
    Start(u8),
    Delete,
    Cancel(Uuid),
    Poll(Uuid),
}
pub(crate) struct Update(Result<(Option<SurveyStatus>, Option<Job>), String>);

impl Action {
    pub(crate) async fn execute(self, client: Client) -> Update {
        Update(
            self.run(client)
                .await
                .map_err(|e| crate::i18n::client_error_text(&e)),
        )
    }

    async fn run(self, client: Client) -> Result<(Option<SurveyStatus>, Option<Job>), ClientError> {
        let job = match self {
            Self::Read => return Ok((Some(client.survey_status().await?), None)),
            Self::Start(order) => client.download_survey(order).await?,
            Self::Delete => client.delete_survey().await?,
            Self::Cancel(id) => client.cancel_job(id).await?,
            Self::Poll(id) => client.job(id).await?,
        };
        let status = if job.state.is_terminal() {
            Some(client.survey_status().await?)
        } else {
            None
        };
        Ok((status, Some(job)))
    }
}

#[derive(Default)]
pub(crate) struct Panel {
    pub(crate) status: Option<SurveyStatus>,
    pub(crate) job: Option<Job>,
    pub(crate) error: Option<String>,
    order: Option<u8>,
    confirm: bool,
    pending: bool,
    next: Option<Instant>,
}

fn activated(control: &egui::Response) -> bool {
    if control.gained_focus() {
        control.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
    control.clicked()
}

impl Panel {
    pub(crate) fn apply(&mut self, update: Update) {
        self.pending = false;
        self.next = Some(Instant::now() + Duration::from_secs(1));
        match update.0 {
            Ok((status, job)) => {
                self.error = None;
                if status.is_some() {
                    self.status = status;
                }
                self.job = job;
            }
            Err(error) => {
                self.job = None;
                self.status = None;
                self.error = Some(error);
            }
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        theme: crate::theme::Theme,
        connected: bool,
    ) -> Option<Action> {
        let mut action = None;
        egui::ScrollArea::vertical()
            .id_salt("survey-download")
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(720.));
                ui.spacing_mut().item_spacing.y = 6.;
                Card::new().title(lang.t("hips-title")).show(ui, |ui| {
                    ui.label(lang.t("hips-intro"));

                    if !connected {
                        ui.label(lang.t("hips-connect"));
                        return;
                    }
                    ui.add_enabled_ui(!self.pending, |ui| {
                        action = self.controls(ui, lang, theme);
                    });
                    if self.pending && self.status.is_none() {
                        ui.spinner();
                    }
                });
            });
        if self.pending {
            return None;
        }
        self.pending = action.is_some();
        action
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        lang: Language,
        theme: crate::theme::Theme,
    ) -> Option<Action> {
        if let Some(error) = &self.error {
            status_text(ui, Severity::Danger, error);
            return ui
                .add(Button::secondary(lang.t("hips-refresh")))
                .clicked()
                .then_some(Action::Read);
        }
        let active = self
            .job
            .as_ref()
            .filter(|j| !j.state.is_terminal())
            .map(|j| j.id)
            .or_else(|| self.status.as_ref()?.active);
        if let Some(id) = active {
            if let Some(job) = &self.job {
                let progress = job.progress.fraction.unwrap_or_default();
                #[allow(clippy::cast_possible_truncation)]
                crate::theme::components::progress(
                    ui,
                    progress as f32,
                    Some(&format!("{:.0} %", progress * 100.)),
                );
                if let Some(message) = &job.progress.message {
                    ui.label(message);
                }
                if activated(&ui.add(Button::secondary(lang.t("hips-cancel")))) {
                    return Some(Action::Cancel(id));
                }
            } else {
                ui.spinner();
            }
            ui.ctx().request_repaint_after(Duration::from_millis(250));
            return self
                .next
                .is_none_or(|t| Instant::now() >= t)
                .then_some(Action::Poll(id));
        }
        let Some(status) = &self.status else {
            return Some(Action::Read);
        };
        if let Some(job) = &self.job {
            match job.state {
                JobState::Failed => status_text(
                    ui,
                    Severity::Danger,
                    job.error.as_ref().map_or(lang.t("hips-failed"), |e| {
                        e.detail.as_deref().unwrap_or(&e.title)
                    }),
                ),
                JobState::Cancelled => status_text(ui, Severity::Info, lang.t("hips-stopped")),
                JobState::Succeeded => status_text(ui, Severity::Success, lang.t("hips-finished")),
                _ => unreachable!("active job handled above"),
            };
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("hips-stored"));
            ui.strong(lang.size(status.bytes));
            if let Some(free) = status.free {
                ui.label(lang.t("hips-free"));
                ui.strong(lang.size(free));
            }
        });
        ui.separator();
        if self.confirm && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.confirm = false;
        }
        if self.confirm {
            ui.label(lang.t("hips-confirm"));
            return ui
                .horizontal_wrapped(|ui| {
                    if activated(&ui.add(Button::secondary(lang.t("hips-keep")))) {
                        self.confirm = false;
                    }
                    if activated(&ui.add(Button::danger(lang.t("hips-delete")))) {
                        self.confirm = false;
                        return Some(Action::Delete);
                    }
                    None
                })
                .inner;
        }
        Self::levels(ui, lang, theme, status, &mut self.order, &mut self.confirm)
    }

    fn levels(
        ui: &mut egui::Ui,
        lang: Language,
        theme: crate::theme::Theme,
        status: &SurveyStatus,
        selected: &mut Option<u8>,
        confirm: &mut bool,
    ) -> Option<Action> {
        let order = selected.get_or_insert(3);
        ui.horizontal_wrapped(|ui| {
            ui.label(lang.t("hips-order"));
            for level in &status.levels {
                let choice = level.order;
                if activated(&crate::theme::tab(
                    ui,
                    theme,
                    choice == *order,
                    &format!("  {choice}  "),
                )) {
                    *order = choice;
                }
            }
        });
        let Some(level) = status.levels.iter().find(|level| level.order == *order) else {
            return Some(Action::Read);
        };
        let count = format!(
            "{} / {} {}",
            level.present,
            level.total,
            lang.t("hips-files")
        );
        let complete = level.present == level.total;
        let low = status
            .free
            .is_some_and(|n| n < level.needed + 128 * 1024 * 1024);
        if complete {
            status_text(
                ui,
                Severity::Success,
                format!("{}   {count}", lang.t("hips-ready")),
            );
        } else {
            ui.label(format!(
                "{count}    {} {}",
                lang.t("hips-needed"),
                lang.size(level.needed)
            ));
            if low {
                status_text(ui, Severity::Warning, lang.t("hips-space"));
            }
        }
        ui.horizontal_wrapped(|ui| {
            let label = if level.present == 0 {
                "hips-download"
            } else {
                "hips-resume"
            };
            if !complete {
                let button = ui.add_enabled(!low, Button::primary(lang.t(label)));
                if activated(&button) {
                    return Some(Action::Start(*order));
                }
            }
            if activated(&ui.add(Button::secondary(lang.t("hips-refresh")))) {
                return Some(Action::Read);
            }
            if status.bytes > 0 && activated(&ui.add(Button::quiet(lang.t("hips-clear")))) {
                *confirm = true;
            }
            None
        })
        .inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_proto::SurveyLevel;

    fn harness(free: u64) -> Harness<'static, (Panel, Option<Action>)> {
        let mut panel = Panel::default();
        let levels = (0..=5)
            .map(|order| SurveyLevel {
                order,
                present: 1,
                total: 10,
                needed: 600_000,
            })
            .collect();
        panel.apply(Update(Ok((
            Some(SurveyStatus {
                bytes: 500_000,
                free: Some(free),
                levels,
                active: None,
            }),
            None,
        ))));
        let mut init = true;
        let mut h = Harness::builder().with_size([580., 400.]).build_ui_state(
            move |ui, (state, action): &mut (Panel, Option<Action>)| {
                if std::mem::take(&mut init) {
                    Theme::Night.apply(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                if let Some(request) = state.show(ui, Language::English, Theme::Night, true) {
                    *action = Some(request);
                }
            },
            (panel, None),
        );
        h.run_steps(4);
        h
    }

    #[test]
    fn survey_resume_uses_selected_order() {
        let mut h = harness(1_000_000_000);
        h.get_by_label("  5  ").click();
        h.run_steps(3);
        let button = h.get_by_label("Download missing files");
        assert!(button.rect().bottom() <= 400., "{:?}", button.rect());
        button.click();
        h.run_steps(3);
        assert!(matches!(h.state().1, Some(Action::Start(5))));
    }

    #[test]
    fn survey_space_guard_and_delete_confirmation() {
        let mut h = harness(0);
        let button = h.get_by_label("Download missing files");
        assert!(button.rect().bottom() <= 400., "{:?}", button.rect());
        button.click();
        h.run_steps(2);
        assert!(h.state().1.is_none());
        let delete = "Clear data";
        assert!(
            h.get_by_label(delete).rect().bottom() <= 400.,
            "{:?}",
            h.get_by_label(delete).rect()
        );
        h.get_by_label(delete).click();
        h.run_steps(2);
        assert!(h.state().1.is_none());
        h.get_by_label("Keep images").click();
        h.run_steps(2);
        assert!(h.state().1.is_none());
        h.get_by_label(delete).click();
        h.run_steps(2);
        h.get_by_label("Delete all DSS2 images").click();
        h.run_steps(2);
        assert!(matches!(h.state().1, Some(Action::Delete)));
    }
}
