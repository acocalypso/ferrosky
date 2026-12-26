// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! "Try it": solve the newest image and show what came out.

use crate::i18n::{client_error_text, tr};
use crate::sequence::{format_dec, format_ra};
use crate::theme::components::{Banner, Button, Card, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui::{self, Align, Layout};
use ferrosky_client::{Client, job_result};
use ferrosky_proto::{ImageListQuery, ImageSummary, PlateSolveRequest, PlateSolveResult, Uuid};
use jiff::tz::TimeZone;
use std::time::{Duration, Instant};

/// How long the page waits for one solution.
const LIMIT: Duration = Duration::from_mins(3);

pub(super) enum AttemptTask {
    /// Find the newest image.
    Latest,
    /// Solve this image.
    Solve(Uuid),
}

pub(super) enum AttemptUpdate {
    Latest(Result<Option<Box<ImageSummary>>, String>),
    Solved(Result<(Box<PlateSolveResult>, Duration), String>),
}

impl AttemptTask {
    pub(super) async fn execute(self, client: Client) -> AttemptUpdate {
        match self {
            Self::Latest => {
                let query = ImageListQuery {
                    limit: Some(1),
                    ..ImageListQuery::default()
                };
                AttemptUpdate::Latest(
                    client
                        .images(&query)
                        .await
                        .map(|page| page.items.into_iter().next().map(Box::new))
                        .map_err(|error| client_error_text(&error)),
                )
            }
            Self::Solve(image_id) => {
                let started = Instant::now();
                let request = PlateSolveRequest {
                    image_id,
                    solver: None,
                };
                let result = async {
                    let job = client.plate_solve_request(&request, None).await?;
                    let job = client.wait_job(job.id, LIMIT).await?;
                    job_result(&job)
                }
                .await;
                AttemptUpdate::Solved(
                    result
                        .map(|solution| (Box::new(solution), started.elapsed()))
                        .map_err(|error| client_error_text(&error)),
                )
            }
        }
    }
}

/// The card and what it knows.
#[derive(Default)]
pub(super) struct Attempt {
    latest: Option<Box<ImageSummary>>,
    asked: bool,
    solving: bool,
    result: Option<Result<(Box<PlateSolveResult>, Duration), String>>,
}

impl Attempt {
    pub(super) fn apply(&mut self, update: AttemptUpdate) {
        match update {
            AttemptUpdate::Latest(Ok(image)) => {
                if image.as_ref().map(|i| i.id) != self.latest.as_ref().map(|i| i.id) {
                    self.result = None;
                }
                self.latest = image;
            }
            AttemptUpdate::Latest(Err(error)) => self.result = Some(Err(error)),
            AttemptUpdate::Solved(result) => {
                self.solving = false;
                self.result = Some(result);
            }
        }
    }

    /// Look for the newest image again, for example when the page was opened anew.
    pub(super) fn forget(&mut self) {
        self.asked = false;
    }

    /// Draw the card. `ready` says whether any program can solve now.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        ready: bool,
    ) -> Option<AttemptTask> {
        let mut task = None;
        if !self.asked && !self.solving {
            self.asked = true;
            task = Some(AttemptTask::Latest);
        }
        Card::new()
            .fill_width()
            .title(language.t("solver-try"))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let usable = ready && self.latest.is_some();
                        let response = ui.add_enabled(
                            usable && !self.solving,
                            Button::primary(language.t("solver-try-run")).loading(self.solving),
                        );
                        if response.clicked()
                            && let Some(image) = &self.latest
                        {
                            self.solving = true;
                            self.result = None;
                            task = Some(AttemptTask::Solve(image.id));
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            let text = if !ready {
                                language.t("solver-try-not-ready").to_owned()
                            } else if let Some(image) = &self.latest {
                                describe(image, language)
                            } else {
                                language.t("solver-try-no-image").to_owned()
                            };
                            ui.add(egui::Label::new(text).wrap());
                        });
                    });
                });
                match &self.result {
                    None => {}
                    Some(Err(error)) => {
                        Banner::new(Severity::Danger, error).show(ui);
                    }
                    Some(Ok((solution, took))) => {
                        ui.separator();
                        status_text(
                            ui,
                            Severity::Success,
                            tr!(
                                language,
                                "solver-try-solved",
                                seconds = language.decimal(took.as_secs_f64(), 1),
                                solver = crate::capture::solver_name(solution.solver)
                            ),
                        );
                        ui.label(tr!(
                            language,
                            "solver-try-position",
                            ra = format_ra(solution.center.ra_deg),
                            dec = format_dec(solution.center.dec_deg),
                            scale = language.decimal(solution.scale_x_arcsec_per_px, 2)
                        ));
                    }
                }
            });
        task
    }
}

/// "Letztes Bild: M 31, 22.12. 11:13".
fn describe(image: &ImageSummary, language: Language) -> String {
    let time = image
        .captured_at
        .0
        .to_zoned_datetime(TimeZone::system())
        .strftime("%d.%m. %H:%M")
        .to_string();
    match image.target_name.as_deref().filter(|name| !name.is_empty()) {
        Some(name) => tr!(
            language,
            "solver-try-latest-named",
            name = name,
            time = time
        ),
        None => tr!(language, "solver-try-latest", time = time),
    }
}
