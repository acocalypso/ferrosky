// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Compound camera, mount and solver jobs.

// Split-out part of `core.rs`: it shares the parent module's imports and private helpers.
#[allow(clippy::wildcard_imports)]
use super::*;
use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::ImageMetadata;
use ferrosky_equipment::RotatorHandle;
use ferrosky_imageio::{Card, FitsWriteOptions, write_fits};
use ferrosky_proto::platesolve::{
    CenterCorrection, CenterIteration, CenterResult, SolveAndSyncResult,
};

/// Default number of exposures a centering job may solve.
pub const DEFAULT_CENTER_ATTEMPTS: u8 = 5;
/// Most exposures of one centering run.
pub const MOST_CENTER_ATTEMPTS: u8 = 10;
/// Exposures to find out where a mount without a position points.
const POSITION_ATTEMPTS: u8 = 3;
/// Search radius around the mount position for hinted solves.
const HINT_RADIUS_DEG: f64 = 5.0;

/// Parameters shared by centering and center-and-rotate.
///
/// The semantics follow N.I.N.A.'s centering: slew to the target, solve an exposure and stop
/// when the measured center is within `tolerance` (and, when rotating, the position angle is
/// within `rotation_tolerance`). Otherwise the mount is synced to the solution and slewed to
/// the target again. Without sync, or when the mount rejects it, the next slew target is
/// offset by the measured error instead. An exposure that does not solve uses up an attempt.
/// A mount that does not know where it points is solved and synced before the first slew.
#[derive(Clone, Debug)]
pub struct CenterOptions {
    /// Desired sky position in J2000 coordinates.
    pub target: Equatorial,
    /// Capture settings to use for each solve.
    pub capture: CaptureRequest,
    /// Angular error tolerance.
    pub tolerance: Angle,
    /// Desired FITS position angle when rotating.
    pub position_angle: Option<Angle>,
    /// Position-angle tolerance when rotating.
    pub rotation_tolerance: Angle,
    /// Exposures to solve before giving up, at least one.
    pub max_attempts: u8,
    /// Go on after `max_attempts`, up to [`MOST_CENTER_ATTEMPTS`], while every correction still
    /// brings the target clearly closer.
    pub extend: bool,
    /// Correct by syncing the mount; false always uses the offset correction.
    pub sync: bool,
}

impl CenterOptions {
    /// Centering on `target` with a 30 arcsecond tolerance, five attempts and sync enabled.
    #[must_use]
    pub fn new(target: Equatorial, capture: CaptureRequest) -> Self {
        Self {
            target,
            capture,
            tolerance: Angle::from_arcsec(30.0),
            position_angle: None,
            rotation_tolerance: Angle::from_deg(1.0),
            max_attempts: DEFAULT_CENTER_ATTEMPTS,
            extend: true,
            sync: true,
        }
    }
}

/// A plate solver over the simulator's true pointing.
///
/// The simulated camera renders a synthetic sky, so no catalogue solver can match it. This
/// solver reports where the simulated optical axis points (including any configured mount
/// pointing error), the camera's scale and orientation, and the mechanical angle of the
/// selected rotator, plus bounded deterministic noise. A `strict` solver leaves the pictures of
/// a real camera to the other solvers. The renderer itself ignores the
/// rotator, so only the reported position angle follows it.
pub(super) fn simulator_solver(
    world: Arc<ferrosky_dev_sim::SimWorld>,
    equipment: std::sync::Weak<DeviceManager>,
    strict: bool,
) -> Arc<dyn Solver> {
    let truth: ferrosky_platesolve::TruthSource = Arc::new(move |[width, height]| {
        let real = |manager: Arc<DeviceManager>| {
            manager.camera().is_some_and(|camera| {
                camera.is_connected() && !camera.descriptor().id.starts_with("sim:")
            })
        };
        if strict && equipment.upgrade().is_some_and(real) {
            return Err(ferrosky_platesolve::SolveError::NoSolution(
                "the picture comes from a real camera".into(),
            ));
        }
        let config = &world.cfg;
        let (camera, binning) = [&config.camera, &config.guide_camera]
            .into_iter()
            .find_map(|camera| {
                (camera.width % width == 0
                    && camera.height % height == 0
                    && camera.width / width == camera.height / height)
                    .then(|| (camera, camera.width / width))
            })
            .unwrap_or((&config.camera, (config.camera.width / width.max(1)).max(1)));
        let (center, turn) = {
            let mut mount = world.mount.lock();
            (mount.pointing_j2000(), mount.camera_turn_deg())
        };
        let rotator = equipment
            .upgrade()
            .and_then(|equipment| equipment.rotator())
            .filter(|rotator| rotator.is_connected())
            .and_then(|rotator| rotator.state().status)
            .map_or(0.0, |status| {
                status
                    .mechanical_position_deg
                    .unwrap_or(status.position_deg)
            });
        // The renderer puts north at decreasing rows at rotation 0, so increasing FITS Y
        // points south: the position angle is the rotation plus 180 degrees.
        Ok(ferrosky_platesolve::Geometry {
            center,
            scale_arcsec_per_px: [camera.scale_arcsec_px() * f64::from(binning); 2],
            position_angle: Angle::from_deg(camera.rotation_deg + turn + rotator + 180.0)
                .wrap_0_360(),
            parity: Parity::Positive,
        })
    });
    Arc::new(ferrosky_platesolve::OracleSolver::new(
        truth,
        ferrosky_platesolve::OracleNoise::default(),
        Duration::from_millis(50),
    ))
}

impl CoreHandle {
    /// Decode a FITS, XISF, TIFF or RAW image below a configured root with its header cards.
    /// Call from a blocking task.
    pub fn read_root_image(
        &self,
        root: &str,
        path: &str,
    ) -> std::io::Result<(RawFrame, Vec<Card>)> {
        self.files().open_image(root, path, self.raw_decoder())
    }

    fn solver_ready(&self) -> Result<(), PlateSolveError> {
        self.platesolver()
            .map(|_| ())
            .ok_or(PlateSolveError::Disabled)
    }

    /// Capture and solve as one job, reserving the selected camera throughout.
    pub fn capture_solve_job(
        &self,
        request: CaptureRequest,
    ) -> Result<JobSnapshot, PlateSolveError> {
        self.solver_ready()?;
        Ok(self.run_job(
            "platesolve.capture",
            vec![ResourceId("platesolve"), camera_resource(request.camera)],
            Preemption::Never,
            move |core, ctx| async move {
                ctx.progress(None, Some("Capturing and solving"));
                let (id, solution) = core.capture_solve(request, &ctx).await?;
                solution_value(&solution, Some(id))
            },
        )?)
    }

    /// Solve a file read through a configured directory capability.
    ///
    /// The pointing (`RA`/`DEC` or `OBJCTRA`/`OBJCTDEC`), `FOCALLEN` and `XPIXSZ` header
    /// values, when present, constrain the solve.
    pub fn file_solve_job(
        &self,
        root: String,
        path: String,
    ) -> Result<JobSnapshot, PlateSolveError> {
        self.solver_ready()?;
        Ok(self.run_job(
            "platesolve.file",
            vec![ResourceId("platesolve")],
            Preemption::Never,
            move |core, ctx| async move {
                ctx.progress(None, Some("Reading and solving the file"));
                let load = core.clone();
                let (frame, cards) =
                    tokio::task::spawn_blocking(move || load.read_root_image(&root, &path))
                        .await
                        .map_err(|error| failed(ErrorKind::Internal, error.to_string()))?
                        .map_err(|error| failed(ErrorKind::Io, error.to_string()))?;
                let metadata = Arc::new(metadata_from_cards(&cards));
                let solution = core
                    .solve_frame(frame, metadata, None, &ctx)
                    .await
                    .map_err(PlateSolveError::into_job_outcome)?;
                solution_value(&solution, None)
            },
        )?)
    }

    /// Capture, solve, and synchronize the mount to the measured position.
    pub fn solve_and_sync_job(
        &self,
        request: CaptureRequest,
    ) -> Result<JobSnapshot, PlateSolveError> {
        self.solver_ready()?;
        Ok(self.run_job(
            "observatory.solve-and-sync",
            vec![
                ResourceId("platesolve"),
                ResourceId("mount"),
                camera_resource(request.camera),
            ],
            Preemption::Never,
            move |core, ctx| async move {
                let mount = core
                    .0
                    .equipment
                    .mount()
                    .filter(|mount| mount.is_connected())
                    .ok_or_else(|| not_connected("mount"))?;
                ctx.progress(None, Some("Capturing and solving"));
                let (id, solution) = core.capture_solve(request, &ctx).await?;
                if ctx.token.is_cancelled() {
                    return Err(JobOutcome::Cancelled);
                }
                let before = mount
                    .state()
                    .status
                    .and_then(|status| status.pointing())
                    .filter(|position| position.epoch == Epoch::J2000);
                ctx.progress(None, Some("Syncing the mount"));
                dev(mount.sync(solution.geometry.center).await)?;
                to_value(&SolveAndSyncResult {
                    solution: plate_result(&solution, Some(id)),
                    mount_before: before.map(coordinates),
                    pointing_error_arcsec: before
                        .map(|before| separation(before, solution.geometry.center).arcsec()),
                })
            },
        )?)
    }

    /// Refine a slew using measured centers and optionally a measured position angle.
    pub fn center_job(&self, options: CenterOptions) -> Result<JobSnapshot, PlateSolveError> {
        self.solver_ready()?;
        let mut resources = vec![
            ResourceId("platesolve"),
            ResourceId("mount"),
            camera_resource(options.capture.camera),
        ];
        let kind = if options.position_angle.is_some() {
            resources.push(ResourceId("rotator"));
            "observatory.center-and-rotate"
        } else {
            "observatory.center"
        };
        Ok(self.run_job(
            kind,
            resources,
            Preemption::Never,
            move |core, ctx| async move { core.center(options, &ctx).await },
        )?)
    }

    /// Rotate to a measured sky angle while preserving the mount's pointing.
    ///
    /// # Errors
    /// The solver is unavailable or another job holds the camera, solver or rotator.
    pub fn solve_and_rotate_job(
        &self,
        capture: CaptureRequest,
        desired: Angle,
        tolerance: Angle,
        attempts: u8,
    ) -> Result<JobSnapshot, PlateSolveError> {
        self.solver_ready()?;
        let resources = vec![
            ResourceId("platesolve"),
            ResourceId("rotator"),
            camera_resource(capture.camera),
        ];
        Ok(self.run_job(
            "observatory.solve-and-rotate",
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                let rotator = core
                    .equipment()
                    .rotator()
                    .filter(|rotator| rotator.is_connected())
                    .ok_or_else(|| not_connected("rotator"))?;
                for attempt in 1..=attempts {
                    if ctx.token.is_cancelled() {
                        return Err(JobOutcome::Cancelled);
                    }
                    let (id, solution) = core.capture_solve(capture.clone(), &ctx).await?;
                    let measured = solution.geometry.position_angle;
                    let desired = core.reachable_angle(&rotator, measured, desired);
                    if (desired - measured).wrap_pm180().deg().abs() <= tolerance.deg() {
                        return to_value(&plate_result(&solution, Some(id)));
                    }
                    if attempt < attempts {
                        rotate_to_measured(&rotator, measured, desired, &ctx).await?;
                    }
                }
                Err(failed(
                    ErrorKind::Driver,
                    "rotation did not reach the requested sky angle",
                ))
            },
        )?)
    }

    /// The sky angle inside the rotator's range that frames the same field as `desired`, seen
    /// from the `measured` angle.
    fn reachable_angle(&self, rotator: &RotatorHandle, measured: Angle, desired: Angle) -> Angle {
        // Without a mechanical angle the rotator counts sky angles, as after a sync.
        let mechanical = rotator
            .state()
            .status
            .and_then(|status| status.mechanical_position_deg)
            .unwrap_or_else(|| measured.deg());
        let target = mechanical + (desired - measured).deg();
        let reached = self.profiles().active().settings.rotator.reachable(target);
        Angle::from_deg(measured.deg() + reached - mechanical)
    }

    /// The angle for a move of `rotator` to `angle_deg` that stays inside the range of the
    /// profile.
    #[must_use]
    pub fn rotator_target(&self, rotator: &RotatorHandle, angle_deg: f64, mechanical: bool) -> f64 {
        let limits = self.profiles().active().settings.rotator;
        let offset = rotator
            .state()
            .status
            .filter(|_| !mechanical)
            .and_then(|status| Some(status.mechanical_position_deg? - status.position_deg))
            .unwrap_or(0.0);
        (limits.reachable(angle_deg + offset) - offset).rem_euclid(360.0)
    }

    async fn capture_solve(
        &self,
        mut request: CaptureRequest,
        ctx: &JobCtx,
    ) -> Result<(Uuid, Solution), JobOutcome> {
        request.save = false;
        request.filter = None;
        request.image_type = ferrosky_core::meta::ImageType::Snapshot;
        request.job_id = Some(ctx.id);
        let image = self
            .imaging()
            .capture(request, &ctx.token)
            .await
            .map_err(|error| failed(error.kind(), error.to_string()))?;
        let id = image.id();
        let solution = self
            .solve_frame(image.frame.clone(), image.meta.clone(), Some(id), ctx)
            .await
            .map_err(PlateSolveError::into_job_outcome)?;
        Ok((id, solution))
    }

    pub(super) async fn solve_frame(
        &self,
        frame: RawFrame,
        metadata: Arc<ImageMetadata>,
        id: Option<Uuid>,
        ctx: &JobCtx,
    ) -> Result<Solution, PlateSolveError> {
        let options = solve_options(&metadata, frame.height);
        self.solve_frame_with_options(frame, metadata, id, &options, (ctx.id, &ctx.token))
            .await
    }

    pub(super) async fn solve_frame_with_options(
        &self,
        frame: RawFrame,
        metadata: Arc<ImageMetadata>,
        id: Option<Uuid>,
        options: &SolveOptions,
        job: (Uuid, &CancellationToken),
    ) -> Result<Solution, PlateSolveError> {
        let solver = self.platesolver().ok_or(PlateSolveError::Disabled)?;
        if job.1.is_cancelled() {
            return Err(SolveError::Cancelled.into());
        }
        let root = self.0.paths.data.join("platesolve");
        let (temporary, path) = tokio::task::spawn_blocking(move || {
            let temporary = input_folder(&std::path::absolute(root)?)?;
            let path = temporary.path().join("image.fits");
            write_fits(&path, &frame, &metadata, &FitsWriteOptions::default())?;
            Ok::<_, std::io::Error>((temporary, path))
        })
        .await
        .map_err(|error| SolveError::Io {
            stage: "preparing solver input",
            source: std::io::Error::other(error),
        })?
        .map_err(|source| SolveError::Io {
            stage: "preparing solver input",
            source,
        })?;
        let result = self.solve_path(&solver, &path, options, id, job).await;
        let _ = tokio::task::spawn_blocking(move || drop(temporary)).await;
        Ok(result?)
    }

    /// Solve a saved catalog FITS file, publishing `platesolve.*` events.
    pub(super) async fn solve_saved(
        &self,
        image_id: Uuid,
        options: &SolveOptions,
        ctx: &JobCtx,
    ) -> Result<Solution, PlateSolveError> {
        let PlateSolveInput { solver, path } = self.plate_solve_input(image_id)?;
        let path = std::path::absolute(path).map_err(|source| SolveError::Io {
            stage: "resolving the saved FITS path",
            source,
        })?;
        Ok(self
            .solve_path(
                &solver,
                &path,
                options,
                Some(image_id),
                (ctx.id, &ctx.token),
            )
            .await?)
    }

    async fn solve_path(
        &self,
        solver: &SolverChain,
        path: &Path,
        options: &SolveOptions,
        image_id: Option<Uuid>,
        (job_id, token): (Uuid, &CancellationToken),
    ) -> Result<Solution, SolveError> {
        self.0.bus.emit(Event::PlateSolve {
            job_id,
            image_id,
            started: true,
            result: None,
        });
        let result = solver.solve(path, options, token).await;
        if let Err(error) = &result
            && !error.is_cancelled()
        {
            tracing::warn!(job = %job_id, %error, "plate solve failed");
        }
        self.0.bus.emit(Event::PlateSolve {
            job_id,
            image_id,
            started: false,
            result: Some(Arc::new(match &result {
                Ok(solution) => Ok(plate_result(solution, image_id)),
                Err(error) => Err(error.to_string()),
            })),
        });
        result
    }

    /// Solve where the telescope points and sync the mount, when it does not know that itself.
    /// Such a mount (a DWARF mini after power-on, for example) refuses every slew.
    async fn find_position(
        &self,
        mount: &MountHandle,
        capture: &CaptureRequest,
        ctx: &JobCtx,
    ) -> Result<(), JobOutcome> {
        let state = mount.state();
        let can = |ask: fn(&ferrosky_equipment::MountCaps) -> bool| {
            state.capabilities.as_ref().is_some_and(ask)
        };
        let Some(status) = state
            .status
            .as_ref()
            .filter(|status| !status.pointing_known)
        else {
            return Ok(());
        };
        if !can(|caps| caps.can_sync) {
            return Ok(());
        }
        ctx.progress(Some(0.0), Some("Finding out where the telescope points"));
        if !status.tracking && can(|caps| caps.can_set_tracking) {
            // Some mounts track only after a sync; a short exposure solves without it too.
            if let Err(error) = mount
                .set_tracking(ferrosky_equipment::TrackingMode::Sidereal)
                .await
            {
                tracing::debug!(%error, "no tracking before the first sync");
            }
        }
        let mut attempt = 1;
        let (_, solution) = loop {
            match self.capture_solve(capture.clone(), ctx).await {
                Ok(solved) => break solved,
                Err(JobOutcome::Failed {
                    kind: ErrorKind::NotFound | ErrorKind::Timeout | ErrorKind::Driver,
                    ..
                }) if attempt < POSITION_ATTEMPTS => attempt += 1,
                Err(outcome) => return Err(outcome),
            }
        };
        if ctx.token.is_cancelled() {
            return Err(JobOutcome::Cancelled);
        }
        dev(mount.sync(solution.geometry.center).await)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one control loop: solve, judge, rotate, correct and re-slew"
    )]
    async fn center(&self, options: CenterOptions, ctx: &JobCtx) -> JobResult {
        let mount = self
            .0
            .equipment
            .mount()
            .filter(|mount| mount.is_connected())
            .ok_or_else(|| not_connected("mount"))?;
        let rotator = if options.position_angle.is_some() {
            Some(
                self.0
                    .equipment
                    .rotator()
                    .filter(|rotator| rotator.is_connected())
                    .ok_or_else(|| not_connected("rotator"))?,
            )
        } else {
            None
        };
        let mut attempts = options.max_attempts.max(1);
        let mut attempt = 0;
        let mut use_offset = !options.sync
            || mount
                .state()
                .capabilities
                .is_some_and(|capabilities| !capabilities.can_sync);
        let mut command = options.target;
        let mut history: Vec<CenterIteration> = Vec::new();
        if options.sync {
            self.find_position(&mount, &options.capture, ctx).await?;
        }
        ctx.progress(Some(0.0), Some("Slewing to the target"));
        dev(mount.slew(command, &ctx.token).await)?;
        while attempt < attempts {
            attempt += 1;
            ctx.progress(
                Some(f64::from(attempt - 1) / f64::from(attempts)),
                Some(&format!("Centering exposure {attempt} of {attempts}")),
            );
            let (id, solution) = match self.capture_solve(options.capture.clone(), ctx).await {
                Ok(result) => result,
                Err(JobOutcome::Failed { kind, message, .. })
                    if matches!(
                        kind,
                        ErrorKind::NotFound | ErrorKind::Timeout | ErrorKind::Driver
                    ) && attempt < attempts =>
                {
                    // Like N.I.N.A., an exposure that does not solve is taken again.
                    history.push(CenterIteration {
                        attempt,
                        solution: None,
                        error_arcsec: None,
                        rotation_error_deg: None,
                        correction: CenterCorrection::None,
                        solve_error: Some(message),
                    });
                    continue;
                }
                Err(outcome) => return Err(outcome),
            };
            let measured = solution.geometry.center;
            let error = separation(measured, options.target);
            let position_angle = solution.geometry.position_angle;
            let desired_angle = options.position_angle.map(|desired| match &rotator {
                Some(rotator) => self.reachable_angle(rotator, position_angle, desired),
                None => desired,
            });
            let rotation_error =
                desired_angle.map(|desired| (desired - position_angle).wrap_pm180());
            let centered = error.deg() <= options.tolerance.deg();
            let rotated = rotation_error
                .is_none_or(|angle| angle.deg().abs() <= options.rotation_tolerance.deg());
            let mut iteration = CenterIteration {
                attempt,
                solution: Some(plate_result(&solution, Some(id))),
                error_arcsec: Some(error.arcsec()),
                rotation_error_deg: rotation_error.map(Angle::deg),
                correction: CenterCorrection::None,
                solve_error: None,
            };
            if centered && rotated {
                history.push(iteration);
                return to_value(&CenterResult {
                    iterations: attempt,
                    error_arcsec: error.arcsec(),
                    rotation_error_deg: rotation_error.map(Angle::deg),
                    solution: plate_result(&solution, Some(id)),
                    history,
                });
            }
            if attempt == attempts {
                let before = history
                    .iter()
                    .rev()
                    .find_map(|earlier| earlier.error_arcsec);
                if !options.extend || !still_closing(before, error.arcsec(), attempt) {
                    history.push(iteration);
                    break;
                }
                attempts += 1;
            }
            if let (Some(rotator), Some(desired), false) = (&rotator, desired_angle, rotated) {
                rotate_to_measured(rotator, position_angle, desired, ctx).await?;
            }
            if centered {
                history.push(iteration);
                continue;
            }
            if !use_offset {
                match mount.sync(measured).await {
                    Ok(()) => {
                        command = options.target;
                        iteration.correction = CenterCorrection::Sync;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "mount sync failed; centering with an offset");
                        use_offset = true;
                    }
                }
            }
            if use_offset {
                command = corrected_target(command, measured, options.target).ok_or_else(|| {
                    failed(
                        ErrorKind::InvalidArgument,
                        "plate solution is opposite the requested field",
                    )
                })?;
                iteration.correction = CenterCorrection::Offset;
            }
            history.push(iteration);
            ctx.progress(None, Some("Slewing to the corrected position"));
            dev(mount.slew(command, &ctx.token).await)?;
        }
        let last = history
            .iter()
            .rev()
            .find_map(|iteration| iteration.error_arcsec)
            .map_or_else(
                || "no exposure solved".to_owned(),
                |error| format!("last error {error:.1} arcsec"),
            );
        let mut outcome = failed(
            ErrorKind::Timeout,
            format!("centering did not converge in {attempts} attempts ({last})"),
        );
        if let JobOutcome::Failed { extra, .. } = &mut outcome
            && let Ok(history) = serde_json::to_value(&history)
        {
            extra.insert("history".to_owned(), history);
        }
        Err(outcome)
    }
}

/// Whether another correction is worth an exposure beyond the usual number of attempts: a mount
/// that points badly still gets there when each step leaves at most three quarters of the error.
fn still_closing(before: Option<f64>, now: f64, attempt: u8) -> bool {
    attempt < MOST_CENTER_ATTEMPTS && before.is_some_and(|before| now <= before * 0.75)
}

async fn rotate_to_measured(
    rotator: &RotatorHandle,
    measured: Angle,
    desired: Angle,
    ctx: &JobCtx,
) -> Result<(), JobOutcome> {
    ctx.progress(None, Some("Rotating to the requested position angle"));
    let target = if rotator.sync(measured.wrap_0_360().deg()).await.is_ok() {
        desired.wrap_0_360().deg()
    } else {
        let current = rotator
            .state()
            .status
            .ok_or_else(|| not_connected("rotator"))?
            .position_deg;
        (current + (desired - measured).wrap_pm180().deg()).rem_euclid(360.0)
    };
    dev(rotator.move_to(target, &ctx.token).await)
}

pub(super) fn camera_resource(camera: CameraSlot) -> ResourceId {
    ResourceId(match camera {
        CameraSlot::Camera => "camera",
        CameraSlot::GuideCamera => "guideCamera",
    })
}

/// Solver constraints from capture metadata: the mount position as a hint, and the field
/// size, optics and a ±20 % scale range from the focal length and pixel size.
pub(super) fn solve_options(metadata: &ImageMetadata, height: u32) -> SolveOptions {
    let hint = metadata
        .telescope
        .coordinates
        .filter(|position| {
            position.epoch == Epoch::J2000
                && position.ra.deg().is_finite()
                && (-90.0..=90.0).contains(&position.dec.deg())
        })
        .map(|center| SolveHint {
            center,
            radius: Angle::from_deg(HINT_RADIUS_DEG),
        });
    let binning = metadata.image.binning.0.max(1);
    let optics = metadata
        .telescope
        .focal_length_mm
        .zip(metadata.camera.pixel_size_um)
        .filter(|(focal, pixel)| {
            *focal > 0.0 && *pixel > 0.0 && focal.is_finite() && pixel.is_finite()
        })
        .map(
            |(focal_length_mm, pixel_size_um)| ferrosky_platesolve::Optics {
                focal_length_mm,
                pixel_size_um: pixel_size_um * f64::from(binning),
            },
        );
    let scale = optics.map(|optics| {
        Angle::from_rad(optics.pixel_size_um / (1000.0 * optics.focal_length_mm)).arcsec()
    });
    SolveOptions {
        hint,
        field_height: scale
            .filter(|_| height > 0)
            .map(|scale| Angle::from_arcsec(scale * f64::from(height)))
            .filter(|field| field.deg() <= 180.0),
        optics,
        scale: scale.map(|scale| ferrosky_platesolve::ScaleRange {
            minimum_arcsec: scale * 0.8,
            maximum_arcsec: scale * 1.2,
        }),
        ..SolveOptions::default()
    }
}

/// Pointing and optics for solving a file, from its FITS-style header cards.
pub(super) fn metadata_from_cards(cards: &[Card]) -> ImageMetadata {
    use ferrosky_imageio::CardValue;

    let value = |key: &str| {
        cards
            .iter()
            .find(|card| card.key == key)
            .map(|card| &card.value)
    };
    let number = |key: &str| -> Option<f64> {
        match value(key) {
            Some(CardValue::Float(number)) => Some(*number),
            #[allow(clippy::cast_precision_loss, reason = "header integers are small")]
            Some(CardValue::Int(number)) => Some(*number as f64),
            Some(CardValue::Str(text)) => text.trim().parse().ok(),
            _ => None,
        }
        .filter(|number: &f64| number.is_finite())
    };
    let text = |key: &str| match value(key) {
        Some(CardValue::Str(text)) => Some(text.trim().to_owned()),
        _ => None,
    };
    let j2000 = number("EQUINOX").is_none_or(|equinox| (equinox - 2000.0).abs() < 1e-6);
    let decimal = number("RA").zip(number("DEC"));
    let objective = || {
        let ra = sexagesimal(&text("OBJCTRA")?)? * 15.0;
        let dec = sexagesimal(&text("OBJCTDEC")?)?;
        Some((ra, dec))
    };
    let mut metadata = ImageMetadata::default();
    metadata.telescope.coordinates = decimal
        .or_else(objective)
        .filter(|(_, dec)| j2000 && (-90.0..=90.0).contains(dec))
        .map(|(ra, dec)| Equatorial {
            ra: Angle::from_deg(ra).wrap_0_360(),
            dec: Angle::from_deg(dec),
            epoch: Epoch::J2000,
        });
    metadata.telescope.focal_length_mm = number("FOCALLEN").filter(|focal| *focal > 0.0);
    // XPIXSZ already includes binning, so the default 1x1 binning is kept.
    metadata.camera.pixel_size_um = number("XPIXSZ").filter(|pixel| *pixel > 0.0);
    metadata
}

/// Parses "12 34 56.7", "12:34:56.7" or "-01 02 03" in units of the first field.
fn sexagesimal(text: &str) -> Option<f64> {
    let text = text.trim();
    let negative = text.starts_with('-');
    let mut total = 0.0;
    let mut divisor = 1.0;
    let mut fields = 0;
    for part in text
        .trim_start_matches(['+', '-'])
        .split([' ', ':'])
        .filter(|part| !part.is_empty())
    {
        let value: f64 = part.parse().ok()?;
        if !value.is_finite() || fields == 3 {
            return None;
        }
        total += value / divisor;
        divisor *= 60.0;
        fields += 1;
    }
    (fields > 0).then_some(if negative { -total } else { total })
}

pub(super) fn coordinates(position: Equatorial) -> Coordinates {
    Coordinates {
        ra_deg: position.ra.wrap_0_360().deg(),
        dec_deg: position.dec.deg(),
        epoch: EpochDto::J2000,
    }
}

pub(super) fn to_value(value: &impl serde::Serialize) -> JobResult {
    serde_json::to_value(value).map_err(|error| failed(ErrorKind::Internal, error.to_string()))
}

fn direction(position: Equatorial) -> [f64; 3] {
    let (ra_sin, ra_cos) = position.ra.rad().sin_cos();
    let (dec_sin, dec_cos) = position.dec.rad().sin_cos();
    [dec_cos * ra_cos, dec_cos * ra_sin, dec_sin]
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.into_iter().zip(b).map(|(p, q)| p * q).sum()
}

fn separation(a: Equatorial, b: Equatorial) -> Angle {
    let a = direction(a);
    let b = direction(b);
    let axis = cross(a, b);
    Angle::from_rad(dot(axis, axis).sqrt().atan2(dot(a, b)))
}

/// Rotates the slew command by the rotation that carries the measured center onto the goal.
fn corrected_target(
    command: Equatorial,
    measured: Equatorial,
    goal: Equatorial,
) -> Option<Equatorial> {
    let from = direction(measured);
    let to = direction(goal);
    let denominator = 1.0 + dot(from, to);
    if denominator < 1e-9 {
        return None;
    }
    let axis = cross(from, to);
    let look = direction(command);
    let first = cross(axis, look);
    let second = cross(axis, first);
    let [x, y, z] = std::array::from_fn(|i| look[i] + first[i] + second[i] / denominator);
    Some(Equatorial {
        ra: Angle::from_rad(y.atan2(x)).wrap_0_360(),
        dec: Angle::from_rad(z.atan2(x.hypot(y))),
        epoch: Epoch::J2000,
    })
}

pub(super) fn provider(backend: Backend) -> PlateSolver {
    match backend {
        Backend::Arcsec => PlateSolver::Arcsec,
        Backend::Skyshot => PlateSolver::Skyshot,
        Backend::Astap => PlateSolver::Astap,
        Backend::SolveField => PlateSolver::SolveField,
        Backend::AstrometryNet => PlateSolver::AstrometryNet,
        Backend::PlateSolve2 => PlateSolver::PlateSolve2,
        Backend::PlateSolve3 => PlateSolver::PlateSolve3,
        Backend::Asps => PlateSolver::Asps,
        Backend::Simulator => PlateSolver::Simulator,
    }
}

pub(super) fn plate_result(solution: &Solution, image_id: Option<Uuid>) -> PlateSolveResult {
    let geometry = solution.geometry;
    PlateSolveResult {
        image_id,
        solver: provider(solution.backend),
        center: coordinates(geometry.center),
        scale_x_arcsec_per_px: geometry.scale_arcsec_per_px[0],
        scale_y_arcsec_per_px: geometry.scale_arcsec_per_px[1],
        position_angle_deg: geometry.position_angle.deg(),
        parity: match geometry.parity {
            Parity::Positive => PlateParity::Positive,
            Parity::Negative => PlateParity::Negative,
            Parity::Unknown => PlateParity::Unknown,
        },
    }
}

pub(super) fn solution_value(solution: &Solution, image_id: Option<Uuid>) -> JobResult {
    to_value(&plate_result(solution, image_id))
}

/// A folder for one picture that is solved. A solver that was installed while the daemon runs is the
/// first to need the folder around it.
fn input_folder(root: &std::path::Path) -> std::io::Result<tempfile::TempDir> {
    std::fs::create_dir_all(root)?;
    tempfile::Builder::new()
        .prefix("ferrosky-input-")
        .tempdir_in(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_imageio::CardValue;

    /// The errors a real alt-azimuth mount on an uneven tripod left after each correction.
    #[test]
    fn the_first_picture_to_solve_creates_the_folder_of_the_solvers() {
        let data = tempfile::tempdir().unwrap();
        let folder = input_folder(&data.path().join("platesolve")).unwrap();
        assert!(folder.path().is_dir());
    }

    #[test]
    fn centering_goes_on_while_the_target_comes_closer() {
        let errors = [11396.1, 1942.0, 346.4, 113.3, 52.2];
        assert!(still_closing(Some(errors[3]), errors[4], 5));
        assert!(!still_closing(Some(52.2), 48.0, 6), "no longer improving");
        assert!(!still_closing(None, 52.2, 5), "nothing to compare with");
        assert!(!still_closing(Some(100.0), 40.0, MOST_CENTER_ATTEMPTS));
    }

    fn equatorial(ra: f64, dec: f64) -> Equatorial {
        Equatorial {
            ra: Angle::from_deg(ra),
            dec: Angle::from_deg(dec),
            epoch: Epoch::J2000,
        }
    }

    #[test]
    fn correction_crosses_right_ascension_wrap_at_high_declination() {
        let measured = equatorial(359.7, 85.0);
        let target = equatorial(0.2, 84.9);
        let corrected = corrected_target(measured, measured, target).unwrap();
        assert!(separation(corrected, target).arcsec() < 1e-6);
        assert!(corrected_target(measured, equatorial(0.0, 0.0), equatorial(180.0, 0.0)).is_none());
    }

    fn card(key: &str, value: CardValue) -> Card {
        Card {
            key: key.to_owned(),
            value,
            comment: String::new(),
        }
    }

    #[test]
    fn file_headers_supply_pointing_and_optics() {
        let cards = [
            card("OBJCTRA", CardValue::Str("05 35 17.3".into())),
            card("OBJCTDEC", CardValue::Str("-05 23 28".into())),
            card("FOCALLEN", CardValue::Int(400)),
            card("XPIXSZ", CardValue::Float(7.52)),
        ];
        let metadata = metadata_from_cards(&cards);
        let pointing = metadata.telescope.coordinates.unwrap();
        assert!((pointing.ra.deg() - 83.822_083).abs() < 1e-5);
        assert!((pointing.dec.deg() + 5.391_111).abs() < 1e-5);
        let options = solve_options(&metadata, 1000);
        let scale = 206.264_806 * 7.52 / 400.0;
        let range = options.scale.unwrap();
        assert!((range.minimum_arcsec - 0.8 * scale).abs() < 1e-6);
        assert!((options.field_height.unwrap().arcsec() - 1000.0 * scale).abs() < 1e-3);
        assert!((options.hint.unwrap().radius.deg() - HINT_RADIUS_DEG).abs() < 1e-12);

        let decimal = [
            card("RA", CardValue::Float(10.0)),
            card("DEC", CardValue::Float(41.0)),
            card("EQUINOX", CardValue::Float(2000.0)),
        ];
        let pointing = metadata_from_cards(&decimal).telescope.coordinates.unwrap();
        assert!((pointing.ra.deg() - 10.0).abs() < 1e-12);
        let jnow = [
            card("RA", CardValue::Float(10.0)),
            card("DEC", CardValue::Float(41.0)),
            card("EQUINOX", CardValue::Float(2026.9)),
        ];
        assert!(metadata_from_cards(&jnow).telescope.coordinates.is_none());
        assert_eq!(
            solve_options(&ImageMetadata::default(), 100),
            SolveOptions::default()
        );
    }
}
