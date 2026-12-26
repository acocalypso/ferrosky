// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The motorized polar alignment adjuster of the daemon: its connection, its configuration in the
//! profile and who may move it.
//!
//! One thing moves the axes at a time: a hand move, the way home, a calibration or an alignment
//! session. A stop reaches the controller without waiting for any of them.

mod external;
mod kinds;
mod session;
mod sim;

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::EventBus;
use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use ferrosky_dev_sim::SimWorld;
use ferrosky_polar::workflow::seams::PaAdjuster;
use ferrosky_polar_adjust::oapa::MOVE_CAP_WARN_ABOVE;
use ferrosky_polar_adjust::{
    AdjusterSettings, AdjusterStatus, EngagementState, MotionPermit, PolarAdjuster,
};
use ferrosky_profile::ProfileStore;
use ferrosky_profile::settings::PolarAdjusterProfile;
use ferrosky_proto::{
    PolarAdjusterCalibration, PolarAdjusterCapabilities, PolarAdjusterConfigRequest,
    PolarAdjusterDto, PolarAdjusterError, PolarAdjusterIdentity, PolarAdjusterKind,
    PolarAdjusterOperation, PolarAdjusterPosition, PolarAdjusterStatus, PolarControllerAnswer,
    PolarControllerOrders, PolarControllerRequest, Timestamp,
};
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

use external::{External, ExternalMotors};
pub(crate) use kinds::axis;
use session::SessionMotors;

use crate::events::{Event, ProfileEvent};
use crate::jobs::{JobError, JobManager, JobSnapshot, ResourceId};

/// Resource of the jobs that move or connect the adjuster.
pub(crate) const RESOURCE: &str = "polarAdjuster";
/// Job kind of a connection.
pub const CONNECT_KIND: &str = "polarAdjuster.connect";
/// Job kind of a hand move.
pub const MOVE_KIND: &str = "polarAdjuster.move";
/// Job kind of the way back to the stored home position.
pub const HOME_KIND: &str = "polarAdjuster.home";
/// Job kind of a calibration.
pub const CALIBRATE_KIND: &str = "polarAdjuster.calibrate";

/// Between two looks at an adjuster at rest.
const IDLE_POLL: Duration = Duration::from_secs(2);
/// Between two looks while it is in use.
const BUSY_POLL: Duration = Duration::from_millis(500);

/// Failure of a request to the adjuster.
#[derive(Debug, thiserror::Error)]
pub enum PolarAdjusterServiceError {
    /// The adjuster or its state refuses the request.
    #[error(transparent)]
    Device(#[from] DeviceError),
    /// The job could not be started.
    #[error(transparent)]
    Job(#[from] JobError),
}

struct Link {
    adjuster: Arc<dyn PolarAdjuster>,
    /// Profile it was connected from, which also keeps its settings.
    profile: Uuid,
    kind: PolarAdjusterKind,
    address: String,
    /// Ends the watch over the connection.
    watch: CancellationToken,
}

#[derive(Default)]
struct State {
    link: Option<Link>,
    operation: Option<(PolarAdjusterOperation, Uuid)>,
    status: Option<AdjusterStatus>,
    last_error: Option<PolarAdjusterError>,
}

/// Owner of the one motorized adjuster.
pub struct PolarAdjusterService {
    bus: EventBus<Event>,
    clock: Arc<dyn Clock>,
    profiles: Arc<ProfileStore>,
    jobs: JobManager,
    world: Option<Arc<SimWorld>>,
    /// The play of the axes outlives the connections.
    engagement: EngagementState,
    state: Mutex<State>,
    /// The program that moves the axes for the kind `external`.
    external: Arc<External>,
    /// An operation began: look at the axes now and not after the idle pause.
    began: Arc<Notify>,
}

/// The motors a session may use from its start on, as long as nobody stops them.
pub(crate) enum Permission {
    /// An adjuster this daemon drives.
    Driver(Arc<dyn PolarAdjuster>, MotionPermit),
    /// Another program, with the stops so far.
    External(u64),
}

/// Marks the adjuster as busy until it is dropped.
pub(crate) struct Operating {
    service: Arc<PolarAdjusterService>,
    job: Uuid,
}

impl Drop for Operating {
    fn drop(&mut self) {
        self.service
            .state
            .lock()
            .operation
            .take_if(|(_, job)| *job == self.job);
        self.service.changed();
    }
}

impl PolarAdjusterService {
    pub(crate) fn new(
        bus: EventBus<Event>,
        clock: Arc<dyn Clock>,
        profiles: Arc<ProfileStore>,
        jobs: JobManager,
        world: Option<Arc<SimWorld>>,
    ) -> Self {
        Self {
            external: Arc::new(External::new(bus.clone())),
            bus,
            clock,
            profiles,
            jobs,
            world,
            engagement: EngagementState::default(),
            state: Mutex::default(),
            began: Arc::default(),
        }
    }

    fn changed(&self) {
        self.bus.emit(Event::PolarAdjuster);
    }

    /// Configuration, connection, state and what the adjuster is busy with.
    #[must_use]
    pub fn snapshot(&self) -> PolarAdjusterDto {
        let profile = self.profiles.active();
        let config = &profile.settings.polar_adjuster;
        let state = self.state.lock();
        let link = state
            .link
            .as_ref()
            .filter(|link| link.adjuster.is_connected());
        let (kind, address) = link.map_or((config.kind, &config.address), |link| {
            (link.kind, &link.address)
        });
        let adjuster = link.map(|link| link.adjuster.clone()).or_else(|| {
            // Without its address the driver still knows its limits.
            [config.address.as_str(), "none"]
                .into_iter()
                .find_map(|address| self.build(config, address).ok())
        });
        let controller = (kind == PolarAdjusterKind::External)
            .then(|| self.controller_identity().ok())
            .flatten();
        PolarAdjusterDto {
            kind,
            address: address.clone(),
            automatic: config.automatic,
            connected: link.is_some() || controller.is_some(),
            controller: self.external.controller(),
            identity: link
                .and_then(|link| link.adjuster.identity())
                .map(|identity| PolarAdjusterIdentity {
                    name: identity.name.to_owned(),
                    address: identity.address,
                    firmware: identity.firmware,
                    move_cap_limit_arcmin: identity.move_cap_limit,
                    warning: identity.warning,
                })
                .or(controller),
            capabilities: adjuster.as_ref().map(|adjuster| {
                let can = adjuster.capabilities();
                PolarAdjusterCapabilities {
                    home: can.home,
                    altitude_backlash: can.altitude_backlash,
                    self_aligning: can.self_aligning,
                    calibration: if adjuster.step_moves().is_some() {
                        PolarAdjusterCalibration::GearRatio
                    } else if can.self_aligning {
                        PolarAdjusterCalibration::Axes
                    } else {
                        PolarAdjusterCalibration::None
                    },
                    speed_min: *can.speed.start(),
                    speed_max: *can.speed.end(),
                    max_move_arcmin: can.max_relative_move,
                }
            }),
            status: link.and(state.status.as_ref()).map(status_dto),
            gear_ratio_missing: adjuster
                .as_ref()
                .map_or_default(|adjuster| kinds::gear_ratio_missing(&**adjuster)),
            settings: adjuster.map(|adjuster| kinds::from_library(&adjuster.settings())),
            operation: state.operation.map(|(operation, _)| operation),
            job_id: state.operation.map(|(_, job)| job),
            last_error: state.last_error.clone(),
            move_cap_confirm_above_arcmin: MOVE_CAP_WARN_ABOVE,
            available: kinds::options(self.world.is_some()),
        }
    }

    fn build(
        &self,
        config: &PolarAdjusterProfile,
        address: &str,
    ) -> DeviceResult<Arc<dyn PolarAdjuster>> {
        kinds::build(
            config.kind,
            address,
            config.settings.as_ref(),
            &self.engagement,
            self.world.as_ref(),
        )
        .map_err(explained)
    }

    /// The connected adjuster and the profile it belongs to.
    pub(crate) fn connected(&self) -> DeviceResult<(Arc<dyn PolarAdjuster>, Uuid)> {
        let state = self.state.lock();
        state
            .link
            .as_ref()
            .filter(|link| link.adjuster.is_connected())
            .map(|link| (link.adjuster.clone(), link.profile))
            .ok_or_else(|| {
                if self.is_external() {
                    return DeviceError::new(
                        ErrorKind::NotSupported,
                        "the axes belong to another program: move them there",
                    )
                    .with_reason("polar-adjuster-external");
                }
                DeviceError::new(
                    ErrorKind::NotConnected,
                    "the polar adjuster is not connected",
                )
                .with_reason("polar-adjuster-not-connected")
            })
    }

    /// The active profile leaves the axes to another program.
    fn is_external(&self) -> bool {
        self.profiles.active().settings.polar_adjuster.kind == PolarAdjusterKind::External
    }

    fn controller_identity(&self) -> DeviceResult<PolarAdjusterIdentity> {
        self.external.ready().map(|name| PolarAdjusterIdentity {
            name,
            address: String::new(),
            firmware: None,
            move_cap_limit_arcmin: 0.0,
            warning: None,
        })
    }

    /// Announcement or sign of life of a program that moves the axes itself.
    ///
    /// # Errors
    /// Another program is there already, or the name is unusable.
    pub fn announce_controller(
        &self,
        request: PolarControllerRequest,
    ) -> DeviceResult<PolarControllerOrders> {
        self.external.announce(request)?;
        Ok(self.controller_orders())
    }

    /// Answer of that program to the open request.
    ///
    /// # Errors
    /// The request is closed.
    pub fn answer_controller(
        &self,
        answer: PolarControllerAnswer,
    ) -> DeviceResult<PolarControllerOrders> {
        self.external.answer(answer)?;
        Ok(self.controller_orders())
    }

    /// Goodbye of that program. Does nothing without one.
    pub fn dismiss_controller(&self) {
        self.external.leave();
    }

    /// What that program has to do now.
    #[must_use]
    pub fn controller_orders(&self) -> PolarControllerOrders {
        self.external.orders(self.is_external())
    }

    /// Permission to use the motors from now on, when there are any.
    pub(crate) fn permission(&self) -> Option<Permission> {
        if let Ok((adjuster, _)) = self.connected() {
            let permit = adjuster.permit();
            return Some(Permission::Driver(adjuster, permit));
        }
        (self.is_external() && self.external.ready().is_ok())
            .then(|| Permission::External(self.external.stops()))
    }

    /// The motors for the alignment `session` of `job`.
    pub(crate) fn motors(
        self: &Arc<Self>,
        permission: Permission,
        job: Uuid,
        session: Uuid,
        latitude: Angle,
    ) -> Box<dyn PaAdjuster> {
        match permission {
            Permission::Driver(adjuster, permit) => Box::new(SessionMotors::new(
                self.clone(),
                job,
                latitude,
                (adjuster, permit),
            )),
            Permission::External(stops) => Box::new(ExternalMotors {
                service: self.clone(),
                clock: self.clock.clone(),
                job,
                session,
                latitude,
                stops: Mutex::new(Some(stops)),
                active: Mutex::default(),
            }),
        }
    }

    /// Reserve the adjuster for an alignment run. `Busy` while something else moves it.
    fn begin_alignment(self: &Arc<Self>, job: Uuid) -> DeviceResult<Operating> {
        {
            let mut state = self.state.lock();
            if state.operation.is_some() || self.jobs.holder(&ResourceId(RESOURCE)).is_some() {
                return Err(busy());
            }
            state.operation = Some((PolarAdjusterOperation::Align, job));
        }
        self.began.notify_one();
        self.changed();
        Ok(Operating {
            service: self.clone(),
            job,
        })
    }

    /// Start a job that needs the adjuster for itself. `spawn` claims [`RESOURCE`].
    pub(crate) fn begin_job(
        &self,
        operation: PolarAdjusterOperation,
        spawn: impl FnOnce() -> Result<JobSnapshot, JobError>,
    ) -> Result<JobSnapshot, PolarAdjusterServiceError> {
        let job = {
            let mut state = self.state.lock();
            if matches!(state.operation, Some((PolarAdjusterOperation::Align, _))) {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "a polar alignment is moving the adjuster",
                )
                .with_reason("polar-adjuster-session-active")
                .into());
            }
            let job = spawn()?;
            state.operation = Some((operation, job.id));
            job
        };
        self.began.notify_one();
        self.changed();
        Ok(job)
    }

    /// The mark of a job started with [`Self::begin_job`]; hold it in the body of the job.
    pub(crate) fn operating(self: &Arc<Self>, job: Uuid) -> Operating {
        Operating {
            service: self.clone(),
            job,
        }
    }

    /// Remember a failure for the clients. A cancelled operation is none.
    pub(crate) fn note_error(&self, error: &DeviceError) {
        if error.kind == ErrorKind::Cancelled {
            return;
        }
        tracing::warn!(%error, "polar adjuster");
        let reason = error.reason.as_ref();
        self.state.lock().last_error = Some(PolarAdjusterError {
            at: Timestamp(self.clock.now()),
            detail: error.message.clone(),
            reason: reason.map(|reason| reason.id.to_string()),
            reason_args: reason.map_or_default(|reason| reason.args.clone()),
        });
        self.changed();
    }

    /// Open the adjuster of the active profile. Moves nothing.
    pub(crate) async fn connect(self: &Arc<Self>) -> DeviceResult<PolarAdjusterIdentity> {
        let profile = self.profiles.active();
        let config = &profile.settings.polar_adjuster;
        if config.kind == PolarAdjusterKind::External {
            // There is nothing to open: the program comes to the daemon.
            return self.controller_identity();
        }
        let present = {
            let state = self.state.lock();
            state.link.as_ref().is_some_and(|link| {
                link.adjuster.is_connected()
                    && link.profile == profile.id
                    && link.kind == config.kind
                    && link.address == config.address
            })
        };
        if !present {
            self.disconnect().await?;
            let adjuster = self.build(config, &config.address)?;
            adjuster.connect().await.map_err(|error| {
                let detail = error.message.clone();
                if error.reason.is_some() || error.kind == ErrorKind::Cancelled {
                    error
                } else {
                    // An unopened port is no internal error.
                    DeviceError::new(ErrorKind::Driver, detail.clone())
                        .with_reason("polar-adjuster-connect-failed")
                        .with_arg("detail", detail)
                        .with_source(error)
                }
            })?;
            let watch = CancellationToken::new();
            {
                let mut state = self.state.lock();
                state.last_error = None;
                state.status = None;
                state.link = Some(Link {
                    adjuster: adjuster.clone(),
                    profile: profile.id,
                    kind: config.kind,
                    address: config.address.clone(),
                    watch: watch.clone(),
                });
            }
            // Some controllers keep settings of their own.
            let in_force = adjuster.settings();
            if in_force != kinds::to_library(config.kind, config.settings.as_ref()) {
                self.store_settings(profile.id, &in_force);
            }
            tokio::spawn(watch_link(Arc::downgrade(self), adjuster, watch));
            self.changed();
        }
        self.snapshot().identity.ok_or_else(|| {
            DeviceError::new(
                ErrorKind::Disconnected,
                "the connection to the polar adjuster was lost",
            )
            .with_reason("polar-adjuster-lost")
        })
    }

    /// Stop the axes and close the connection, if there is one. The connection is closed even
    /// when the stop could not be confirmed.
    ///
    /// # Errors
    /// An axis may still be moving.
    pub async fn disconnect(&self) -> DeviceResult<()> {
        let link = {
            let mut state = self.state.lock();
            state.status = None;
            state.link.take()
        };
        self.external.request_stop();
        let Some(link) = link else {
            let result = self.external.at_rest().await;
            if let Err(error) = &result {
                self.note_error(error);
            }
            return result;
        };
        link.watch.cancel();
        link.adjuster.request_stop();
        self.cancel_motion();
        let result = link.adjuster.disconnect().await;
        if let Err(error) = &result {
            self.note_error(error);
        }
        self.changed();
        result
    }

    /// Stop both axes at once without waiting; every request so far loses its permission to
    /// move them.
    pub fn request_stop(&self) {
        let link = self
            .state
            .lock()
            .link
            .as_ref()
            .map(|link| link.adjuster.clone());
        if let Some(adjuster) = link {
            adjuster.request_stop();
        }
        self.external.request_stop();
    }

    /// [`Self::request_stop`] when an alignment session drives the axes.
    pub(crate) fn request_session_stop(&self) {
        let aligning = matches!(
            self.state.lock().operation,
            Some((PolarAdjusterOperation::Align, _))
        );
        if aligning {
            self.request_stop();
        }
    }

    fn cancel_motion(&self) {
        let job = self.state.lock().operation;
        if let Some((
            PolarAdjusterOperation::Move
            | PolarAdjusterOperation::Home
            | PolarAdjusterOperation::Calibrate,
            job,
        )) = job
        {
            let _ = self.jobs.cancel(job);
        }
    }

    /// Stop both axes and wait until they rest. An alignment session goes on without the
    /// motors. Returns whether an adjuster is connected.
    ///
    /// # Errors
    /// An axis may still be moving.
    pub async fn stop(&self) -> DeviceResult<bool> {
        let link = self
            .state
            .lock()
            .link
            .as_ref()
            .map(|link| link.adjuster.clone());
        self.external.request_stop();
        let Some(adjuster) = link else {
            let result = self.external.at_rest().await;
            if let Err(error) = &result {
                self.note_error(error);
            }
            return result.map(|()| self.is_external() && self.external.controller().is_some());
        };
        // The call sends the stop, the future only waits for the axes.
        let stopped = adjuster.stop();
        self.cancel_motion();
        let result = stopped.await;
        if let Err(error) = &result {
            self.note_error(error);
        }
        result.map(|()| true)
    }

    /// Store the present position as home.
    ///
    /// # Errors
    /// The adjuster is not connected or in use.
    pub async fn set_home(&self) -> DeviceResult<()> {
        let (adjuster, _) = self.connected()?;
        self.idle()?;
        adjuster.set_home().await?;
        self.refresh(&*adjuster).await;
        Ok(())
    }

    fn idle(&self) -> DeviceResult<()> {
        if self.state.lock().operation.is_some() {
            return Err(busy());
        }
        Ok(())
    }

    /// Change the configuration in the profile and, while connected, in the controller.
    ///
    /// # Errors
    /// Another adjuster or address while one is connected, unusable values, or settings while
    /// the adjuster is in use.
    pub async fn configure(&self, request: PolarAdjusterConfigRequest) -> DeviceResult<()> {
        let mut profile = self.profiles.active();
        let address = request.address.trim();
        let link = {
            let state = self.state.lock();
            state
                .link
                .as_ref()
                .filter(|link| link.adjuster.is_connected())
                .map(|link| {
                    let same = link.kind == request.kind && link.address == address;
                    (link.adjuster.clone(), link.profile, same)
                })
        };
        if let Some((_, owner, same)) = &link {
            if !same {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "disconnect the polar adjuster before choosing another one or its address",
                )
                .with_reason("polar-adjuster-connected"));
            }
            profile = self.profiles.get(*owner).unwrap_or(profile);
        }
        let current = &profile.settings.polar_adjuster;
        if current.kind != request.kind {
            self.idle()?;
        }
        let external = request.kind == PolarAdjusterKind::External;
        // The other program has settings of its own.
        let address = if external { "" } else { address };
        let kept = (current.kind == request.kind)
            .then_some(current.settings)
            .flatten();
        let mut settings = kept;
        if request.kind != PolarAdjusterKind::None && !external {
            let adjuster = match link {
                Some((adjuster, ..)) => adjuster,
                // Refuses an unusable address as well.
                None => self.build(
                    &PolarAdjusterProfile {
                        kind: request.kind,
                        settings: kept,
                        ..PolarAdjusterProfile::default()
                    },
                    address,
                )?,
            };
            if let Some(wanted) = &request.settings {
                let wanted = kinds::to_library(request.kind, Some(wanted));
                let cap = wanted.oapa.move_cap;
                if request.kind == PolarAdjusterKind::Oapa
                    && cap > MOVE_CAP_WARN_ABOVE
                    && cap > adjuster.settings().oapa.move_cap
                    && !request.confirm_move_cap
                {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        format!(
                            "a move cap of {cap} arcminutes has to be confirmed: the platform \
                             must be able to travel that far"
                        ),
                    )
                    .with_reason("polar-adjuster-move-cap-unconfirmed")
                    .with_arg("arcmin", cap.to_string()));
                }
                self.idle()?;
                let applied = adjuster.apply_settings(wanted).await.map_err(explained)?;
                settings = Some(kinds::from_library(&applied));
            }
        }
        self.store(
            profile.id,
            &json!({
                "kind": request.kind,
                "address": address,
                "automatic": request.automatic.unwrap_or(current.automatic),
                "settings": settings,
            }),
        )?;
        self.changed();
        Ok(())
    }

    /// Keep the settings that are now in force.
    pub(crate) fn store_settings(&self, profile: Uuid, settings: &AdjusterSettings) {
        let settings = kinds::from_library(settings);
        if let Err(error) = self.store(profile, &json!({ "settings": settings })) {
            tracing::warn!(%error, "could not store the settings of the polar adjuster");
        }
    }

    fn store(&self, profile: Uuid, section: &serde_json::Value) -> DeviceResult<()> {
        let patch = json!({ "polarAdjuster": section });
        let (_, pointers) = self
            .profiles
            .patch_settings(profile, &patch, None)
            .map_err(|error| settings_invalid(error.to_string()))?;
        if !pointers.is_empty() {
            self.bus.emit(Event::Profile(ProfileEvent::SettingsChanged {
                id: profile,
                pointers,
            }));
        }
        Ok(())
    }

    /// Ask for the state now; `false` once the connection is gone.
    pub(crate) async fn refresh(&self, adjuster: &dyn PolarAdjuster) -> bool {
        if let Ok(status) = adjuster.status().await {
            let changed = {
                let mut state = self.state.lock();
                let changed = state.link.is_some() && state.status.as_ref() != Some(&status);
                if changed {
                    state.status = Some(status);
                }
                changed
            };
            if changed {
                self.changed();
            }
        }
        adjuster.is_connected()
    }
}

/// Keep the state current and notice a lost connection.
async fn watch_link(
    service: std::sync::Weak<PolarAdjusterService>,
    adjuster: Arc<dyn PolarAdjuster>,
    ended: CancellationToken,
) {
    loop {
        let Some(owner) = service.upgrade() else {
            return;
        };
        let present = tokio::select! {
            () = ended.cancelled() => return,
            present = owner.refresh(&*adjuster) => present,
        };
        if !present {
            if !ended.is_cancelled() {
                let _ = owner.disconnect().await;
                owner.note_error(
                    &DeviceError::new(
                        ErrorKind::Disconnected,
                        "the connection to the polar adjuster was lost",
                    )
                    .with_reason("polar-adjuster-lost"),
                );
            }
            return;
        }
        let pause = if owner.state.lock().operation.is_some() {
            BUSY_POLL
        } else {
            IDLE_POLL
        };
        let began = owner.began.clone();
        drop(owner);
        tokio::select! {
            () = ended.cancelled() => return,
            () = tokio::time::sleep(pause) => {}
            () = began.notified() => {}
        }
    }
}

fn status_dto(status: &AdjusterStatus) -> PolarAdjusterStatus {
    let position = |[azimuth_arcmin, altitude_arcmin]: [f64; 2]| PolarAdjusterPosition {
        azimuth_arcmin,
        altitude_arcmin,
    };
    PolarAdjusterStatus {
        state: status.state.clone(),
        moving: status.moving,
        position: position([status.azimuth, status.altitude]),
        home: status.home.map(position),
    }
}

fn busy() -> DeviceError {
    DeviceError::busy("the polar adjuster is in use").with_reason("polar-adjuster-busy")
}

fn settings_invalid(detail: String) -> DeviceError {
    DeviceError::invalid(detail.clone())
        .with_reason("polar-adjuster-settings-invalid")
        .with_arg("detail", detail)
}

/// Give a refusal of the driver library a reason.
fn explained(error: DeviceError) -> DeviceError {
    match error.kind {
        _ if error.reason.is_some() => error,
        ErrorKind::InvalidArgument => settings_invalid(error.message),
        ErrorKind::Busy => busy(),
        _ => error,
    }
}
