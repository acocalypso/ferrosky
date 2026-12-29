// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Application adapters for the polar alignment workflow.

use ferrosky_astrometry::{
    aberration::apparent_to_catalog,
    sphere::{along, bearing},
};
use ferrosky_core::{
    coords::{Horizontal, Site},
    meta::ImageType,
};
use ferrosky_equipment::state::{AlignmentMode, AxisRate, WeatherSensor};
use ferrosky_imaging::CapturedImage;
use ferrosky_polar::{
    math::refraction::RefractionParameters,
    workflow::{
        seams::{
            PaAdjuster, PaCamera, PaCaptureParams, PaError, PaGuider, PaMount, PaMountSnapshot,
            PaSolver, PaStars, PaWeather,
        },
        session::{PaControl, PaDevices, PaEvent, PaMethod, PaOptions, run},
    },
};
use ferrosky_proto::polar::{POLAR_ALIGNMENT_KIND, PolarMethod};
use futures::future::BoxFuture;

use crate::polar::{
    PolarEndReason, PolarFailure, PolarService, PolarServiceError, PolarSessionSnapshot,
    PolarStartRequest,
};

#[allow(
    clippy::wildcard_imports,
    reason = "this module extends CoreHandle and shares its private helpers"
)]
use super::*;

impl CoreHandle {
    /// Polar session snapshots and controls.
    #[must_use]
    pub fn polar(&self) -> &PolarService {
        &self.0.polar
    }

    /// Start a polar alignment session and reserve the required devices.
    ///
    /// # Errors
    /// Returns an error when the options are invalid, equipment is unavailable, or a job
    /// already holds a required resource.
    pub fn start_polar(
        &self,
        request: PolarStartRequest,
    ) -> Result<PolarSessionSnapshot, PolarServiceError> {
        if self.platesolver().is_none() {
            return Err(PolarServiceError::Refused(
                "polar-solver-off",
                "plate solving is disabled",
            ));
        }
        let camera = self
            .0
            .equipment
            .camera()
            .filter(|camera| camera.is_connected())
            .ok_or(PolarServiceError::Refused(
                "polar-no-camera",
                "polar alignment requires a connected camera",
            ))?;
        let simulated = camera.state().device.id == sim_ids::CAMERA_ID;
        let mount = self
            .0
            .equipment
            .mount()
            .filter(|mount| mount.is_connected());
        let mut options = self.polar_options(&request, simulated)?;
        let drives_mount = !options.manual_mode || options.start.is_some();
        if drives_mount
            && request.slew_rate_deg_s.is_none()
            && let Some(caps) = mount.as_ref().and_then(|mount| mount.state().capabilities)
        {
            options.rate_deg_s = supported_rate(&caps.axis_rates, options.rate_deg_s);
        }
        if drives_mount {
            validate_mount(mount.as_ref(), &options)?;
        }
        let automatic = request
            .automatic
            .unwrap_or_else(|| self.0.profiles.active().settings.polar_adjuster.automatic);
        // Permission from now on: a stop during the measurements keeps the motors out as well.
        let motors = automatic
            .then(|| self.polar_adjuster().permission())
            .flatten();
        if request.automatic == Some(true) && motors.is_none() {
            return Err(PolarServiceError::Refused(
                "polar-no-adjuster",
                "automatic adjustment requires a connected polar adjuster",
            ));
        }
        let mut resources = vec![
            ResourceId("camera"),
            ResourceId("platesolve"),
            ResourceId("guider"),
        ];
        if drives_mount {
            resources.push(ResourceId("mount"));
        }
        self.polar().start(options.method, |id, control| {
            self.run_job(
                POLAR_ALIGNMENT_KIND,
                resources,
                Preemption::Never,
                move |core, ctx| async move {
                    let latitude = options.site.latitude;
                    let motors = motors.map(|permission| {
                        core.polar_adjuster()
                            .motors(permission, ctx.id, id, latitude)
                    });
                    let devices = (mount.as_ref(), motors.as_deref());
                    core.run_polar(id, &ctx, &options, devices, &control, simulated)
                        .await
                },
            )
        })
    }

    /// The site the camera looks from.
    pub(super) fn polar_site(&self, simulated: bool) -> Result<Site, PolarServiceError> {
        Ok(if simulated {
            let sim = SimConfig::from_value(self.0.config.sim.as_ref().unwrap_or(&Value::Null))
                .map_err(|_| PolarServiceError::Invalid("invalid simulator configuration"))?;
            Site {
                latitude: Angle::from_deg(sim.site.latitude_deg),
                longitude: Angle::from_deg(sim.site.longitude_deg),
                elevation_m: sim.site.elevation_m,
            }
        } else {
            let profile = self.0.profiles.active();
            let site = &profile.settings.site;
            Site {
                latitude: Angle::from_deg(site.latitude_deg),
                longitude: Angle::from_deg(site.longitude_deg),
                elevation_m: site.elevation_m,
            }
        })
    }

    fn polar_options(
        &self,
        request: &PolarStartRequest,
        simulated: bool,
    ) -> Result<PaOptions, PolarServiceError> {
        let site = self.polar_site(simulated)?;
        let method = match request.method.unwrap_or_default() {
            PolarMethod::ThreePoint => PaMethod::ThreePoint,
            PolarMethod::Pole => PaMethod::Pole,
        };
        let turn = match method {
            PaMethod::ThreePoint => 30.0,
            PaMethod::Pole => 90.0,
        };
        let options = PaOptions {
            method,
            site,
            capture: PaCaptureParams {
                exposure: Duration::try_from_secs_f64(request.exposure_s.unwrap_or(2.0))
                    .map_err(|_| PolarServiceError::Invalid("invalid polar exposure duration"))?,
                binning: request.binning,
                gain: request.gain,
                offset: request.offset,
            },
            manual_mode: request.manual_mode,
            start: request.start.map(|start| Horizontal {
                alt: Angle::from_deg(start.altitude_deg),
                az: Angle::from_deg(start.azimuth_deg),
            }),
            rotation: Angle::from_deg(request.ra_step_deg.unwrap_or(turn)),
            rate_deg_s: request.slew_rate_deg_s.unwrap_or(2.0),
            correct_for_refraction: true,
            settle: Duration::from_secs(1),
            tolerance: Angle::from_arcmin(request.tolerance_arcmin.unwrap_or(1.0)),
            auto_finish: request.auto_finish.unwrap_or(false),
            required_consecutive: request.consecutive_below_tolerance.unwrap_or(3),
            wait_between: Duration::from_secs(1),
        };
        options.validate().map_err(|error| match error {
            PaError::Invalid(detail) => PolarServiceError::Invalid(detail),
            _ => PolarServiceError::Invalid("invalid polar options"),
        })?;
        Ok(options)
    }

    async fn run_polar(
        &self,
        id: Uuid,
        ctx: &JobCtx,
        options: &PaOptions,
        (mount, motors): (Option<&MountHandle>, Option<&dyn PaAdjuster>),
        control: &PaControl,
        simulated: bool,
    ) -> JobResult {
        let mut guard = SessionGuard {
            service: self.polar(),
            id,
            finished: false,
        };
        let io = SessionIo {
            core: self,
            job_id: ctx.id,
            simulated,
            site: options.site,
        };
        let mount = mount.map(SessionMount);
        let dut1 = |at| {
            if simulated {
                0.0
            } else {
                self.iers()
                    .and_then(|cache| cache.dut1(at))
                    .map_or(0.0, |dut1| dut1.seconds)
            }
        };
        let devices = PaDevices {
            camera: &io,
            solver: &io,
            mount: mount.as_ref().map(|mount| mount as &dyn PaMount),
            guider: Some(&io),
            weather: Some(&io),
            stars: Some(&io),
            adjuster: motors,
            dut1: &dut1,
        };
        let future = run(options, devices, control, |event| {
            if let PaEvent::Progress { status, fraction } = &event {
                ctx.progress(*fraction, Some(status));
            }
            self.polar().publish(id, self.clock().now(), event);
        });
        tokio::pin!(future);
        let result = tokio::select! {
            biased;
            () = ctx.token.cancelled() => {
                control.stop();
                future.await
            }
            result = &mut future => result,
        };
        let result = match result {
            Ok(outcome) => {
                let achieved = outcome.achieved;
                self.polar()
                    .finish(id, PolarEndReason::Completed, Some(outcome), None);
                Ok(json!({ "sessionId": id, "achieved": achieved }))
            }
            Err(error) if error.is_cancelled() => {
                self.polar()
                    .finish(id, PolarEndReason::Cancelled, None, None);
                Err(JobOutcome::Cancelled)
            }
            Err(error) => {
                let kind = match &error {
                    PaError::Invalid(_) => ErrorKind::InvalidArgument,
                    PaError::MountUnavailable => ErrorKind::NotConnected,
                    PaError::Device(error) => error.kind(),
                    PaError::Capture(error) => error.kind(),
                    _ => ErrorKind::Driver,
                };
                let message = error.to_string();
                let reason = match error {
                    PaError::Device(error) => error.reason,
                    _ => None,
                };
                let failure = PolarFailure {
                    message: message.clone(),
                    reason: reason.clone(),
                };
                self.polar()
                    .finish(id, PolarEndReason::Failed, None, Some(failure));
                let outcome = failed(kind, message);
                Err(match reason {
                    Some(reason) => outcome.with_reason(&reason.id, reason.args),
                    None => outcome,
                })
            }
        };
        guard.finished = true;
        result
    }
}

struct SessionGuard<'a> {
    service: &'a PolarService,
    id: Uuid,
    finished: bool,
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.service.finish(
                self.id,
                PolarEndReason::Failed,
                None,
                Some(PolarFailure {
                    message: "alignment job stopped unexpectedly".to_owned(),
                    reason: None,
                }),
            );
        }
    }
}

/// The rate closest to `preferred` that one of the mount's axis rate ranges allows.
/// Mounts that report no ranges keep `preferred`. Used when the client did not ask for a rate,
/// so a mount with a narrow range (the ASCOM Sky Simulator offers exactly 1.5 deg/s) works with
/// the defaults.
fn supported_rate(ranges: &[AxisRate], preferred: f64) -> f64 {
    ranges
        .iter()
        .filter(|range| range.min_deg_s <= range.max_deg_s && range.max_deg_s > 0.0)
        .map(|range| preferred.clamp(range.min_deg_s, range.max_deg_s))
        .min_by(|left, right| {
            (left - preferred)
                .abs()
                .total_cmp(&(right - preferred).abs())
        })
        .unwrap_or(preferred)
}

fn validate_mount(
    mount: Option<&MountHandle>,
    options: &PaOptions,
) -> Result<(), PolarServiceError> {
    let Some(state) = mount.map(|mount| mount.state()) else {
        return Err(PolarServiceError::Refused(
            "polar-no-mount",
            "automatic motion requires a connected mount",
        ));
    };
    if state
        .status
        .as_ref()
        .is_some_and(|status| status.at_park || status.slewing)
    {
        return Err(PolarServiceError::Refused(
            "polar-mount-not-ready",
            "the mount must be unparked and stationary",
        ));
    }
    let caps = state.capabilities.ok_or(PolarServiceError::Refused(
        "polar-no-mount",
        "mount capabilities are unavailable",
    ))?;
    if options.start.is_some() && !caps.can_slew_alt_az {
        return Err(PolarServiceError::Refused(
            "polar-no-start",
            "the mount cannot slew to a horizontal start position",
        ));
    }
    if !options.manual_mode {
        if !caps.can_move_primary_axis || caps.alignment_mode == AlignmentMode::AltAz {
            return Err(PolarServiceError::Refused(
                "polar-no-axis",
                "the mount cannot rotate its RA axis",
            ));
        }
        if !caps.axis_rates.is_empty()
            && !caps
                .axis_rates
                .iter()
                .any(|range| (range.min_deg_s..=range.max_deg_s).contains(&options.rate_deg_s))
        {
            return Err(PolarServiceError::Refused(
                "polar-axis-rate",
                "slewRateDegS is outside the RA axis rates the mount supports",
            ));
        }
    }
    Ok(())
}

pub(super) struct SessionIo<'a> {
    pub(super) core: &'a CoreHandle,
    pub(super) job_id: Uuid,
    pub(super) simulated: bool,
    pub(super) site: Site,
}

impl PaCamera for SessionIo<'_> {
    fn capture<'a>(
        &'a self,
        params: PaCaptureParams,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Arc<CapturedImage>, PaError>> {
        Box::pin(async move {
            let mut request = CaptureRequest::new(params.exposure, ImageType::Light);
            request.binning = params.binning;
            request.gain = params.gain;
            request.offset = params.offset;
            request.save = false;
            request.job_id = Some(self.job_id);
            Ok(self.core.0.imaging.capture(request, cancellation).await?)
        })
    }
}

impl PaSolver for SessionIo<'_> {
    fn solve<'a>(
        &'a self,
        image: &'a CapturedImage,
        hint: Option<SolveHint>,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, PaError>> {
        Box::pin(async move {
            let mut options = observatory_jobs::solve_options(&image.meta, image.frame.height);
            options.hint = hint;
            let mut solution = self
                .core
                .solve_frame_with_options(
                    image.frame.clone(),
                    image.meta.clone(),
                    Some(image.id()),
                    &options,
                    (self.job_id, cancellation),
                )
                .await
                .map_err(|error| match error {
                    PlateSolveError::Solve(error) => PaError::Solve(error),
                    _ => PaError::Invalid("the alignment solver is unavailable"),
                })?;
            if self.simulated && solution.backend == Backend::Simulator {
                // The simulator's true pointing is geometric. Supply a catalogue direction
                // so the workflow's stellar aberration restores that same apparent pointing.
                let at = image
                    .meta
                    .image
                    .exposure_mid
                    .unwrap_or(image.frame.exposure_start);
                // Next to the pole the shift also turns the direction of north.
                let geometry = &mut solution.geometry;
                let above = along(
                    geometry.center,
                    geometry.position_angle,
                    Angle::from_deg(0.1),
                );
                let [center, above] =
                    [geometry.center, above].map(|sky| apparent_to_catalog(sky, &self.site, at));
                geometry.center = center;
                geometry.position_angle = bearing(center, above);
            }
            Ok(solution)
        })
    }
}

struct SessionMount<'a>(&'a MountHandle);

impl PaMount for SessionMount<'_> {
    fn snapshot(&self) -> PaMountSnapshot {
        let state = self.0.state();
        PaMountSnapshot {
            connected: state.connected,
            slewing: state.status.as_ref().is_some_and(|status| status.slewing),
            pointing: state.status.and_then(|status| status.pointing()),
        }
    }

    fn rotate_ra_axis<'a>(
        &'a self,
        delta: Angle,
        rate_deg_s: f64,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(PaError::Cancelled);
            }
            let duration = Duration::try_from_secs_f64(delta.deg().abs() / rate_deg_s)
                .map_err(|_| PaError::Invalid("invalid RA rotation duration"))?;
            if Instant::now().checked_add(duration).is_none() {
                return Err(PaError::Invalid("RA rotation duration is too long"));
            }
            self.0
                .move_axis(MountAxis::Primary, delta.deg().signum() * rate_deg_s)
                .await?;
            let cancelled = tokio::select! {
                biased;
                () = cancellation.cancelled() => true,
                () = tokio::time::sleep(duration) => false,
            };
            self.0.move_axis(MountAxis::Primary, 0.0).await?;
            if cancelled {
                Err(PaError::Cancelled)
            } else {
                Ok(())
            }
        })
    }

    fn slew_to_alt_az<'a>(
        &'a self,
        position: Horizontal,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async move { Ok(self.0.slew_alt_az(position, cancellation).await?) })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Err(error) = self.0.stop().await {
                tracing::warn!(%error, "polar alignment could not stop mount motion");
            }
        })
    }
}

impl PaGuider for SessionIo<'_> {
    fn stop_guiding<'a>(
        &'a self,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(PaError::Cancelled);
            }
            if self.core.0.guider.active().is_some() {
                self.core
                    .0
                    .guider
                    .stop()
                    .await
                    .map_err(|error| guider_error(&error))?;
            }
            Ok(())
        })
    }
}

impl PaWeather for SessionIo<'_> {
    fn refraction(&self) -> Option<RefractionParameters> {
        if self.simulated {
            return Some(RefractionParameters::VACUUM);
        }
        let state = self.core.0.equipment.weather()?.state();
        let status = state.connected.then_some(state.status)??;
        let value = |sensor| {
            status
                .readings
                .iter()
                .find(|reading| reading.sensor == sensor)
                .and_then(|reading| reading.value)
        };
        Some(RefractionParameters::from_weather(
            value(WeatherSensor::Pressure),
            value(WeatherSensor::Temperature),
            value(WeatherSensor::Humidity),
            0.574,
        ))
    }
}

impl PaStars for SessionIo<'_> {
    fn closest_star<'a>(
        &'a self,
        image: &'a CapturedImage,
        near: (f64, f64),
    ) -> BoxFuture<'a, Option<(f64, f64)>> {
        let frame = image.frame.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                ferrosky_image::stars::detect_frame(&frame)
                    .ok()?
                    .stars
                    .into_iter()
                    .map(|star| (star.x, star.y))
                    .map(|point| (point, (point.0 - near.0).hypot(point.1 - near.1)))
                    .filter(|(_, distance)| *distance <= 30.0)
                    .min_by(|(_, lhs), (_, rhs)| lhs.total_cmp(rhs))
                    .map(|(point, _)| point)
            })
            .await
            .ok()
            .flatten()
        })
    }
}

#[cfg(test)]
mod rate_tests {
    use super::{AxisRate, supported_rate};

    fn range(min_deg_s: f64, max_deg_s: f64) -> AxisRate {
        AxisRate {
            min_deg_s,
            max_deg_s,
        }
    }

    #[test]
    fn default_rate_moves_into_the_nearest_supported_range() {
        // ASCOM Sky Simulator: a single fixed rate.
        assert!((supported_rate(&[range(1.5, 1.5)], 2.0) - 1.5).abs() < f64::EPSILON);
        assert!((supported_rate(&[range(0.0, 1.0), range(3.0, 4.0)], 2.0) - 1.0).abs() < 1e-12);
        assert!((supported_rate(&[range(0.5, 8.0)], 2.0) - 2.0).abs() < f64::EPSILON);
        assert!((supported_rate(&[], 2.0) - 2.0).abs() < f64::EPSILON);
        assert!((supported_rate(&[range(0.0, 0.0)], 2.0) - 2.0).abs() < f64::EPSILON);
    }
}
