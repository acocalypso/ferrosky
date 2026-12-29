// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Site and time: the observing site from a typed position, a GNSS receiver or a
//! planetarium program, the state of the GNSS receiver, and the daemon clock set from this
//! computer or from GNSS.
//!
//! A move beyond the daemon's limit is refused until the user confirms it; a clock sync during an
//! exposure is refused until the user forces it. Both questions are dialogs whose safe action has
//! the first focus.

use super::{busy, card_gap, muted, when};
use crate::i18n::tr;
use crate::theme::components::{
    Banner, Button, Card, Chip, Dialog, DialogSize, Field, Severity, Status, dialog_actions,
    status_text,
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::{
    GnssStateDto, GnssStateKind, PlanetariumSource, SiteSyncRequest, SiteSyncResult,
    SiteSyncSource, SystemTimeDto, TimeClockSource, TimeSyncApplied, TimeSyncMode, TimeSyncRequest,
    TimeSyncResult, TimeSyncSource, Timestamp,
};
use serde_json::Value;
use std::time::{Duration, Instant};

/// How often the GNSS card refreshes while the page is open.
const GNSS_REFRESH: Duration = Duration::from_secs(5);

/// How long a GNSS site sync waits for a fix, in seconds.
const GNSS_WAIT_S: f64 = 30.0;

/// The site of the active profile.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Site {
    pub(crate) latitude_deg: f64,
    pub(crate) longitude_deg: f64,
    pub(crate) elevation_m: f64,
}

impl Site {
    fn parse(value: &Value) -> Option<Self> {
        Some(Self {
            latitude_deg: value.get("latitudeDeg")?.as_f64()?,
            longitude_deg: value.get("longitudeDeg")?.as_f64()?,
            elevation_m: value
                .get("elevationM")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        })
    }
}

/// Why a sync did not happen.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Failure {
    /// The move is farther than the daemon's limit and needs a confirmation.
    FarMove { distance_km: f64, limit_km: f64 },
    /// An exposure or sequence is running.
    TimeBusy,
    /// Anything else, in words.
    Text(String),
}

impl Failure {
    pub(crate) fn of(error: &ClientError) -> Self {
        if let Some(problem) = error.problem() {
            match problem.reason.as_deref() {
                Some("site-far-move-unconfirmed") => {
                    let number = |key: &str| {
                        problem
                            .extensions
                            .get(key)
                            .and_then(Value::as_f64)
                            .or_else(|| problem.reason_args.get(key)?.parse().ok())
                            .unwrap_or(0.0)
                    };
                    return Self::FarMove {
                        distance_km: number("distanceKm"),
                        limit_km: if problem.extensions.contains_key("confirmDistanceKm") {
                            number("confirmDistanceKm")
                        } else {
                            number("limitKm")
                        },
                    };
                }
                Some("time-sync-busy") => return Self::TimeBusy,
                _ => {}
            }
        }
        Self::Text(crate::i18n::client_error_text(error))
    }
}

/// A request to run against the daemon.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Action {
    /// Read the site, the GNSS state and the daemon time.
    Load,
    /// Read the GNSS state again.
    Gnss,
    /// `POST /site/sync`.
    Site(Box<SiteSyncRequest>),
    /// `POST /system/time/sync` with the clock of this computer or the GNSS time.
    Time { source: TimeSyncSource, force: bool },
}

/// The result of an [`Action`].
#[derive(Clone, Debug)]
pub(crate) enum Update {
    Loaded {
        site: Result<Site, String>,
        gnss: Result<GnssStateDto, String>,
        time: Result<SystemTimeDto, String>,
    },
    Gnss(Result<GnssStateDto, String>),
    Site(Box<SiteSyncRequest>, Result<SiteSyncResult, Failure>),
    Time(TimeSyncSource, Result<TimeSyncResult, Failure>),
}

fn text(error: &ClientError) -> String {
    crate::i18n::client_error_text(error)
}

fn unreadable_site() -> String {
    crate::i18n::error_language()
        .t("platform-site-unreadable")
        .to_owned()
}

impl Action {
    /// Run the request. Jobs are followed until they finish.
    pub(crate) async fn execute(self, client: Client) -> Update {
        match self {
            Self::Load => {
                let (site, gnss, time) =
                    tokio::join!(client.site(), client.gnss_state(), client.system_time());
                Update::Loaded {
                    site: site
                        .map_err(|e| text(&e))
                        .and_then(|value| Site::parse(&value).ok_or_else(unreadable_site)),
                    gnss: gnss.map_err(|e| text(&e)),
                    time: time.map_err(|e| text(&e)),
                }
            }
            Self::Gnss => Update::Gnss(client.gnss_state().await.map_err(|e| text(&e))),
            Self::Site(request) => {
                let result = client
                    .run_job("/site/sync", &request, super::JOB_WAIT)
                    .await
                    .and_then(|job| job_result::<SiteSyncResult>(&job))
                    .map_err(|e| Failure::of(&e));
                Update::Site(request, result)
            }
            Self::Time { source, force } => {
                let request = TimeSyncRequest {
                    source,
                    // Sent from a fresh request: the network delay counts as error.
                    utc: (source == TimeSyncSource::Client).then(Timestamp::now),
                    mode: TimeSyncMode::Auto,
                    force,
                };
                Update::Time(
                    source,
                    client
                        .sync_time(&request)
                        .await
                        .map_err(|e| Failure::of(&e)),
                )
            }
        }
    }
}

/// A question the user has to answer before the sync goes on.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    FarMove {
        request: Box<SiteSyncRequest>,
        distance_km: f64,
        limit_km: f64,
    },
    ForceTime(TimeSyncSource),
}

/// Which request is in flight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    Load,
    Site,
    Time,
}

/// State of Settings > Site and time.
#[derive(Default)]
pub(crate) struct Panel {
    site: Option<Result<Site, String>>,
    gnss: Option<Result<GnssStateDto, String>>,
    time: Option<Result<SystemTimeDto, String>>,
    program: Option<PlanetariumSource>,
    working: Option<Working>,
    gnss_pending: bool,
    next_gnss: Option<Instant>,
    site_result: Option<Result<SiteSyncResult, String>>,
    time_result: Option<Result<TimeSyncResult, String>>,
    ask: Option<Ask>,
    started: bool,
    /// Daemon clock minus the clock of this computer, seconds.
    skew_s: f64,
    skew_hidden: bool,
}

/// The clocks may differ this much before the pages say so.
const CLOCK_LIMIT_S: f64 = 60.0;

/// The size of a difference in its largest unit.
fn skew_text(seconds: f64, language: Language) -> String {
    let minutes = seconds.abs() / 60.0;
    if minutes < 90.0 {
        let n = language.decimal(minutes, 0);
        tr!(language, "platform-clock-minutes", n = n)
    } else if minutes < 36.0 * 60.0 {
        let n = language.decimal(minutes / 60.0, 0);
        tr!(language, "platform-clock-hours", n = n)
    } else {
        let n = language.decimal(minutes / 1440.0, 0);
        tr!(language, "platform-clock-days", n = n)
    }
}

/// Product names of the planetarium programs.
pub(crate) fn program_name(source: PlanetariumSource) -> &'static str {
    match source {
        PlanetariumSource::Stellarium => "Stellarium",
        PlanetariumSource::CartesDuCiel => "Cartes du Ciel",
        PlanetariumSource::TheSkyX => "TheSkyX",
        PlanetariumSource::Hnsky => "HNSKY",
        PlanetariumSource::C2a => "C2A",
    }
}

/// The program a capability name stands for.
pub(crate) fn program_of(name: &str) -> Option<PlanetariumSource> {
    serde_json::from_value(Value::String(name.to_owned())).ok()
}

/// The words of a GNSS error reason.
fn gnss_reason(reason: &str, language: Language) -> Option<&'static str> {
    Some(match reason {
        "gnss-host-invalid" => language.t("platform-gnss-reason-host-invalid"),
        "gnss-connect-failed" => language.t("platform-gnss-reason-connect-failed"),
        "gnss-device-not-found" => language.t("platform-gnss-reason-device-not-found"),
        "gnss-link-lost" => language.t("platform-gnss-reason-link-lost"),
        "gnss-no-fix" => language.t("platform-gnss-reason-no-fix"),
        _ => return None,
    })
}

impl Panel {
    /// A `gnss.state` event arrived: read the receiver again soon.
    pub(crate) fn poke(&mut self) {
        self.next_gnss = Some(Instant::now());
    }

    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Show data without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_loaded(
        &mut self,
        site: Result<Site, String>,
        gnss: Result<GnssStateDto, String>,
        time: Result<SystemTimeDto, String>,
    ) {
        self.started = true;
        self.site = Some(site);
        self.gnss = Some(gnss);
        self.time = Some(time);
        self.next_gnss = Some(Instant::now() + Duration::from_secs(3600));
    }

    /// Show the loading state without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_loading(&mut self) {
        self.started = true;
        self.working = Some(Working::Load);
    }

    /// Show a site sync result (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_site_result(&mut self, result: Result<SiteSyncResult, String>) {
        self.site_result = Some(result);
    }

    /// Show a time sync result (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_time_result(&mut self, result: Result<TimeSyncResult, String>) {
        self.time_result = Some(result);
    }

    /// Ask the far-move question (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn ask_far_move(&mut self, distance_km: f64, limit_km: f64) {
        self.ask = Some(Ask::FarMove {
            request: Box::new(SiteSyncRequest {
                source: SiteSyncSource::Gnss,
                latitude_deg: None,
                longitude_deg: None,
                elevation_m: None,
                timeout_s: None,
                planetarium: None,
                confirm: false,
            }),
            distance_km,
            limit_km,
        });
    }

    /// Ask the force-sync question (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn ask_force_time(&mut self) {
        self.ask = Some(Ask::ForceTime(TimeSyncSource::Client));
    }

    /// Whether a question is open.
    #[cfg(test)]
    pub(crate) fn asking(&self) -> bool {
        self.ask.is_some()
    }

    /// Take the result of a request.
    pub(crate) fn apply(&mut self, update: Update) {
        match update {
            Update::Loaded { site, gnss, time } => {
                self.working = None;
                self.site = Some(site);
                self.gnss = Some(gnss);
                self.skew_s = time.as_ref().map_or(0.0, |time| {
                    time.utc
                        .0
                        .duration_since(jiff::Timestamp::now())
                        .as_secs_f64()
                });
                self.time = Some(time);
                self.next_gnss = Some(Instant::now() + GNSS_REFRESH);
            }
            Update::Gnss(result) => {
                self.gnss_pending = false;
                self.gnss = Some(result);
                self.next_gnss = Some(Instant::now() + GNSS_REFRESH);
            }
            Update::Site(request, result) => {
                self.working = None;
                match result {
                    Ok(done) => {
                        self.site = Some(Ok(Site {
                            latitude_deg: done.latitude_deg,
                            longitude_deg: done.longitude_deg,
                            elevation_m: done.elevation_m,
                        }));
                        self.site_result = Some(Ok(done));
                    }
                    Err(Failure::FarMove {
                        distance_km,
                        limit_km,
                    }) => {
                        self.ask = Some(Ask::FarMove {
                            request,
                            distance_km,
                            limit_km,
                        });
                    }
                    Err(Failure::TimeBusy) => {
                        let language = crate::i18n::error_language();
                        self.site_result = Some(Err(language.t("platform-site-busy").to_owned()));
                    }
                    Err(Failure::Text(error)) => self.site_result = Some(Err(error)),
                }
            }
            Update::Time(source, result) => {
                self.working = None;
                match result {
                    Ok(done) => {
                        self.time_result = Some(Ok(done));
                        // The page shows the new offset after a short wait.
                        self.started = false;
                    }
                    Err(Failure::TimeBusy) => self.ask = Some(Ask::ForceTime(source)),
                    Err(Failure::Text(error)) => self.time_result = Some(Err(error)),
                    Err(Failure::FarMove { .. }) => {}
                }
            }
        }
    }

    fn load(&mut self) -> Option<Action> {
        if self.started || self.working.is_some() {
            return None;
        }
        self.started = true;
        self.working = Some(Working::Load);
        Some(Action::Load)
    }

    /// Say on every page that the clock of Ferrosky is wrong: a Raspberry Pi without internet
    /// starts with an old time, and with it every goto is wrong. This computer knows the time.
    pub(crate) fn clock_notice(&mut self, ui: &mut egui::Ui, language: Language) -> Vec<Action> {
        let mut actions: Vec<Action> = self.load().into_iter().collect();
        if self.skew_s.abs() > CLOCK_LIMIT_S && !self.skew_hidden {
            let time = skew_text(self.skew_s, language);
            let text = if self.skew_s > 0.0 {
                tr!(language, "platform-clock-ahead", time = time)
            } else {
                tr!(language, "platform-clock-behind", time = time)
            };
            let answer = ui
                .add_enabled_ui(self.working.is_none(), |ui| {
                    Banner::new(Severity::Warning, &text)
                        .action(language.t("platform-time-from-device"))
                        .dismiss(language.t("platform-clock-later"))
                        .show(ui)
                })
                .inner;
            if answer.action {
                self.working = Some(Working::Time);
                self.time_result = None;
                actions.push(Action::Time {
                    source: TimeSyncSource::Client,
                    force: false,
                });
            }
            self.skew_hidden = answer.dismissed;
        }
        self.dialog(ui.ctx(), language, &mut actions);
        actions
    }

    /// Draw the page and return what to run.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        programs: &[String],
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if !connected {
            muted(ui, language.t("platform-connect-first"));
            return actions;
        }
        actions.extend(self.load());
        if self.working.is_none()
            && !self.gnss_pending
            && self.gnss.is_some()
            && self.next_gnss.is_some_and(|at| Instant::now() >= at)
        {
            self.gnss_pending = true;
            actions.push(Action::Gnss);
        }
        ui.ctx().request_repaint_after(GNSS_REFRESH);
        let programs: Vec<PlanetariumSource> = programs
            .iter()
            .filter_map(|name| program_of(name))
            .collect();
        // The Settings area scrolls the page.
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width().min(720.0));
            if self.working == Some(Working::Load) {
                Card::new().loading(true).show(ui, |ui| {
                    busy(ui, language.t("platform-loading"));
                });
                return;
            }
            // Only what this installation has: no receiver and no planetarium, no cards.
            let receiver = !matches!(
                &self.gnss,
                Some(Ok(state)) if state.state == GnssStateKind::Off
            );
            if receiver
                || !programs.is_empty()
                || self.site_result.is_some()
                || matches!(self.site, Some(Err(_)))
            {
                self.site_card(ui, language, &programs, &mut actions);
                card_gap(ui);
            }
            if receiver {
                self.gnss_card(ui, language);
                card_gap(ui);
            }
            self.time_card(ui, language, &mut actions);
        });
        self.dialog(ui.ctx(), language, &mut actions);
        actions
    }

    #[allow(clippy::too_many_lines)] // one card with its three sources
    fn site_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        programs: &[PlanetariumSource],
        actions: &mut Vec<Action>,
    ) {
        let working = self.working.is_some();
        let gnss_ready = self
            .gnss
            .as_ref()
            .and_then(|state| state.as_ref().ok())
            .is_some_and(|state| state.state != GnssStateKind::Off);
        Card::new()
            .title(language.t("platform-site-title"))
            .fill_width()
            .show(ui, |ui| {
                match &self.site {
                    Some(Ok(site)) => {
                        ui.label(tr!(
                            language,
                            "platform-site-current",
                            latitude = language.decimal(site.latitude_deg, 4),
                            longitude = language.decimal(site.longitude_deg, 4),
                            elevation = language.decimal(site.elevation_m, 0)
                        ));
                    }
                    Some(Err(error)) => {
                        status_text(ui, Severity::Danger, error.as_str());
                    }
                    None => {}
                }
                ui.horizontal_wrapped(|ui| {
                    if gnss_ready
                        && ui
                            .add_enabled(
                                !working,
                                Button::secondary(language.t("platform-site-use-gnss")),
                            )
                            .clicked()
                    {
                        self.working = Some(Working::Site);
                        self.site_result = None;
                        actions.push(Action::Site(Box::new(SiteSyncRequest {
                            source: SiteSyncSource::Gnss,
                            latitude_deg: None,
                            longitude_deg: None,
                            elevation_m: None,
                            timeout_s: Some(GNSS_WAIT_S),
                            planetarium: None,
                            confirm: false,
                        })));
                    }
                    if !programs.is_empty()
                        && ui
                            .add_enabled(
                                !working,
                                Button::secondary(language.t("platform-site-use-planetarium")),
                            )
                            .clicked()
                    {
                        self.working = Some(Working::Site);
                        self.site_result = None;
                        actions.push(Action::Site(Box::new(SiteSyncRequest {
                            source: SiteSyncSource::Planetarium,
                            latitude_deg: None,
                            longitude_deg: None,
                            elevation_m: None,
                            timeout_s: None,
                            planetarium: self.program,
                            confirm: false,
                        })));
                    }
                });
                if programs.len() > 1 {
                    let mut options: Vec<(Option<PlanetariumSource>, &str)> =
                        vec![(None, language.t("platform-planetarium-preferred"))];
                    options.extend(programs.iter().map(|p| (Some(*p), program_name(*p))));
                    Field::new(language.t("platform-planetarium-program")).choice(
                        ui,
                        &mut self.program,
                        &options,
                    );
                }
                if self.working == Some(Working::Site) {
                    busy(ui, language.t("platform-working"));
                }
                match &self.site_result {
                    Some(Ok(done)) => {
                        let message = if done.changed {
                            tr!(
                                language,
                                "platform-site-changed",
                                distance = language.decimal(done.distance_km, 1),
                                latitude = language.decimal(done.latitude_deg, 4),
                                longitude = language.decimal(done.longitude_deg, 4)
                            )
                        } else {
                            language.t("platform-site-unchanged").to_owned()
                        };
                        status_text(ui, Severity::Success, message);
                    }
                    Some(Err(error)) => {
                        status_text(ui, Severity::Danger, error.as_str());
                    }
                    None => {}
                }
            });
    }

    fn gnss_card(&mut self, ui: &mut egui::Ui, language: Language) {
        Card::new()
            .title(language.t("platform-gnss-title"))
            .fill_width()
            .show(ui, |ui| match &self.gnss {
                None => busy(ui, language.t("platform-loading")),
                Some(Err(error)) => {
                    status_text(ui, Severity::Danger, error.as_str());
                }
                Some(Ok(state)) => gnss_state(ui, language, state),
            });
    }

    fn time_card(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        let working = self.working.is_some();
        let fix = self
            .gnss
            .as_ref()
            .and_then(|state| state.as_ref().ok())
            .is_some_and(|state| state.state == GnssStateKind::Fix);
        let receiver = matches!(
            &self.gnss,
            Some(Ok(state)) if state.state != GnssStateKind::Off
        );
        Card::new()
            .title(language.t("platform-time-title"))
            .fill_width()
            .show(ui, |ui| {
                match &self.time {
                    Some(Ok(time)) => {
                        ui.label(tr!(
                            language,
                            "platform-time-now",
                            utc = when(time.utc),
                            source = match time.clock_source {
                                TimeClockSource::System =>
                                    language.t("platform-time-source-system"),
                                TimeClockSource::Offset =>
                                    language.t("platform-time-source-offset"),
                            }
                        ));
                        if time.clock_source == TimeClockSource::Offset {
                            muted(
                                ui,
                                tr!(
                                    language,
                                    "platform-time-offset",
                                    offset = language.signed(time.offset_s, 1)
                                ),
                            );
                        }
                        if let Some(at) = time.last_sync_at {
                            muted(ui, tr!(language, "platform-time-last-sync", at = when(at)));
                        }
                    }
                    Some(Err(error)) => {
                        status_text(ui, Severity::Danger, error.as_str());
                    }
                    None => {}
                }
                muted(ui, language.t("platform-time-hint"));
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            !working,
                            Button::primary(language.t("platform-time-from-device")),
                        )
                        .clicked()
                    {
                        self.working = Some(Working::Time);
                        self.time_result = None;
                        actions.push(Action::Time {
                            source: TimeSyncSource::Client,
                            force: false,
                        });
                    }
                    if receiver
                        && ui
                            .add_enabled(
                                fix && !working,
                                Button::secondary(language.t("platform-time-from-gnss")),
                            )
                            .clicked()
                    {
                        self.working = Some(Working::Time);
                        self.time_result = None;
                        actions.push(Action::Time {
                            source: TimeSyncSource::Gnss,
                            force: false,
                        });
                    }
                });
                if receiver && !fix {
                    status_text(
                        ui,
                        Severity::Info,
                        language.t("platform-time-gnss-needs-fix"),
                    );
                }
                if self.working == Some(Working::Time) {
                    busy(ui, language.t("platform-working"));
                }
                match &self.time_result {
                    Some(Ok(done)) => time_result(ui, language, done),
                    Some(Err(error)) => {
                        status_text(ui, Severity::Danger, error.as_str());
                    }
                    None => {}
                }
            });
    }

    fn dialog(&mut self, ctx: &egui::Context, language: Language, actions: &mut Vec<Action>) {
        let Some(ask) = self.ask.clone() else {
            return;
        };
        let (title, body, go) = match &ask {
            Ask::FarMove {
                distance_km,
                limit_km,
                ..
            } => (
                language.t("platform-far-title"),
                tr!(
                    language,
                    "platform-far-body",
                    distance = language.decimal(*distance_km, 1),
                    limit = language.decimal(*limit_km, 1)
                ),
                language.t("platform-far-apply"),
            ),
            Ask::ForceTime(_) => (
                language.t("platform-force-title"),
                language.t("platform-force-body").to_owned(),
                language.t("platform-force-apply"),
            ),
        };
        let mut commit = false;
        let mut keep = false;
        let dialog =
            Dialog::new("site-sync-ask", DialogSize::Small, title).show(ctx, |ui, first| {
                ui.label(body);
                let buttons = dialog_actions(
                    ui,
                    Button::danger(go),
                    Button::secondary(language.t("platform-keep-as-is")),
                    first,
                );
                commit = buttons.commit.clicked();
                keep = buttons.safe.clicked();
            });
        if commit {
            self.ask = None;
            match ask {
                Ask::FarMove { mut request, .. } => {
                    request.confirm = true;
                    self.working = Some(Working::Site);
                    actions.push(Action::Site(request));
                }
                Ask::ForceTime(source) => {
                    self.working = Some(Working::Time);
                    actions.push(Action::Time {
                        source,
                        force: true,
                    });
                }
            }
        } else if keep || dialog.close_requested {
            self.ask = None;
        }
    }
}

fn gnss_state(ui: &mut egui::Ui, language: Language, state: &GnssStateDto) {
    let (status, words) = match state.state {
        GnssStateKind::Off => (Status::Offline, language.t("platform-gnss-off")),
        GnssStateKind::Searching => (Status::Running, language.t("platform-gnss-searching")),
        GnssStateKind::Fix => (Status::Done, language.t("platform-gnss-fix")),
        GnssStateKind::Error => (Status::Failed, language.t("platform-gnss-error")),
    };
    ui.horizontal_wrapped(|ui| {
        ui.add(Chip::new(status, words));
        if let Some(source) = &state.source {
            muted(ui, source.as_str());
        }
    });
    if state.state == GnssStateKind::Error {
        let reason = state
            .reason
            .as_deref()
            .and_then(|reason| gnss_reason(reason, language));
        let detail = state.detail.as_deref().unwrap_or_default();
        status_text(
            ui,
            Severity::Danger,
            match reason {
                Some(reason) if detail.is_empty() => reason.to_owned(),
                Some(reason) => format!("{reason} ({detail})"),
                None => detail.to_owned(),
            },
        );
    }
    if let Some(fix) = &state.fix {
        ui.label(tr!(
            language,
            "platform-gnss-position",
            latitude = language.decimal(fix.latitude_deg, 5),
            longitude = language.decimal(fix.longitude_deg, 5),
            elevation = language.decimal(fix.elevation_m, 0)
        ));
        let mut details = Vec::new();
        if let Some(satellites) = fix.satellites {
            details.push(tr!(
                language,
                "platform-gnss-satellites",
                count = u64::from(satellites)
            ));
        }
        if let Some(hdop) = fix.hdop {
            details.push(format!("HDOP {}", language.decimal(hdop, 1)));
        }
        if !details.is_empty() {
            muted(ui, details.join(", "));
        }
        if let Some(age) = state.fix_age_s {
            let stale = state.state != GnssStateKind::Fix;
            let words = tr!(
                language,
                "platform-gnss-age",
                age = super::duration_text(age)
            );
            if stale {
                status_text(ui, Severity::Warning, words);
            } else {
                muted(ui, words);
            }
        }
    } else if state.state == GnssStateKind::Searching {
        muted(ui, language.t("platform-gnss-waiting"));
    }
}

fn time_result(ui: &mut egui::Ui, language: Language, done: &TimeSyncResult) {
    let words = match done.applied {
        TimeSyncApplied::Host => tr!(
            language,
            "platform-time-applied-host",
            delta = language.signed(done.delta_s, 1)
        ),
        TimeSyncApplied::Offset => tr!(
            language,
            "platform-time-applied-offset",
            delta = language.signed(done.delta_s, 1),
            offset = language.signed(done.offset_s, 1)
        ),
        TimeSyncApplied::None => tr!(
            language,
            "platform-time-applied-none",
            delta = language.signed(done.delta_s, 1)
        ),
    };
    status_text(ui, Severity::Success, words);
    if done.fallback_reason.is_some() {
        muted(ui, language.t("platform-time-fallback"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx as _;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable as _};

    #[test]
    fn a_busy_answer_and_a_missing_fix_are_said() {
        let gnss = serde_json::from_value(serde_json::json!({
            "state": "searching", "since": "2026-12-21T01:00:00Z"
        }))
        .unwrap();
        let mut panel = Panel::default();
        panel.set_loaded(Err(unreadable_site()), Ok(gnss), Err(String::new()));
        panel.apply(Update::Site(
            Box::new(SiteSyncRequest {
                source: SiteSyncSource::Gnss,
                latitude_deg: None,
                longitude_deg: None,
                elevation_m: None,
                timeout_s: None,
                planetarium: None,
                confirm: false,
            }),
            Err(Failure::TimeBusy),
        ));
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 1400.0))
            .build_ctx_state(
                move |ctx, panel: &mut Panel| {
                    if std::mem::take(&mut first) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                panel.show(ui, Language::English, true, &[]);
                            },
                        );
                    }
                },
                panel,
            );
        h.run_steps(5);
        for id in [
            "platform-site-busy",
            "platform-site-unreadable",
            "platform-time-gnss-needs-fix",
        ] {
            assert!(h.query_by_label(Language::English.t(id)).is_some(), "{id}");
        }
    }
}
