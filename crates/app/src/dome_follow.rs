// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.WPF.Base/ViewModel/Equipment/Dome/DomeFollower.cs

//! A dome that follows the mount, with the slit geometry of the profile. A sequence switches it with
//! its steps, a person with `PUT /devices/dome/following`; both use this one follower.

mod geometry;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use crate::CoreHandle;
use crate::jobs::{JobError, JobOutcome, JobSnapshot, JobSpec, ResourceId};
use ferrosky_astrometry::Astrometry;
use ferrosky_core::{
    CancellationToken,
    coords::Epoch,
    error::{DeviceError, ErrorKind},
    kind::DeviceKind,
    units::Angle,
};
use ferrosky_equipment::{AlignmentMode, DomeHandle, MountHandle, ShutterState};
use ferrosky_profile::settings::DomeSettings;
use parking_lot::Mutex;
use tokio::time::{self, Instant};
use uuid::Uuid;

const FOLLOW_POLL: Duration = Duration::from_secs(2);
const SYNC_POLL: Duration = Duration::from_millis(200);
/// How long stopping the follower waits for its dome motion to be cancelled.
const STOP_WAIT: Duration = Duration::from_secs(5);
const DOME: ResourceId = ResourceId("dome");
const MOUNT: ResourceId = ResourceId("mount");

/// Why the dome cannot follow the mount.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FollowError {
    /// No mount is connected.
    #[error("dome synchronization requires a connected mount")]
    NoMount,
    /// No dome is connected.
    #[error("dome synchronization requires a connected dome")]
    NoDome,
    /// The dome cannot rotate to an azimuth.
    #[error("the dome driver does not support azimuth slewing")]
    CannotSlew,
    /// The profile has no measured dome geometry.
    #[error("configure measured dome geometry in the active profile before synchronization")]
    NoGeometry,
    /// The mount does not say how it is aligned.
    #[error("mount alignment mode is unavailable")]
    NoAlignment,
    /// The geometry describes a German mount, and the mount is none.
    #[error("GEM axis length must be zero for an alt-az or fork mount")]
    GemAxis,
    /// The timeout of the geometry is no duration.
    #[error("invalid dome synchronization timeout")]
    Timeout,
    /// The daemon is shutting down.
    #[error("the daemon is shutting down")]
    ShuttingDown,
}

/// The one controller of the dome follower.
#[derive(Default)]
pub struct DomeFollower {
    active: Mutex<Option<Active>>,
    operation: Arc<tokio::sync::Mutex<()>>,
}

#[derive(Clone)]
struct Active {
    id: Uuid,
    setup: Setup,
}

#[derive(Clone)]
struct Setup {
    mount: MountHandle,
    dome: DomeHandle,
    profile: Uuid,
    geometry: DomeSettings,
    mode: AlignmentMode,
    timeout: Duration,
    /// A person asked for following: the first motion may take the dome out of its park position.
    /// It counts once, so a dome parked later stays parked.
    leave_park: Arc<AtomicBool>,
}

enum Plan {
    Aligned,
    Moving,
    Hold(&'static str),
    Slew(f64),
}

impl DomeFollower {
    /// Whether the dome follows the mount now.
    #[must_use]
    pub fn is_active(&self, core: &CoreHandle) -> bool {
        self.active
            .lock()
            .as_ref()
            .and_then(|active| core.jobs().get(active.id))
            .is_some_and(|job| !job.state.is_finished())
    }

    /// Rotate the dome to the mount once and wait until it is aligned.
    ///
    /// # Errors
    /// Following is not possible, or the dome did not align in time.
    pub async fn align_once(
        &self,
        core: &CoreHandle,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let setup = Setup::read(core).map_err(|error| error.to_string())?;
        self.align(core, &setup, cancel).await
    }

    /// Synchronize before the next item if software following is disabled.
    ///
    /// Like N.I.N.A.'s `ShouldTrigger`, the trigger is skipped with a logged warning when it
    /// cannot apply: a disconnected or parked mount or dome, missing geometry, or a dome without
    /// a valid azimuth. Only a synchronization that was started can fail the next item. The
    /// explicit `dome.synchronizeDome` instruction keeps reporting these conditions as errors.
    ///
    /// # Errors
    /// A synchronization that was started failed.
    pub async fn trigger(
        &self,
        core: &CoreHandle,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if self.is_active(core) {
            return Ok(());
        }
        let plan = Setup::read(core)
            .map_err(|error| error.to_string())
            .and_then(|setup| setup.plan(core, false).map(|plan| (setup, plan)));
        match plan {
            Ok((setup, Plan::Slew(_))) => self.align(core, &setup, cancel).await,
            Ok((_, Plan::Hold(reason))) => {
                tracing::warn!(reason, "dome synchronization trigger skipped");
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(reason) => {
                tracing::warn!(%reason, "dome synchronization trigger skipped");
                Ok(())
            }
        }
    }

    /// Confirm alignment before a sequence takes a light frame while the dome follows. `required`
    /// says that the sequence itself switched following on: then its end is an error.
    ///
    /// # Errors
    /// The follower ended with an error, or the dome did not align in time.
    pub async fn before_capture(
        &self,
        core: &CoreHandle,
        required: bool,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let active = self.active.lock().clone();
        let Some(active) = active else {
            return Ok(());
        };
        let job = core.jobs().get(active.id);
        if job.as_ref().is_none_or(|job| job.state.is_finished()) {
            return match job {
                _ if !required => Ok(()),
                Some(job) => Err(job_error(&job)),
                None => Err("lost the dome follower job".into()),
            };
        }
        self.align(core, &active.setup, cancel).await
    }

    /// End following without waiting for it.
    ///
    /// This does not block: a background task waits up to [`STOP_WAIT`] for the follower and
    /// its dome motion to stop and logs a warning if the dome is still moving.
    pub fn cancel(&self, core: &CoreHandle) {
        if let Some(active) = self.active.lock().take() {
            let _ = core.jobs().cancel(active.id);
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                let core = core.clone();
                runtime.spawn(async move {
                    if !settle(&core, active.id).await {
                        tracing::warn!(
                            job = %active.id,
                            "dome follower motion did not stop within {} s",
                            STOP_WAIT.as_secs()
                        );
                    }
                });
            }
        }
    }

    /// Like [`Self::start`] for a person: a parked dome leaves its park position, as soon as the
    /// mount is unparked and it is safe to move.
    ///
    /// # Errors
    /// Following is not possible.
    pub fn start_from_park(&self, core: &CoreHandle) -> Result<bool, FollowError> {
        let started = self.start(core)?;
        if let Some(active) = self.active.lock().as_ref() {
            active.setup.leave_park.store(true, Ordering::Relaxed);
        }
        Ok(started)
    }

    /// Let the dome follow the mount until [`Self::stop`]. True when this call started it, false
    /// when it followed already.
    ///
    /// # Errors
    /// Following is not possible.
    pub fn start(&self, core: &CoreHandle) -> Result<bool, FollowError> {
        let mut active = self.active.lock();
        if active
            .as_ref()
            .and_then(|state| core.jobs().get(state.id))
            .is_some_and(|job| !job.state.is_finished())
        {
            return Ok(false);
        }
        let setup = Setup::read(core)?;
        let job_core = core.clone();
        let job_setup = setup.clone();
        let operation = self.operation.clone();
        let job = core
            .jobs()
            .spawn(
                JobSpec {
                    kind: "dome.follow",
                    resources: vec![ResourceId("domeFollower")],
                    preempt: false,
                },
                move |ctx| async move {
                    match follow(&job_core, &job_setup, &operation, &ctx.token).await {
                        Ok(()) => JobOutcome::Cancelled,
                        Err(message) => JobOutcome::Failed {
                            kind: ErrorKind::Conflict,
                            message,
                            extra: serde_json::Map::new(),
                        }
                        .with_reason("dome-follow-ended", []),
                    }
                },
            )
            .map_err(|_| FollowError::ShuttingDown)?;
        *active = Some(Active { id: job.id, setup });
        Ok(true)
    }

    /// End following and wait until its motion has stopped.
    ///
    /// # Errors
    /// The motion did not stop in time.
    pub async fn stop(&self, core: &CoreHandle, cancel: &CancellationToken) -> Result<(), String> {
        let active = self.active.lock().take();
        if let Some(active) = active {
            let _ = core.jobs().cancel(active.id);
            let stopped = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                stopped = settle(core, active.id) => stopped,
            };
            if !stopped {
                return Err(format!(
                    "dome follower motion did not stop within {} s",
                    STOP_WAIT.as_secs()
                ));
            }
        }
        Ok(())
    }

    async fn align(
        &self,
        core: &CoreHandle,
        setup: &Setup,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let deadline = Instant::now() + setup.timeout;
        let _guard = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(()),
            guard = time::timeout_at(deadline, self.operation.lock()) => {
                guard.map_err(|_| "timed out waiting for the active dome operation")?
            },
        };
        while !cancel.is_cancelled() && Instant::now() < deadline {
            match setup.plan(core, false)? {
                Plan::Aligned => return Ok(()),
                Plan::Moving => (),
                Plan::Hold(reason) => return Err(reason.into()),
                Plan::Slew(_) => {
                    slew(core, setup, deadline, cancel).await?;
                }
            }
            tokio::select! {
                () = cancel.cancelled() => return Ok(()),
                () = time::sleep(SYNC_POLL) => (),
            }
        }
        if cancel.is_cancelled() {
            Ok(())
        } else {
            Err("dome did not align within the configured timeout".into())
        }
    }
}

impl Setup {
    fn read(core: &CoreHandle) -> Result<Self, FollowError> {
        let profile = core.profiles().active();
        let equipment = core.equipment();
        let mount = equipment
            .mount()
            .filter(|mount| mount.is_connected())
            .ok_or(FollowError::NoMount)?;
        let dome = equipment
            .dome()
            .filter(|dome| dome.is_connected())
            .ok_or(FollowError::NoDome)?;
        let mount_state = mount.state();
        let dome_state = dome.state();
        if !dome_state.capabilities.is_some_and(|caps| caps.can_slew) {
            return Err(FollowError::CannotSlew);
        }
        let geometry = profile
            .settings
            .dome
            .clone()
            .or_else(|| {
                (mount_state.device.backend == "sim" && dome_state.device.backend == "sim").then(
                    || DomeSettings {
                        radius_mm: 1000.0,
                        ..DomeSettings::default()
                    },
                )
            })
            .ok_or(FollowError::NoGeometry)?;
        let mode = mount_state
            .capabilities
            .ok_or(FollowError::NoAlignment)?
            .alignment_mode;
        if mode != AlignmentMode::GermanPolar && geometry.gem_axis_mm != 0.0 {
            return Err(FollowError::GemAxis);
        }
        let timeout = Duration::try_from_secs_f64(geometry.sync_timeout_s)
            .map_err(|_| FollowError::Timeout)?;
        Ok(Self {
            mount,
            dome,
            profile: profile.id,
            geometry,
            mode,
            timeout,
            leave_park: Arc::default(),
        })
    }

    fn plan(&self, core: &CoreHandle, owns_dome: bool) -> Result<Plan, String> {
        let profile = core.profiles().active();
        let mount_state = self.mount.state();
        let dome_state = self.dome.state();
        if profile.id != self.profile || !mount_state.connected || !dome_state.connected {
            return Err("dome following lost its original equipment or observing profile".into());
        }
        let mount_status = mount_state
            .status
            .ok_or("mount state is unavailable for dome synchronization")?;
        let dome_status = dome_state
            .status
            .ok_or("dome state is unavailable for synchronization")?;
        let dome_parked = if dome_status.at_park == Some(true) {
            !self.leave_park.load(Ordering::Relaxed)
        } else {
            self.leave_park.store(false, Ordering::Relaxed);
            false
        };
        if mount_status.at_park || dome_parked {
            return Ok(Plan::Hold(
                "dome synchronization is held while the mount or dome is parked",
            ));
        }
        if !mount_status.pointing_known {
            return Ok(Plan::Hold(
                "dome synchronization waits until the mount knows its position; sync it once",
            ));
        }
        if !(0.0..=90.0).contains(&mount_status.alt.deg()) {
            return Ok(Plan::Hold(
                "dome synchronization needs a valid altitude above the horizon",
            ));
        }
        if !safe_to_move(core) {
            return Ok(Plan::Hold(
                "dome synchronization is held until the safety monitor reports safe",
            ));
        }
        if dome_status.shutter == Some(ShutterState::Error) {
            return Ok(Plan::Hold(
                "dome synchronization is held because the shutter reports an error",
            ));
        }
        if mount_status.slewing
            || dome_status.slewing
            || matches!(
                dome_status.shutter,
                Some(ShutterState::Opening | ShutterState::Closing)
            )
            || core.jobs().holder(&MOUNT).is_some()
            || (!owns_dome && core.jobs().holder(&DOME).is_some())
        {
            return Ok(Plan::Moving);
        }
        let site = &profile.settings.site;
        let latitude = mount_status
            .site
            .map_or(Angle::from_deg(site.latitude_deg), |site| site.latitude);
        let longitude = mount_status
            .site
            .map_or(Angle::from_deg(site.longitude_deg), |site| site.longitude);
        let (sky, _) =
            Astrometry::from_iers(core.clock().now(), core.iers().map(AsRef::as_ref), None);
        let position = sky.transform(mount_status.coordinates_j2000, Epoch::JNow);
        let lst = mount_status.sidereal_time;
        let lst = if lst.rad().is_finite() {
            lst
        } else {
            sky.local_sidereal_time(longitude)
        };
        let hour = lst - position.ra;
        let Some(target) = geometry::target_azimuth(
            &self.geometry,
            self.mode,
            latitude,
            hour,
            position.dec,
            mount_status.pier_side,
        )?
        else {
            return Ok(Plan::Aligned);
        };
        let current = dome_status
            .azimuth_deg
            .filter(|angle| angle.is_finite())
            .ok_or("the dome did not report a valid azimuth")?;
        let distance = (current - target + 180.0).rem_euclid(360.0) - 180.0;
        if distance.abs() > self.geometry.azimuth_tolerance_deg {
            Ok(Plan::Slew(target))
        } else {
            Ok(Plan::Aligned)
        }
    }
}

/// Wait up to [`STOP_WAIT`] until the cancelled follower and any dome motion job have ended.
async fn settle(core: &CoreHandle, follower: Uuid) -> bool {
    let deadline = Instant::now() + STOP_WAIT;
    let finished = core
        .jobs()
        .wait(follower, STOP_WAIT)
        .await
        .is_none_or(|job| job.state.is_finished());
    if !finished {
        return false;
    }
    // The follower cancels its dome motion job when it ends. Wait for that job to release
    // the dome as well, so a disabled follower does not leave the dome slewing.
    while let Some(motion) = core.jobs().holder(&DOME).filter(|id| {
        core.jobs()
            .get(*id)
            .is_some_and(|job| job.kind == "dome.synchronize")
    }) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let _ = core.jobs().cancel(motion);
        core.jobs().wait(motion, remaining).await;
        if core.jobs().holder(&DOME) == Some(motion) {
            return false;
        }
    }
    true
}

fn safe_to_move(core: &CoreHandle) -> bool {
    core.equipment().safety_monitor().map_or_else(
        || {
            core.profiles()
                .active()
                .settings
                .devices
                .safety_monitor
                .device_id
                .is_none()
        },
        |monitor| {
            let state = monitor.state();
            state.connected && state.status.and_then(|status| status.safe) == Some(true)
        },
    )
}

async fn follow(
    core: &CoreHandle,
    setup: &Setup,
    operation: &tokio::sync::Mutex<()>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    loop {
        {
            let _guard = tokio::select! {
                biased;
                () = cancel.cancelled() => return Ok(()),
                guard = operation.lock() => guard,
            };
            if matches!(setup.plan(core, false)?, Plan::Slew(_)) {
                slew(core, setup, Instant::now() + setup.timeout, cancel).await?;
            }
        }
        tokio::select! {
            () = cancel.cancelled() => return Ok(()),
            () = time::sleep(FOLLOW_POLL) => (),
        }
    }
}

async fn slew(
    core: &CoreHandle,
    setup: &Setup,
    deadline: Instant,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let setup = setup.clone();
    let core_for_job = core.clone();
    let job = match core.equipment_motion_job(
        DeviceKind::Dome,
        "dome.synchronize",
        move |token| async move {
            match setup
                .plan(&core_for_job, true)
                .map_err(|error| DeviceError::new(ErrorKind::Conflict, error))?
            {
                Plan::Aligned | Plan::Moving => Ok(()),
                Plan::Hold(reason) => Err(DeviceError::new(ErrorKind::Conflict, reason)),
                Plan::Slew(target) => setup.dome.slew_to(target, &token).await,
            }
        },
    ) {
        Ok(job) => job,
        Err(JobError::ResourceBusy { .. }) => return Ok(()),
        Err(error) => return Err(error.to_string()),
    };
    let _movement = Movement { core, id: job.id };
    let remaining = deadline.saturating_duration_since(Instant::now());
    let completed = tokio::select! {
        biased;
        () = cancel.cancelled() => return Ok(()),
        completed = core.jobs().wait(job.id, remaining) => completed,
    }
    .ok_or("lost the dome synchronization job")?;
    if matches!(completed.outcome, Some(JobOutcome::Succeeded(_))) {
        Ok(())
    } else {
        Err(job_error(&completed))
    }
}

struct Movement<'a> {
    core: &'a CoreHandle,
    id: Uuid,
}

impl Drop for Movement<'_> {
    fn drop(&mut self) {
        let _ = self.core.jobs().cancel(self.id);
    }
}

fn job_error(job: &JobSnapshot) -> String {
    match &job.outcome {
        Some(JobOutcome::Failed { message, .. }) => message.clone(),
        Some(JobOutcome::Cancelled) => "dome operation was cancelled".into(),
        _ => "dome operation did not complete successfully".into(),
    }
}
