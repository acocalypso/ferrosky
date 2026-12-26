// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Tonight. Without a sequence: the first steps of a new installation or the last frame, beside
//! tonight's darkness and what stands high in it. With a running sequence: the picture and what
//! the sequence does.

mod parts;
mod session;
mod visible;

use super::{App, Area, SettingsTab, Update};
use crate::i18n::tr;
use crate::shell::Action;
use crate::theme::components::{Button, Card, TitleLevel, title};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{
    Timestamp,
    night::{DarkWindow, NightForecast},
    platesolve::{PlateSolverStatus, SolverState},
};
use std::time::{Duration, Instant};

pub(crate) use parts::{clock, exposure as exposure_text};
pub(super) use session::Reading as SessionReading;

/// Width from which the side cards stand beside the main column.
const TWO_COLUMNS: f32 = 620.0;

struct Outlook {
    at: Timestamp,
    dark_windows: Vec<DarkWindow>,
    moon: ferrosky_proto::night::NightMoon,
}

impl Outlook {
    fn from_night(night: NightForecast) -> Self {
        Self {
            at: night.at,
            dark_windows: night
                .dark_windows
                .into_iter()
                .filter(|w| w.end > night.at)
                .collect(),
            moon: night.moon,
        }
    }
}

// The API returns solar noon to solar noon. After dawn, ask for the upcoming
// night while keeping the Moon position at the actual observation time.
async fn outlook(client: &Client) -> Result<Outlook, String> {
    let night = client
        .night(None)
        .await
        .map_err(|error| crate::i18n::client_error_text(&error))?;
    let noon = night.window_end;
    let after_dawn = night.dark_windows.last().is_some_and(|w| w.end <= night.at)
        || (night.dark_windows.is_empty()
            && night
                .sun_horizon
                .rising
                .iter()
                .any(|time| *time <= night.at));
    let mut result = Outlook::from_night(night);
    if after_dawn {
        result.dark_windows = client
            .night(Some(&noon.0.to_string()))
            .await
            .map_err(|error| crate::i18n::client_error_text(&error))?
            .dark_windows;
    }
    Ok(result)
}

/// The site as the first step shows it.
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Site {
    name: String,
    latitude_deg: f64,
    longitude_deg: f64,
}

impl Site {
    /// A new profile starts with this example site; it counts as not set.
    fn is_default(&self) -> bool {
        self.name == "Backyard"
            && (self.latitude_deg - 48.137).abs() < 1e-9
            && (self.longitude_deg - 11.575).abs() < 1e-9
    }

    fn text(&self, l: Language) -> String {
        let side = |value: f64, positive, negative| {
            format!(
                "{}\u{b0} {}",
                l.decimal(value.abs(), 2),
                l.t(if value < 0.0 { negative } else { positive })
            )
        };
        format!(
            "{}, {} {}",
            self.name,
            side(self.latitude_deg, "tonight-north", "tonight-south"),
            side(self.longitude_deg, "tonight-east", "tonight-west")
        )
    }
}

#[derive(Default)]
pub(super) struct Panel {
    generation: u64,
    forecast: Option<Result<Outlook, String>>,
    visible: Vec<visible::Suggestion>,
    site: Option<Site>,
    /// A plate solver is ready; `None` until the daemon answered.
    solver: Option<bool>,
    pending: bool,
    /// The quick facts were requested once.
    asked: bool,
    next: Option<Instant>,
    forecast_due: Option<Instant>,
    session: session::Session,
}

pub(super) struct Reading {
    generation: u64,
    forecast: Option<(Result<Outlook, String>, Vec<visible::Suggestion>)>,
    site: Option<Site>,
    solver: Option<bool>,
}

/// Whether one of the chosen solvers can solve now. A daemon that does not report the state of a
/// solver (ASTAP needs none) counts as ready.
fn solver_ready(status: &PlateSolverStatus) -> bool {
    status.configured.iter().any(|kind| {
        status
            .solvers
            .iter()
            .find(|solver| solver.kind == *kind)
            .is_none_or(|solver| solver.state == SolverState::Ready)
    })
}

impl Panel {
    #[cfg(test)]
    pub(super) fn loaded(&self) -> bool {
        matches!(self.forecast, Some(Ok(_)))
    }

    pub(super) fn invalidate(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    /// A frame was captured or deleted.
    pub(super) fn poke(&mut self) {
        self.session.poke();
    }

    /// Read the first steps again (the user comes back from a page that changes them).
    pub(super) fn recheck(&mut self) {
        self.next = None;
    }

    pub(super) fn apply(&mut self, reading: Reading) {
        if reading.generation != self.generation {
            return;
        }
        self.pending = false;
        if let Some((forecast, visible)) = reading.forecast {
            self.forecast_due = Some(Instant::now() + Duration::from_secs(300));
            self.forecast = Some(forecast);
            self.visible = visible;
        }
        self.site = reading.site.or(self.site.take());
        self.solver = reading.solver.or(self.solver);
        // The first answer has only the quick facts; the forecast follows at once.
        self.next = self
            .forecast
            .is_some()
            .then(|| Instant::now() + Duration::from_secs(30));
    }

    pub(super) fn apply_session(
        &mut self,
        ctx: &egui::Context,
        generation: u64,
        reading: session::Reading,
    ) {
        if generation == self.generation {
            self.session.apply(ctx, reading);
        }
    }

    fn darkness(&mut self, ui: &mut egui::Ui, language: Language) {
        let mut retry = false;
        Card::new()
            .fill_width()
            .title(language.t("tonight-darkness"))
            .show(ui, |ui| match &self.forecast {
                None => parts::muted(ui, language.t("tonight-calculating")),
                Some(Err(message)) => {
                    ui.add(egui::Label::new(message).wrap());
                    retry = ui
                        .add_enabled(
                            !self.pending,
                            Button::secondary(language.t("tonight-refresh-forecast")),
                        )
                        .clicked();
                }
                Some(Ok(night)) => night_rows(ui, night, language),
            });
        if retry {
            self.forecast = None;
            self.forecast_due = None;
            self.next = None;
        }
    }

    fn suggestions(&self, ui: &mut egui::Ui, language: Language) -> bool {
        if self.visible.is_empty() {
            return false;
        }
        Card::new()
            .fill_width()
            .title(language.t("tonight-well-placed"))
            .show(ui, |ui| {
                ui.weak(language.t("tonight-highest-heading"));
                for object in &self.visible {
                    parts::pair(ui, &object.name, &parts::clock(object.highest));
                }
                ui.add_space(theme::tokens(ui.ctx()).space.inline);
                ui.add(Button::secondary(language.t("tonight-find-targets")))
                    .clicked()
            })
            .inner
    }
}

fn night_rows(ui: &mut egui::Ui, night: &Outlook, language: Language) {
    match night.dark_windows.first() {
        None => {
            ui.add(egui::Label::new(language.t("tonight-no-darkness")).wrap());
        }
        Some(window) => {
            parts::headline(
                ui,
                &tr!(
                    language,
                    "tonight-from-to",
                    start = parts::clock(window.start),
                    end = parts::clock(window.end)
                ),
            );
            parts::muted(ui, &dark_note(night, *window, language));
        }
    }
    let moon = &night.moon;
    let place = if moon.altitude_deg > 0.0 {
        tr!(
            language,
            "tonight-moon-up",
            altitude = format!("{:.0}", moon.altitude_deg)
        )
    } else {
        language.t("tonight-moon-down").to_owned()
    };
    let text = match moon.illumination_fraction {
        Some(fraction) => format!("{:.0} %, {place}", fraction * 100.0),
        None => place,
    };
    parts::pair(ui, language.t("tonight-moon"), &text);
}

/// "Local time, begins in 2 h 10 min" or "Local time, 5 h 50 min left".
fn dark_note(night: &Outlook, window: DarkWindow, language: Language) -> String {
    #[allow(clippy::cast_precision_loss)]
    let until = |time: Timestamp| (time.0.as_second() - night.at.0.as_second()) as f64;
    // Whole minutes: the forecast is read every few minutes only.
    let minutes = |seconds: f64| {
        crate::shell::duration_text(((seconds / 60.0).round() * 60.0).max(60.0))
            .replace(" min 0 s", " min")
    };
    if window.start <= night.at {
        tr!(
            language,
            "tonight-dark-now",
            time = minutes(until(window.end))
        )
    } else {
        tr!(
            language,
            "tonight-dark-in",
            time = minutes(until(window.start))
        )
    }
}

async fn read(client: Client, generation: u64, forecast: bool) -> Reading {
    let (site, solvers) = tokio::join!(client.site(), client.plate_solver_status());
    let site: Option<Site> = site.ok().and_then(|site| serde_json::from_value(site).ok());
    let forecast = if forecast {
        let night = outlook(&client).await;
        let visible = match (&night, &site) {
            (Ok(night), Some(site)) => {
                let place = (site.latitude_deg, site.longitude_deg);
                visible::load(&client, place, &night.dark_windows).await
            }
            _ => Vec::new(),
        };
        Some((night, visible))
    } else {
        None
    };
    Reading {
        generation,
        forecast,
        site,
        solver: solvers.ok().map(|status| solver_ready(&status)),
    }
}

impl App {
    fn refresh_night(&mut self, ctx: &egui::Context, running: bool) {
        if !self.usable() {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        let mount = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.devices.mount.connected);
        let stack = self.features.livestack();
        let night = &mut self.night;
        let generation = night.generation;
        ctx.request_repaint_after(Duration::from_secs(5));
        if let Some(plan) = night.session.due(running, stack, running && mount) {
            let client = client.clone();
            self.dispatch(ctx, async move {
                Update::TonightSession(generation, Box::new(session::read(client, plan).await))
            });
        }
        let night = &mut self.night;
        if night.pending || night.next.is_some_and(|next| Instant::now() < next) {
            return;
        }
        night.pending = true;
        let forecast = night.asked && night.forecast_due.is_none_or(|next| Instant::now() >= next);
        night.asked = true;
        self.dispatch(ctx, async move {
            Update::Night(Box::new(read(client, generation, forecast).await))
        });
    }

    /// The steps from a new installation to the first frame; `None` once all are done, else the
    /// step the user chose, if any.
    #[allow(clippy::option_option, reason = "drawn or not, chosen or not")]
    fn first_steps(&self, ui: &mut egui::Ui, language: Language) -> Option<Option<Action>> {
        if self.interface.hide_first_steps {
            return None;
        }
        let night = &self.night;
        let (Some(site), Some(solver), Some(frame)) =
            (&night.site, night.solver, night.session.has_frame())
        else {
            return None;
        };
        let camera = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.devices.camera.connected);
        let done = [!site.is_default(), camera, solver, frame];
        if done.iter().all(|done| *done) {
            return None;
        }
        let next = done.iter().position(|done| !done);
        let site_text = site.text(language);
        let texts = [
            (
                "tonight-step-site",
                if done[0] {
                    site_text.as_str()
                } else {
                    language.t("tonight-step-site-hint")
                },
                "tonight-step-site-go",
            ),
            (
                "tonight-step-devices",
                language.t(if done[1] {
                    "tonight-step-devices-done"
                } else {
                    "tonight-step-devices-hint"
                }),
                "tonight-step-devices-go",
            ),
            (
                "tonight-step-solving",
                language.t(if done[2] {
                    "tonight-step-solving-done"
                } else {
                    "tonight-step-solving-hint"
                }),
                "tonight-step-solving-go",
            ),
            (
                "tonight-step-frame",
                language.t("tonight-step-frame-hint"),
                "tonight-to-camera",
            ),
        ];
        let mut action = None;
        Card::new()
            .fill_width()
            .title(language.t("tonight-first-steps"))
            .show(ui, |ui| {
                for (index, (title, detail, button)) in texts.into_iter().enumerate() {
                    let step = parts::Step {
                        number: index + 1,
                        done: done[index],
                        title: language.t(title),
                        detail,
                        button: language.t(button),
                        next: next == Some(index),
                    };
                    if step.show(ui) {
                        action = Some(match index {
                            0 => Action::Settings(SettingsTab::SiteTime),
                            1 => Action::Open(Area::Rig),
                            2 => Action::Settings(SettingsTab::Solvers),
                            _ => Action::Open(Area::Capture),
                        });
                    }
                }
                ui.add_space(theme::tokens(ui.ctx()).space.inline);
                if ui
                    .add(Button::quiet(language.t("tonight-hide-steps")))
                    .clicked()
                {
                    action = Some(Action::HideFirstSteps);
                }
            });
        Some(action)
    }

    /// Title row: what runs, and the way to it.
    fn tonight_title(
        &self,
        ui: &mut egui::Ui,
        target: Option<&str>,
        running: bool,
        language: Language,
    ) -> Option<Action> {
        ui.horizontal(|ui| {
            let mut action = None;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if running {
                    if ui
                        .add(Button::secondary(language.t("tonight-open-sequence")))
                        .clicked()
                    {
                        action = Some(Action::Open(Area::Sequence));
                    }
                } else {
                    if self.can_end_session()
                        && ui
                            .add(Button::secondary(language.t("session-end-session")))
                            .clicked()
                    {
                        action = Some(Action::EndSession);
                    }
                    if self.can_open_observatory()
                        && ui
                            .add(Button::secondary(language.t("open-title")))
                            .clicked()
                    {
                        action = Some(Action::OpenObservatory);
                    }
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let text = target.unwrap_or_else(|| {
                        if running {
                            language.t("shell-job-sequence-run")
                        } else {
                            Area::Tonight.label(language)
                        }
                    });
                    title(ui, TitleLevel::Area, text);
                });
            });
            action
        })
        .inner
    }

    fn tonight_main(
        &mut self,
        ui: &mut egui::Ui,
        height: f32,
        language: Language,
    ) -> Option<Action> {
        if let Some(action) = self.first_steps(ui, language) {
            return action;
        }
        let space = theme::tokens(ui.ctx()).space.inline;
        let row = theme::tokens(ui.ctx()).size.control_height + 2.0 * space;
        self.night.session.picture(ui, height - row, language);
        ui.add_space(space);
        ui.horizontal_wrapped(|ui| {
            let mut action = None;
            if ui
                .add(Button::primary(language.t("tonight-plan-sequence")))
                .clicked()
            {
                action = Some(Action::Open(Area::Sequence));
            }
            if session::Session::capture_button(ui, language) {
                action = Some(Action::Open(Area::Capture));
            }
            action
        })
        .inner
    }

    fn tonight_side(&mut self, ui: &mut egui::Ui, language: Language) -> Option<Action> {
        self.night.darkness(ui, language);
        self.night
            .suggestions(ui, language)
            .then_some(Action::Open(Area::Targets))
    }

    fn run_sequence_request(&mut self, ctx: &egui::Context, request: crate::sequence::Request) {
        if let Some(client) = self.client.clone() {
            self.dispatch(ctx, async move {
                Update::Sequence(Box::new(request.execute(&client).await))
            });
        }
    }

    pub(super) fn tonight(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let running = self.sequence_job_runs();
        self.refresh_night(ctx, running);
        if self.usable()
            && (running || self.sequence.resume_due())
            && let Some(request) = self.sequence.background(ctx)
        {
            self.run_sequence_request(ctx, request);
        }
        let snapshot = self.snapshot.as_deref();
        let capture = snapshot.and_then(|snapshot| {
            snapshot
                .jobs
                .iter()
                .find(|job| !job.state.is_terminal() && job.kind == "camera.capture")
                .map(|job| job.progress.fraction.unwrap_or(0.0))
        });
        let guiding = snapshot
            .filter(|s| crate::guiding_controls::is_active(s.guider.state))
            .and_then(|s| s.guider.rms.as_ref())
            .map(|rms| rms.total_arcsec);
        let progress = running
            .then(|| self.sequence.progress(capture, language))
            .flatten();
        let target = progress.as_ref().and_then(|p| p.target.as_deref());
        let mut action = self.tonight_title(ui, target, running, language);
        if !self.usable() {
            parts::muted(ui, language.t("tonight-connect-load-observing-forecast"));
            return;
        }
        if let Some(request) = self.sequence.resume_banner(ui, language) {
            self.run_sequence_request(ctx, request);
        }
        if !running && let Some(news) = self.update_news(ctx, ui) {
            action = Some(news);
        }
        let chosen = egui::ScrollArea::vertical()
            .id_salt("tonight")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let height = ui.available_height();
                let main = |app: &mut Self, ui: &mut egui::Ui| {
                    if running {
                        app.night.session.picture(ui, height, language);
                        None
                    } else {
                        app.tonight_main(ui, height, language)
                    }
                };
                let side = |app: &mut Self, ui: &mut egui::Ui| {
                    if running {
                        app.night
                            .session
                            .cards(ui, progress.as_ref(), guiding, language);
                        None
                    } else {
                        app.tonight_side(ui, language)
                    }
                };
                let width = ui.available_width();
                if width < TWO_COLUMNS {
                    let first = main(self, ui);
                    return first.or(side(self, ui));
                }
                let gap = theme::tokens(ctx).space.stack;
                let side_width = (width * 0.3).clamp(264.0, 420.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    let first = ui
                        .allocate_ui_with_layout(
                            egui::vec2(width - side_width - gap, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(width - side_width - gap);
                                main(self, ui)
                            },
                        )
                        .inner;
                    let second = ui
                        .allocate_ui_with_layout(
                            egui::vec2(side_width, 0.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(side_width);
                                side(self, ui)
                            },
                        )
                        .inner;
                    first.or(second)
                })
                .inner
            })
            .inner;
        action = action.or(chosen);
        if let Some(action) = action {
            self.shell_action(ctx, action);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plate_solving_counts_as_set_up_once_a_chosen_solver_is_ready() {
        use ferrosky_proto::platesolve::{PlateSolver, SolverInfo, SolverRuntime};
        let status = |configured, state| PlateSolverStatus {
            configured,
            solvers: vec![SolverInfo {
                kind: PlateSolver::Skyshot,
                runtime: SolverRuntime::Native,
                state,
                installed_packages: Vec::new(),
                available_packages: Vec::new(),
                last_error: None,
                data_licence: None,
            }],
        };
        let skyshot = || vec![PlateSolver::Skyshot];
        assert!(solver_ready(&status(skyshot(), SolverState::Ready)));
        assert!(!solver_ready(&status(skyshot(), SolverState::NotInstalled)));
        assert!(!solver_ready(&status(Vec::new(), SolverState::Ready)));
        assert!(solver_ready(&status(
            vec![PlateSolver::Astap],
            SolverState::NotInstalled
        )));
    }

    #[test]
    fn the_example_site_does_not_count_as_set() {
        let mut site = Site {
            name: "Backyard".into(),
            latitude_deg: 48.137,
            longitude_deg: 11.575,
        };
        assert!(site.is_default());
        site.name = "Garten".into();
        site.longitude_deg = -11.575;
        assert!(!site.is_default());
        assert_eq!(
            site.text(Language::German),
            "Garten, 48,14\u{b0} N 11,57\u{b0} W"
        );
    }

    #[test]
    fn the_darkness_note_counts_to_its_start_and_then_to_its_end() {
        let start = Timestamp("2026-12-12T18:00:00Z".parse().unwrap());
        let end = Timestamp("2026-12-13T04:30:00Z".parse().unwrap());
        let crossings = serde_json::json!({"rising": [], "falling": []});
        let night: NightForecast = serde_json::from_value(serde_json::json!({
            "at": start, "windowStart": start, "windowEnd": end,
            "sunHorizon": crossings, "civil": crossings, "nautical": crossings,
            "astronomical": crossings, "darkWindows": [],
            "moon": {"altitudeDeg": 10.0, "azimuthDeg": 90.0, "horizon": crossings}
        }))
        .unwrap();
        let mut night = Outlook::from_night(night);
        assert_eq!(night.dark_windows.len(), 0);
        let window = DarkWindow { start, end };
        night.dark_windows.push(window);
        assert_eq!(
            dark_note(&night, window, Language::English),
            "Local time, 10 h 30 min left"
        );
        night.at = Timestamp("2026-12-12T15:50:00Z".parse().unwrap());
        assert_eq!(
            dark_note(&night, window, Language::English),
            "Local time, begins in 2 h 10 min"
        );
    }

    #[test]
    fn delayed_site_response_cannot_replace_the_new_profile() {
        let mut panel = Panel::default();
        let stale = Reading {
            generation: panel.generation,
            forecast: Some((Err("old site".into()), Vec::new())),
            site: None,
            solver: Some(true),
        };
        panel.invalidate();
        panel.apply(stale);
        assert!(panel.forecast.is_none() && panel.solver.is_none());
    }
}
