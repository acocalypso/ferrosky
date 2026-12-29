// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `observatory.open`: the counterpart to `observatory.secure`.
//!
//! The job checks the safety monitor, opens the dome, unparks the mount, starts tracking, lets
//! the dome follow, opens the flat cover and starts cooling. Unlike the safety jobs it takes
//! nothing away from a running job, and it ends at the first step that fails: a telescope must
//! not move below a dome that did not open.

use super::safety_jobs::{Steps, check_cancelled};
use super::{CoreHandle, Preemption};
use crate::dome_follow::FollowError;
use crate::jobs::{JobCtx, JobError, JobSnapshot, ResourceId};
use ferrosky_core::error::{DeviceError, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::TrackingMode;
use ferrosky_equipment::state::ShutterState;
use std::ops::ControlFlow;
use std::time::Duration;

/// Job kind of `POST /observatory/open`.
pub const OPEN_JOB_KIND: &str = "observatory.open";

/// Options of the open job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpenOptions {
    /// Let the dome follow the mount, when both can.
    pub follow_dome: bool,
    /// Start cooling the camera to the target temperature of the profile.
    pub cool_camera: bool,
}

/// `Break` ends the job after a failed step.
type Next = ControlFlow<()>;

const GO: Next = ControlFlow::Continue(());
const END: Next = ControlFlow::Break(());

impl CoreHandle {
    /// Open the observatory for a night. Job `observatory.open`; result `{"steps": [..]}`.
    ///
    /// # Errors
    /// A device or the sequencer is busy, or the daemon is shutting down.
    pub fn open_job(&self, options: OpenOptions) -> Result<JobSnapshot, JobError> {
        self.run_job(
            OPEN_JOB_KIND,
            ["sequencer", "mount", "dome", "flatDevice"]
                .map(ResourceId)
                .into(),
            Preemption::Never,
            move |core, ctx| async move {
                let mut steps = Steps::default();
                let _ = core.open_devices(&ctx, options, &mut steps).await;
                check_cancelled(&ctx)?;
                match steps.outcome() {
                    crate::jobs::JobOutcome::Succeeded(value) => Ok(value),
                    other => Err(other),
                }
            },
        )
    }

    async fn open_devices(&self, ctx: &JobCtx, options: OpenOptions, steps: &mut Steps) -> Next {
        self.check_safety(steps)?;
        ctx.progress(Some(0.1), Some("opening the dome"));
        self.open_dome(ctx, steps).await?;
        ctx.progress(Some(0.5), Some("starting the mount"));
        self.start_mount(steps).await?;
        self.start_following(options, steps)?;
        ctx.progress(Some(0.7), Some("opening the flat cover"));
        self.open_cover(ctx, steps).await?;
        self.start_cooling(options, steps)
    }

    fn check_safety(&self, steps: &mut Steps) -> Next {
        const STEP: &str = "check_safety";
        let chosen = self
            .profiles()
            .active()
            .settings
            .devices
            .safety_monitor
            .device_id
            .is_some();
        let monitor = self
            .equipment()
            .safety_monitor()
            .filter(|monitor| monitor.is_connected());
        match monitor {
            None if chosen => {
                steps.failed_by(
                    STEP,
                    &DeviceError::new(
                        ErrorKind::NotConnected,
                        "the safety monitor is not connected",
                    )
                    .with_reason("observatory-safety-missing"),
                );
                END
            }
            None => {
                steps.skipped(STEP, "the profile has no safety monitor");
                GO
            }
            Some(monitor) => {
                if monitor.state().status.and_then(|status| status.safe) == Some(true) {
                    steps.done(STEP, "the safety monitor reports safe");
                    GO
                } else {
                    steps.failed_by(
                        STEP,
                        &DeviceError::new(
                            ErrorKind::Conflict,
                            "the safety monitor does not report safe",
                        )
                        .with_reason("observatory-not-safe"),
                    );
                    END
                }
            }
        }
    }

    async fn open_dome(&self, ctx: &JobCtx, steps: &mut Steps) -> Next {
        const STEP: &str = "open_dome";
        let Some(dome) = self.equipment().dome().filter(|dome| dome.is_connected()) else {
            steps.skipped(STEP, "no dome is connected");
            return GO;
        };
        let shutter = || dome.state().status.and_then(|status| status.shutter);
        if !dome
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_set_shutter)
        {
            // A shutter worked by hand: it may report where it is, and then it counts.
            if matches!(shutter(), Some(position) if position != ShutterState::Open) {
                steps.failed_by(
                    STEP,
                    &DeviceError::new(
                        ErrorKind::Conflict,
                        "the shutter is not open; open it by hand",
                    )
                    .with_reason("observatory-open-by-hand"),
                );
                return END;
            }
            steps.skipped(STEP, "the dome has no shutter control");
            return GO;
        }
        if let Err(error) = self.move_shutter(true, &ctx.token).await {
            steps.failed_by(STEP, &error);
            return END;
        }
        if shutter().is_none_or(|shutter| shutter == ShutterState::Open) {
            steps.done(STEP, "the dome shutter is open");
            GO
        } else {
            steps.failed_by(
                STEP,
                &DeviceError::new(ErrorKind::Driver, "the shutter does not report open")
                    .with_reason("observatory-shutter-not-open"),
            );
            END
        }
    }

    async fn start_mount(&self, steps: &mut Steps) -> Next {
        let Some(mount) = self
            .equipment()
            .mount()
            .filter(|mount| mount.is_connected())
        else {
            steps.skipped("unpark_mount", "no mount is connected");
            steps.skipped("start_tracking", "no mount is connected");
            return GO;
        };
        if self.mount_writable().is_err() {
            steps.skipped("unpark_mount", "the mount is read-only on this instance");
            steps.skipped("start_tracking", "the mount is read-only on this instance");
            return GO;
        }
        if mount.state().status.is_some_and(|status| status.at_park) {
            if let Err(error) = self.check_unpark() {
                steps.failed_by("unpark_mount", &error);
                return END;
            }
            if let Err(error) = mount.unpark().await {
                steps.failed_by("unpark_mount", &error);
                return END;
            }
            steps.done("unpark_mount", "the mount is unparked");
        } else {
            steps.skipped("unpark_mount", "the mount is not parked");
        }
        let state = mount.state();
        if state.status.is_some_and(|status| status.tracking) {
            steps.skipped("start_tracking", "the mount tracks already");
        } else if state.capabilities.is_some_and(|caps| caps.can_set_tracking) {
            if let Err(error) = mount.set_tracking(TrackingMode::Sidereal).await {
                steps.failed_by("start_tracking", &error);
                return END;
            }
            steps.done("start_tracking", "the mount tracks the stars");
        } else {
            steps.skipped("start_tracking", "the mount controls its tracking itself");
        }
        GO
    }

    fn start_following(&self, options: OpenOptions, steps: &mut Steps) -> Next {
        const STEP: &str = "follow_dome";
        if !options.follow_dome {
            steps.skipped(STEP, "not requested");
            return GO;
        }
        match self.dome_follower().start_from_park(self) {
            Ok(_) => steps.done(STEP, "the dome follows the mount"),
            // Nothing to follow with: no dome, a roll-off roof, or no mount.
            Err(error @ (FollowError::NoDome | FollowError::NoMount | FollowError::CannotSlew)) => {
                steps.skipped(STEP, error.to_string());
            }
            Err(error) => {
                steps.failed_by(STEP, &follow_error(error));
                return END;
            }
        }
        GO
    }

    async fn open_cover(&self, ctx: &JobCtx, steps: &mut Steps) -> Next {
        const STEP: &str = "open_cover";
        let flat = self
            .equipment()
            .flat_device()
            .filter(|flat| flat.is_connected());
        let Some(flat) = flat else {
            steps.skipped(STEP, "no flat device is connected");
            return GO;
        };
        if !flat
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_set_cover)
        {
            steps.skipped(STEP, "the flat device has no cover");
            return GO;
        }
        match flat.open_cover(&ctx.token).await {
            Ok(()) => {
                steps.done(STEP, "the flat cover is open");
                GO
            }
            Err(error) => {
                steps.failed_by(STEP, &error);
                END
            }
        }
    }

    /// Cooling takes minutes and hinders nothing, so it runs on as a job of its own.
    fn start_cooling(&self, options: OpenOptions, steps: &mut Steps) -> Next {
        const STEP: &str = "cool_camera";
        if !options.cool_camera {
            steps.skipped(STEP, "not requested");
            return GO;
        }
        let camera = self
            .equipment()
            .camera()
            .filter(|camera| camera.is_connected());
        let Some(camera) = camera else {
            steps.skipped(STEP, "no camera is connected");
            return GO;
        };
        if !camera
            .state()
            .capabilities
            .is_some_and(|caps| caps.can_set_temperature)
        {
            steps.skipped(STEP, "the camera has no cooler control");
            return GO;
        }
        let settings = &self.profiles().active().settings.camera;
        let duration = Duration::from_secs_f64(settings.cooling_duration_s.clamp(0.0, 3600.0));
        match self.cooling_job(DeviceKind::Camera, settings.cooling_target_c, duration) {
            Ok(_) => {
                steps.done(STEP, "the camera is cooling down");
                GO
            }
            Err(error) => {
                steps.failed_by(STEP, &job_error(&error));
                END
            }
        }
    }
}

/// Why the dome does not follow, as a device error with its reason.
fn follow_error(error: FollowError) -> DeviceError {
    let reason = match error {
        FollowError::NoGeometry => "dome-geometry-missing",
        FollowError::GemAxis => "dome-geometry-gem-axis",
        _ => "dome-follow-unavailable",
    };
    DeviceError::new(ErrorKind::Conflict, error.to_string()).with_reason(reason)
}

/// Why the cooling did not start, as a device error with its reason.
fn job_error(error: &JobError) -> DeviceError {
    let text = error.to_string();
    match error {
        JobError::ResourceBusy {
            resource,
            blocking_job,
            ..
        } => DeviceError::new(ErrorKind::Busy, text)
            .with_reason("resource-busy")
            .with_arg("resource", resource.0)
            .with_arg("job", blocking_job.to_string()),
        JobError::PeerReadOnly { leader, .. } => DeviceError::new(ErrorKind::PeerReadOnly, text)
            .with_reason("peer-read-only")
            .with_arg("leader", leader.as_deref().unwrap_or("-")),
        JobError::ShuttingDown => {
            DeviceError::new(ErrorKind::Conflict, text).with_reason("daemon-shutting-down")
        }
    }
}
