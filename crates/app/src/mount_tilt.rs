// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Measures how an alt-azimuth mount leans and makes up for it in gotos and tracking.

// Split-out part of `core.rs`: it shares the parent module's imports and private helpers.
use super::observatory_jobs::{camera_resource, solve_options};
#[allow(clippy::wildcard_imports)]
use super::*;
use ferrosky_astrometry::Astrometry;
use ferrosky_astrometry::coords_atlas::{HorizonPoint, horizon_altitude_at_azimuth};
use ferrosky_astrometry::tilt::{MIN_SAMPLES, MountTilt, TiltError, TiltFit, TiltSample};
use ferrosky_core::coords::{Horizontal, Site};
use ferrosky_equipment::{
    AlignmentMode, GuideDirection, MountHandle, MountStatus, PointingModel, TrackingMode,
};
use ferrosky_profile::settings::MountType;
use ferrosky_proto::mount_tilt::{MountTiltDto, MountTiltState, MountTiltTracking};
use std::sync::{Mutex, PoisonError, Weak};

/// Fields measured when the request names no number.
pub const DEFAULT_TILT_POINTS: u8 = 4;
/// Azimuth covered when the request names no end.
const DEFAULT_SPAN_DEG: f64 = 120.0;
/// Altitudes of the fields in turn. Far apart, but clear of the zenith, where the azimuth of a
/// small error runs away, and of the haze.
const ALTITUDES_DEG: [f64; 2] = [35.0, 62.0];
/// Distance kept from the horizon of the site.
const ABOVE_HORIZON_DEG: f64 = 8.0;
const HIGHEST_DEG: f64 = 75.0;
/// Search radius: before the measurement the mount may point several degrees off.
const HINT_RADIUS_DEG: f64 = 15.0;
/// A lean that is not known better than this is useless.
const WORST_UNCERTAINTY_DEG: f64 = 0.75;
/// Pause after a slew.
const SETTLE: Duration = Duration::from_secs(1);

/// Interval of the drift correction.
const TICK: Duration = Duration::from_secs(1);
/// A rate is written again when it changed by this much, in arcseconds per second.
const RATE_STEP: f64 = 0.01;
/// And at least this often: a mount may forget it.
const RATE_AGE: Duration = Duration::from_secs(30);
/// Sidereal rate in arcseconds per second.
const SIDEREAL: f64 = 15.041_07;
/// Guide rate of a mount that does not tell it.
const USUAL_GUIDE_RATE: f64 = 0.5;
/// Shortest pulse worth sending.
const SHORTEST_PULSE_S: f64 = 0.03;
/// Share of the time an axis may spend in pulses.
const MOST_PULSE_SHARE: f64 = 0.8;

/// Parameters of a measurement.
#[derive(Clone, Debug)]
pub struct TiltOptions {
    /// Exposure settings for each field.
    pub capture: CaptureRequest,
    /// Number of fields.
    pub points: u8,
    /// First azimuth in degrees.
    pub from_deg: Option<f64>,
    /// Last azimuth in degrees.
    pub to_deg: Option<f64>,
    /// Use the result afterwards.
    pub compensate: bool,
}

struct Measured {
    fit: TiltFit,
    site: Site,
    points: u8,
    at: Timestamp,
}

#[derive(Default)]
struct Shared {
    measured: Option<Measured>,
    compensate: bool,
    /// The model that the mount actor holds. The actor drops it when the connection ends.
    model: Weak<AtSite>,
    tracking: MountTiltTracking,
    drift: Option<f64>,
}

/// The tilt of the connected mount.
#[derive(Default)]
pub(super) struct TiltService(Mutex<Shared>);

impl TiltService {
    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The model at one site, for the mount actor. Syncs change its zero points.
struct AtSite {
    tilt: Mutex<MountTilt>,
    site: Site,
}

impl AtSite {
    fn tilt(&self) -> MountTilt {
        *self.tilt.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change(
        &self,
        positions: [Equatorial; 2],
        now: Timestamp,
        change: impl Fn(MountTilt, [Horizontal; 2]) -> MountTilt,
    ) {
        let sky = Astrometry::new(now, 0.0);
        let directions = positions.map(|position| sky.to_horizontal(position, &self.site));
        let mut tilt = self.tilt.lock().unwrap_or_else(PoisonError::into_inner);
        *tilt = change(*tilt, directions);
    }
}

impl PointingModel for AtSite {
    fn to_sky(&self, position: Equatorial, now: Timestamp) -> Equatorial {
        self.tilt().equatorial_to_sky(position, &self.site, now)
    }
    fn to_mount(&self, position: Equatorial, now: Timestamp) -> Equatorial {
        self.tilt().equatorial_to_mount(position, &self.site, now)
    }
    fn sync(&self, reported: Equatorial, sky: Equatorial, now: Timestamp) {
        self.change([reported, sky], now, |tilt, [reported, sky]| {
            tilt.synced(reported, sky)
        });
    }
    fn mount_synced(&self, before: Equatorial, after: Equatorial, now: Timestamp) {
        self.change([before, after], now, |tilt, [before, after]| {
            tilt.after_mount_sync(before, after)
        });
    }
}

impl CoreHandle {
    /// Whether the connected mount moves in altitude and azimuth.
    fn tilt_applies(&self) -> bool {
        match self.profiles().active().settings.telescope.mount_type {
            MountType::AltAzimuth => true,
            MountType::Equatorial => false,
            MountType::AsReported => self.tilt_mount().is_some_and(|mount| {
                mount
                    .state()
                    .capabilities
                    .is_some_and(|caps| caps.alignment_mode == AlignmentMode::AltAz)
            }),
        }
    }

    fn tilt_mount(&self) -> Option<MountHandle> {
        self.equipment()
            .mount()
            .filter(|mount| mount.is_connected())
    }

    /// The tilt of the mount and what is done about it.
    #[must_use]
    pub fn mount_tilt(&self) -> MountTiltState {
        let applies = self.tilt_mount().is_some() && self.tilt_applies();
        let shared = self.0.tilt.lock();
        MountTiltState {
            applies,
            measured: shared.measured.as_ref().map(measured_dto),
            compensate: shared.compensate,
            tracking: shared.tracking,
            drift_arcsec_per_s: shared.drift,
        }
    }

    /// Whether gotos are corrected, so that the mount takes no sync.
    #[must_use]
    pub fn mount_tilt_active(&self) -> bool {
        self.0.tilt.lock().compensate
    }

    /// Switch the correction on or off. Returns false when nothing is measured.
    ///
    /// # Errors
    /// The mount refuses to end its rate.
    pub async fn set_mount_tilt_compensation(&self, on: bool) -> DeviceResult<bool> {
        let Some(mount) = self.tilt_mount() else {
            return Err(DeviceError::not_connected());
        };
        let model = {
            let shared = self.0.tilt.lock();
            shared.model.upgrade()
        };
        let Some(model) = model else {
            return Ok(false);
        };
        let result = mount.set_pointing_model(Some(model), on).await;
        {
            let mut shared = self.0.tilt.lock();
            shared.compensate = on;
            if !on {
                shared.tracking = MountTiltTracking::Off;
            }
        }
        result.map(|()| true)
    }

    /// Forget the measurement and stop the correction.
    ///
    /// # Errors
    /// The mount refuses to end its rate.
    pub async fn clear_mount_tilt(&self) -> DeviceResult<()> {
        let result = match self.tilt_mount() {
            Some(mount) => mount.set_pointing_model(None, false).await,
            None => Ok(()),
        };
        *self.0.tilt.lock() = Shared::default();
        result
    }

    /// Measure the tilt from several solved fields.
    ///
    /// # Errors
    /// No plate solver, or another job holds the camera, solver or mount.
    pub fn mount_tilt_job(&self, options: TiltOptions) -> Result<JobSnapshot, PlateSolveError> {
        if self.platesolver().is_none() {
            return Err(PlateSolveError::Disabled);
        }
        let resources = vec![
            ResourceId("platesolve"),
            ResourceId("mount"),
            camera_resource(options.capture.camera),
        ];
        Ok(self.run_job(
            "observatory.mount-tilt",
            resources,
            Preemption::Never,
            move |core, ctx| async move { core.measure_tilt(options, &ctx).await },
        )?)
    }

    async fn measure_tilt(&self, options: TiltOptions, ctx: &JobCtx) -> JobResult {
        let mount = self.tilt_mount().ok_or_else(|| not_connected("mount"))?;
        if !self.tilt_applies() {
            return Err(failed(
                ErrorKind::Conflict,
                "the tilt is only measured for an alt-azimuth mount",
            )
            .with_reason("mount-tilt-equatorial", []));
        }
        let was_on = self.mount_tilt_active();
        if was_on {
            dev(self.set_mount_tilt_compensation(false).await)?;
        }
        let result = self.tilt_from_fields(&mount, &options, ctx).await;
        let measured = match result {
            Ok(measured) => measured,
            Err(outcome) => {
                if was_on && let Err(error) = self.set_mount_tilt_compensation(true).await {
                    tracing::warn!(%error, "the earlier tilt correction could not be resumed");
                }
                return Err(outcome);
            }
        };
        tracing::info!(
            lean_deg = measured.fit.tilt.lean().deg(),
            low_side_deg = measured.fit.tilt.low_side().deg(),
            residual_arcsec = measured.fit.residual.arcsec(),
            points = measured.points,
            "tilt of the mount measured"
        );
        let model = Arc::new(AtSite {
            tilt: Mutex::new(measured.fit.tilt),
            site: measured.site,
        });
        *self.0.tilt.lock() = Shared {
            measured: Some(measured),
            compensate: options.compensate,
            model: Arc::downgrade(&model),
            ..Shared::default()
        };
        dev(mount
            .set_pointing_model(Some(model), options.compensate)
            .await)?;
        serde_json::to_value(self.mount_tilt())
            .map_err(|error| failed(ErrorKind::Internal, error.to_string()))
    }

    async fn tilt_from_fields(
        &self,
        mount: &MountHandle,
        options: &TiltOptions,
        ctx: &JobCtx,
    ) -> Result<Measured, JobOutcome> {
        let settings = self.profiles().active();
        let site = &settings.settings.site;
        let place = Site {
            latitude: Angle::from_deg(site.latitude_deg),
            longitude: Angle::from_deg(site.longitude_deg),
            elevation_m: site.elevation_m,
        };
        let mut horizon: Vec<HorizonPoint> = site
            .horizon
            .iter()
            .map(|point| HorizonPoint {
                azimuth_deg: point.azimuth_deg,
                altitude_deg: point.altitude_deg,
            })
            .collect();
        horizon.sort_by(|a, b| a.azimuth_deg.total_cmp(&b.azimuth_deg));
        let here = mount
            .state()
            .status
            .and_then(|status| status.pointing())
            .map(|position| self.sky_now().to_horizontal(position, &place).az.deg());
        let fields = fields(options, here, &horizon);
        if fields.len() < MIN_SAMPLES {
            return Err(failed(
                ErrorKind::InvalidArgument,
                "too few directions are clear of the horizon of the site",
            )
            .with_reason("mount-tilt-horizon", []));
        }
        let count = fields.len();
        let mut samples = Vec::new();
        for (index, field) in fields.into_iter().enumerate() {
            #[allow(clippy::cast_precision_loss)] // At most eight fields.
            ctx.progress(
                Some(index as f64 / count as f64),
                Some(&format!("Measuring field {} of {count}", index + 1)),
            );
            let sky = self.sky_now();
            let target = sky.transform(sky.from_horizontal(field, &place), Epoch::J2000);
            dev(mount.slew(target, &ctx.token).await)?;
            // A field that does not solve is taken once more, then left out.
            for _ in 0..2 {
                tokio::select! {
                    () = tokio::time::sleep(SETTLE) => {}
                    () = ctx.token.cancelled() => return Err(JobOutcome::Cancelled),
                }
                match self.tilt_sample(options, &place, ctx).await {
                    Ok(sample) => {
                        samples.push(sample);
                        break;
                    }
                    Err(JobOutcome::Failed {
                        kind: ErrorKind::NotFound | ErrorKind::Timeout | ErrorKind::Driver,
                        message,
                        ..
                    }) => {
                        tracing::warn!(field = index + 1, %message, "the field was not solved");
                    }
                    Err(outcome) => return Err(outcome),
                }
            }
        }
        let fit = MountTilt::fit(&samples).map_err(|error| {
            let solved = ("solved".to_owned(), samples.len().to_string());
            let outcome = failed(ErrorKind::NotFound, error.to_string());
            match error {
                TiltError::TooFew => outcome.with_reason("mount-tilt-too-few", [solved]),
                TiltError::TooClose => outcome.with_reason("mount-tilt-too-close", [solved]),
                TiltError::NoFit => outcome.with_reason("mount-tilt-no-fit", [solved]),
            }
        })?;
        if fit.uncertainty.deg() > WORST_UNCERTAINTY_DEG {
            return Err(failed(
                ErrorKind::NotFound,
                format!(
                    "the lean is only known to {:.1} degrees",
                    fit.uncertainty.deg()
                ),
            )
            .with_reason("mount-tilt-too-close", []));
        }
        Ok(Measured {
            fit,
            site: place,
            points: u8::try_from(samples.len()).unwrap_or(u8::MAX),
            at: self.clock().now(),
        })
    }

    fn sky_now(&self) -> Astrometry {
        Astrometry::new(self.clock().now(), 0.0)
    }

    async fn tilt_sample(
        &self,
        options: &TiltOptions,
        site: &Site,
        ctx: &JobCtx,
    ) -> Result<TiltSample, JobOutcome> {
        let mut request = options.capture.clone();
        request.save = false;
        request.filter = None;
        request.image_type = ferrosky_core::meta::ImageType::Snapshot;
        request.job_id = Some(ctx.id);
        let image = self
            .imaging()
            .capture(request, &ctx.token)
            .await
            .map_err(|error| failed(error.kind(), error.to_string()))?;
        let reported = image
            .meta
            .telescope
            .coordinates
            .filter(|position| position.epoch == Epoch::J2000 && position.ra.deg().is_finite())
            .ok_or_else(|| {
                failed(ErrorKind::Conflict, "the mount does not tell its position")
                    .with_reason("mount-tilt-no-position", [])
            })?;
        let time = image
            .meta
            .image
            .exposure_mid
            .unwrap_or_else(|| self.clock().now());
        let mut solving = solve_options(&image.meta, image.frame.height);
        if let Some(hint) = &mut solving.hint {
            hint.radius = Angle::from_deg(HINT_RADIUS_DEG);
        }
        let solution = self
            .solve_frame_with_options(
                image.frame.clone(),
                image.meta.clone(),
                Some(image.id()),
                &solving,
                (ctx.id, &ctx.token),
            )
            .await
            .map_err(PlateSolveError::into_job_outcome)?;
        let sky = Astrometry::new(time, 0.0);
        Ok(TiltSample {
            reported: sky.to_horizontal(reported, site),
            sky: sky.to_horizontal(solution.geometry.center, site),
        })
    }

    /// Follow the drift that the measured tilt predicts, until the daemon stops.
    pub(super) fn spawn_tilt_correction(&self) {
        let inner = Arc::downgrade(&self.0);
        let shutdown = self.shutdown_token();
        tokio::spawn(async move {
            let mut ticks = tokio::time::interval(TICK);
            ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut follower = Follower::default();
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => return,
                    _ = ticks.tick() => {}
                }
                let Some(core) = inner.upgrade().map(CoreHandle) else {
                    return;
                };
                follower.step(&core, &shutdown).await;
            }
        });
    }
}

/// Directions to measure: from left to right, low and high in turn.
fn fields(options: &TiltOptions, here: Option<f64>, horizon: &[HorizonPoint]) -> Vec<Horizontal> {
    let from = options
        .from_deg
        .unwrap_or_else(|| here.unwrap_or(180.0) - DEFAULT_SPAN_DEG / 2.0);
    let span = match options.to_deg {
        Some(to) if (to - from).abs() >= 360.0 => 360.0,
        Some(to) => (to - from).rem_euclid(360.0),
        None => DEFAULT_SPAN_DEG,
    };
    let last = f64::from(options.points.max(2) - 1);
    // A full circle would measure its first direction twice.
    let step = if span >= 330.0 {
        span / (last + 1.0)
    } else {
        span / last
    };
    (0..options.points)
        .filter_map(|index| {
            let azimuth = (from + step * f64::from(index)).rem_euclid(360.0);
            let lowest = horizon_altitude_at_azimuth(horizon, azimuth, 0.0) + ABOVE_HORIZON_DEG;
            let altitude = ALTITUDES_DEG[usize::from(index % 2 == 1)].max(lowest);
            (altitude <= HIGHEST_DEG).then(|| Horizontal {
                alt: Angle::from_deg(altitude),
                az: Angle::from_deg(azimuth),
            })
        })
        .collect()
}

fn measured_dto(measured: &Measured) -> MountTiltDto {
    let [azimuth, altitude] = measured.fit.tilt.offsets();
    MountTiltDto {
        lean_deg: measured.fit.tilt.lean().deg(),
        low_side_azimuth_deg: measured.fit.tilt.low_side().deg(),
        uncertainty_deg: measured.fit.uncertainty.deg(),
        residual_arcsec: measured.fit.residual.arcsec(),
        azimuth_offset_deg: azimuth.wrap_pm180().deg(),
        altitude_offset_deg: altitude.deg(),
        points: measured.points,
        measured_at: measured.at.into(),
    }
}

/// One axis driven by pulses.
#[derive(Default)]
struct Axis {
    /// Movement still owed, arcseconds of the coordinate.
    owed: f64,
    /// Movement asked for by pulses since the mount was left alone.
    sent: f64,
}

impl Axis {
    /// The pulse for what is owed: seconds, positive for an increasing coordinate.
    fn pulse(&mut self, answer: f64, rate: f64) -> Option<f64> {
        let seconds = self.owed / (rate * answer);
        let limited = seconds.clamp(-MOST_PULSE_SHARE / 2.0, MOST_PULSE_SHARE / 2.0);
        (limited.abs() >= SHORTEST_PULSE_S).then(|| {
            self.owed -= limited * rate * answer;
            self.sent += limited * rate;
            limited
        })
    }
}

/// Share of the asked movement that the mount reports, when it reports pulses at all.
fn answer(moved: f64, sent: f64) -> f64 {
    let share = moved / sent;
    if sent.abs() < 5.0 || !(0.3..=3.0).contains(&share) {
        1.0
    } else {
        share
    }
}

/// Keeps the mount on its target.
#[derive(Default)]
struct Follower {
    rate: Option<([f64; 2], Instant)>,
    last: Option<Instant>,
    axes: [Axis; 2],
    start: Option<Equatorial>,
}

impl Follower {
    fn rest(&mut self) {
        *self = Self::default();
    }

    async fn step(&mut self, core: &CoreHandle, shutdown: &CancellationToken) {
        let mount = core.tilt_mount();
        let model = {
            let mut shared = core.0.tilt.lock();
            let model = shared.model.upgrade();
            if model.is_none() && shared.measured.is_some() {
                // The connection ended: the mount may stand elsewhere at the next one.
                *shared = Shared::default();
            }
            model
        };
        let Some(model) = model else {
            return self.rest();
        };
        let Some((mount, status)) = mount.and_then(|m| m.state().status.map(|s| (m, s))) else {
            return self.rest();
        };
        let drift = status.pointing().map(|position| {
            let now = core.clock().now();
            // While the correction is off the status shows what the mount believes.
            let sky = if core.mount_tilt_active() {
                position
            } else {
                model.to_sky(position, now)
            };
            (sky, model.tilt().rates(sky, &model.site, now))
        });
        let tracking = if core.mount_tilt_active() {
            match self.follow(core, &mount, &status, drift, shutdown).await {
                Ok(tracking) => tracking,
                Err(error) => {
                    tracing::debug!(%error, "the drift correction failed");
                    self.rest();
                    MountTiltTracking::Waiting
                }
            }
        } else {
            self.rest();
            MountTiltTracking::Off
        };
        let mut shared = core.0.tilt.lock();
        shared.drift = drift.map(|(at, [ra, dec])| (ra * at.dec.rad().cos()).hypot(dec));
        shared.tracking = if shared.compensate {
            tracking
        } else {
            MountTiltTracking::Off
        };
    }

    async fn follow(
        &mut self,
        core: &CoreHandle,
        mount: &MountHandle,
        status: &MountStatus,
        drift: Option<(Equatorial, [f64; 2])>,
        shutdown: &CancellationToken,
    ) -> DeviceResult<MountTiltTracking> {
        let caps = mount.state().capabilities;
        let rates = caps.as_ref().is_some_and(|c| c.can_set_tracking_offset);
        let guider = core.guider().status().state;
        if guider.is_guiding() || guider == GuiderState::Calibrating {
            if self.rate.take().is_some() {
                mount.set_drift_rate(0.0, 0.0).await?;
            }
            self.rest();
            return Ok(MountTiltTracking::Guiding);
        }
        let ready = status.tracking
            && status.tracking_mode == TrackingMode::Sidereal
            && !status.slewing
            && !status.at_park;
        let Some((_, rate)) = drift.filter(|_| ready) else {
            self.rest();
            return Ok(if rates || caps.is_some_and(|c| c.can_pulse_guide) {
                MountTiltTracking::Waiting
            } else {
                MountTiltTracking::GotoOnly
            });
        };
        if rates {
            let due = self.rate.is_none_or(|(sent, at)| {
                at.elapsed() >= RATE_AGE
                    || sent
                        .iter()
                        .zip(rate)
                        .any(|(sent, now)| (sent - now).abs() > RATE_STEP)
            });
            if due {
                mount.set_drift_rate(rate[0], rate[1]).await?;
                self.rate = Some((rate, Instant::now()));
            }
            return Ok(MountTiltTracking::Rate);
        }
        if !caps.is_some_and(|c| c.can_pulse_guide) {
            return Ok(MountTiltTracking::GotoOnly);
        }
        self.pulses(mount, status, rate, shutdown).await
    }

    async fn pulses(
        &mut self,
        mount: &MountHandle,
        status: &MountStatus,
        rate: [f64; 2],
        shutdown: &CancellationToken,
    ) -> DeviceResult<MountTiltTracking> {
        let now = Instant::now();
        let elapsed = self
            .last
            .replace(now)
            .map_or(0.0, |last| (now - last).as_secs_f64().min(10.0));
        let start = *self.start.get_or_insert(status.coordinates);
        let moved = [
            (status.coordinates.ra - start.ra).wrap_pm180().arcsec(),
            (status.coordinates.dec - start.dec).arcsec(),
        ];
        if (0..2).any(|axis| (moved[axis] - self.axes[axis].sent).abs() > 900.0) {
            // Somebody moved the mount: begin anew where it is.
            self.rest();
            return Ok(MountTiltTracking::Waiting);
        }
        let guide = [
            status.guide_rate_ra_sidereal,
            status.guide_rate_dec_sidereal,
        ]
        .map(|rate| rate.filter(|r| *r > 0.01).unwrap_or(USUAL_GUIDE_RATE) * SIDEREAL);
        let mut too_fast = false;
        for axis in 0..2 {
            let answer = answer(moved[axis], self.axes[axis].sent);
            self.axes[axis].owed += rate[axis] * elapsed;
            too_fast |= rate[axis].abs() > guide[axis] * answer * MOST_PULSE_SHARE / 2.0;
            let Some(seconds) = self.axes[axis].pulse(answer, guide[axis]) else {
                continue;
            };
            let direction = match (axis, seconds > 0.0) {
                (0, true) => GuideDirection::East,
                (0, false) => GuideDirection::West,
                (_, true) => GuideDirection::North,
                (_, false) => GuideDirection::South,
            };
            mount
                .pulse_guide(direction, Duration::from_secs_f64(seconds.abs()), shutdown)
                .await?;
        }
        if too_fast {
            for axis in &mut self.axes {
                axis.owed = 0.0;
            }
            return Ok(MountTiltTracking::TooFast);
        }
        Ok(MountTiltTracking::Pulses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(points: u8, from: Option<f64>, to: Option<f64>) -> TiltOptions {
        TiltOptions {
            capture: CaptureRequest::default(),
            points,
            from_deg: from,
            to_deg: to,
            compensate: true,
        }
    }

    #[test]
    fn fields_stay_in_the_window_and_above_the_horizon() {
        let found = fields(&options(4, Some(110.0), Some(230.0)), None, &[]);
        let azimuths: Vec<f64> = found.iter().map(|f| f.az.deg().round()).collect();
        assert_eq!(azimuths, [110.0, 150.0, 190.0, 230.0]);
        assert!((found[0].alt.deg() - 35.0).abs() < 1e-9);
        assert!((found[1].alt.deg() - 62.0).abs() < 1e-9);
        // Through north, and a wall in the west that hides one of the fields.
        let wall = [(0.0, 5.0), (300.0, 5.0), (320.0, 72.0), (340.0, 5.0)].map(
            |(azimuth_deg, altitude_deg)| HorizonPoint {
                azimuth_deg,
                altitude_deg,
            },
        );
        let found = fields(&options(4, Some(320.0), Some(80.0)), None, &wall);
        let azimuths: Vec<f64> = found.iter().map(|f| f.az.deg().round()).collect();
        assert_eq!(azimuths, [0.0, 40.0, 80.0]);
        // Around where the mount points, and a full circle without a double field.
        let found = fields(&options(3, None, None), Some(180.0), &[]);
        assert!(
            (found[0].az.deg() - 120.0).abs() < 1e-9 && (found[2].az.deg() - 240.0).abs() < 1e-9
        );
        let found = fields(&options(4, Some(0.0), Some(360.0)), None, &[]);
        assert!((found[3].az.deg() - 270.0).abs() < 1e-9);
    }

    #[test]
    fn pulses_add_up_to_the_drift() {
        let mut axis = Axis::default();
        let mut seconds = 0.0;
        for _ in 0..100 {
            axis.owed += 0.2;
            seconds += axis.pulse(1.0, 7.5).unwrap_or(0.0);
        }
        assert!((seconds * 7.5 - 20.0).abs() < 0.25, "{seconds}");
        // A mount that moves half as far gets twice as long a pulse; one that reports nothing
        // is believed.
        assert!((answer(5.0, 10.0) - 0.5).abs() < 1e-9);
        assert!((answer(0.0, 10.0) - 1.0).abs() < 1e-9);
        assert!((answer(1.0, 2.0) - 1.0).abs() < 1e-9);
    }
}
