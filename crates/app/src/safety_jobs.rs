// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observatory-wide safety jobs: `observatory.stop` and `observatory.secure` (M14, T146).
//!
//! Both jobs claim every device resource with `preempt`, so they cancel whatever holds a
//! resource (the sequence, a capture, a slew, an autofocus run) and then own the observatory for
//! their run. While one runs, a new job that needs a device gets `409` with `blockingJobId`.
//! Every step runs even when an earlier one fails; the job result lists each step as `done`,
//! `skipped` (no such device, or nothing to do) or `failed`.

use super::{CoreHandle, Preemption, failed};
use crate::jobs::{JobCtx, JobError, JobOutcome, JobSnapshot, ResourceId};
use ferrosky_core::error::{DeviceError, ErrorKind, ErrorReason};
use ferrosky_equipment::CameraHandle;
use ferrosky_equipment::state::{CameraActivity, ShutterState};
use ferrosky_guiding::GuiderState;
use serde_json::{Value, json};
use std::time::Duration;

/// Job kind of `POST /observatory/stop`.
pub const STOP_JOB_KIND: &str = "observatory.stop";
/// Job kind of `POST /observatory/secure`.
pub const SECURE_JOB_KIND: &str = "observatory.secure";

/// Every resource a safety job claims. `sequencer` is the running sequence; the others are the
/// device slots and the jobs that work on several of them.
const RESOURCES: [&str; 16] = [
    "sequencer",
    "autofocus",
    "platesolve",
    "camera",
    "cameraCooler",
    "guideCamera",
    "guideCameraCooler",
    "mount",
    "focuser",
    "filterWheel",
    "rotator",
    "dome",
    "domeFollower",
    "flatDevice",
    "guider",
    crate::polar_adjuster::RESOURCE,
];

/// Options of the secure job.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SecureOptions {
    /// Warm the camera at the end (the profile's warming duration).
    pub warm_camera: bool,
}

/// What a step did.
#[derive(Clone, Copy)]
enum Status {
    Done,
    Skipped,
    Failed,
}

/// The ordered log of a safety job.
#[derive(Default)]
pub(super) struct Steps(Vec<(&'static str, Status, String, Option<ErrorReason>)>);

impl Steps {
    fn push(&mut self, step: &'static str, status: Status, message: impl Into<String>) {
        self.0.push((step, status, message.into(), None));
    }

    /// A step that failed with an error, whose reason goes along for a text in the reader's
    /// language.
    pub(super) fn failed_by(&mut self, step: &'static str, error: &DeviceError) {
        let reason = error.reason.clone();
        self.0
            .push((step, Status::Failed, error.to_string(), reason));
    }

    pub(super) fn done(&mut self, step: &'static str, message: impl Into<String>) {
        self.push(step, Status::Done, message);
    }

    pub(super) fn skipped(&mut self, step: &'static str, message: impl Into<String>) {
        self.push(step, Status::Skipped, message);
    }

    pub(super) fn failed(&mut self, step: &'static str, message: impl Into<String>) {
        self.push(step, Status::Failed, message);
    }

    fn failed_names(&self) -> Vec<&'static str> {
        self.0
            .iter()
            .filter(|(_, status, ..)| matches!(status, Status::Failed))
            .map(|(step, ..)| *step)
            .collect()
    }

    fn to_json(&self) -> Value {
        Value::Array(
            self.0
                .iter()
                .map(|(step, status, message, reason)| {
                    let mut item = json!({
                        "step": step,
                        "status": match status {
                            Status::Done => "done",
                            Status::Skipped => "skipped",
                            Status::Failed => "failed",
                        },
                        "message": message,
                    });
                    if let Some(reason) = reason {
                        item["reason"] = json!(reason.id);
                        if !reason.args.is_empty() {
                            item["reasonArgs"] = json!(reason.args);
                        }
                    }
                    item
                })
                .collect(),
        )
    }

    /// The job outcome: the steps as result, or a failure that names the failed steps and
    /// carries all of them.
    pub(super) fn outcome(&self) -> JobOutcome {
        let names = self.failed_names();
        let steps = self.to_json();
        if names.is_empty() {
            return JobOutcome::Succeeded(json!({ "steps": steps }));
        }
        let joined = names.join(", ");
        let mut outcome = failed(
            ErrorKind::Driver,
            format!("not every step succeeded ({joined}); check the device states"),
        )
        .with_reason("observatory-step-failed", [("steps".to_owned(), joined)]);
        if let JobOutcome::Failed { extra, .. } = &mut outcome {
            extra.insert("steps".into(), steps);
        }
        outcome
    }
}

impl CoreHandle {
    /// Stop the sequence, cancel every job, abort exposures and halt moving devices.
    /// Job `observatory.stop`; result `{"steps": [..]}`.
    ///
    /// # Errors
    /// The daemon is shutting down.
    pub fn stop_all_job(&self) -> Result<JobSnapshot, JobError> {
        self.safety_job(STOP_JOB_KIND, SecureOptions::default(), false)
    }

    /// Stop everything like [`Self::stop_all_job`], then stop guiding, park the mount, close
    /// and park the dome, close the flat cover and optionally warm the camera. A secure job
    /// that is already running is returned instead of starting a second one.
    /// Job `observatory.secure`; result `{"steps": [..]}`.
    ///
    /// # Errors
    /// The daemon is shutting down.
    pub fn secure_job(&self, options: SecureOptions) -> Result<JobSnapshot, JobError> {
        if let Some(running) = self
            .jobs()
            .list(None, Some(SECURE_JOB_KIND))
            .into_iter()
            .find(|job| !job.state.is_finished())
        {
            return Ok(running);
        }
        self.safety_job(SECURE_JOB_KIND, options, true)
    }

    fn safety_job(
        &self,
        kind: &'static str,
        options: SecureOptions,
        secure: bool,
    ) -> Result<JobSnapshot, JobError> {
        // Its axes stop before anything waits for a job to end.
        self.polar_adjuster().request_stop();
        let sequence_running = self.jobs().holder(&ResourceId("sequencer")).is_some();
        let mut blockers: Vec<_> = RESOURCES
            .iter()
            .filter_map(|name| self.jobs().holder(&ResourceId(name)))
            .collect();
        blockers.sort_unstable();
        blockers.dedup();
        // The sequence job is one of the blockers; report the others separately.
        let other_jobs = blockers.len().saturating_sub(usize::from(sequence_running));
        self.run_job(
            kind,
            RESOURCES.iter().map(|name| ResourceId(name)).collect(),
            Preemption::Any,
            move |core, ctx| async move {
                let mut steps = Steps::default();
                if sequence_running {
                    steps.done("stop_sequence", "the sequence was cancelled");
                } else {
                    steps.skipped("stop_sequence", "no sequence is running");
                }
                if other_jobs > 0 {
                    steps.done("cancel_jobs", format!("{other_jobs} job(s) were cancelled"));
                } else {
                    steps.skipped("cancel_jobs", "no other job is running");
                }
                core.abort_exposures(&mut steps).await;
                if secure {
                    core.secure_devices(&ctx, options, &mut steps).await?;
                } else {
                    core.halt_motion(&mut steps).await;
                    check_cancelled(&ctx)?;
                }
                match steps.outcome() {
                    JobOutcome::Succeeded(value) => Ok(value),
                    other => Err(other),
                }
            },
        )
    }

    /// Abort a running exposure of the camera and of the guide camera. While the guider runs, the
    /// guide camera is its own: an exposure taken away from it would look like a broken camera.
    async fn abort_exposures(&self, steps: &mut Steps) {
        let cameras = [
            ("abort_exposure", self.equipment().camera(), "camera"),
            (
                "abort_guide_exposure",
                self.equipment().guide_camera(),
                "guide camera",
            ),
        ];
        for (step, camera, label) in cameras {
            let Some(camera) = camera.filter(|camera| camera.is_connected()) else {
                steps.skipped(step, format!("no {label} is connected"));
                continue;
            };
            if step == "abort_guide_exposure" && self.guider_runs() {
                steps.skipped(step, "the guide camera belongs to the guider");
                continue;
            }
            let exposing = camera
                .state()
                .status
                .is_some_and(|status| status.state == CameraActivity::Exposing);
            if !exposing {
                steps.skipped(step, format!("the {label} is not exposing"));
                continue;
            }
            match camera.abort().await {
                Ok(()) => steps.done(step, format!("the {label} exposure was aborted")),
                Err(error) => steps.failed_by(step, &error),
            }
        }
    }

    fn guider_runs(&self) -> bool {
        !matches!(
            self.guider().status().state,
            GuiderState::Disconnected | GuiderState::Connecting | GuiderState::Stopped
        )
    }

    /// Halt every device that is moving.
    async fn halt_motion(&self, steps: &mut Steps) {
        let equipment = self.equipment().clone();
        match equipment.mount().filter(|m| m.is_connected()) {
            None => steps.skipped("stop_mount", "no mount is connected"),
            Some(mount) => {
                let moving = mount
                    .state()
                    .status
                    .is_some_and(|status| status.slewing || status.pulse_guiding);
                if !moving {
                    // Stopping an idle mount would stop its tracking on some drivers.
                    steps.skipped("stop_mount", "the mount is not moving");
                } else if self.mount_writable().is_err() {
                    steps.skipped("stop_mount", "the mount is read-only on this instance");
                } else {
                    match mount.stop().await {
                        Ok(()) => steps.done("stop_mount", "the mount was stopped"),
                        Err(error) => steps.failed_by("stop_mount", &error),
                    }
                }
            }
        }
        match self.polar_adjuster().stop().await {
            Ok(true) => steps.done("stop_polar_adjuster", "the polar adjuster is at rest"),
            Ok(false) => steps.skipped("stop_polar_adjuster", "no polar adjuster is connected"),
            Err(error) => steps.failed_by("stop_polar_adjuster", &error),
        }
        match equipment.focuser().filter(|f| f.is_connected()) {
            None => steps.skipped("stop_focuser", "no focuser is connected"),
            Some(focuser) => {
                if focuser.state().status.is_some_and(|status| status.moving) {
                    match focuser.halt().await {
                        Ok(()) => steps.done("stop_focuser", "the focuser was halted"),
                        Err(error) => steps.failed_by("stop_focuser", &error),
                    }
                } else {
                    steps.skipped("stop_focuser", "the focuser is not moving");
                }
            }
        }
        match equipment.rotator().filter(|r| r.is_connected()) {
            None => steps.skipped("stop_rotator", "no rotator is connected"),
            Some(rotator) => {
                let can_halt = rotator.state().capabilities.is_some_and(|c| c.can_halt);
                if can_halt && rotator.state().status.is_some_and(|status| status.moving) {
                    match rotator.halt().await {
                        Ok(()) => steps.done("stop_rotator", "the rotator was halted"),
                        Err(error) => steps.failed_by("stop_rotator", &error),
                    }
                } else {
                    steps.skipped("stop_rotator", "the rotator is not moving");
                }
            }
        }
        // A dome shutter that is closing keeps closing, and so does a cover: halting them
        // would leave the equipment open.
        match equipment.dome().filter(|d| d.is_connected()) {
            None => steps.skipped("stop_dome", "no dome is connected"),
            Some(dome) => {
                let state = dome.state();
                let can_halt = state.capabilities.is_some_and(|c| c.can_halt);
                if can_halt && state.status.is_some_and(|status| status.slewing) {
                    match dome.halt().await {
                        Ok(()) => steps.done("stop_dome", "the dome rotation was halted"),
                        Err(error) => steps.failed_by("stop_dome", &error),
                    }
                } else {
                    steps.skipped("stop_dome", "the dome is not rotating");
                }
            }
        }
    }

    /// The device steps of `observatory.secure`, in order.
    #[allow(clippy::too_many_lines)] // One linear list of safety steps; splitting hides the order.
    async fn secure_devices(
        &self,
        ctx: &JobCtx,
        options: SecureOptions,
        steps: &mut Steps,
    ) -> Result<(), JobOutcome> {
        let equipment = self.equipment().clone();
        self.halt_motion(steps).await;

        ctx.progress(Some(0.2), Some("stopping guiding"));
        if self.guider_runs() {
            match self.guider().stop().await {
                Ok(()) => steps.done("stop_guiding", "guiding was stopped"),
                Err(error) => steps.failed_by("stop_guiding", &super::guider_error(&error)),
            }
        } else {
            steps.skipped("stop_guiding", "the guider is not running");
        }
        check_cancelled(ctx)?;

        ctx.progress(Some(0.35), Some("parking the mount"));
        let mut mount_parked = None;
        match equipment.mount().filter(|m| m.is_connected()) {
            None => steps.skipped("park_mount", "no mount is connected"),
            Some(mount) => {
                if mount.state().status.is_some_and(|status| status.at_park) {
                    steps.done("park_mount", "the mount was already parked");
                    mount_parked = Some(true);
                } else if self.mount_writable().is_err() {
                    steps.skipped("park_mount", "the mount is read-only on this instance");
                    let rules = self.profiles().active().settings.dome_safety;
                    if rules.stay_open_with_read_only_mount {
                        mount_parked = Some(false);
                    }
                } else {
                    match mount.park(&ctx.token).await {
                        Ok(()) => {
                            steps.done("park_mount", "the mount is parked");
                            mount_parked = Some(true);
                        }
                        Err(error) => {
                            steps.failed_by("park_mount", &error);
                            mount_parked = Some(false);
                        }
                    }
                }
            }
        }
        check_cancelled(ctx)?;

        ctx.progress(Some(0.55), Some("closing the dome"));
        match equipment.dome().filter(|d| d.is_connected()) {
            None => {
                steps.skipped("close_dome", "no dome is connected");
                steps.skipped("park_dome", "no dome is connected");
            }
            Some(dome) => {
                let caps = dome.state().capabilities.unwrap_or_default();
                // Parking a roof closes it, so it must not follow a close that was refused.
                let mut may_park = !caps.park_closes_shutter;
                // A roof must not close on a telescope that did not park. A mount that is not
                // connected leaves nothing to protect that the daemon knows of.
                if mount_parked == Some(false) {
                    steps.failed(
                        "close_dome",
                        "the mount is not parked, so the dome stays open",
                    );
                } else if caps.can_set_shutter {
                    match self.move_shutter(false, &ctx.token).await {
                        Ok(()) => {
                            let closed = dome
                                .state()
                                .status
                                .and_then(|status| status.shutter)
                                .is_none_or(|shutter| shutter == ShutterState::Closed);
                            if closed {
                                may_park = true;
                                steps.done("close_dome", "the dome shutter is closed");
                            } else {
                                steps.failed_by(
                                    "close_dome",
                                    &DeviceError::new(
                                        ErrorKind::Driver,
                                        "the shutter does not report closed",
                                    )
                                    .with_reason("observatory-shutter-not-closed"),
                                );
                            }
                        }
                        Err(error) => steps.failed_by("close_dome", &error),
                    }
                } else {
                    may_park = true;
                    steps.skipped("close_dome", "the dome has no shutter control");
                }
                check_cancelled(ctx)?;
                if caps.can_park && !may_park {
                    steps.skipped(
                        "park_dome",
                        "parking would close the roof, which was not closed for safety",
                    );
                } else if caps.can_park {
                    match self.park_dome(&ctx.token).await {
                        Ok(()) => steps.done("park_dome", "the dome is parked"),
                        Err(error) => steps.failed_by("park_dome", &error),
                    }
                } else {
                    steps.skipped("park_dome", "the dome cannot park");
                }
            }
        }
        check_cancelled(ctx)?;

        ctx.progress(Some(0.8), Some("closing the flat cover"));
        match equipment.flat_device().filter(|f| f.is_connected()) {
            None => steps.skipped("close_cover", "no flat device is connected"),
            Some(flat) => {
                if flat.state().capabilities.is_some_and(|c| c.can_set_cover) {
                    match flat.close_cover(&ctx.token).await {
                        Ok(()) => steps.done("close_cover", "the flat cover is closed"),
                        Err(error) => steps.failed_by("close_cover", &error),
                    }
                } else {
                    steps.skipped("close_cover", "the flat device has no cover");
                }
            }
        }
        check_cancelled(ctx)?;

        if options.warm_camera {
            ctx.progress(Some(0.9), Some("warming the camera"));
            match equipment.camera().filter(|c| c.is_connected()) {
                None => steps.skipped("warm_camera", "no camera is connected"),
                Some(camera) => {
                    let duration = Duration::from_secs_f64(
                        self.profiles()
                            .active()
                            .settings
                            .camera
                            .warming_duration_s
                            .clamp(0.0, 3600.0),
                    );
                    let current = camera
                        .state()
                        .status
                        .and_then(|status| status.temperature_c)
                        .unwrap_or(20.0);
                    let warming = camera.warm(current.max(0.0), duration, &ctx.token);
                    let warmed = with_temperature(ctx, &camera, warming).await;
                    match warmed {
                        Ok(()) => steps.done("warm_camera", "the camera is warm"),
                        Err(error) => steps.failed_by("warm_camera", &error),
                    }
                }
            }
        } else {
            steps.skipped("warm_camera", "not requested");
        }
        Ok(())
    }
}

/// Run a warm-up and name the sensor temperature in the progress every few seconds.
async fn with_temperature<T>(
    ctx: &JobCtx,
    camera: &CameraHandle,
    warming: impl Future<Output = T>,
) -> T {
    let mut warming = std::pin::pin!(warming);
    let mut ticks = tokio::time::interval(Duration::from_secs(5));
    loop {
        tokio::select! {
            biased;
            result = &mut warming => return result,
            _ = ticks.tick() => {
                let status = camera.state().status;
                if let Some(now) = status.and_then(|status| status.temperature_c) {
                    let message = format!("warming the camera: {now:.1} °C");
                    ctx.progress(Some(0.9), Some(&message));
                }
            }
        }
    }
}

pub(super) fn check_cancelled(ctx: &JobCtx) -> Result<(), JobOutcome> {
    if ctx.token.is_cancelled() {
        Err(JobOutcome::Cancelled)
    } else {
        Ok(())
    }
}
