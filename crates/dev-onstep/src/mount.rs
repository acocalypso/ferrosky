// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyTelescope/OnStepXTelescope.cs

//! The mount driver.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use ferrosky_astrometry::{hour_angle, time_to_meridian, transform};
use ferrosky_core::clock::Clock;
use ferrosky_core::coords::{Epoch, Equatorial, PierSide, Site};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    AlignmentMode, AxisRate, DeviceProperty, DeviceThread, EquatorialSystem, GuideDirection,
    MountAxis, MountCaps, MountDriver, MountStatus, MountStopper, PropertyType,
    SIDEREAL_SECONDS_PER_SECOND, TrackingMode, TrackingOffset,
};
use futures::FutureExt;
use jiff::Timestamp;
use parking_lot::Mutex;
use serde_json::{Map, Value, json};
use tokio::time::{Instant as TokioInstant, sleep, sleep_until};

use crate::device::{self, Device, MAX_PULSE_MS, PreferredPierSide, SIDEREAL_MOVE_RATES};
use crate::error::{GotoError, OnStepError, parked};
use crate::motion::{CoordinateMotion, Goal, Motion, Phase, Reading, Timing, Watch};
use crate::port::Address;
use crate::status::{Compensation, GeneralError, ParkState, Status};
use crate::transport::Transport;

/// Sidereal rate in degrees per second.
const SIDEREAL_DEG_S: f64 = 15.041_068_6 / 3600.0;
/// Consecutive unreadable states before the connection counts as lost.
const MAX_STATE_FAILURES: u32 = 3;
/// Added to the estimated end of a pulse, so that the first check usually confirms it.
const PULSE_END_MARGIN: Duration = Duration::from_millis(15);
/// How often the controller is asked whether a pulse still runs.
const PULSE_CHECK: Duration = Duration::from_millis(15);
/// A pulse still reported this long after its estimated end counts as over.
const PULSE_END_TIMEOUT: Duration = Duration::from_secs(1);
/// How old a status may be to refuse a pulse on it; a fresh one would delay the pulse.
const PULSE_STATUS_AGE: Duration = Duration::from_secs(5);
/// Clock and site are read again this often while nothing moves or guides: a controller that
/// was switched off and on behind a live connection has forgotten them.
const SETUP_AGE: Duration = Duration::from_mins(1);
/// What the controller already holds within this is not written to its memory again.
const SITE_TOLERANCE_DEG: f64 = 1.0 / 3600.0;
const ELEVATION_TOLERANCE_M: f64 = 0.1;
const CONNECT_ATTEMPTS: u32 = 3;

const HORIZON_LIMIT: &str = "horizonLimitDeg";
const OVERHEAD_LIMIT: &str = "overheadLimitDeg";
const MERIDIAN_LIMIT_EAST: &str = "meridianLimitEastDeg";
const MERIDIAN_LIMIT_WEST: &str = "meridianLimitWestDeg";
const PREFERRED_PIER_SIDE: &str = "preferredPierSide";

/// An open controller. Two threads share it, so that stops and pulses overtake a command that
/// waits for its reply.
struct Link {
    device: Arc<Device>,
    commands: DeviceThread<Arc<Device>>,
    urgent: DeviceThread<Arc<Device>>,
}

/// What rarely changes.
#[derive(Clone, Debug, Default)]
struct Setup {
    /// Latitude and longitude.
    site: Option<(f64, f64)>,
    elevation: Option<f64>,
    /// The controller's clock when it was read.
    clock: Option<(Timestamp, Instant)>,
    /// Rate offsets per sidereal second; `None` from a controller without them.
    offsets: Option<(f64, f64)>,
}

/// A manual move this driver started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ManualMove {
    direction: GuideDirection,
    rate: usize,
}

/// An `OnStepX` mount on a serial port or a TCP connection.
pub struct OnStepMount {
    address: Address,
    clock: Arc<dyn Clock>,
    timing: Timing,
    link: Option<Link>,
    /// The open controller for [`MountDriver::stopper`]; outlives connections.
    open_device: Arc<Mutex<Weak<Device>>>,
    lost: bool,
    setup: Setup,
    setup_read_at: Instant,
    pulse_rate: Option<f64>,
    slew_speed: Option<f64>,
    alignment: AlignmentMode,
    /// What a lunar, solar or King rate turned off.
    compensation: Option<Compensation>,
    last: Option<Reading>,
    last_status: Option<(Status, Instant)>,
    failures: Option<(u32, Instant)>,
    reported_error: GeneralError,
    coordinates: CoordinateMotion,
    motion: Option<Motion>,
    moves: [Option<ManualMove>; 2],
    moved_at: Instant,
    tracking_since: Option<Instant>,
    pulsed_at: Option<Instant>,
}

impl OnStepMount {
    /// A driver for the controller at `address`, not yet connected.
    #[must_use]
    pub fn new(address: Address, clock: Arc<dyn Clock>) -> Self {
        Self::with_timing(address, clock, Timing::default())
    }

    pub(crate) fn with_timing(address: Address, clock: Arc<dyn Clock>, timing: Timing) -> Self {
        let now = Instant::now();
        Self {
            address,
            clock,
            timing,
            link: None,
            open_device: Arc::default(),
            lost: false,
            setup: Setup::default(),
            setup_read_at: now,
            pulse_rate: None,
            slew_speed: None,
            alignment: AlignmentMode::GermanPolar,
            compensation: None,
            last: None,
            last_status: None,
            failures: None,
            reported_error: GeneralError::NONE,
            coordinates: CoordinateMotion::default(),
            motion: None,
            moves: [None; 2],
            moved_at: now,
            tracking_since: None,
            pulsed_at: None,
        }
    }

    fn open(&self) -> DeviceResult<DeviceThread<Arc<Device>>> {
        let address = self.address.clone();
        let reply = self.timing.reply;
        DeviceThread::spawn("onstep", move || {
            let transport = Transport::new(address.open()?, reply);
            Ok(Arc::new(Device::connect(transport)?))
        })
    }

    fn link(&self) -> DeviceResult<&Link> {
        self.link.as_ref().ok_or_else(|| {
            if self.lost {
                DeviceError::new(
                    ErrorKind::Disconnected,
                    format!("the connection to the mount on {} was lost", self.address),
                )
            } else {
                DeviceError::not_connected()
            }
        })
    }

    /// Stops sent so far; a motion asked for now is not sent after a later one.
    fn stops(&self) -> DeviceResult<u64> {
        Ok(self.link()?.device.stops())
    }

    /// Run a command on the command thread. A port failure ends the connection.
    async fn try_run<R: Send + 'static>(
        &mut self,
        command: impl FnOnce(&Device) -> Result<R, OnStepError> + Send + 'static,
    ) -> DeviceResult<Result<R, OnStepError>> {
        let result = self
            .link()?
            .commands
            .call(move |device| Ok(command(device)))
            .await?;
        self.check(result)
    }

    async fn run<R: Send + 'static>(
        &mut self,
        command: impl FnOnce(&Device) -> Result<R, OnStepError> + Send + 'static,
    ) -> DeviceResult<R> {
        Ok(self.try_run(command).await??)
    }

    fn check<R>(&mut self, result: Result<R, OnStepError>) -> DeviceResult<Result<R, OnStepError>> {
        match result {
            Err(error) if error.is_port() => {
                self.drop_link();
                Err(error.into())
            }
            result => Ok(result),
        }
    }

    fn drop_link(&mut self) {
        tracing::error!(mount = %self.address, "OnStep: connection lost");
        self.link = None;
        self.lost = true;
        self.motion = None;
        self.moves = [None; 2];
    }

    /// Send a stop, which must not get lost: a write that timed out most likely never went out,
    /// so it is repeated and then `:Q#` stops everything.
    async fn send_stop(
        &mut self,
        stop: impl Fn(&Device) -> Result<(), OnStepError> + Send + 'static,
    ) -> DeviceResult<()> {
        let result = self
            .link()?
            .urgent
            .call(move |device| {
                let mut result = stop(device);
                for last in [false, true] {
                    if !matches!(result, Err(OnStepError::WriteTimeout(_))) {
                        break;
                    }
                    tracing::warn!("OnStep: stop not sent, trying again");
                    result = if last { device.stop() } else { stop(device) };
                }
                Ok(result)
            })
            .await?;
        match self.check(result)? {
            Err(OnStepError::WriteTimeout(command)) => {
                self.drop_link();
                Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    format!("the stop {command} could not be sent to the mount"),
                ))
            }
            result => Ok(result?),
        }
    }

    async fn stop_everything(&mut self) -> DeviceResult<()> {
        self.motion = None;
        self.send_stop(Device::stop).await?;
        self.moves = [None; 2];
        Ok(())
    }

    async fn read_status(&mut self) -> DeviceResult<Status> {
        // A single unreadable status must not fail a command.
        let status = self
            .run(|device| {
                device
                    .status()
                    .or_else(|error| retry(error, || device.status()))
            })
            .await?;
        self.last_status = Some((status.clone(), Instant::now()));
        Ok(status)
    }

    /// The state for a poll, `None` while a short stall is bridged with the last one.
    async fn read_state(&mut self) -> DeviceResult<Option<Reading>> {
        match self.try_run(read_state).await? {
            Ok(reading) => {
                self.failures = None;
                self.accept(&reading);
                Ok(Some(reading))
            }
            Err(error) => {
                let now = Instant::now();
                let (count, since) = self.failures.map_or((1, now), |(n, at)| (n + 1, at));
                self.failures = Some((count, since));
                tracing::warn!(%error, count, "OnStep: the mount state is unreadable");
                if count >= MAX_STATE_FAILURES && now - since >= self.timing.lost {
                    self.release_moves().await;
                    self.drop_link();
                    return Err(DeviceError::new(
                        ErrorKind::Disconnected,
                        format!("the mount does not answer any more: {error}"),
                    ));
                }
                if self.last.is_some() {
                    Ok(None)
                } else {
                    Err(error.into())
                }
            }
        }
    }

    fn accept(&mut self, reading: &Reading) {
        let status = &reading.status;
        self.coordinates.observe(reading);
        // Neither flag after the last move command: the controller has ended the move itself.
        if !status.manual_move && !status.pulse_guiding && reading.started > self.moved_at {
            self.moves = [None; 2];
        }
        if status.error != self.reported_error {
            self.reported_error = status.error;
            if status.error != GeneralError::NONE {
                tracing::warn!(
                    error = status.error.describe(),
                    raw = status.raw,
                    "OnStep: the controller reports an error"
                );
            }
        }
        self.last_status = Some((status.clone(), reading.at));
        self.last = Some(reading.clone());
    }

    /// The manual moves would run on until the controller's own time limit, which can be days.
    async fn release_moves(&mut self) {
        for manual in std::mem::take(&mut self.moves).into_iter().flatten() {
            if let Some(link) = &self.link {
                let stopped = link
                    .urgent
                    .call(move |device| Ok(device.stop_move(manual.direction)?))
                    .await;
                if let Err(error) = stopped {
                    tracing::warn!(%error, "OnStep: a manual move could not be stopped");
                }
            }
        }
    }

    async fn close(&mut self) {
        self.release_moves().await;
        self.motion = None;
        if let Some(link) = self.link.take() {
            // The port is closed when both threads have ended; a new connection needs it.
            let closed = tokio::task::spawn_blocking(move || {
                drop(link.device);
                link.urgent.shutdown();
                link.commands.shutdown();
            });
            let _ = closed.await;
        }
    }

    fn moving(&self, status: &Status) -> bool {
        status.slewing
            || status.manual_move
            || status.pulse_guiding
            || status.homing
            || self.coordinates.moving()
    }

    /// Start a park or home search. The controller refuses both during any motion, also while
    /// that still brakes, so a running one is stopped first.
    async fn start_after_stop(&mut self, goal: Goal, status: &Status) -> DeviceResult<()> {
        if self.moving(status) {
            tracing::info!(raw = status.raw, "OnStep: stopping the mount first");
            self.stop_everything().await?;
            self.motion = Some(Motion::new(
                goal,
                Phase::Stopping {
                    deadline: Instant::now() + self.timing.stop,
                },
            ));
            return Ok(());
        }
        let phase = self.issue(&mut goal.clone()).await?;
        self.motion = Some(Motion::new(goal, phase));
        Ok(())
    }

    /// Send the command of a motion.
    async fn issue(&mut self, goal: &mut Goal) -> DeviceResult<Phase> {
        let stops = self.stops()?;
        let acknowledged = match goal {
            Goal::Goto { target, may_retry } => {
                let target = *target;
                match self.run(move |device| device.goto(target, stops)).await? {
                    Some(GotoError::NONE) => true,
                    Some(GotoError::BELOW_HORIZON) if *may_retry => {
                        tracing::info!(
                            "OnStep: goto refused right after tracking was switched on, trying \
                             once more"
                        );
                        *may_retry = false;
                        return Ok(Phase::Settling {
                            until: Instant::now() + self.timing.tracking_settle,
                        });
                    }
                    Some(refused) => return Err(refused.refusal("goto")),
                    None => {
                        // The mount may be moving to a target nobody watches.
                        self.stop_everything().await?;
                        return Err(DeviceError::new(
                            ErrorKind::Timeout,
                            "the mount did not answer the goto; it was stopped",
                        ));
                    }
                }
            }
            Goal::Park => self.run(move |device| device.park(stops)).await?,
            Goal::Home => self.run(move |device| device.find_home(stops)).await?,
        };
        if !acknowledged {
            tracing::warn!("OnStep: no confirmation from the mount, its status decides");
        }
        Ok(Phase::Running(Box::new(Watch::new(acknowledged))))
    }

    /// Take the running motion one step further. An error ends it.
    async fn advance(&mut self, reading: &Reading) -> DeviceResult<()> {
        let Some(mut motion) = self.motion.take() else {
            return Ok(());
        };
        if !motion.seen {
            motion.seen = true;
            self.motion = Some(motion);
            return Ok(());
        }
        let send = match &mut motion.phase {
            Phase::Stopping { deadline } => {
                let moving = self.moving(&reading.status);
                if moving && reading.at >= *deadline {
                    return Err(DeviceError::new(
                        ErrorKind::Timeout,
                        "the mount did not stop, so it cannot start the next motion",
                    ));
                }
                !moving
            }
            Phase::Settling { until } => reading.at >= *until,
            Phase::Running(watch) => {
                let moving = self.coordinates.moving();
                if watch.judge(&motion.goal, reading, moving, &self.timing)? {
                    // The last rate still spans the motion.
                    self.coordinates.reset();
                    return Ok(());
                }
                false
            }
        };
        if send {
            motion.phase = self.issue(&mut motion.goal).await?;
        }
        self.motion = Some(motion);
        Ok(())
    }

    async fn refresh_setup(&mut self, reading: &Reading) -> DeviceResult<()> {
        let quiet = self.motion.is_none()
            && !self.moving(&reading.status)
            && self.pulsed_at.is_none_or(|at| at.elapsed() >= SETUP_AGE);
        if quiet && self.setup_read_at.elapsed() >= SETUP_AGE {
            self.setup_read_at = Instant::now();
            match self.try_run(read_setup).await? {
                Ok(setup) => self.setup = setup,
                Err(error) => tracing::debug!(%error, "OnStep: clock and site are unreadable"),
            }
        }
        Ok(())
    }

    fn mount_status(&self, reading: &Reading) -> MountStatus {
        let status = &reading.status;
        let coordinates = Equatorial {
            ra: Angle::from_hours(reading.ra),
            dec: Angle::from_deg(reading.dec),
            epoch: Epoch::JNow,
        };
        let sidereal_time = Angle::from_hours(reading.sidereal_time);
        let own_move = self.moves.iter().any(Option::is_some);
        let rate = status.pulse_rate().or(self.pulse_rate);
        MountStatus {
            pointing_known: true,
            coordinates,
            coordinates_j2000: coordinates,
            alt: Angle::from_deg(reading.alt),
            az: Angle::from_deg(reading.az),
            sidereal_time,
            hour_angle: hour_angle(coordinates.ra, sidereal_time),
            pier_side: status.pier_side,
            slewing: self.motion.is_some()
                || own_move
                || status.slewing
                || status.manual_move
                || status.homing
                || self.coordinates.moving(),
            tracking: status.tracking,
            tracking_offset: self.setup.offsets.filter(|_| status.tracking).and_then(
                |(ra, dec)| {
                    let scale = SIDEREAL_SECONDS_PER_SECOND;
                    TrackingOffset::new(ra * scale, dec * scale)
                },
            ),
            tracking_mode: if status.tracking {
                status.rate
            } else {
                TrackingMode::Stopped
            },
            at_park: self.motion.is_none() && status.park == ParkState::Parked,
            at_home: status.at_home,
            // A manual move at 2x or slower shows as a pulse.
            pulse_guiding: status.pulse_guiding && !own_move,
            time_to_meridian_s: Some(time_to_meridian(coordinates.ra, sidereal_time).as_secs_f64()),
            time_to_flip_s: None,
            site: self.setup.site.map(|(latitude, longitude)| {
                device::site(latitude, longitude, self.setup.elevation.unwrap_or(0.0))
            }),
            utc: self.setup.clock.and_then(|(utc, at)| {
                let since = jiff::SignedDuration::try_from(at.elapsed()).ok()?;
                utc.checked_add(since).ok()
            }),
            clock_offset_s: None,
            guide_rate_ra_sidereal: rate,
            guide_rate_dec_sidereal: rate,
        }
    }

    /// The move rates in degrees per second by index; the last two only with a known slew speed.
    fn move_rates(&self) -> Vec<f64> {
        let mut rates: Vec<f64> = SIDEREAL_MOVE_RATES
            .iter()
            .map(|rate| rate * SIDEREAL_DEG_S)
            .collect();
        if let Some(speed) = self.slew_speed {
            rates.extend([speed / 2.0, speed]);
        }
        rates
    }

    fn nearest_move_rate(&self, deg_s: f64) -> usize {
        let off = |rate: f64| (rate - deg_s.abs()).abs();
        self.move_rates()
            .into_iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| off(*a).total_cmp(&off(*b)))
            .map_or(0, |(index, _)| index)
    }

    /// Why a pulse must not go out, judged without asking the controller first.
    fn pulse_refusal(&self) -> Option<DeviceError> {
        let refuse = |reason: &str| {
            Some(DeviceError::new(
                ErrorKind::Conflict,
                format!("the mount refuses guide pulses: {reason}"),
            ))
        };
        if self.motion.is_some() {
            return refuse("a goto, park or home search is running");
        }
        let (status, at) = self.last_status.as_ref()?;
        if at.elapsed() > PULSE_STATUS_AGE {
            return None;
        }
        if status.park == ParkState::Parked {
            return Some(parked());
        }
        status.pulse_refusal().and_then(refuse)
    }

    async fn pulse(&mut self, direction: GuideDirection, ms: u32) -> DeviceResult<()> {
        self.pulsed_at = Some(Instant::now());
        let sent = self
            .link()?
            .urgent
            .call(move |device| Ok(device.pulse(direction, ms)))
            .await?;
        let start = self.check(sent)??;
        let end = start + Duration::from_millis(u64::from(ms)) + PULSE_END_MARGIN;
        sleep_until(TokioInstant::from_std(end)).await;
        // The flag tells nothing about the pulse while a slow manual move shows as one.
        while self.moves.iter().all(Option::is_none) {
            match self.try_run(Device::status).await? {
                Ok(status) => {
                    let running = status.pulse_guiding;
                    self.last_status = Some((status, Instant::now()));
                    if !running {
                        break;
                    }
                }
                Err(error) => tracing::debug!(%error, "OnStep: pulse end not confirmed"),
            }
            if end.elapsed() >= PULSE_END_TIMEOUT {
                tracing::warn!(
                    late = ?end.elapsed(),
                    "OnStep: the end of a guide pulse is not confirmed; counting it as over"
                );
                break;
            }
            sleep(PULSE_CHECK).await;
        }
        Ok(())
    }
}

/// Run `again` unless the port is gone.
fn retry<R>(
    error: OnStepError,
    again: impl FnOnce() -> Result<R, OnStepError>,
) -> Result<R, OnStepError> {
    if error.is_port() { Err(error) } else { again() }
}

fn read_state(device: &Device) -> Result<Reading, OnStepError> {
    let started = Instant::now();
    Ok(Reading {
        status: device.status()?,
        ra: device.right_ascension()?,
        dec: device.declination()?,
        alt: device.altitude()?,
        az: device.azimuth()?,
        sidereal_time: device.sidereal_time()?,
        started,
        at: Instant::now(),
    })
}

/// Clock and site; a value the controller does not give is `None`.
fn read_setup(device: &Device) -> Result<Setup, OnStepError> {
    fn known<T>(reply: Result<Option<T>, OnStepError>) -> Result<Option<T>, OnStepError> {
        match reply {
            Err(error @ OnStepError::InvalidReply { .. }) => {
                tracing::warn!(%error, "OnStep");
                Ok(None)
            }
            reply => reply,
        }
    }
    Ok(Setup {
        site: known(device.site())?,
        elevation: device.elevation()?,
        clock: known(device.clock())?,
        // A controller without them may answer nothing at all, which must not stop the rest.
        offsets: device.rate_offsets().ok().flatten(),
    })
}

/// The position of date in hours and degrees.
fn of_date(target: Equatorial, now: Timestamp) -> DeviceResult<(f64, f64)> {
    let valid = target.ra.hours().is_finite() && (-90.0..=90.0).contains(&target.dec.deg());
    if !valid {
        return Err(DeviceError::invalid(
            "invalid equatorial pointing coordinates",
        ));
    }
    let target = transform(target, Epoch::JNow, now);
    Ok((target.ra.wrap_0_360().hours(), target.dec.deg()))
}

impl MountDriver for OnStepMount {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.close().await;
        *self = Self {
            open_device: self.open_device.clone(),
            ..Self::with_timing(self.address.clone(), self.clock.clone(), self.timing)
        };
        let mut attempt = 1;
        let (commands, device) = loop {
            let commands = self.open()?;
            match commands.call(|device| Ok(device.clone())).await {
                Ok(device) => break (commands, device),
                // The port may still be closing after the last connection.
                Err(error)
                    if attempt < CONNECT_ATTEMPTS
                        && matches!(error.kind, ErrorKind::Io | ErrorKind::NotFound) =>
                {
                    tracing::info!(%error, "OnStep: trying again");
                    attempt += 1;
                    sleep(self.timing.reopen).await;
                }
                Err(error) => return Err(error),
            }
        };
        let shared = device.clone();
        let urgent = DeviceThread::spawn("onstep-urgent", move || Ok(shared))?;
        *self.open_device.lock() = Arc::downgrade(&device);
        self.link = Some(Link {
            device,
            commands,
            urgent,
        });
        let (setup, slew_speed, pulse_rate, alignment) = self
            .run(|device| {
                Ok((
                    read_setup(device)?,
                    device.slew_speed()?,
                    device.pulse_rate()?,
                    device.status()?.alignment,
                ))
            })
            .await?;
        if setup.clock.is_none() {
            tracing::warn!(
                "OnStep: the mount's date and time are not set, so it refuses gotos until they are"
            );
        }
        self.setup = setup;
        self.setup_read_at = Instant::now();
        self.slew_speed = slew_speed;
        self.pulse_rate = pulse_rate;
        self.alignment = alignment;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.close().await;
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        self.link()?;
        Ok(MountCaps {
            can_slew: true,
            can_slew_alt_az: false,
            can_sync: true,
            can_park: true,
            can_unpark: true,
            can_set_park: true,
            can_find_home: true,
            can_pulse_guide: true,
            // A flip is a goto; the controller picks the side it prefers.
            can_set_pier_side: false,
            can_set_tracking: true,
            can_set_tracking_offset: self.setup.offsets.is_some(),
            can_move_primary_axis: true,
            can_move_secondary_axis: true,
            axis_rates: self
                .move_rates()
                .into_iter()
                .map(|rate| AxisRate {
                    min_deg_s: rate,
                    max_deg_s: rate,
                })
                .collect(),
            tracking_modes: vec![
                TrackingMode::Sidereal,
                TrackingMode::Lunar,
                TrackingMode::Solar,
                TrackingMode::King,
                TrackingMode::Stopped,
            ],
            alignment_mode: self.alignment,
            equatorial_system: EquatorialSystem::JNow,
        })
    }

    async fn status(&mut self) -> DeviceResult<MountStatus> {
        if let Some(reading) = self.read_state().await? {
            self.advance(&reading).await?;
            self.refresh_setup(&reading).await?;
        }
        let reading = self.last.as_ref().ok_or_else(DeviceError::not_connected)?;
        Ok(self.mount_status(reading))
    }

    async fn slew_to(&mut self, target: Equatorial) -> DeviceResult<()> {
        let target = of_date(target, self.clock.now())?;
        let status = self.read_status().await?;
        if status.park == ParkState::Parked {
            return Err(parked());
        }
        // A second goto would end the running one.
        if self.motion.is_some() || status.slewing || status.homing {
            return Err(DeviceError::busy("the mount is already moving"));
        }
        if !status.tracking {
            self.run(|device| device.set_tracking(true)).await?;
            self.tracking_since = Some(Instant::now());
        }
        let settled = self
            .tracking_since
            .map(|since| since + self.timing.tracking_settle)
            .filter(|until| Instant::now() < *until);
        let mut goal = Goal::Goto {
            target,
            may_retry: settled.is_some(),
        };
        let phase = match settled {
            Some(until) => Phase::Settling { until },
            None => self.issue(&mut goal).await?,
        };
        self.motion = Some(Motion::new(goal, phase));
        Ok(())
    }

    fn stopper(&self) -> Option<MountStopper> {
        let open = self.open_device.clone();
        Some(Arc::new(move || {
            let device = open.lock().upgrade();
            async move {
                let device = device.ok_or_else(DeviceError::not_connected)?;
                tokio::task::spawn_blocking(move || device.stop())
                    .await
                    .map_err(|error| DeviceError::new(ErrorKind::Driver, error.to_string()))??;
                Ok(())
            }
            .boxed()
        }))
    }

    async fn abort_slew(&mut self) -> DeviceResult<()> {
        self.stop_everything().await
    }

    async fn sync(&mut self, target: Equatorial) -> DeviceResult<()> {
        let target = of_date(target, self.clock.now())?;
        let status = self.read_status().await?;
        if status.park == ParkState::Parked {
            return Err(parked());
        }
        if !status.tracking {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "the mount is not tracking, so it cannot sync",
            ));
        }
        let result = self.run(move |device| device.sync(target)).await;
        self.coordinates.reset();
        match result? {
            GotoError::NONE => Ok(()),
            refused => Err(refused.refusal("sync")),
        }
    }

    async fn set_utc(&mut self, utc: Timestamp) -> DeviceResult<()> {
        let zone = jiff::tz::TimeZone::system().to_offset(utc).seconds();
        self.run(move |device| device.set_clock(utc, zone)).await?;
        // The sidereal time and with it the right ascension jump.
        self.coordinates.reset();
        self.setup.clock = match self.try_run(Device::clock).await? {
            Ok(clock) => clock,
            Err(error) => {
                tracing::warn!(%error, "OnStep: the clock could not be read back");
                None
            }
        };
        Ok(())
    }

    async fn set_site(&mut self, site: Site) -> DeviceResult<()> {
        let (latitude, longitude) = (site.latitude.deg(), site.longitude.wrap_pm180().deg());
        if !(-90.0..=90.0).contains(&latitude) || !longitude.is_finite() {
            return Err(DeviceError::invalid("invalid site"));
        }
        let same = self.setup.site.is_some_and(|(lat, lon)| {
            let east = Angle::from_deg(longitude - lon).wrap_pm180().deg().abs();
            (latitude - lat).abs() <= SITE_TOLERANCE_DEG && east <= SITE_TOLERANCE_DEG
        });
        if !same {
            self.run(move |device| device.set_site(&site)).await?;
            self.setup.site = Some((latitude, longitude));
            self.coordinates.reset();
        }
        let elevation = site.elevation_m;
        let known = self.setup.elevation;
        if known.is_none_or(|known| (elevation - known).abs() > ELEVATION_TOLERANCE_M) {
            match self
                .run(move |device| device.set_elevation(elevation))
                .await
            {
                Ok(()) => self.setup.elevation = Some(elevation),
                // A controller that does not report an elevation may not take one either.
                Err(error) if known.is_none() && error.kind != ErrorKind::Disconnected => {
                    tracing::warn!(%error, "OnStep: the mount did not take the elevation");
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    async fn park(&mut self) -> DeviceResult<()> {
        let status = self.read_status().await?;
        if status.park == ParkState::Parked {
            return Ok(());
        }
        self.start_after_stop(Goal::Park, &status).await
    }

    async fn unpark(&mut self) -> DeviceResult<()> {
        if !self.run(Device::unpark).await? {
            tracing::warn!("OnStep: unpark not confirmed, the status decides");
        }
        let deadline = Instant::now() + self.timing.motion_start;
        loop {
            match self.try_run(Device::status).await? {
                Ok(status) if status.park != ParkState::Parked => {
                    if status.tracking {
                        self.tracking_since = Some(Instant::now());
                    }
                    self.last_status = Some((status, Instant::now()));
                    return Ok(());
                }
                Ok(_) => {}
                Err(error) => tracing::debug!(%error, "OnStep: park state unreadable"),
            }
            if Instant::now() >= deadline {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "the mount is still parked",
                ));
            }
            sleep(Duration::from_millis(100)).await;
        }
    }

    async fn set_park_position(&mut self) -> DeviceResult<()> {
        self.run(Device::set_park_position).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        let status = self.read_status().await?;
        if status.park == ParkState::Parked {
            return Err(parked());
        }
        self.start_after_stop(Goal::Home, &status).await
    }

    async fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        let before = self.read_status().await?;
        if mode == TrackingMode::Stopped {
            self.tracking_since = None;
            return self.run(|device| device.set_tracking(false)).await;
        }
        self.run(move |device| device.set_tracking_rate(mode))
            .await?;
        if mode == TrackingMode::Sidereal {
            // Selecting the sidereal rate does not turn the compensation back on.
            if let Some(compensation) = self.compensation.take() {
                self.run(move |device| device.set_compensation(compensation))
                    .await?;
            }
        } else if before.compensation != Compensation::None {
            self.compensation = Some(before.compensation);
        }
        if !before.tracking {
            self.run(|device| device.set_tracking(true)).await?;
            self.tracking_since = Some(Instant::now());
        }
        Ok(())
    }

    async fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        let (ra, dec) = (
            ra / SIDEREAL_SECONDS_PER_SECOND,
            dec / SIDEREAL_SECONDS_PER_SECOND,
        );
        self.run(move |device| device.set_rate_offsets(ra, dec))
            .await?;
        self.setup.offsets = Some((ra, dec));
        Ok(())
    }

    async fn set_pier_side(&mut self, _side: PierSide) -> DeviceResult<()> {
        Err(DeviceError::not_supported("choosing the pier side"))
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        self.link()?;
        let mut left = u32::try_from(duration.as_millis())
            .map_err(|_| DeviceError::invalid("the guide pulse is too long"))?;
        // Zero would run for days, so nothing is sent.
        while left > 0 {
            if let Some(error) = self.pulse_refusal() {
                return Err(error);
            }
            let part = left.min(MAX_PULSE_MS);
            self.pulse(direction, part).await?;
            left -= part;
        }
        Ok(())
    }

    async fn move_axis(&mut self, axis: MountAxis, rate_deg_s: f64) -> DeviceResult<()> {
        if !rate_deg_s.is_finite() {
            return Err(DeviceError::invalid("invalid axis rate"));
        }
        let (index, positive, negative) = match axis {
            MountAxis::Primary => (0, GuideDirection::East, GuideDirection::West),
            MountAxis::Secondary => (1, GuideDirection::North, GuideDirection::South),
        };
        if rate_deg_s == 0.0 {
            self.send_stop(move |device| {
                device.stop_move(positive)?;
                device.stop_move(negative)
            })
            .await?;
            self.moves[index] = None;
            self.moved_at = Instant::now();
            return Ok(());
        }
        let stops = self.stops()?;
        let status = self.read_status().await?;
        if status.park == ParkState::Parked {
            return Err(parked());
        }
        if self.motion.is_some() || status.slewing || status.homing {
            return Err(DeviceError::busy("the mount is already moving"));
        }
        let wanted = ManualMove {
            direction: if rate_deg_s > 0.0 { positive } else { negative },
            rate: self.nearest_move_rate(rate_deg_s),
        };
        let running = self.moves[index].filter(|_| status.manual_move || status.pulse_guiding);
        // The controller picks the motor direction from the pier side at this moment, so a
        // repeated command could turn the mount back and forth around home.
        if running == Some(wanted) {
            return Ok(());
        }
        // Recorded first: a move whose command failed half way is stopped with the others.
        self.moves[index] = Some(wanted);
        self.moved_at = Instant::now();
        let sent = self
            .run(move |device| {
                if let Some(before) = running.filter(|now| now.direction != wanted.direction) {
                    device.halt_move(before.direction)?;
                }
                device.set_move_rate(wanted.rate)?;
                device.start_move(wanted.direction, stops)
            })
            .await;
        self.moved_at = Instant::now();
        if wanted.rate <= 2 && status.pulse_rate_index.map(usize::from) != Some(wanted.rate) {
            tracing::warn!(
                "OnStep: a move rate of 1x or slower also becomes the pulse-guide rate; a guide \
                 calibration made before no longer fits"
            );
        }
        sent
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let id = self.link()?.device.identification().clone();
        let (model, altitude, meridian, preferred) = self
            .run(|device| {
                Ok((
                    device.proxisky_model()?,
                    device.altitude_limits()?,
                    device.meridian_limits()?,
                    device.preferred_pier_side()?,
                ))
            })
            .await?;
        let mut properties = vec![text(
            "firmware",
            "Firmware",
            format!("{} {} ({} {})", id.product, id.version, id.date, id.time),
        )];
        if let Some(model) = model {
            properties.push(text("model", "Model", format!("Proxisky {model}")));
        }
        if let Some(reading) = &self.last {
            properties.push(text(
                "controllerError",
                "Controller error",
                reading.status.error.describe().to_owned(),
            ));
        }
        if let Some((lowest, highest)) = altitude {
            for (name, label, value, range) in [
                (HORIZON_LIMIT, "Lowest altitude", lowest, (-30.0, 30.0)),
                (OVERHEAD_LIMIT, "Highest altitude", highest, (60.0, 90.0)),
            ] {
                properties.push(DeviceProperty {
                    ty: PropertyType::Integer,
                    ..degrees(name, label, json!(value), range, 1.0)
                });
            }
        }
        if let Some((east, west)) = meridian {
            for (name, label, value) in [
                (MERIDIAN_LIMIT_EAST, "Past the meridian, pier east", east),
                (MERIDIAN_LIMIT_WEST, "Past the meridian, pier west", west),
            ] {
                properties.push(degrees(name, label, json!(value), (-360.0, 360.0), 0.25));
            }
        }
        if let Some(side) = preferred {
            properties.push(DeviceProperty {
                ty: PropertyType::Choice,
                writable: true,
                choices: Some(
                    PreferredPierSide::ALL
                        .map(|side| side.name().to_owned())
                        .to_vec(),
                ),
                ..text(
                    PREFERRED_PIER_SIDE,
                    "Preferred pier side of gotos",
                    side.name().to_owned(),
                )
            });
        }
        Ok(properties)
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link()?;
        // Check everything before the first write.
        let writes = values
            .iter()
            .map(|(name, value)| Write::parse(name, value))
            .collect::<DeviceResult<Vec<_>>>()?;
        self.run(move |device| writes.iter().try_for_each(|write| write.send(device)))
            .await
    }
}

/// A checked property value.
enum Write {
    LowestAltitude(i32),
    HighestAltitude(i32),
    MeridianLimit { east: bool, degrees: f64 },
    PreferredPierSide(PreferredPierSide),
}

impl Write {
    fn parse(name: &str, value: &Value) -> DeviceResult<Self> {
        let invalid = || DeviceError::invalid(format!("invalid value for {name}: {value}"));
        let whole = |min: i64, max: i64| {
            value
                .as_i64()
                .filter(|value| (min..=max).contains(value))
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(invalid)
        };
        let meridian = |east| {
            value
                .as_f64()
                .filter(|degrees| degrees.abs() <= 360.0)
                .map(|degrees| Self::MeridianLimit { east, degrees })
                .ok_or_else(invalid)
        };
        match name {
            HORIZON_LIMIT => whole(-30, 30).map(Self::LowestAltitude),
            OVERHEAD_LIMIT => whole(60, 90).map(Self::HighestAltitude),
            MERIDIAN_LIMIT_EAST => meridian(true),
            MERIDIAN_LIMIT_WEST => meridian(false),
            PREFERRED_PIER_SIDE => PreferredPierSide::ALL
                .into_iter()
                .find(|side| value.as_str() == Some(side.name()))
                .map(Self::PreferredPierSide)
                .ok_or_else(invalid),
            _ => Err(DeviceError::invalid(format!(
                "the mount has no writable property {name}"
            ))),
        }
    }

    fn send(&self, device: &Device) -> Result<(), OnStepError> {
        match *self {
            Self::LowestAltitude(degrees) => device.set_lowest_altitude(degrees),
            Self::HighestAltitude(degrees) => device.set_highest_altitude(degrees),
            Self::MeridianLimit { east, degrees } => device.set_meridian_limit(east, degrees),
            Self::PreferredPierSide(side) => device.set_preferred_pier_side(side),
        }
    }
}

fn text(name: &str, label: &str, value: String) -> DeviceProperty {
    DeviceProperty {
        name: name.to_owned(),
        label: label.to_owned(),
        ty: PropertyType::String,
        value: Value::String(value),
        writable: false,
        min: None,
        max: None,
        step: None,
        choices: None,
        unit: None,
    }
}

fn degrees(
    name: &str,
    label: &str,
    value: Value,
    (min, max): (f64, f64),
    step: f64,
) -> DeviceProperty {
    DeviceProperty {
        ty: PropertyType::Number,
        value,
        writable: true,
        min: Some(min),
        max: Some(max),
        step: Some(step),
        unit: Some("°".to_owned()),
        ..text(name, label, String::new())
    }
}
