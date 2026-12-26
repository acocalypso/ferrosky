// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The daemon's Skyshot index, read and changed through the API, so it works the same for a
//! local and a remote daemon. Nothing is downloaded until the user presses Install.

use crate::i18n::tr;
use crate::theme::components::{Banner, Button, Severity};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{
    PlateSolver, PlateSolverStatus, SolverInfo, SolverInstallPhase, SolverPackage, SolverPackageId,
    SolverRuntime, SolverState, Uuid,
};
use std::time::Duration;

/// How often the panel rereads the status while an installation runs.
const BUSY_POLL: Duration = Duration::from_secs(1);
/// How often it rereads the status otherwise.
const IDLE_POLL: Duration = Duration::from_secs(15);

/// A request to the daemon.
pub(super) enum IndexTask {
    Refresh,
    Install(SolverPackageId),
    Cancel(Uuid),
    Remove(SolverPackageId),
}

impl IndexTask {
    /// Runs the request and reads the status afterwards.
    pub(super) async fn execute(self, client: Client) -> IndexUpdate {
        let action = match self {
            Self::Refresh => Ok(()),
            Self::Install(package) => client.install_skyshot_index(package).await.map(drop),
            Self::Cancel(job) => client.cancel_job(job).await.map(drop),
            Self::Remove(package) => client.remove_skyshot_index(package).await,
        }
        .map_err(|error| crate::i18n::client_error_text(&error));
        let status = client
            .plate_solver_status()
            .await
            .map_err(|error| crate::i18n::client_error_text(&error));
        IndexUpdate { action, status }
    }
}

/// Result of an [`IndexTask`].
pub(super) struct IndexUpdate {
    action: Result<(), String>,
    status: Result<PlateSolverStatus, String>,
}

/// The Skyshot index card.
#[derive(Default)]
pub(super) struct IndexCard {
    status: Option<Result<PlateSolverStatus, String>>,
    action_error: Option<String>,
    selected: Option<SolverPackageId>,
    confirm_remove: Option<SolverPackageId>,
    pending: bool,
    read_at: Option<f64>,
}

fn megabytes(bytes: u64) -> String {
    format!("{:.0}", bytes as f64 / 1e6)
}

fn degrees(language: Language, value: f64) -> String {
    language
        .decimal(value, 2)
        .trim_end_matches('0')
        .trim_end_matches(['.', ','])
        .to_owned()
}

impl IndexCard {
    pub(super) fn apply(&mut self, update: IndexUpdate) {
        self.pending = false;
        self.action_error = update.action.err();
        self.status = Some(update.status);
    }

    fn skyshot(&self) -> Option<&SolverInfo> {
        match &self.status {
            Some(Ok(status)) => status
                .solvers
                .iter()
                .find(|solver| solver.kind == PlateSolver::Skyshot),
            _ => None,
        }
    }

    fn due(&self, now: f64) -> bool {
        let interval = if self
            .skyshot()
            .is_some_and(|s| matches!(s.state, SolverState::Installing { .. }))
        {
            BUSY_POLL
        } else {
            IDLE_POLL
        };
        self.read_at
            .is_none_or(|read| now - read >= interval.as_secs_f64())
    }

    /// Read the status again when it is time.
    pub(super) fn poll(&mut self, ctx: &egui::Context, connected: bool) -> Option<IndexTask> {
        if !connected {
            return None;
        }
        ctx.request_repaint_after(BUSY_POLL);
        let now = ctx.input(|input| input.time);
        if self.pending || !self.due(now) {
            return None;
        }
        self.pending = true;
        self.read_at = Some(now);
        Some(IndexTask::Refresh)
    }

    /// Whether the daemon can use this solver now.
    pub(super) fn configured(&self, solver: PlateSolver) -> bool {
        matches!(&self.status, Some(Ok(status)) if status.configured.contains(&solver))
    }

    /// Whether the daemon can solve at all.
    pub(super) fn can_solve(&self) -> bool {
        matches!(&self.status, Some(Ok(status)) if !status.configured.is_empty())
    }

    /// Role, state and the message id of the button for the line of the page.
    pub(super) fn summary(
        &self,
        language: Language,
        connected: bool,
    ) -> (String, Option<Severity>, String, &'static str) {
        let role = language.t("solver-role-skyshot").to_owned();
        let plain = |id| {
            (
                role.clone(),
                None,
                language.t(id).to_owned(),
                "solver-details",
            )
        };
        if !connected {
            return plain("solver-state-offline");
        }
        let skyshot = match &self.status {
            None => return plain("solver-state-reading"),
            Some(Err(_)) => return plain("solver-state-unknown"),
            Some(Ok(_)) => match self.skyshot() {
                Some(skyshot) => skyshot,
                None => return plain("solver-state-missing"),
            },
        };
        match &skyshot.state {
            SolverState::Ready => {
                let active = skyshot.available_packages.iter().filter(|package| {
                    skyshot
                        .installed_packages
                        .iter()
                        .any(|installed| installed.active && installed.package == package.package)
                });
                let role = active
                    .max_by(|a, b| a.fov_max_deg.total_cmp(&b.fov_max_deg))
                    .map_or(role, |package| {
                        tr!(
                            language,
                            "solver-role-skyshot-package",
                            name = package_name(language, package.package),
                            min = degrees(language, package.fov_min_deg),
                            max = degrees(language, package.fov_max_deg)
                        )
                    });
                (
                    role,
                    Some(Severity::Success),
                    language.t("solver-state-ready").to_owned(),
                    "solver-change-package",
                )
            }
            SolverState::NotInstalled => (
                role,
                Some(Severity::Warning),
                language.t("solver-state-needs-data").to_owned(),
                "solver-set-up",
            ),
            SolverState::Error { .. } => (
                role,
                Some(Severity::Danger),
                language.t("solver-state-broken").to_owned(),
                "solver-details",
            ),
            SolverState::Installing { .. } => (
                role,
                Some(Severity::Info),
                language.t("solver-state-installing").to_owned(),
                "solver-details",
            ),
        }
    }

    /// Draws the packages. Returns a request for the daemon.
    pub(super) fn details(&mut self, ui: &mut egui::Ui, language: Language) -> Option<IndexTask> {
        let mut task = None;
        match &self.status {
            None => {
                ui.label(language.t("solver-skyshot-loading"));
            }
            Some(Err(error)) => {
                Banner::new(Severity::Warning, error).show(ui);
            }
            Some(Ok(_)) => {
                if let Some(skyshot) = self.skyshot().cloned() {
                    task = self.solver(ui, language, &skyshot);
                } else {
                    ui.label(language.t("solver-skyshot-unavailable"));
                }
            }
        }
        if let Some(error) = &self.action_error {
            Banner::new(Severity::Danger, error).show(ui);
        }
        if task.is_some() {
            self.pending = true;
            self.read_at = Some(ui.input(|input| input.time));
        }
        task
    }

    fn solver(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        skyshot: &SolverInfo,
    ) -> Option<IndexTask> {
        let mut task = None;
        if skyshot.runtime == SolverRuntime::External {
            ui.label(language.t("solver-skyshot-external"));
        }
        match &skyshot.state {
            SolverState::Ready => {}
            SolverState::NotInstalled => {
                ui.label(language.t("solver-skyshot-not-installed"));
            }
            SolverState::Error { message } => {
                Banner::new(
                    Severity::Danger,
                    &tr!(language, "solver-skyshot-error", error = message.as_str()),
                )
                .show(ui);
            }
            SolverState::Installing {
                job_id,
                package,
                phase,
                bytes,
                total,
            } => {
                let step = match phase {
                    SolverInstallPhase::Download => language.t("solver-skyshot-phase-download"),
                    SolverInstallPhase::Verify => language.t("solver-skyshot-phase-verify"),
                    SolverInstallPhase::Extract => language.t("solver-skyshot-phase-extract"),
                    SolverInstallPhase::Finalize => language.t("solver-skyshot-phase-finalize"),
                };
                ui.label(tr!(
                    language,
                    "solver-skyshot-installing",
                    package = package_name(language, *package),
                    step = step
                ));
                #[allow(clippy::cast_possible_truncation, reason = "a progress fraction")]
                let fraction = if *total == 0 {
                    0.0
                } else {
                    (*bytes as f64 / *total as f64).clamp(0.0, 1.0) as f32
                };
                crate::theme::components::progress(
                    ui,
                    fraction,
                    Some(&tr!(
                        language,
                        "solver-skyshot-progress",
                        done = megabytes(*bytes),
                        total = megabytes(*total)
                    )),
                );
                if ui
                    .add_enabled(
                        !self.pending,
                        Button::secondary(language.t("solver-skyshot-cancel")),
                    )
                    .clicked()
                {
                    task = Some(IndexTask::Cancel(*job_id));
                }
            }
        }
        if let Some(error) = &skyshot.last_error {
            Banner::new(
                Severity::Warning,
                &tr!(
                    language,
                    "solver-skyshot-last-error",
                    error = error.as_str()
                ),
            )
            .show(ui);
        }
        if let Some(licence) = &skyshot.data_licence {
            ui.label(language.t("solver-skyshot-licence"));
            ui.hyperlink_to(language.t("solver-skyshot-licence-link"), &licence.url);
        }
        if let Some(next) = self.packages(ui, language, skyshot) {
            task = Some(next);
        }
        task
    }

    fn packages(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        skyshot: &SolverInfo,
    ) -> Option<IndexTask> {
        let installed = |id: SolverPackageId| {
            skyshot
                .installed_packages
                .iter()
                .find(|package| package.package == id)
        };
        let selected = *self.selected.get_or_insert_with(|| {
            skyshot
                .available_packages
                .iter()
                .find(|package| package.recommended && installed(package.package).is_none())
                .or_else(|| {
                    skyshot
                        .available_packages
                        .iter()
                        .find(|package| installed(package.package).is_none())
                })
                .map_or(SolverPackageId::Full, |package| package.package)
        });
        ui.label(language.t("solver-skyshot-choose"));
        for package in &skyshot.available_packages {
            let mut text = package_line(language, package);
            if let Some(present) = installed(package.package) {
                text.push_str(", ");
                text.push_str(if present.active {
                    language.t("solver-skyshot-in-use")
                } else {
                    language.t("solver-skyshot-installed")
                });
            } else if package.partial_bytes > 0 {
                text.push_str(", ");
                text.push_str(&tr!(
                    language,
                    "solver-skyshot-partial",
                    size = megabytes(package.partial_bytes)
                ));
            }
            ui.radio_value(&mut self.selected, Some(package.package), text);
        }
        let package = skyshot
            .available_packages
            .iter()
            .find(|package| package.package == selected)?;
        self.package_actions(ui, language, skyshot, package)
    }

    /// Install, remove or discard buttons for the selected package.
    fn package_actions(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        skyshot: &SolverInfo,
        package: &SolverPackage,
    ) -> Option<IndexTask> {
        let selected = package.package;
        let installing = matches!(skyshot.state, SolverState::Installing { .. });
        let installed = |id: SolverPackageId| {
            skyshot
                .installed_packages
                .iter()
                .find(|package| package.package == id)
        };
        let needs = package
            .requires
            .filter(|required| installed(*required).is_none());
        if needs.is_some() {
            ui.label(language.t("solver-skyshot-needs-full"));
        }
        let mut task = None;
        ui.horizontal_wrapped(|ui| {
            if installed(selected).is_none() {
                if ui
                    .add_enabled(
                        !installing && !self.pending && needs.is_none(),
                        Button::primary(tr!(
                            language,
                            "solver-skyshot-install",
                            size = megabytes(package.download_bytes)
                        )),
                    )
                    .clicked()
                {
                    task = Some(IndexTask::Install(selected));
                }
            } else if self.confirm_remove == Some(selected) {
                ui.label(language.t("solver-skyshot-confirm-remove"));
                if ui
                    .add_enabled(
                        !self.pending,
                        Button::danger(language.t("solver-skyshot-remove")),
                    )
                    .clicked()
                {
                    self.confirm_remove = None;
                    task = Some(IndexTask::Remove(selected));
                }
                if ui
                    .add(Button::quiet(language.t("solver-skyshot-keep")))
                    .clicked()
                {
                    self.confirm_remove = None;
                }
            } else if ui
                .add_enabled(
                    !installing && !self.pending,
                    Button::secondary(language.t("solver-skyshot-remove")),
                )
                .clicked()
            {
                self.confirm_remove = Some(selected);
            }
            if installed(selected).is_none() && package.partial_bytes > 0 && !installing {
                // A partial download can be discarded without installing.
                if ui
                    .add_enabled(
                        !self.pending,
                        Button::quiet(language.t("solver-skyshot-discard-partial")),
                    )
                    .clicked()
                {
                    task = Some(IndexTask::Remove(selected));
                }
            }
        });
        task
    }
}

fn package_name(language: Language, package: SolverPackageId) -> &'static str {
    match package {
        SolverPackageId::Full => language.t("solver-skyshot-package-full"),
        SolverPackageId::Wide => language.t("solver-skyshot-package-wide"),
        SolverPackageId::Deep => language.t("solver-skyshot-package-deep"),
    }
}

fn package_line(language: Language, package: &SolverPackage) -> String {
    tr!(
        language,
        "solver-skyshot-package-line",
        name = package_name(language, package.package),
        download = megabytes(package.download_bytes),
        disk = megabytes(package.installed_bytes),
        min = degrees(language, package.fov_min_deg),
        max = degrees(language, package.fov_max_deg)
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_proto::{InstalledSolverPackage, SolverDataLicence};

    fn status(state: SolverState, installed: &[SolverPackageId]) -> PlateSolverStatus {
        let package = |package, download, recommended, requires| SolverPackage {
            package,
            bundle_id: String::new(),
            download_bytes: download,
            installed_bytes: download,
            fov_min_deg: 0.24,
            fov_max_deg: 12.5,
            requires,
            recommended,
            partial_bytes: 0,
        };
        PlateSolverStatus {
            configured: Vec::new(),
            solvers: vec![SolverInfo {
                kind: PlateSolver::Skyshot,
                runtime: SolverRuntime::Native,
                state,
                installed_packages: installed
                    .iter()
                    .map(|package| InstalledSolverPackage {
                        package: *package,
                        bundle_id: None,
                        active: true,
                    })
                    .collect(),
                available_packages: vec![
                    package(SolverPackageId::Full, 838_495_827, true, None),
                    package(SolverPackageId::Wide, 16_574_921, false, None),
                    package(
                        SolverPackageId::Deep,
                        4_087_236_192,
                        false,
                        Some(SolverPackageId::Full),
                    ),
                ],
                last_error: None,
                data_licence: Some(SolverDataLicence {
                    text_key: "skyshot-data-noncommercial".into(),
                    summary: String::new(),
                    url: "https://skyshot.app/downloads/".into(),
                }),
            }],
        }
    }

    fn harness(
        card: IndexCard,
        language: Language,
    ) -> Harness<'static, (IndexCard, Option<IndexTask>)> {
        let mut init = true;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 900.0))
            .build_ui_state(
                move |ui, (card, task): &mut (IndexCard, Option<IndexTask>)| {
                    if std::mem::take(&mut init) {
                        Theme::Night.apply(ui.ctx());
                        ui.ctx().request_repaint();
                        return;
                    }
                    if let Some(next) = card.details(ui, language) {
                        *task = Some(next);
                    }
                },
                (card, None),
            );
        harness.run_steps(3);
        harness
    }

    fn loaded(status: PlateSolverStatus) -> IndexCard {
        let mut card = IndexCard::default();
        card.apply(IndexUpdate {
            action: Ok(()),
            status: Ok(status),
        });
        // Suppress the automatic refresh so the tests see the user's request.
        card.read_at = Some(f64::MAX);
        card
    }

    #[test]
    fn not_installed_offers_the_recommended_package_and_the_data_terms() {
        for (language, install, terms) in [
            (Language::English, "Install (838 MB)", "Data terms"),
            (
                Language::German,
                "Installieren (838 MB)",
                "Datenbedingungen",
            ),
        ] {
            let mut harness = harness(loaded(status(SolverState::NotInstalled, &[])), language);
            harness.get_by_label(terms);
            harness.get_by_label(install).click();
            harness.run_steps(2);
            assert!(matches!(
                harness.state().1,
                Some(IndexTask::Install(SolverPackageId::Full))
            ));
        }
    }

    #[test]
    fn installing_shows_progress_and_cancels_the_job() {
        let job = Uuid::now_v7();
        let mut harness = harness(
            loaded(status(
                SolverState::Installing {
                    job_id: job,
                    package: SolverPackageId::Full,
                    phase: SolverInstallPhase::Download,
                    bytes: 419_000_000,
                    total: 838_495_827,
                },
                &[],
            )),
            Language::English,
        );
        harness.get_by_label("Cancel installation").click();
        harness.run_steps(2);
        assert!(matches!(harness.state().1, Some(IndexTask::Cancel(id)) if id == job));
    }

    #[test]
    fn ready_index_asks_before_removing() {
        let mut card = loaded(status(SolverState::Ready, &[SolverPackageId::Full]));
        card.selected = Some(SolverPackageId::Full);
        let mut harness = harness(card, Language::English);
        harness.get_by_label("Remove").click();
        harness.run_steps(2);
        assert!(harness.state().1.is_none());
        harness.get_by_label("Keep").click();
        harness.run_steps(2);
        harness.get_by_label("Remove").click();
        harness.run_steps(2);
        let removes = harness.query_all_by_label("Remove").count();
        assert_eq!(removes, 1, "the confirmation replaces the first button");
        harness.get_by_label("Remove").click();
        harness.run_steps(2);
        assert!(matches!(
            harness.state().1,
            Some(IndexTask::Remove(SolverPackageId::Full))
        ));
    }

    #[test]
    fn deep_needs_full_and_errors_are_shown() {
        let mut card = loaded(status(
            SolverState::Error {
                message: "bad index".into(),
            },
            &[],
        ));
        card.selected = Some(SolverPackageId::Deep);
        let harness = harness(card, Language::English);
        harness.get_by_label("Install Full first.");
        assert!(harness.query_by_label_contains("bad index").is_some());
    }

    #[test]
    fn daemon_without_skyshot_says_so() {
        let mut card = loaded(PlateSolverStatus {
            configured: vec![PlateSolver::Astap],
            solvers: Vec::new(),
        });
        card.read_at = Some(f64::MAX);
        let harness = harness(card, Language::English);
        harness.get_by_label("This Ferrosky was built without Skyshot.");
    }
}
