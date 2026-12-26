// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Jobs of the motorized polar adjuster: connect, hand moves, home and calibration.

use ferrosky_astrometry::to_horizontal;
use ferrosky_core::coords::Site;
use ferrosky_polar::workflow::seams::{
    PaCamera as _, PaCaptureParams, PaError, PaGuider as _, PaSolver as _,
};
use ferrosky_polar_adjust::aapa::MAX_STEP_MOVE;
use ferrosky_polar_adjust::aapa::calibration::{DEFAULT_CALIBRATION_STEPS, calibrate_ratio};
use ferrosky_polar_adjust::oapa::calibration::{CalibrationSample, CalibrationSampler, calibrate};
use ferrosky_polar_adjust::{AdjusterSettings, MotionPermit, MoveOutcome, PolarAdjuster};
use ferrosky_proto::polar::POLAR_ALIGNMENT_KIND;
use ferrosky_proto::{
    PolarAdjusterAxis, PolarAdjusterCalibrateRequest, PolarAdjusterMoveRequest,
    PolarAdjusterOperation,
};
use futures::future::BoxFuture;

use super::polar_adapters::SessionIo;
use crate::polar_adjuster::{
    CALIBRATE_KIND, CONNECT_KIND, HOME_KIND, MOVE_KIND, PolarAdjusterService,
    PolarAdjusterServiceError, RESOURCE, axis,
};

#[allow(
    clippy::wildcard_imports,
    reason = "this module extends CoreHandle and shares its private helpers"
)]
use super::*;

/// Attempts to capture and solve one frame of a calibration.
const SOLVE_ATTEMPTS: usize = 3;

type Refused = PolarAdjusterServiceError;

impl CoreHandle {
    /// The motorized polar adjuster.
    #[must_use]
    pub fn polar_adjuster(&self) -> &Arc<PolarAdjusterService> {
        &self.0.polar_adjuster
    }

    /// Connect the adjuster of the active profile. Job `polarAdjuster.connect`.
    ///
    /// # Errors
    /// The adjuster is in use.
    pub fn polar_adjuster_connect_job(&self) -> Result<JobSnapshot, Refused> {
        let operation = PolarAdjusterOperation::Connect;
        self.polar_adjuster().begin_job(operation, || {
            self.run_job(
                CONNECT_KIND,
                vec![ResourceId(RESOURCE)],
                Preemption::Never,
                |core, ctx| async move {
                    let service = core.polar_adjuster();
                    let _operating = service.operating(ctx.id);
                    let identity = tokio::select! {
                        biased;
                        () = ctx.token.cancelled() => Err(DeviceError::cancelled()),
                        result = service.connect() => result,
                    };
                    let identity = dev(identity.inspect_err(|error| service.note_error(error)))?;
                    Ok(json!({ "identity": identity }))
                },
            )
        })
    }

    /// Whether the axes may be moved by hand: like a mount jog, not on a read-only mount, not
    /// under a running guider and not while something else moves the mount.
    fn polar_adjuster_movable(&self) -> Result<(), Refused> {
        self.mount_writable()?;
        if self.guider().status().state.is_guiding() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "stop guiding before moving the mount",
            )
            .with_reason("mount-stop-guiding-first")
            .into());
        }
        let holder = self
            .jobs()
            .holder(&ResourceId("mount"))
            .and_then(|id| self.jobs().get(id))
            // A session that is paused or lost the motors leaves them to the operator.
            .filter(|job| job.kind != POLAR_ALIGNMENT_KIND);
        if let Some(job) = holder {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                format!("the mount is busy: {}", job.kind),
            )
            .with_reason("mount-busy")
            .with_arg("job", job.kind)
            .into());
        }
        Ok(())
    }

    fn polar_adjuster_motion_job<Fut>(
        &self,
        kind: &'static str,
        operation: PolarAdjusterOperation,
        adjuster: Arc<dyn PolarAdjuster>,
        motion: impl FnOnce(Arc<dyn PolarAdjuster>) -> Fut + Send + 'static,
    ) -> Result<JobSnapshot, Refused>
    where
        Fut: Future<Output = DeviceResult<MoveOutcome>> + Send + 'static,
    {
        self.polar_adjuster_movable()?;
        self.polar_adjuster().begin_job(operation, || {
            self.run_job(
                kind,
                vec![ResourceId(RESOURCE)],
                Preemption::Never,
                move |core, ctx| async move {
                    let service = core.polar_adjuster();
                    let _operating = service.operating(ctx.id);
                    let result = tokio::select! {
                        biased;
                        () = ctx.token.cancelled() => match adjuster.stop().await {
                            // Without a connection there is nothing left to stop.
                            Err(error) if error.kind != ErrorKind::NotConnected => Err(error),
                            _ => Err(DeviceError::cancelled()),
                        },
                        result = motion(adjuster.clone()) => result,
                    };
                    let result = result.and_then(|outcome| match outcome {
                        MoveOutcome::Reached => Ok(()),
                        MoveOutcome::EndedEarly => Err(DeviceError::new(
                            ErrorKind::Driver,
                            "the controller ended the move early, for example at an end stop",
                        )
                        .with_reason("polar-adjuster-ended-early")),
                    });
                    service.refresh(&*adjuster).await;
                    dev(result.inspect_err(|error| service.note_error(error)))?;
                    Ok(json!({}))
                },
            )
        })
    }

    /// Move one axis by hand. Job `polarAdjuster.move`.
    ///
    /// # Errors
    /// The distance is out of range, the adjuster is not connected or something else moves it or
    /// the mount.
    pub fn polar_adjuster_move_job(
        &self,
        request: PolarAdjusterMoveRequest,
    ) -> Result<JobSnapshot, Refused> {
        let (adjuster, _) = self.polar_adjuster().connected()?;
        let permit = adjuster.permit();
        let limit = adjuster.capabilities().max_relative_move;
        let PolarAdjusterMoveRequest {
            axis: which,
            arcmin,
        } = request;
        if !(arcmin.abs() > 0.0 && arcmin.abs() <= limit) {
            return Err(DeviceError::invalid(format!(
                "a move must be between -{limit} and {limit} arcminutes and not zero"
            ))
            .with_reason("polar-adjuster-move-range")
            .with_arg("limit", limit.to_string())
            .into());
        }
        self.polar_adjuster_motion_job(
            MOVE_KIND,
            PolarAdjusterOperation::Move,
            adjuster,
            move |adjuster| async move {
                adjuster.move_relative(permit, axis(which), arcmin).await
            },
        )
    }

    /// Return to the stored home position. Job `polarAdjuster.home`.
    ///
    /// # Errors
    /// No home position is stored, the adjuster is not connected or something else moves it or
    /// the mount.
    pub async fn polar_adjuster_home_job(&self) -> Result<JobSnapshot, Refused> {
        let (adjuster, _) = self.polar_adjuster().connected()?;
        let permit = adjuster.permit();
        if adjuster.status().await?.home.is_none() {
            return Err(
                DeviceError::new(ErrorKind::Conflict, "no home position is stored")
                    .with_reason("polar-adjuster-no-home")
                    .into(),
            );
        }
        self.polar_adjuster_motion_job(
            HOME_KIND,
            PolarAdjusterOperation::Home,
            adjuster,
            move |adjuster| async move { adjuster.go_home(permit).await },
        )
    }

    /// Let the controller measure its axes from solved frames and store the result. Job
    /// `polarAdjuster.calibrate`.
    ///
    /// # Errors
    /// The adjuster cannot calibrate, or the camera, the solver, the mount or the adjuster is not
    /// available.
    pub fn polar_adjuster_calibrate_job(
        &self,
        request: PolarAdjusterCalibrateRequest,
    ) -> Result<JobSnapshot, Refused> {
        let (adjuster, profile) = self.polar_adjuster().connected()?;
        let permit = adjuster.permit();
        let by_ratio = adjuster.step_moves().is_some();
        if !by_ratio && !adjuster.capabilities().self_aligning {
            return Err(DeviceError::new(
                ErrorKind::NotSupported,
                "this polar adjuster cannot calibrate its axes",
            )
            .with_reason("polar-adjuster-cannot-calibrate")
            .into());
        }
        let (exposure, steps) = calibration_values(&request)?;
        let camera = self.equipment().camera().filter(|c| c.is_connected());
        let Some(camera) = camera.filter(|_| self.platesolver().is_some()) else {
            return Err(DeviceError::new(
                ErrorKind::NotConnected,
                "a calibration needs a connected camera and a plate solver",
            )
            .with_reason("polar-adjuster-calibration-equipment")
            .into());
        };
        let simulated = camera.state().device.id == sim_ids::CAMERA_ID;
        self.polar_adjuster_movable()?;
        let resources = [RESOURCE, "camera", "platesolve", "guider", "mount"]
            .map(ResourceId)
            .to_vec();
        self.polar_adjuster()
            .begin_job(PolarAdjusterOperation::Calibrate, || {
                self.run_job(
                    CALIBRATE_KIND,
                    resources,
                    Preemption::Never,
                    move |core, ctx| async move {
                        let service = core.polar_adjuster();
                        let _operating = service.operating(ctx.id);
                        let site = core.polar_site(simulated).map_err(|error| {
                            failed(ErrorKind::InvalidArgument, error.to_string())
                        })?;
                        let mut frames = CalibrationFrames {
                            io: SessionIo {
                                core: &core,
                                job_id: ctx.id,
                                simulated,
                                site,
                            },
                            capture: PaCaptureParams {
                                exposure,
                                binning: request.binning,
                                gain: request.gain,
                                offset: request.offset,
                            },
                            site,
                            epoch: core.clock().now(),
                            started: false,
                            token: &ctx.token,
                        };
                        let result = if by_ratio {
                            let axes = request.axis.map_or_else(
                                || vec![PolarAdjusterAxis::Azimuth, PolarAdjusterAxis::Altitude],
                                |axis| vec![axis],
                            );
                            calibrate_gears(
                                &*adjuster,
                                permit,
                                (axes, steps),
                                &mut frames,
                                |settings| {
                                    service.store_settings(profile, settings);
                                },
                                &ctx,
                            )
                            .await
                        } else {
                            calibrate_axes(
                                &*adjuster,
                                permit,
                                &mut frames,
                                |settings| {
                                    service.store_settings(profile, settings);
                                },
                                &ctx,
                            )
                            .await
                        };
                        let axes = dev(result
                            .map_err(calibration_failed)
                            .inspect_err(|error| service.note_error(error)))?;
                        Ok(json!({ "axes": axes, "settings": service.snapshot().settings }))
                    },
                )
            })
    }
}

/// Exposure and motor steps of a calibration.
fn calibration_values(request: &PolarAdjusterCalibrateRequest) -> DeviceResult<(Duration, i32)> {
    let exposure = Duration::try_from_secs_f64(request.exposure_s.unwrap_or(2.0))
        .ok()
        .filter(|exposure| !exposure.is_zero() && request.binning != Some(0))
        .ok_or_else(|| {
            DeviceError::invalid("the exposure and the binning must be above zero")
                .with_reason("polar-adjuster-calibration-frame")
        })?;
    let steps = request.steps.unwrap_or(DEFAULT_CALIBRATION_STEPS);
    if steps == 0 || steps.unsigned_abs() > MAX_STEP_MOVE.unsigned_abs() {
        return Err(DeviceError::invalid(format!(
            "the calibration needs 1 to {MAX_STEP_MOVE} steps in either direction"
        ))
        .with_reason("polar-adjuster-calibration-steps")
        .with_arg("limit", MAX_STEP_MOVE.to_string()));
    }
    Ok((exposure, steps))
}

/// Let the controller measure both axes (OAPA).
async fn calibrate_axes(
    adjuster: &dyn PolarAdjuster,
    permit: MotionPermit,
    frames: &mut CalibrationFrames<'_>,
    store: impl Fn(&AdjusterSettings) + Send,
    ctx: &JobCtx,
) -> DeviceResult<Vec<Value>> {
    let report = calibrate(adjuster, permit, frames, &ctx.token, |progress| {
        let message = format!("frame {}: {}", progress.frame, progress.report.state);
        ctx.progress(None, Some(&message));
    })
    .await?;
    let taken = match adjuster.self_aligning() {
        Some(controller) if report.result.is_some() => controller.take_calibration().await?,
        _ => None,
    };
    let settings = taken.ok_or_else(|| {
        DeviceError::new(ErrorKind::Driver, report.reason.clone())
            .with_reason("polar-adjuster-calibration-failed")
            .with_arg("detail", report.reason)
    })?;
    store(&settings);
    Ok(Vec::new())
}

/// Measure the gear ratio of one axis after the other (AAPA). A finished axis keeps its ratio
/// when the next one fails.
async fn calibrate_gears(
    adjuster: &dyn PolarAdjuster,
    permit: MotionPermit,
    (axes, steps): (Vec<PolarAdjusterAxis>, i32),
    frames: &mut CalibrationFrames<'_>,
    store: impl Fn(&AdjusterSettings) + Send,
    ctx: &JobCtx,
) -> DeviceResult<Vec<Value>> {
    let mut measured = Vec::new();
    for axis in axes {
        ctx.progress(None, Some(&format!("measuring the {axis:?} axis")));
        measured.push(calibrate_gear(adjuster, permit, (axis, steps), frames).await?);
        store(&adjuster.settings());
    }
    Ok(measured)
}

/// Measure the gear ratio of one axis and put it in force.
async fn calibrate_gear(
    adjuster: &dyn PolarAdjuster,
    permit: MotionPermit,
    (which, steps): (PolarAdjusterAxis, i32),
    frames: &mut CalibrationFrames<'_>,
) -> DeviceResult<Value> {
    // Every axis begins with a check whether the field can show it.
    frames.started = false;
    let token = frames.token;
    let result = calibrate_ratio(adjuster, permit, axis(which), steps, frames, token).await?;
    let settings = adjuster
        .apply_settings(result.apply(adjuster.settings()))
        .await?;
    let turned = (result.displacement_arcmin < 0.0) != (steps < 0);
    Ok(json!({
        "axis": which,
        "steps": steps,
        "displacementArcmin": result.displacement_arcmin,
        "ratio": result.ratio,
        // The direction setting is the choice of the operator.
        "reversedFits": settings.axis(axis(which)).reversed == turned,
    }))
}

/// Name the failure of a calibration that has no reason of its own.
fn calibration_failed(error: DeviceError) -> DeviceError {
    if error.reason.is_some() || error.kind == ErrorKind::Cancelled {
        return error;
    }
    let detail = error.message.clone();
    error
        .with_reason("polar-adjuster-calibration-failed")
        .with_arg("detail", detail)
}

/// Solved frames of the imaging camera for a calibration.
struct CalibrationFrames<'a> {
    io: SessionIo<'a>,
    capture: PaCaptureParams,
    site: Site,
    /// One time for all frames: a tracked field drifts in altitude and azimuth.
    epoch: Timestamp,
    started: bool,
    token: &'a CancellationToken,
}

impl CalibrationFrames<'_> {
    async fn solve(&self) -> Result<Equatorial, PaError> {
        let image = self.io.capture(self.capture.clone(), self.token).await?;
        let solution = self.io.solve(&image, None, self.token).await?;
        Ok(solution.geometry.center)
    }
}

impl CalibrationSampler for CalibrationFrames<'_> {
    fn sample(&mut self) -> BoxFuture<'_, DeviceResult<CalibrationSample>> {
        Box::pin(async move {
            let first = !std::mem::replace(&mut self.started, true);
            if first {
                self.io
                    .stop_guiding(self.token)
                    .await
                    .map_err(|error| frame_failed(&error))?;
            }
            let mut attempt = 1;
            let centre = loop {
                match self.solve().await {
                    Ok(centre) => break centre,
                    Err(error) if error.is_cancelled() || attempt == SOLVE_ATTEMPTS => {
                        return Err(frame_failed(&error));
                    }
                    Err(error) => tracing::info!(%error, attempt, "calibration frame"),
                }
                attempt += 1;
            };
            let sample = CalibrationSample::at_epoch(centre, &self.site, self.epoch);
            if first && !sample.is_usable() {
                let seen = to_horizontal(centre, &self.site, self.epoch);
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    format!(
                        "the field at altitude {:.0}° and azimuth {:.0}° cannot show both axes: \
                         point the telescope north or south, away from the zenith",
                        seen.alt.deg(),
                        seen.az.deg()
                    ),
                )
                .with_reason("polar-adjuster-calibration-field"));
            }
            Ok(sample)
        })
    }
}

fn frame_failed(error: &PaError) -> DeviceError {
    if error.is_cancelled() {
        return DeviceError::cancelled();
    }
    let detail = error.to_string();
    DeviceError::new(ErrorKind::Driver, detail.clone())
        .with_reason("polar-adjuster-calibration-solve")
        .with_arg("detail", detail)
}
