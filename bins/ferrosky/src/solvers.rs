// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky solvers`: plate-solver status and the daemon-managed Skyshot index.

use std::fmt::Write as _;

use anyhow::Context as _;
use clap::{Subcommand, ValueEnum};
use ferrosky_client::Client;
use ferrosky_proto::{
    Job, PlateSolverStatus, SolverInfo, SolverInstallPhase, SolverInstallProgress, SolverPackageId,
    SolverState,
};

use crate::daemon::{Daemon, block_on, follow, succeeded};
use crate::i18n::{Language, say};

#[derive(Subcommand)]
pub(super) enum SolversCommand {
    /// Show which plate solvers can run and the state of the Skyshot index.
    Status(Daemon),
    /// Download and install solver data on the daemon host (admin token).
    Install {
        /// Solver whose data to install.
        solver: SolverName,
        /// Index package.
        #[arg(long, value_enum, default_value = "full")]
        package: Package,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// Remove installed solver data from the daemon host (admin token).
    Remove {
        /// Solver whose data to remove.
        solver: SolverName,
        /// Index package.
        #[arg(long, value_enum)]
        package: Package,
        #[command(flatten)]
        daemon: Daemon,
    },
}

/// Solvers with daemon-managed data.
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum SolverName {
    /// Skyshot blind solver index (non-commercial data from skyshot.app).
    Skyshot,
}

/// Skyshot index package.
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum Package {
    /// Learned full-sky index, 838 MB download (fields of about 0.24 to 12.5 degrees).
    Full,
    /// Small wide-field index, 17 MB download (about 5.3 to 12.5 degrees).
    Wide,
    /// Narrow-field companion of full, 4.1 GB download (about 0.17 to 0.5 degrees).
    Deep,
}

impl Package {
    fn id(self) -> SolverPackageId {
        match self {
            Self::Full => SolverPackageId::Full,
            Self::Wide => SolverPackageId::Wide,
            Self::Deep => SolverPackageId::Deep,
        }
    }
}

pub(super) fn run(command: &SolversCommand) -> anyhow::Result<String> {
    let language = Language::detect();
    match command {
        SolversCommand::Status(daemon) => {
            let (client, url) = daemon.client()?;
            let status = block_on(async { Ok(client.plate_solver_status().await?) })
                .with_context(|| say!(language, "cli-solvers-reading", url = url))?;
            Ok(describe(language, &status))
        }
        SolversCommand::Install {
            solver: SolverName::Skyshot,
            package,
            daemon,
        } => {
            let (client, url) = daemon.client()?;
            block_on(install(language, &client, &url, package.id()))
        }
        SolversCommand::Remove {
            solver: SolverName::Skyshot,
            package,
            daemon,
        } => {
            let (client, url) = daemon.client()?;
            block_on(async { Ok(client.remove_skyshot_index(package.id()).await?) })
                .with_context(|| say!(language, "cli-solvers-removing", url = url))?;
            Ok(say!(
                language,
                "cli-solvers-removed",
                package = package.id().as_str()
            ))
        }
    }
}

async fn install(
    language: Language,
    client: &Client,
    url: &str,
    package: SolverPackageId,
) -> anyhow::Result<String> {
    let job = client
        .install_skyshot_index(package)
        .await
        .with_context(|| say!(language, "cli-solvers-starting", url = url))?;
    eprintln!(
        "{}",
        say!(
            language,
            "cli-solvers-installing",
            package = package.as_str(),
            url = url,
            job = job.id
        )
    );
    let finished = follow(client, job, None, |job| progress_line(language, job)).await?;
    succeeded(&finished)?;
    Ok(say!(
        language,
        "cli-solvers-installed",
        package = package.as_str()
    ))
}

fn progress_line(language: Language, job: &Job) -> String {
    let detail = job
        .progress
        .detail
        .clone()
        .and_then(|detail| serde_json::from_value::<SolverInstallProgress>(detail).ok());
    let percent = language.decimal(job.progress.fraction.unwrap_or_default() * 100.0, 1);
    match detail {
        Some(step) => format!(
            "{percent:>5} %  {}  {} / {} MB",
            phase_word(language, step.phase),
            step.bytes / 1_000_000,
            step.total / 1_000_000
        ),
        None => format!("{percent:>5} %"),
    }
}

fn phase_word(language: Language, phase: SolverInstallPhase) -> String {
    match phase {
        SolverInstallPhase::Download => say!(language, "cli-phase-download"),
        SolverInstallPhase::Verify => say!(language, "cli-phase-verify"),
        SolverInstallPhase::Extract => say!(language, "cli-phase-extract"),
        SolverInstallPhase::Finalize => say!(language, "cli-phase-finalize"),
    }
}

fn mb(language: Language, bytes: u64) -> String {
    format!("{} MB", language.decimal(bytes as f64 / 1e6, 1))
}

fn describe(language: Language, status: &PlateSolverStatus) -> String {
    let mut out = String::new();
    let names: Vec<String> = status
        .configured
        .iter()
        .map(|solver| {
            serde_json::to_value(solver)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
                .unwrap_or_default()
        })
        .collect();
    let names = if names.is_empty() {
        say!(language, "cli-solvers-none")
    } else {
        names.join(", ")
    };
    let _ = writeln!(
        out,
        "{}",
        say!(language, "cli-solvers-ready", solvers = names)
    );
    for solver in &status.solvers {
        describe_solver(language, &mut out, solver);
    }
    out.trim_end().to_owned()
}

fn describe_solver(language: Language, out: &mut String, solver: &SolverInfo) {
    let state = match &solver.state {
        SolverState::NotInstalled => say!(language, "cli-solvers-not-installed"),
        SolverState::Installing {
            package,
            phase,
            bytes,
            total,
            ..
        } => say!(
            language,
            "cli-solvers-installing-state",
            package = package.as_str(),
            phase = phase_word(language, *phase),
            done = mb(language, *bytes),
            total = mb(language, *total)
        ),
        SolverState::Ready => say!(language, "cli-solvers-ready-state"),
        SolverState::Error { message } => {
            say!(language, "cli-solvers-error", message = message)
        }
    };
    let _ = writeln!(out, "Skyshot ({:?}): {state}", solver.runtime);
    for package in &solver.available_packages {
        let installed = solver
            .installed_packages
            .iter()
            .find(|installed| installed.package == package.package);
        let mark = match installed {
            Some(installed) if installed.active => say!(language, "cli-solvers-in-use"),
            Some(_) => say!(language, "cli-solvers-installed-mark"),
            None if package.partial_bytes > 0 => say!(language, "cli-solvers-partial"),
            None => say!(language, "cli-solvers-available"),
        };
        let line = say!(
            language,
            "cli-solvers-package",
            package = format!("{:<5}", package.package.as_str()),
            download = format!("{:>9}", mb(language, package.download_bytes)),
            disk = format!("{:>9}", mb(language, package.installed_bytes)),
            min = language.decimal(package.fov_min_deg, 1),
            max = language.decimal(package.fov_max_deg, 1),
            mark = mark
        );
        let _ = writeln!(out, "  {line}");
    }
    if let Some(error) = &solver.last_error {
        let line = say!(language, "cli-solvers-last-failed", error = error);
        let _ = writeln!(out, "  {line}");
    }
    if let Some(licence) = &solver.data_licence {
        let _ = writeln!(out, "  {} ({})", licence.summary, licence.url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::{PlateSolver, SolverPackage, SolverRuntime};

    #[test]
    fn status_lists_packages_and_state() {
        let status = PlateSolverStatus {
            configured: vec![PlateSolver::Arcsec],
            solvers: vec![SolverInfo {
                kind: PlateSolver::Skyshot,
                runtime: SolverRuntime::Native,
                state: SolverState::NotInstalled,
                installed_packages: Vec::new(),
                available_packages: vec![SolverPackage {
                    package: SolverPackageId::Wide,
                    bundle_id: "b".into(),
                    download_bytes: 16_574_921,
                    installed_bytes: 21_992_359,
                    fov_min_deg: 5.3,
                    fov_max_deg: 12.5,
                    requires: None,
                    recommended: false,
                    partial_bytes: 10,
                }],
                last_error: Some("download failed".into()),
                data_licence: None,
            }],
        };
        let text = describe(Language::English, &status);
        assert!(text.contains("Ready solvers: arcsec"), "{text}");
        assert!(text.contains("not installed"));
        assert!(text.contains("wide"));
        assert!(text.contains("partly downloaded"));
        assert!(text.contains("download failed"));
    }
}
