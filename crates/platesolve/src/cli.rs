// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.PlateSolving/Solvers/ASTAPSolver.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.PlateSolving/Solvers/LocalPlateSolver.cs

//! Native solver plans and an owned, cancellable child process.

use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use ferrosky_core::coords::Epoch;
use futures::future::BoxFuture;
use tempfile::TempDir;
use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;

use crate::{
    Backend, Optics, Solution, SolveError, SolveHint, SolveOptions, Solver, Wcs, WcsError,
    io_error, legacy, wcs,
};

const REAP_TIMEOUT: Duration = Duration::from_secs(2);

/// A direct executable invocation and the artifact it must produce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPlan {
    /// Executable path.
    pub program: PathBuf,
    /// Native arguments, each passed directly to the child.
    pub arguments: Vec<OsString>,
    /// Working directory for the isolated job.
    pub working_directory: PathBuf,
    /// Expected result file within the isolated job.
    pub result: PathBuf,
}

/// Runs one installed solver against an existing FITS file.
///
/// Each invocation isolates sidecar files in a scratch directory. PlateSolve2 and PlateSolve3
/// receive a hard link to the input because they choose the sidecar path from the image name.
pub struct CliSolver {
    backend: Backend,
    executable: PathBuf,
    scratch_root: PathBuf,
    timeout: Duration,
    data_path: Option<PathBuf>,
}

impl CliSolver {
    /// Configures absolute executable and scratch paths. The scratch directory must exist by solve time.
    pub fn new(
        backend: Backend,
        executable: PathBuf,
        scratch_root: PathBuf,
        timeout: Duration,
    ) -> Result<Self, SolveError> {
        Self::with_data(backend, executable, scratch_root, timeout, None)
    }

    /// Configure arcsec with an optional absolute ASTAP-compatible catalogue directory.
    pub fn new_arcsec(
        executable: PathBuf,
        catalogue: Option<PathBuf>,
        scratch_root: PathBuf,
        timeout: Duration,
    ) -> Result<Self, SolveError> {
        Self::with_data(
            Backend::Arcsec,
            executable,
            scratch_root,
            timeout,
            catalogue,
        )
    }

    /// Configure Skyshot with an absolute path to its installed index directory.
    pub fn new_skyshot(
        executable: PathBuf,
        index: PathBuf,
        scratch_root: PathBuf,
        timeout: Duration,
    ) -> Result<Self, SolveError> {
        Self::with_data(
            Backend::Skyshot,
            executable,
            scratch_root,
            timeout,
            Some(index),
        )
    }

    fn with_data(
        backend: Backend,
        executable: PathBuf,
        scratch_root: PathBuf,
        timeout: Duration,
        data_path: Option<PathBuf>,
    ) -> Result<Self, SolveError> {
        match backend {
            Backend::AstrometryNet => {
                return Err(SolveError::InvalidRequest(
                    "astrometry.net web needs the HTTPS solver",
                ));
            }
            Backend::Simulator => {
                return Err(SolveError::InvalidRequest(
                    "the simulator solver has no executable",
                ));
            }
            Backend::Skyshot if data_path.is_none() => {
                return Err(SolveError::Requires("a Skyshot index directory"));
            }
            backend if backend.windows_only() && !cfg!(windows) => {
                return Err(SolveError::InvalidRequest(
                    "PlateSolve2, PlateSolve3 and All Sky Plate Solver are only available on Windows",
                ));
            }
            _ => {}
        }
        if !executable.is_absolute() || !scratch_root.is_absolute() {
            return Err(SolveError::InvalidRequest(
                "solver and scratch paths must be absolute",
            ));
        }
        if data_path.as_ref().is_some_and(|path| !path.is_absolute()) {
            return Err(SolveError::InvalidRequest(
                "solver data path must be absolute",
            ));
        }
        if timeout.is_zero() {
            return Err(SolveError::InvalidRequest(
                "solver timeout must be positive",
            ));
        }
        Ok(Self {
            backend,
            executable,
            scratch_root,
            timeout,
            data_path,
        })
    }

    /// Plans one invocation without starting a process or touching the filesystem.
    pub fn plan(
        &self,
        image: &Path,
        workspace: &Path,
        options: &SolveOptions,
    ) -> Result<CommandPlan, SolveError> {
        if !image.is_absolute() || !workspace.is_absolute() {
            return Err(SolveError::InvalidRequest(
                "input and work paths must be absolute",
            ));
        }
        validate(options)?;
        let base = workspace.join("solution");
        let (arguments, result) = match self.backend {
            Backend::Astap | Backend::Arcsec => {
                let mut arguments = Vec::new();
                astap_arguments(&mut arguments, image, &base, options);
                if let Some(catalogue) = &self.data_path {
                    parameter(&mut arguments, "-d", catalogue);
                }
                (arguments, base.with_extension("ini"))
            }
            Backend::Skyshot => {
                let index = self
                    .data_path
                    .as_ref()
                    .ok_or(SolveError::Requires("a Skyshot index directory"))?;
                let result = base.with_extension("wcs");
                let mut arguments = vec!["solve".into(), image.into()];
                parameter(&mut arguments, "--index", index);
                parameter(&mut arguments, "--wcs", &result);
                parameter(
                    &mut arguments,
                    "--deadline-ms",
                    (self.timeout.as_secs_f64() * 1000.0).to_string(),
                );
                (arguments, result)
            }
            Backend::SolveField => {
                let mut arguments = Vec::new();
                let result = base.with_extension("wcs");
                solve_field_arguments(&mut arguments, image, workspace, &result, options);
                (arguments, result)
            }
            backend => legacy::command(backend, image, workspace, options)?,
        };
        Ok(CommandPlan {
            program: self.executable.clone(),
            arguments,
            working_directory: workspace.to_owned(),
            result,
        })
    }

    async fn execute(
        &self,
        image: &Path,
        options: &SolveOptions,
        cancellation: &CancellationToken,
    ) -> Result<Solution, SolveError> {
        if cancellation.is_cancelled() {
            return Err(SolveError::Cancelled);
        }
        if !image.is_absolute() {
            return Err(SolveError::InvalidRequest(
                "input FITS path must be absolute",
            ));
        }
        validate(options)?;
        let input = image.to_owned();
        let root = self.scratch_root.clone();
        let backend = self.backend;
        let prepare = tokio::task::spawn_blocking(move || prepare(backend, &input, &root));
        let (workspace, specs) = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(SolveError::Cancelled),
            result = prepare => {
                result.map_err(|error| io_error("prepare job", io::Error::other(error)))??
            }
        };
        let mut effective = if matches!(
            backend,
            Backend::PlateSolve2 | Backend::PlateSolve3 | Backend::Asps
        ) {
            optical_options(options, specs.pixels, specs.optics)
        } else {
            options.clone()
        };
        if backend == Backend::PlateSolve2 && effective.hint.is_none() {
            effective.hint = specs.pointing.map(|center| SolveHint {
                center,
                radius: ferrosky_core::units::Angle::from_deg(5.0),
            });
        }
        let mut plan = self.plan(image, &workspace.path, &effective)?;
        if backend == Backend::Skyshot
            && let Some(scale) = effective.scale
        {
            // Skyshot defines the search field as pixel scale times the longer image edge.
            let long_edge = f64::from(specs.pixels[0].max(specs.pixels[1]));
            let minimum = scale.minimum_arcsec * (long_edge / 3600.0);
            let maximum = scale.maximum_arcsec * (long_edge / 3600.0);
            if minimum <= 0.0 || !maximum.is_finite() {
                return Err(SolveError::InvalidRequest("Skyshot field-of-view bounds"));
            }
            parameter(&mut plan.arguments, "--min-fov", minimum.to_string());
            parameter(&mut plan.arguments, "--max-fov", maximum.to_string());
        }
        let status = run(&plan, self.timeout, cancellation).await?;

        let backend = self.backend;
        let parse = tokio::task::spawn_blocking(move || {
            let _workspace = workspace;
            read_solution(backend, &plan.result, specs.pixels, status)
        });
        tokio::select! {
            biased;
            () = cancellation.cancelled() => Err(SolveError::Cancelled),
            result = parse => result.map_err(|error| io_error("parse result", io::Error::other(error)))?,
        }
    }
}

impl Solver for CliSolver {
    fn solve<'a>(
        &'a self,
        image: &'a Path,
        options: &'a SolveOptions,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, SolveError>> {
        Box::pin(self.execute(image, options, cancellation))
    }

    fn backend(&self) -> Option<Backend> {
        Some(self.backend)
    }
}

pub(crate) fn validate(options: &SolveOptions) -> Result<(), SolveError> {
    if let Some(hint) = options.hint
        && !(hint.center.epoch == Epoch::J2000
            && hint.center.ra.deg().is_finite()
            && (-90.0..=90.0).contains(&hint.center.dec.deg())
            && 0.0 < hint.radius.deg()
            && hint.radius.deg() <= 180.0)
    {
        return Err(SolveError::InvalidRequest(
            "J2000 pointing or search radius",
        ));
    }
    for size in [options.field_width, options.field_height]
        .into_iter()
        .flatten()
    {
        if !(0.0 < size.deg() && size.deg() <= 180.0) {
            return Err(SolveError::InvalidRequest("image field dimensions"));
        }
    }
    if let Some(optics) = options.optics
        && !(0.0 < optics.focal_length_mm
            && optics.focal_length_mm.is_finite()
            && 0.0 < optics.pixel_size_um
            && optics.pixel_size_um.is_finite())
    {
        return Err(SolveError::InvalidRequest(
            "effective focal length or pixel size",
        ));
    }
    if let Some(scale) = options.scale
        && !(0.0 < scale.minimum_arcsec
            && scale.minimum_arcsec <= scale.maximum_arcsec
            && scale.maximum_arcsec.is_finite())
    {
        return Err(SolveError::InvalidRequest("pixel scale bounds"));
    }
    Ok(())
}

fn optical_options(
    options: &SolveOptions,
    [width, height]: [u32; 2],
    fits_optics: Option<Optics>,
) -> SolveOptions {
    use ferrosky_core::units::Angle;

    let mut result = options.clone();
    result.optics = result.optics.or(fits_optics);
    let width = f64::from(width);
    let height = f64::from(height);
    let inferred = if let Some(optics) = result.optics {
        Some(Angle::from_rad(
            optics.pixel_size_um / (1000.0 * optics.focal_length_mm),
        ))
    } else {
        result
            .scale
            .map(|scale| Angle::from_arcsec(scale.minimum_arcsec.midpoint(scale.maximum_arcsec)))
    };
    result.field_width = result.field_width.or_else(|| {
        result
            .field_height
            .map(|field| field * (width / height))
            .or_else(|| {
                inferred.map(|scale| Angle::from_rad(2.0 * (scale.rad() * width / 2.0).atan()))
            })
    });
    result.field_height = result.field_height.or_else(|| {
        options
            .field_width
            .map(|field| field * (height / width))
            .or_else(|| {
                inferred.map(|scale| Angle::from_rad(2.0 * (scale.rad() * height / 2.0).atan()))
            })
    });
    result
}

fn parameter(arguments: &mut Vec<OsString>, option: &str, value: impl Into<OsString>) {
    arguments.push(option.into());
    arguments.push(value.into());
}

fn astap_arguments(
    arguments: &mut Vec<OsString>,
    image: &Path,
    base: &Path,
    options: &SolveOptions,
) {
    parameter(arguments, "-f", image);
    parameter(arguments, "-o", base);
    parameter(
        arguments,
        "-fov",
        options
            .field_height
            .map_or_else(|| "0".to_owned(), |height| height.deg().to_string()),
    );
    if let Some(downsample) = options.downsample {
        parameter(arguments, "-z", downsample.to_string());
    }
    if let Some(stars) = options.max_stars {
        parameter(arguments, "-s", stars.to_string());
    }
    if let Some(hint) = options.hint {
        parameter(arguments, "-r", hint.radius.deg().to_string());
        parameter(
            arguments,
            "-ra",
            hint.center.ra.wrap_0_360().hours().to_string(),
        );
        parameter(
            arguments,
            "-spd",
            (hint.center.dec.deg() + 90.0).to_string(),
        );
    } else {
        parameter(arguments, "-r", "180");
    }
}

fn solve_field_arguments(
    arguments: &mut Vec<OsString>,
    image: &Path,
    workspace: &Path,
    result: &Path,
    options: &SolveOptions,
) {
    arguments
        .extend(["--overwrite", "--no-plots", "--resort", "--crpix-center"].map(OsString::from));
    parameter(arguments, "--dir", workspace);
    parameter(arguments, "--out", "solution");
    parameter(arguments, "--wcs", result);
    for sidecar in ["--index-xyls", "--corr", "--rdls", "--match", "--new-fits"] {
        parameter(arguments, sidecar, "none");
    }
    if let Some(downsample) = options.downsample {
        parameter(arguments, "--downsample", downsample.to_string());
    }
    if let Some(stars) = options.max_stars {
        parameter(arguments, "--objs", stars.to_string());
    }
    if let Some(scale) = options.scale {
        parameter(arguments, "--scale-units", "arcsecperpix");
        parameter(arguments, "--scale-low", scale.minimum_arcsec.to_string());
        parameter(arguments, "--scale-high", scale.maximum_arcsec.to_string());
    }
    if let Some(hint) = options.hint {
        parameter(
            arguments,
            "--ra",
            hint.center.ra.wrap_0_360().deg().to_string(),
        );
        parameter(arguments, "--dec", hint.center.dec.deg().to_string());
        parameter(arguments, "--radius", hint.radius.deg().to_string());
    }
    arguments.push(image.into());
}

struct Work {
    path: PathBuf,
    directory: Option<TempDir>,
}

impl Drop for Work {
    fn drop(&mut self) {
        if let Some(directory) = self.directory.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn_blocking(move || drop(directory));
        }
    }
}

fn prepare(
    backend: Backend,
    image: &Path,
    scratch: &Path,
) -> Result<(Work, wcs::ImageSpecs), SolveError> {
    let metadata = image
        .metadata()
        .map_err(|error| SolveError::InputHeader(WcsError::Read(error)))?;
    if !metadata.is_file() {
        return Err(SolveError::InvalidRequest(
            "input FITS must be a regular file",
        ));
    }
    let file = File::open(image).map_err(|error| SolveError::InputHeader(WcsError::Read(error)))?;
    let specs = wcs::image_specs(io::BufReader::new(file)).map_err(SolveError::InputHeader)?;
    let workspace = |root| {
        tempfile::Builder::new()
            .prefix("ferrosky-solve-")
            .tempdir_in(root)
    };
    let mut directory =
        workspace(scratch).map_err(|error| io_error("create scratch directory", error))?;
    if let Some(name) = legacy::stage_image(backend)
        && let Err(error) = std::fs::hard_link(image, directory.path().join(name))
    {
        if error.kind() != io::ErrorKind::CrossesDevices {
            return Err(io_error("stage PlateSolve image", error));
        }
        // PlateSolve derives its output path from the input file. Keep an isolated
        // workspace on the image volume when scratch is configured on another volume.
        let parent = image.parent().ok_or(SolveError::InvalidRequest(
            "PlateSolve image needs a parent directory",
        ))?;
        directory = workspace(parent)
            .map_err(|error| io_error("create same-volume PlateSolve directory", error))?;
        std::fs::hard_link(image, directory.path().join(name))
            .map_err(|error| io_error("stage PlateSolve image", error))?;
    }
    Ok((
        Work {
            path: directory.path().to_owned(),
            directory: Some(directory),
        },
        specs,
    ))
}

fn read_solution(
    backend: Backend,
    output: &Path,
    [width, height]: [u32; 2],
    status: ExitStatus,
) -> Result<Solution, SolveError> {
    if backend == Backend::Skyshot && status.code() == Some(1) {
        return Err(SolveError::NoSolution(
            "Skyshot found no verified match".into(),
        ));
    }
    let file = match File::open(output) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(if status.success() {
                SolveError::NoSolution("solver produced no result".into())
            } else {
                SolveError::Process(status)
            });
        }
        Err(error) => return Err(io_error("open result", error)),
    };
    let reader = io::BufReader::new(file);
    let wcs = match backend {
        Backend::Astap | Backend::Arcsec => Wcs::from_astap_ini(reader),
        Backend::SolveField | Backend::Skyshot => Wcs::from_fits(reader),
        Backend::AstrometryNet | Backend::Simulator => {
            return Err(SolveError::InvalidRequest("not a native executable"));
        }
        Backend::PlateSolve2 | Backend::PlateSolve3 | Backend::Asps => {
            let geometry = legacy::read_result(backend, reader)?;
            if !status.success() {
                return Err(SolveError::Process(status));
            }
            return Ok(Solution {
                backend,
                wcs: None,
                geometry,
            });
        }
    };
    if let Err(WcsError::NotSolved(message)) = wcs {
        return Err(SolveError::NoSolution(message));
    }
    if !status.success() {
        return Err(SolveError::Process(status));
    }
    let wcs = wcs?;
    let geometry = wcs.geometry(width, height)?;
    Ok(Solution {
        backend,
        wcs: Some(wcs),
        geometry,
    })
}

async fn run(
    plan: &CommandPlan,
    limit: Duration,
    cancellation: &CancellationToken,
) -> Result<ExitStatus, SolveError> {
    if cancellation.is_cancelled() {
        return Err(SolveError::Cancelled);
    }
    let mut command = Command::new(&plan.program);
    command
        .args(&plan.arguments)
        .current_dir(&plan.working_directory)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut process = OwnedProcess(
        command
            .spawn()
            .map_err(|error| io_error("start executable", error))?,
    );
    let result = tokio::select! {
        biased;
        () = cancellation.cancelled() => Err(SolveError::Cancelled),
        status = process.0.wait() => return status.map_err(|error| io_error("wait for executable", error)),
        () = sleep(limit) => Err(SolveError::Timeout),
    };
    process.stop_and_reap().await;
    result
}

struct OwnedProcess(Child);

impl OwnedProcess {
    async fn stop_and_reap(&mut self) {
        #[cfg(unix)]
        self.stop_group();
        #[cfg(windows)]
        self.stop_tree().await;
        let _ = timeout(REAP_TIMEOUT, self.0.kill()).await;
    }

    /// Terminates helper processes the solver started. Windows has no process groups without
    /// job objects, so this asks `taskkill` to end the whole tree before the child is killed.
    #[cfg(windows)]
    async fn stop_tree(&self) {
        let Some(id) = self.0.id() else {
            return;
        };
        let system = std::env::var_os("SystemRoot")
            .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let mut command = Command::new(system.join("System32").join("taskkill.exe"));
        command
            .args(["/T", "/F", "/PID", &id.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(mut taskkill) = command.spawn() {
            let _ = timeout(REAP_TIMEOUT, taskkill.wait()).await;
        }
    }

    #[cfg(unix)]
    fn stop_group(&self) {
        if let Some(group) = self
            .0
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(rustix::process::Pid::from_raw)
        {
            // The child is still owned and unreaped, so its process group is reserved.
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
    }
}

#[cfg(unix)]
impl Drop for OwnedProcess {
    fn drop(&mut self) {
        self.stop_group();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ScaleRange, SolveHint};
    use ferrosky_core::coords::Equatorial;
    use ferrosky_core::units::Angle;

    fn arguments(plan: &CommandPlan, key: &str) -> Option<OsString> {
        plan.arguments
            .windows(2)
            .find(|pair| pair[0] == key)
            .map(|pair| pair[1].clone())
    }

    #[test]
    fn astap_reads_the_original_fits_and_redirects_sidecars() {
        let root = std::env::temp_dir();
        let executable = root.join("unavailable astap");
        let scratch = root.join("a scratch directory");
        let image = root.join("captured frames").join("image name.fits");
        let solver =
            CliSolver::new(Backend::Astap, executable, root, Duration::from_secs(1)).unwrap();
        let options = SolveOptions {
            hint: Some(SolveHint {
                center: Equatorial {
                    ra: Angle::from_hours(2.0),
                    dec: Angle::from_deg(-20.0),
                    epoch: Epoch::J2000,
                },
                radius: Angle::from_deg(6.0),
            }),
            ..SolveOptions::default()
        };
        let plan = solver.plan(&image, &scratch, &options).unwrap();
        assert_eq!(arguments(&plan, "-f"), Some(image.clone().into_os_string()));
        assert_eq!(
            arguments(&plan, "-o"),
            Some(scratch.join("solution").into_os_string())
        );
        assert_eq!(plan.result, scratch.join("solution.ini"));
        let ra: f64 = arguments(&plan, "-ra")
            .unwrap()
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((ra - 2.0).abs() < 1e-10);
        assert_eq!(arguments(&plan, "-spd"), Some("70".into()));
        let blind = solver
            .plan(&image, &scratch, &SolveOptions::default())
            .unwrap();
        assert_eq!(arguments(&blind, "-r"), Some("180".into()));
        assert_eq!(arguments(&blind, "-ra"), None);
    }

    #[test]
    fn local_astrometry_uses_arcseconds_and_private_output_paths() {
        let root = std::env::temp_dir();
        let solver = CliSolver::new(
            Backend::SolveField,
            root.join("solve-field"),
            root.clone(),
            Duration::from_secs(1),
        )
        .unwrap();
        let image = root.join("source file.fits");
        let scratch = root.join("solver result");
        let plan = solver
            .plan(
                &image,
                &scratch,
                &SolveOptions {
                    scale: Some(ScaleRange {
                        minimum_arcsec: 1.5,
                        maximum_arcsec: 2.0,
                    }),
                    ..SolveOptions::default()
                },
            )
            .unwrap();
        assert_eq!(
            arguments(&plan, "--dir"),
            Some(scratch.clone().into_os_string())
        );
        assert_eq!(
            arguments(&plan, "--wcs"),
            Some(scratch.join("solution.wcs").into_os_string())
        );
        assert_eq!(
            arguments(&plan, "--scale-units"),
            Some("arcsecperpix".into())
        );
        assert_eq!(arguments(&plan, "--new-fits"), Some("none".into()));
        assert_eq!(plan.arguments.last(), Some(&image.into_os_string()));
    }

    #[test]
    fn arcsec_uses_the_astap_contract_and_optional_catalogue() {
        let root = std::env::temp_dir();
        let catalogue = root.join("arcsec stars");
        let image = root.join("source file.fits");
        let workspace = root.join("arcsec job");
        let options = SolveOptions::default();
        let astap = CliSolver::new(
            Backend::Astap,
            root.join("astap"),
            root.clone(),
            Duration::from_secs(3),
        )
        .unwrap()
        .plan(&image, &workspace, &options)
        .unwrap();
        let arcsec = CliSolver::new_arcsec(
            root.join("arcsec"),
            Some(catalogue.clone()),
            root,
            Duration::from_secs(3),
        )
        .unwrap()
        .plan(&image, &workspace, &options)
        .unwrap();
        assert_eq!(arcsec.arguments[..astap.arguments.len()], astap.arguments);
        assert_eq!(arguments(&arcsec, "-d"), Some(catalogue.into_os_string()));
        assert_eq!(arcsec.result, workspace.join("solution.ini"));
        assert!(
            !arcsec
                .arguments
                .iter()
                .any(|arg| matches!(arg.to_str(), Some("--update" | "-update")))
        );
    }

    #[test]
    fn skyshot_requires_an_absolute_index_and_private_wcs_path() {
        let root = std::env::temp_dir();
        let executable = root.join("skyshot");
        let timeout = Duration::from_millis(12_500);
        assert!(matches!(
            CliSolver::new(Backend::Skyshot, executable.clone(), root.clone(), timeout),
            Err(SolveError::Requires(_))
        ));
        assert!(matches!(
            CliSolver::new_skyshot(
                executable.clone(),
                PathBuf::from("index"),
                root.clone(),
                timeout
            ),
            Err(SolveError::InvalidRequest(_))
        ));

        let image = root.join("source file.fits");
        let index = root.join("skyshot index");
        let workspace = root.join("skyshot job");
        let plan = CliSolver::new_skyshot(executable, index.clone(), root, timeout)
            .unwrap()
            .plan(&image, &workspace, &SolveOptions::default())
            .unwrap();
        assert_eq!(
            &plan.arguments[..2],
            &["solve".into(), image.into_os_string()]
        );
        assert_eq!(arguments(&plan, "--index"), Some(index.into_os_string()));
        assert_eq!(
            arguments(&plan, "--wcs"),
            Some(plan.result.clone().into_os_string())
        );
        assert_eq!(arguments(&plan, "--deadline-ms"), Some("12500".into()));
        assert_eq!(plan.result, workspace.join("solution.wcs"));
    }

    #[tokio::test]
    async fn already_cancelled_solve_does_not_attempt_to_open_files_or_start_a_solver() {
        let root = std::env::temp_dir();
        let solver = CliSolver::new(
            Backend::Astap,
            root.join("missing"),
            root.clone(),
            Duration::from_secs(1),
        )
        .unwrap();
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        assert!(matches!(
            solver
                .solve(
                    &root.join("missing.fits"),
                    &SolveOptions::default(),
                    &cancellation
                )
                .await,
            Err(SolveError::Cancelled)
        ));
    }
}
