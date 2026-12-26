// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Configured plate solvers, their automatic order, and the Skyshot index the daemon installs
//! on request.
//!
//! The daemon only looks for an installed index at startup. It never downloads one by itself:
//! a client starts the `platesolve.skyshot.install` job.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use anyhow::Context as _;
use ferrosky_core::error::ErrorKind;
use ferrosky_platesolve::skyshot_index::{
    self, InstallError, InstallPhase, InstallProgress, InstalledPackage, Installer,
};
use ferrosky_platesolve::{
    Backend, CliSolver, IndexSource, SkyshotPackage, SkyshotSolver, Solver, SolverChain,
};
use ferrosky_proto::platesolve::{
    InstalledSolverPackage, PlateSolver, PlateSolverStatus, SolverDataLicence, SolverInfo,
    SolverInstallPhase, SolverInstallProgress, SolverPackage, SolverPackageId, SolverRuntime,
    SolverState,
};
use parking_lot::Mutex;
use serde_json::json;
use uuid::Uuid;

use super::{CoreHandle, JobResult, Preemption, failed, observatory_jobs};
use crate::config::PlateSolveConfig;
use crate::events::Event;
use crate::jobs::{JobCtx, JobError, JobOutcome, JobSnapshot, ResourceId};

/// Translation key and English text of the Skyshot data terms.
const LICENCE_KEY: &str = "skyshot-data-noncommercial";
const LICENCE_SUMMARY: &str = "Skyshot index data is not open data. It is intended for \
    non-commercial use, may not be redistributed and is downloaded from skyshot.app on request.";
/// Job kind of an index installation.
pub const INSTALL_JOB: &str = "platesolve.skyshot.install";

/// Failure to change the managed Skyshot index.
#[derive(Debug, thiserror::Error)]
pub enum SolverIndexError {
    /// This daemon has no Skyshot solver (built without it and no executable configured).
    #[error("this daemon has no Skyshot solver")]
    NotSupported,
    /// An installation is running.
    #[error("a Skyshot index installation is already running")]
    Busy,
    /// The package needs another package first.
    #[error("the {package} package requires the {requires} package")]
    Requires {
        /// Requested package.
        package: SkyshotPackage,
        /// Missing prerequisite.
        requires: SkyshotPackage,
    },
    /// Nothing of the package is on disk.
    #[error("the Skyshot {0} package is not installed")]
    NotInstalled(SkyshotPackage),
    /// The files could not be removed, typically because a solve still maps them.
    #[error("could not remove the Skyshot index: {0}")]
    Io(#[source] std::io::Error),
    /// The job could not be scheduled.
    #[error(transparent)]
    Job(#[from] JobError),
}

struct Installing {
    job_id: Uuid,
    package: SkyshotPackage,
    progress: InstallProgress,
}

#[derive(Default)]
struct SkyshotState {
    installed: Vec<InstalledPackage>,
    partial: Vec<(SkyshotPackage, u64)>,
    active: Vec<SkyshotPackage>,
    load_error: Option<String>,
    last_error: Option<String>,
    install: Option<Installing>,
}

/// The configured solvers and the automatic chain built from those that can run now.
pub(crate) struct PlateSolvers {
    candidates: Vec<(Backend, Arc<dyn Solver>)>,
    chain: RwLock<Option<Arc<SolverChain>>>,
    native: Option<Arc<SkyshotSolver>>,
    external_skyshot: bool,
    solvers_dir: PathBuf,
    mirror: Option<String>,
    state: Mutex<SkyshotState>,
}

/// Builds the solvers of `config` (or the defaults). Opens no index; see
/// [`PlateSolvers::refresh`].
pub(super) async fn configure(
    config: Option<&PlateSolveConfig>,
    data: &Path,
    simulator: Option<Arc<dyn Solver>>,
) -> anyhow::Result<PlateSolvers> {
    let defaults = PlateSolveConfig::default();
    let config = config.unwrap_or(&defaults);
    let data = std::path::absolute(data)?;
    let scratch = data.join("platesolve");
    let solvers_dir = data.join("solvers");
    let timeout = Duration::from_secs(u64::from(config.timeout_secs.get()));
    let configure = |backend, executable: &Path| -> anyhow::Result<Arc<dyn Solver>> {
        Ok(Arc::new(CliSolver::new(
            backend,
            executable.to_owned(),
            scratch.clone(),
            timeout,
        )?))
    };
    let mut candidates: Vec<(Backend, Arc<dyn Solver>)> = Vec::new();
    if config.simulator {
        let simulator = simulator
            .context("the simulator plate solver requires the simulator (--sim or [sim])")?;
        candidates.push((Backend::Simulator, simulator));
    }
    if let Some(executable) = &config.arcsec {
        let solver = CliSolver::new_arcsec(
            executable.clone(),
            config.arcsec_database.clone(),
            scratch.clone(),
            timeout,
        )
        .context("invalid Arcsec configuration")?;
        candidates.push((Backend::Arcsec, Arc::new(solver)));
    } else if config.arcsec_database.is_some() {
        anyhow::bail!("platesolve.arcsec_database requires platesolve.arcsec");
    }
    let (skyshot, native) = skyshot_candidate(config, &solvers_dir, &scratch, timeout)?;
    let external_skyshot = skyshot.is_some() && native.is_none();
    candidates.extend(skyshot);
    for (backend, path) in [
        (Backend::Astap, &config.astap),
        (Backend::PlateSolve3, &config.platesolve3),
        (Backend::PlateSolve2, &config.platesolve2),
        (Backend::Asps, &config.asps),
        (Backend::SolveField, &config.solve_field),
    ] {
        if let Some(path) = path {
            candidates.push((
                backend,
                configure(backend, path)
                    .with_context(|| format!("invalid {backend:?} configuration"))?,
            ));
        }
    }
    if let Some(web) = &config.astrometry_net
        && web.allow_upload
    {
        let key = std::env::var(&web.api_key_env)
            .context("reading the configured plate solver API key")?;
        let solver =
            ferrosky_platesolve::WebSolver::new(&web.base_url, key, web.allow_upload, timeout)
                .context("invalid astrometry.net configuration")?;
        candidates.push((Backend::AstrometryNet, Arc::new(solver)));
    }
    // The linked engine needs no scratch space; executables and uploads do.
    if candidates.len() > usize::from(native.is_some()) {
        tokio::fs::create_dir_all(&scratch).await.with_context(|| {
            format!(
                "creating plate solver scratch directory {}",
                scratch.display()
            )
        })?;
    }
    let solvers = PlateSolvers {
        candidates,
        chain: RwLock::new(None),
        native,
        external_skyshot,
        solvers_dir,
        mirror: config
            .skyshot
            .as_ref()
            .and_then(|skyshot| skyshot.mirror.clone()),
        state: Mutex::new(SkyshotState::default()),
    };
    solvers.rebuild();
    Ok(solvers)
}

/// A provider and its solver.
type Candidate = (Backend, Arc<dyn Solver>);

/// Skyshot as an external executable, as the linked engine, or not at all.
fn skyshot_candidate(
    config: &PlateSolveConfig,
    solvers_dir: &Path,
    scratch: &Path,
    timeout: Duration,
) -> anyhow::Result<(Option<Candidate>, Option<Arc<SkyshotSolver>>)> {
    let skyshot = config.skyshot.clone().unwrap_or_default();
    if let Some(executable) = skyshot.executable {
        let index = skyshot
            .index
            .unwrap_or_else(|| SkyshotPackage::Full.directory(solvers_dir));
        let solver = CliSolver::new_skyshot(executable, index, scratch.to_owned(), timeout)
            .context("invalid Skyshot configuration")?;
        return Ok((Some((Backend::Skyshot, Arc::new(solver))), None));
    }
    if SkyshotSolver::COMPILED {
        let source = skyshot.index.map_or_else(
            || IndexSource::Managed(solvers_dir.to_owned()),
            IndexSource::Directory,
        );
        let solver =
            Arc::new(SkyshotSolver::new(source, timeout).context("invalid Skyshot configuration")?);
        let candidate = (Backend::Skyshot, Arc::clone(&solver) as Arc<dyn Solver>);
        return Ok((Some(candidate), Some(solver)));
    }
    if skyshot.index.is_some() {
        anyhow::bail!(
            "platesolve.skyshot.index requires platesolve.skyshot.executable in a build without \
             the native Skyshot solver"
        );
    }
    Ok((None, None))
}

/// The automatic order: the first configured provider, then every blind-capable provider.
/// With both Arcsec and Skyshot first, a solve without a pointing hint starts with Skyshot.
fn automatic_chain(candidates: &[(Backend, Arc<dyn Solver>)]) -> Option<SolverChain> {
    let mut candidates = candidates.to_vec();
    let mut chain = solver_chain(&candidates)?;
    if matches!(
        candidates.as_slice(),
        [(Backend::Arcsec, _), (Backend::Skyshot, _), ..]
    ) {
        candidates.swap(0, 1);
        if let Some(unhinted) = solver_chain(&candidates) {
            chain = chain.with_unhinted(unhinted);
        }
    }
    Some(chain.with_providers(candidates))
}

fn solver_chain(candidates: &[(Backend, Arc<dyn Solver>)]) -> Option<SolverChain> {
    let ((primary_backend, primary), candidates) = candidates.split_first()?;
    let fallback = candidates
        .iter()
        .rev()
        .filter(|(backend, _)| backend.supports_blind())
        .fold(None, |next, (_, solver)| {
            Some(match next {
                None => Arc::clone(solver),
                Some(next) => {
                    Arc::new(SolverChain::new(Arc::clone(solver), Some(next))) as Arc<dyn Solver>
                }
            })
        })
        .or_else(|| {
            primary_backend
                .supports_blind()
                .then(|| Arc::clone(primary))
        });
    Some(SolverChain::new(Arc::clone(primary), fallback))
}

fn package_id(package: SkyshotPackage) -> SolverPackageId {
    match package {
        SkyshotPackage::Full => SolverPackageId::Full,
        SkyshotPackage::Wide => SolverPackageId::Wide,
        SkyshotPackage::Deep => SolverPackageId::Deep,
    }
}

/// The platesolve package of a wire id.
#[must_use]
pub fn skyshot_package(id: SolverPackageId) -> SkyshotPackage {
    match id {
        SolverPackageId::Full => SkyshotPackage::Full,
        SolverPackageId::Wide => SkyshotPackage::Wide,
        SolverPackageId::Deep => SkyshotPackage::Deep,
    }
}

fn phase(phase: InstallPhase) -> SolverInstallPhase {
    match phase {
        InstallPhase::Download => SolverInstallPhase::Download,
        InstallPhase::Verify => SolverInstallPhase::Verify,
        InstallPhase::Extract => SolverInstallPhase::Extract,
        InstallPhase::Finalize => SolverInstallPhase::Finalize,
    }
}

impl PlateSolvers {
    /// The automatic chain, when at least one solver can run.
    pub(crate) fn chain(&self) -> Option<Arc<SolverChain>> {
        self.chain
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Providers that can solve now, in automatic order.
    pub(crate) fn providers(&self) -> Vec<Backend> {
        self.chain()
            .map_or_default(|chain| chain.providers().collect())
    }

    fn rebuild(&self) {
        let available: Vec<_> = self
            .candidates
            .iter()
            .filter(|(_, solver)| solver.is_available())
            .cloned()
            .collect();
        *self.chain.write().unwrap_or_else(PoisonError::into_inner) =
            automatic_chain(&available).map(Arc::new);
    }

    /// Detects the installed packages and (re)opens the linked engine on the blocking pool,
    /// then rebuilds the automatic chain.
    pub(crate) async fn refresh(&self) {
        let dir = self.solvers_dir.clone();
        let scan = tokio::task::spawn_blocking(move || {
            let installed: Vec<_> = SkyshotPackage::ALL
                .into_iter()
                .filter_map(|package| skyshot_index::detect(&dir, package))
                .collect();
            let partial = SkyshotPackage::ALL
                .into_iter()
                .map(|package| (package, skyshot_index::partial_download(&dir, package)))
                .filter(|(_, bytes)| *bytes > 0)
                .collect::<Vec<_>>();
            (installed, partial)
        })
        .await;
        let (installed, partial) = scan.unwrap_or_default();
        let loaded = match &self.native {
            Some(native) => Some(native.reload().await),
            None => None,
        };
        {
            let mut state = self.state.lock();
            state.installed = installed;
            state.partial = partial;
            match loaded {
                Some(Ok(index)) => {
                    state.active = index.map_or_default(|index| index.packages);
                    state.load_error = None;
                }
                Some(Err(error)) => {
                    tracing::warn!(%error, "the Skyshot index could not be opened");
                    state.active.clear();
                    state.load_error = Some(error);
                }
                None => {}
            }
        }
        self.rebuild();
    }

    /// Snapshot for `GET /platesolve/solvers` and `platesolve.solversChanged`.
    pub(crate) fn status(&self) -> PlateSolverStatus {
        let configured = self
            .providers()
            .into_iter()
            .map(observatory_jobs::provider)
            .collect::<Vec<PlateSolver>>();
        let mut solvers = Vec::new();
        if self.native.is_some() || self.external_skyshot {
            solvers.push(self.skyshot_info(configured.contains(&PlateSolver::Skyshot)));
        }
        PlateSolverStatus {
            configured,
            solvers,
        }
    }

    fn skyshot_info(&self, ready: bool) -> SolverInfo {
        let state = self.state.lock();
        let configured_index = self
            .native
            .as_ref()
            .is_some_and(|native| matches!(native.source(), IndexSource::Directory(_)));
        let solver_state = if let Some(install) = &state.install {
            SolverState::Installing {
                job_id: install.job_id,
                package: package_id(install.package),
                phase: phase(install.progress.phase),
                bytes: install.progress.bytes,
                total: install.progress.total,
            }
        } else if let Some(message) = &state.load_error {
            SolverState::Error {
                message: message.clone(),
            }
        } else if ready {
            SolverState::Ready
        } else if let (Some(message), true) = (&state.last_error, state.installed.is_empty()) {
            SolverState::Error {
                message: message.clone(),
            }
        } else {
            SolverState::NotInstalled
        };
        let installed_packages = state
            .installed
            .iter()
            .map(|installed| InstalledSolverPackage {
                package: package_id(installed.package),
                bundle_id: installed.bundle_id.clone(),
                active: if self.external_skyshot {
                    installed.package == SkyshotPackage::Full
                } else {
                    state.active.contains(&installed.package) && !configured_index
                },
            })
            .collect();
        let available_packages = SkyshotPackage::ALL
            .into_iter()
            .map(|package| {
                let spec = package.spec();
                SolverPackage {
                    package: package_id(package),
                    bundle_id: spec.bundle_id,
                    download_bytes: spec.archive_bytes,
                    installed_bytes: spec.unpacked_bytes,
                    fov_min_deg: spec.fov_deg[0],
                    fov_max_deg: spec.fov_deg[1],
                    requires: package.requires().map(package_id),
                    recommended: package == SkyshotPackage::Full,
                    partial_bytes: state
                        .partial
                        .iter()
                        .find(|(partial, _)| *partial == package)
                        .map_or(0, |(_, bytes)| *bytes),
                }
            })
            .collect();
        SolverInfo {
            kind: PlateSolver::Skyshot,
            runtime: if self.external_skyshot {
                SolverRuntime::External
            } else {
                SolverRuntime::Native
            },
            state: solver_state,
            installed_packages,
            available_packages,
            last_error: state.last_error.clone(),
            data_licence: Some(SolverDataLicence {
                text_key: LICENCE_KEY.into(),
                summary: LICENCE_SUMMARY.into(),
                url: skyshot_index::LICENCE_URL.into(),
            }),
        }
    }
}

fn install_failure(error: &InstallError) -> JobOutcome {
    let kind = match error {
        InstallError::Cancelled => ErrorKind::Cancelled,
        InstallError::NoSpace { .. } | InstallError::Io { .. } => ErrorKind::Io,
        InstallError::Requires { .. } | InstallError::Occupied(_) => ErrorKind::Conflict,
        InstallError::Release(_)
        | InstallError::Http(_)
        | InstallError::Checksum { .. }
        | InstallError::Archive(_)
        | InstallError::Index(_) => ErrorKind::Driver,
    };
    failed(kind, error.to_string())
}

impl CoreHandle {
    /// The automatic plate-solver chain, when a solver can run.
    pub(crate) fn platesolver(&self) -> Option<Arc<SolverChain>> {
        self.0.platesolvers.chain()
    }

    /// Solver availability and the managed Skyshot index (`GET /platesolve/solvers`).
    #[must_use]
    pub fn plate_solver_status(&self) -> PlateSolverStatus {
        self.0.platesolvers.status()
    }

    fn solvers_changed(&self) {
        self.0.bus.emit(Event::PlateSolversChanged);
    }

    /// Starts the `platesolve.skyshot.install` job for `package`. Admin operation; the
    /// download starts only through this call.
    pub fn skyshot_install_job(
        &self,
        package: SkyshotPackage,
    ) -> Result<JobSnapshot, SolverIndexError> {
        let solvers = &self.0.platesolvers;
        if solvers.native.is_none() && !solvers.external_skyshot {
            return Err(SolverIndexError::NotSupported);
        }
        {
            let state = solvers.state.lock();
            if state.install.is_some() {
                return Err(SolverIndexError::Busy);
            }
            if let Some(requires) = package.requires()
                && !state.installed.iter().any(|i| i.package == requires)
            {
                return Err(SolverIndexError::Requires { package, requires });
            }
        }
        let job = self
            .run_job(
                INSTALL_JOB,
                vec![ResourceId("skyshot-index")],
                Preemption::Never,
                move |core, ctx| async move { core.install_skyshot(package, ctx).await },
            )
            .map_err(|error| match error {
                JobError::ResourceBusy { .. } => SolverIndexError::Busy,
                error @ (JobError::ShuttingDown | JobError::PeerReadOnly { .. }) => {
                    SolverIndexError::Job(error)
                }
            })?;
        self.mark_installing(job.id, package);
        Ok(job)
    }

    fn mark_installing(&self, job_id: Uuid, package: SkyshotPackage) {
        {
            let mut state = self.0.platesolvers.state.lock();
            if state.install.as_ref().is_some_and(|i| i.job_id == job_id) {
                return;
            }
            state.last_error = None;
            state.install = Some(Installing {
                job_id,
                package,
                progress: InstallProgress {
                    phase: InstallPhase::Download,
                    bytes: 0,
                    total: package.spec().archive_bytes,
                },
            });
        }
        self.solvers_changed();
    }

    async fn install_skyshot(&self, package: SkyshotPackage, ctx: JobCtx) -> JobResult {
        self.mark_installing(ctx.id, package);
        let ctx = Arc::new(ctx);
        let solvers = &self.0.platesolvers;
        let dir = solvers.solvers_dir.clone();
        let parent = dir.parent().map_or_else(|| dir.clone(), Path::to_path_buf);
        let free = tokio::task::spawn_blocking(move || crate::guider::free_bytes(&parent))
            .await
            .unwrap_or(u64::MAX);
        let result = match Installer::new(dir, package) {
            Ok(installer) => {
                let installer = match &solvers.mirror {
                    Some(mirror) => installer.with_source(mirror, package.spec()),
                    None => installer,
                };
                let installer = installer
                    .with_available_space(free)
                    .with_index_check(ferrosky_platesolve::check_index);
                let core = self.clone();
                let job = Arc::clone(&ctx);
                let message = format!("Installing the Skyshot {package} index");
                let progress = Arc::new(move |step: InstallProgress| {
                    job.progress_detail(
                        Some(step.fraction()),
                        Some(&message),
                        json!(SolverInstallProgress {
                            package: package_id(package),
                            phase: phase(step.phase),
                            bytes: step.bytes,
                            total: step.total,
                        }),
                    );
                    let changed = {
                        let mut state = core.0.platesolvers.state.lock();
                        state.install.as_mut().is_some_and(|install| {
                            let changed = install.progress.phase != step.phase;
                            install.progress = step;
                            changed
                        })
                    };
                    if changed {
                        core.solvers_changed();
                    }
                });
                installer.run(&ctx.token, progress).await
            }
            Err(error) => Err(error),
        };
        if result.is_ok() {
            solvers.refresh().await;
        }
        {
            let mut state = solvers.state.lock();
            state.install = None;
            if let Err(error) = &result
                && !matches!(error, InstallError::Cancelled)
            {
                state.last_error = Some(error.to_string());
            }
        }
        if result.is_err() {
            // A cancelled or failed download leaves a partial archive to resume.
            solvers.refresh().await;
        }
        self.solvers_changed();
        match result {
            Ok(installed) => {
                tracing::info!(package = %package, "Skyshot index installed");
                Ok(json!({
                    "package": package.name(),
                    "bundleId": installed.bundle_id,
                }))
            }
            Err(error) => {
                if !matches!(error, InstallError::Cancelled) {
                    tracing::warn!(package = %package, %error, "Skyshot index installation failed");
                }
                Err(install_failure(&error))
            }
        }
    }

    /// Removes an installed package (and any partial download of it), then reopens what is
    /// left. Admin operation.
    pub async fn skyshot_remove(&self, package: SkyshotPackage) -> Result<(), SolverIndexError> {
        let solvers = &self.0.platesolvers;
        if solvers.state.lock().install.is_some() {
            return Err(SolverIndexError::Busy);
        }
        // Release the memory map first: Windows cannot delete mapped files.
        if let Some(native) = &solvers.native {
            native.unload();
        }
        let dir = solvers.solvers_dir.clone();
        let removed = tokio::task::spawn_blocking(move || skyshot_index::remove(&dir, package))
            .await
            .map_err(|error| SolverIndexError::Io(std::io::Error::other(error.to_string())))
            .and_then(|result| result.map_err(SolverIndexError::Io));
        solvers.refresh().await;
        self.solvers_changed();
        match removed {
            Ok(true) => {
                tracing::info!(package = %package, "Skyshot index removed");
                Ok(())
            }
            Ok(false) => Err(SolverIndexError::NotInstalled(package)),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SkyshotConfig;

    #[tokio::test]
    async fn preferred_local_solvers_precede_astap() {
        let data = tempfile::tempdir().unwrap();
        let index = data.path().join("skyshot-index");
        std::fs::create_dir(&index).unwrap();
        let mut config = PlateSolveConfig {
            arcsec: Some(data.path().join("arcsec")),
            skyshot: Some(SkyshotConfig {
                executable: Some(data.path().join("skyshot")),
                index: Some(index),
                mirror: None,
            }),
            astap: Some(data.path().join("astap")),
            ..PlateSolveConfig::default()
        };
        for expected in [Backend::Arcsec, Backend::Skyshot, Backend::Astap] {
            let solvers = configure(Some(&config), data.path(), None).await.unwrap();
            assert_eq!(solvers.chain().unwrap().backend(), Some(expected));
            match expected {
                Backend::Arcsec => config.arcsec = None,
                Backend::Skyshot => config.skyshot = None,
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn plate_solver_scratch_is_only_created_for_valid_configuration() {
        let data = tempfile::tempdir().unwrap();
        let scratch = data.path().join("platesolve");
        let mut config = PlateSolveConfig::default();
        let solvers = configure(Some(&config), data.path(), None).await.unwrap();
        assert!(solvers.chain().is_none());
        assert!(!scratch.exists());

        config.astap = Some(PathBuf::from("astap"));
        assert!(configure(Some(&config), data.path(), None).await.is_err());
        assert!(!scratch.exists());

        config.astap = Some(data.path().join("astap"));
        let solvers = configure(Some(&config), data.path(), None).await.unwrap();
        assert!(solvers.chain().is_some());
        assert!(scratch.is_dir());
    }

    #[tokio::test]
    async fn uninstalled_native_skyshot_is_reported_but_not_selected() {
        let data = tempfile::tempdir().unwrap();
        let config = PlateSolveConfig {
            astap: Some(data.path().join("astap")),
            ..PlateSolveConfig::default()
        };
        let solvers = configure(Some(&config), data.path(), None).await.unwrap();
        solvers.refresh().await;
        assert_eq!(solvers.providers(), [Backend::Astap]);
        let status = solvers.status();
        assert_eq!(status.configured, [PlateSolver::Astap]);
        if SkyshotSolver::COMPILED {
            let skyshot = &status.solvers[0];
            assert_eq!(skyshot.state, SolverState::NotInstalled);
            assert_eq!(skyshot.runtime, SolverRuntime::Native);
            assert_eq!(skyshot.installed_packages, []);
            assert_eq!(skyshot.available_packages.len(), 3);
            assert!(skyshot.available_packages[0].recommended);
            assert_eq!(
                skyshot.available_packages[2].requires,
                Some(SolverPackageId::Full)
            );
            assert_eq!(
                skyshot.data_licence.as_ref().unwrap().url,
                "https://skyshot.app/downloads/"
            );
        }
    }

    #[cfg(feature = "skyshot")]
    #[tokio::test]
    async fn broken_managed_index_is_an_error_state() {
        let data = tempfile::tempdir().unwrap();
        let full = SkyshotPackage::Full.directory(&data.path().join("solvers"));
        std::fs::create_dir_all(&full).unwrap();
        for name in [
            "manifest.json",
            "stars.bin",
            "cells.bin",
            "keys.bin",
            "codes.bin",
        ] {
            std::fs::write(full.join(name), b"{}").unwrap();
        }
        let solvers = configure(None, data.path(), None).await.unwrap();
        solvers.refresh().await;
        assert!(solvers.chain().is_none());
        let status = solvers.status();
        let skyshot = &status.solvers[0];
        assert!(matches!(skyshot.state, SolverState::Error { .. }));
        assert_eq!(skyshot.installed_packages.len(), 1);
        assert!(!skyshot.installed_packages[0].active);
    }
}
