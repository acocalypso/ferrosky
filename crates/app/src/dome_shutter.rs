// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016 - 2026 Stefan Berg <isbeorn86+NINA@googlemail.com> and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.WPF.Base/ViewModel/Equipment/Dome/DomeVM.cs

//! Shutter and park moves of the dome with the interlocks of the profile.
//!
//! Every way to the shutter goes through here: the dome routes, the sequence steps, the
//! observatory jobs and the watcher that closes on unsafe conditions.

use super::{CoreHandle, Preemption, dev};
use crate::jobs::{JobError, JobSnapshot, ResourceId};
use ferrosky_core::coords::Equatorial;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::state::{ShutterState, TrackingMode};
use ferrosky_equipment::{DomeHandle, MountHandle};
use serde_json::Value;
use std::time::Duration;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Job kind that opens the shutter.
pub const SHUTTER_OPEN_KIND: &str = "dome.shutter.open";
/// Job kind that closes the shutter.
pub const SHUTTER_CLOSE_KIND: &str = "dome.shutter.close";

/// How often the watcher looks at the safety monitor.
const WATCH_POLL: Duration = Duration::from_secs(1);
/// Pause after a failed emergency close.
const RETRY_PAUSE: Duration = Duration::from_secs(30);
/// Attempts to close per unsafe period: a jammed shutter must not be driven all night.
const CLOSE_ATTEMPTS: u32 = 5;
/// Longest wait for a shutter that somebody else moves.
const FOREIGN_MOVE_TIMEOUT: Duration = Duration::from_secs(600);

fn dome_missing() -> DeviceError {
    DeviceError::new(ErrorKind::NotConnected, "no dome is connected")
        .with_reason("device-not-connected")
}

/// What the daemon stopped and moved to close the dome in an unsafe period.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Secured {
    /// The mount was parked for it.
    pub mount_parked: bool,
    /// Where the telescope pointed.
    pub pointing: Option<Equatorial>,
    /// How the mount tracked.
    pub tracking: Option<TrackingMode>,
    /// Guiding was running.
    pub guiding: bool,
    /// The dome followed the mount.
    pub following: bool,
}

/// The unsafe periods since the start and what they left behind.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct UnsafeWatch {
    /// Unsafe periods so far, the present one included.
    pub periods: u64,
    /// The dome is closed because the daemon closed it. `None` as well after somebody opened it.
    pub secured: Option<Secured>,
    /// A person closed the dome as well since the daemon began to. Only a person opens it then.
    pub by_person: bool,
    /// A sequence opens the dome again at the moment.
    reopening: bool,
}

impl CoreHandle {
    /// The unsafe periods so far, and what the daemon did in the last one.
    #[must_use]
    pub fn unsafe_watch(&self) -> UnsafeWatch {
        *self.0.unsafe_watch.lock()
    }

    /// Whether the daemon closes the dome for safety at the moment, or has done so and nobody has
    /// changed it since.
    #[must_use]
    pub fn is_securing(&self) -> bool {
        self.is_closing() || self.unsafe_watch().secured.is_some()
    }

    /// A sequence starts or ends opening the dome again. Its own steps then do not count as those
    /// of a person. After a success the period is over.
    pub fn set_reopening(&self, reopening: bool, done: bool) {
        let mut watch = self.0.unsafe_watch.lock();
        watch.reopening = reopening;
        if done {
            watch.secured = None;
            watch.by_person = false;
        }
    }

    /// A person closes the dome. When the daemon has closed it for safety, or is doing so, no
    /// sequence opens it again on its own.
    pub fn note_closed_by_person(&self) {
        if self.is_securing() {
            self.0.unsafe_watch.lock().by_person = true;
        }
    }

    /// Forget what the daemon secured as soon as somebody changed it.
    fn note_reopened(&self) {
        let mut watch = self.0.unsafe_watch.lock();
        if watch.reopening {
            return;
        }
        if watch.secured.is_none() && !watch.by_person {
            return;
        }
        let shutter = self
            .connected_dome()
            .ok()
            .and_then(|dome| dome.state().status)
            .and_then(|status| status.shutter);
        if matches!(shutter, Some(ShutterState::Open | ShutterState::Opening)) {
            watch.secured = None;
            watch.by_person = false;
        } else if let Some(secured) = watch.secured.as_mut()
            && self.connected_mount().is_ok_and(|mount| !parked(&mount))
        {
            secured.mount_parked = false;
        }
    }

    /// What closing the dome now would interrupt.
    fn about_to_secure(&self) -> Secured {
        let mount = self
            .connected_mount()
            .ok()
            .and_then(|mount| mount.state().status)
            .filter(|status| !status.at_park);
        Secured {
            mount_parked: self.parks_mount_first(),
            pointing: mount
                .as_ref()
                .and_then(ferrosky_equipment::state::MountStatus::pointing),
            tracking: mount
                .filter(|status| status.tracking)
                .map(|status| status.tracking_mode),
            guiding: self.guider().status().state == ferrosky_guiding::GuiderState::Guiding,
            following: self.dome_follower().is_active(self),
        }
    }

    fn connected_dome(&self) -> DeviceResult<DomeHandle> {
        self.equipment()
            .dome()
            .filter(|dome| dome.is_connected())
            .ok_or_else(dome_missing)
    }

    fn connected_mount(&self) -> DeviceResult<MountHandle> {
        self.equipment()
            .mount()
            .filter(|mount| mount.is_connected())
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::Conflict,
                    "the shutter must not move while the mount is not connected",
                )
                .with_reason("dome-mount-not-connected")
            })
    }

    /// Whether the interlocks allow the shutter to move now.
    ///
    /// # Errors
    /// No dome is connected, or an interlock refuses.
    pub fn check_shutter(&self, open: bool) -> DeviceResult<()> {
        let dome = self.connected_dome()?;
        let shutter = dome.state().status.and_then(|status| status.shutter);
        if heads_for(shutter, open) {
            return Ok(());
        }
        let rules = self.profiles().active().settings.dome_safety;
        if open {
            let monitor = self
                .equipment()
                .safety_monitor()
                .filter(|monitor| monitor.is_connected());
            match monitor {
                Some(monitor)
                    if monitor.state().status.and_then(|status| status.safe) != Some(true) =>
                {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        "the safety monitor does not report safe",
                    )
                    .with_reason("dome-open-unsafe"));
                }
                None if rules.require_safety_monitor => {
                    return Err(DeviceError::new(
                        ErrorKind::Conflict,
                        "the shutter opens only with a connected safety monitor",
                    )
                    .with_reason("dome-open-without-safety-monitor"));
                }
                _ => {}
            }
        } else if rules.park_mount_before_closing {
            let mount = self.connected_mount()?;
            // Parking comes first, unless this instance may not move the mount.
            if self.mount_writable().is_ok() || parked(&mount) {
                return Ok(());
            }
            return Err(mount_not_parked());
        }
        if rules.require_parked_mount && !parked(&self.connected_mount()?) {
            return Err(mount_not_parked());
        }
        Ok(())
    }

    /// Whether the interlocks allow the mount to leave its park position.
    ///
    /// # Errors
    /// The profile asks for an open shutter and it does not report open.
    pub fn check_unpark(&self) -> DeviceResult<()> {
        if !self
            .profiles()
            .active()
            .settings
            .dome_safety
            .require_open_to_unpark
            || self
                .equipment()
                .mount()
                .and_then(|mount| mount.state().status)
                .is_some_and(|status| !status.at_park)
        {
            return Ok(());
        }
        let open = self
            .connected_dome()
            .ok()
            .and_then(|dome| dome.state().status)
            .is_some_and(|status| status.shutter == Some(ShutterState::Open));
        if open {
            Ok(())
        } else {
            Err(DeviceError::new(
                ErrorKind::Conflict,
                "the mount stays parked while the dome shutter is not open",
            )
            .with_reason("mount-unpark-shutter-closed"))
        }
    }

    /// Open or close the shutter with the interlocks. Job `dome.shutter.open` or
    /// `dome.shutter.close`.
    ///
    /// # Errors
    /// The dome (or the mount, when it must be parked first) is busy, or shutdown has started.
    pub fn shutter_job(&self, open: bool) -> Result<JobSnapshot, JobError> {
        // The watcher may be closing already: the caller waits for the same job.
        if !open
            && let Some(running) = self
                .jobs()
                .holder(&ResourceId("dome"))
                .and_then(|id| self.jobs().get(id))
                .filter(|job| job.kind == SHUTTER_CLOSE_KIND)
        {
            return Ok(running);
        }
        self.start_shutter_job(open, Preemption::Never)
    }

    fn start_shutter_job(
        &self,
        open: bool,
        preemption: Preemption,
    ) -> Result<JobSnapshot, JobError> {
        let mut resources = vec![ResourceId("dome")];
        if !open && self.parks_mount_first() {
            resources.push(ResourceId("mount"));
        }
        self.run_job(
            if open {
                SHUTTER_OPEN_KIND
            } else {
                SHUTTER_CLOSE_KIND
            },
            resources,
            preemption,
            move |core, ctx| async move {
                dev(core.move_shutter(open, &ctx.token).await)?;
                Ok(Value::Null)
            },
        )
    }

    fn parks_mount_first(&self) -> bool {
        self.profiles()
            .active()
            .settings
            .dome_safety
            .park_mount_before_closing
            && self
                .equipment()
                .mount()
                .is_some_and(|mount| !parked(&mount))
    }

    /// Move the shutter with the interlocks and wait for it. The caller holds the dome, and the
    /// mount when the profile parks it first.
    pub(super) async fn move_shutter(
        &self,
        open: bool,
        cancel: &CancellationToken,
    ) -> DeviceResult<()> {
        let dome = self.connected_dome()?;
        let shutter = dome.state().status.and_then(|status| status.shutter);
        if shutter == Some(target(open)) {
            return Ok(());
        }
        if heads_for(shutter, open) {
            return wait_for_foreign_move(&dome, open, cancel).await;
        }
        self.check_shutter(open)?;
        self.make_way(open, cancel).await?;
        let rules = self.profiles().active().settings.dome_safety;
        // Parking a roof would close it, or be the very same move.
        if rules.park_dome_before_shutter && !Self::park_closes(&dome) {
            self.stop_following(cancel).await?;
            self.move_dome_to_park(&dome, cancel).await?;
        }
        if cancel.is_cancelled() {
            return Err(DeviceError::cancelled());
        }
        if open {
            // Parking the dome takes minutes, in which the weather can turn.
            self.check_shutter(true)?;
            dome.open_shutter(cancel).await
        } else {
            dome.close_shutter(cancel).await
        }
    }

    /// Bring the mount to where the shutter may move past it.
    async fn make_way(&self, open: bool, cancel: &CancellationToken) -> DeviceResult<()> {
        let rules = self.profiles().active().settings.dome_safety;
        if !open && rules.park_mount_before_closing {
            let mount = self.connected_mount()?;
            if !parked(&mount) {
                self.stop_following(cancel).await?;
                mount.park(cancel).await?;
            }
        }
        // Read again: a driver may report the end of a park without being parked.
        if rules.require_parked_mount && !parked(&self.connected_mount()?) {
            return Err(mount_not_parked());
        }
        Ok(())
    }

    /// Whether parking this dome closes it.
    pub(super) fn park_closes(dome: &DomeHandle) -> bool {
        dome.state()
            .capabilities
            .is_some_and(|caps| caps.park_closes_shutter)
    }

    /// Whether the interlocks allow the dome to park now: a roof closes with it.
    ///
    /// # Errors
    /// No dome is connected, or an interlock refuses.
    pub fn check_park_dome(&self) -> DeviceResult<()> {
        if Self::park_closes(&self.connected_dome()?) {
            self.check_shutter(false)?;
        }
        Ok(())
    }

    /// Park the dome. Job `dome.park`.
    ///
    /// # Errors
    /// The dome (or the mount, when a roof needs it parked first) is busy, or shutdown has started.
    pub fn park_dome_job(&self) -> Result<JobSnapshot, JobError> {
        let mut resources = vec![ResourceId("dome")];
        if self
            .connected_dome()
            .is_ok_and(|dome| Self::park_closes(&dome))
            && self.parks_mount_first()
        {
            resources.push(ResourceId("mount"));
        }
        self.run_job(
            "dome.park",
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                dev(core.park_dome(&ctx.token).await)?;
                Ok(Value::Null)
            },
        )
    }

    /// Park the dome, through its home position when the profile asks for it. A roof that closes
    /// when it parks obeys the interlocks of the shutter.
    ///
    /// # Errors
    /// No dome is connected, an interlock refuses, or it does not reach the position.
    pub async fn park_dome(&self, cancel: &CancellationToken) -> DeviceResult<()> {
        let dome = self.connected_dome()?;
        if Self::park_closes(&dome) {
            let can_close = dome
                .state()
                .capabilities
                .is_some_and(|caps| caps.can_set_shutter);
            if can_close {
                self.move_shutter(false, cancel).await?;
            } else {
                self.check_shutter(false)?;
                self.make_way(false, cancel).await?;
            }
            if cancel.is_cancelled() {
                return Err(DeviceError::cancelled());
            }
        }
        self.move_dome_to_park(&dome, cancel).await
    }

    async fn move_dome_to_park(
        &self,
        dome: &DomeHandle,
        cancel: &CancellationToken,
    ) -> DeviceResult<()> {
        let state = dome.state();
        if state
            .status
            .is_some_and(|status| status.at_park == Some(true) && !status.slewing)
        {
            return Ok(());
        }
        let home = self
            .profiles()
            .active()
            .settings
            .dome_safety
            .home_before_parking;
        if home && state.capabilities.is_some_and(|caps| caps.can_find_home) {
            dome.find_home(cancel).await?;
        }
        dome.park(cancel).await
    }

    async fn stop_following(&self, cancel: &CancellationToken) -> DeviceResult<()> {
        self.dome_follower()
            .stop(self, cancel)
            .await
            .map_err(|message| {
                DeviceError::new(ErrorKind::Timeout, message).with_reason("dome-still-moving")
            })
    }

    /// Close the shutter while the safety monitor reports unsafe, when the profile asks for it.
    pub(super) fn spawn_close_on_unsafe(&self, shutdown: CancellationToken) {
        let core = self.clone();
        tokio::spawn(async move {
            let mut attempts = 0;
            let mut not_before = Instant::now();
            let mut was_unsafe = false;
            // What the first attempt of a period found: the later ones find it stopped already.
            let mut found: Option<Secured> = None;
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    () = tokio::time::sleep(WATCH_POLL) => (),
                }
                let is_unsafe = core.reports_unsafe();
                if is_unsafe && !was_unsafe {
                    core.0.unsafe_watch.lock().periods += 1;
                }
                was_unsafe = is_unsafe;
                core.note_reopened();
                if !core.must_close() {
                    if !is_unsafe {
                        attempts = 0;
                        not_before = Instant::now();
                        found = None;
                    }
                    continue;
                }
                if attempts >= CLOSE_ATTEMPTS || Instant::now() < not_before || core.is_closing() {
                    continue;
                }
                attempts += 1;
                tracing::warn!(
                    attempt = attempts,
                    "closing the dome: conditions are unsafe"
                );
                // While a sequence opens the dome again, the state before the first closing counts.
                let before = *found.get_or_insert_with(|| {
                    core.unsafe_watch()
                        .secured
                        .unwrap_or_else(|| core.about_to_secure())
                });
                let closed = match core.start_shutter_job(false, Preemption::Any) {
                    Ok(job) => core.finished_well(job.id, &shutdown).await,
                    Err(error) => {
                        tracing::warn!(%error, "the dome close job did not start");
                        false
                    }
                };
                if closed {
                    let mut watch = core.0.unsafe_watch.lock();
                    watch.secured = Some(before);
                } else {
                    not_before = Instant::now() + RETRY_PAUSE;
                    if attempts == CLOSE_ATTEMPTS {
                        tracing::error!("the dome did not close; no further attempt");
                    }
                }
            }
        });
    }

    async fn finished_well(&self, id: uuid::Uuid, shutdown: &CancellationToken) -> bool {
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return false,
                job = self.jobs().wait(id, Duration::from_secs(60)) => match job {
                    Some(job) if job.state.is_finished() => {
                        return job.state == crate::jobs::JobStateKind::Succeeded;
                    }
                    Some(_) => (),
                    None => return false,
                },
            }
        }
    }

    fn reports_unsafe(&self) -> bool {
        self.equipment()
            .safety_monitor()
            .filter(|monitor| monitor.is_connected())
            .and_then(|monitor| monitor.state().status)
            .is_some_and(|status| status.safe == Some(false))
    }

    fn must_close(&self) -> bool {
        let rules = self.profiles().active().settings.dome_safety;
        rules.close_on_unsafe
            && self.reports_unsafe()
            && self.connected_dome().is_ok_and(|dome| {
                let state = dome.state();
                state.capabilities.is_some_and(|caps| caps.can_set_shutter)
                    && matches!(
                        state.status.and_then(|status| status.shutter),
                        Some(ShutterState::Open | ShutterState::Opening | ShutterState::Error)
                    )
            })
    }

    /// A job that closes the dome, or parks the mount for it, runs already.
    fn is_closing(&self) -> bool {
        ["dome", "mount"].iter().any(|resource| {
            self.jobs()
                .holder(&ResourceId(resource))
                .and_then(|id| self.jobs().get(id))
                .is_some_and(|job| {
                    [SHUTTER_CLOSE_KIND, super::SECURE_JOB_KIND].contains(&job.kind)
                        || (job.kind == "mount.park" && self.parks_mount_first())
                })
        })
    }
}

fn mount_not_parked() -> DeviceError {
    DeviceError::new(
        ErrorKind::Conflict,
        "the shutter must not move while the mount is not parked",
    )
    .with_reason("dome-mount-not-parked")
}

fn parked(mount: &MountHandle) -> bool {
    mount.is_connected() && mount.state().status.is_some_and(|status| status.at_park)
}

const fn target(open: bool) -> ShutterState {
    if open {
        ShutterState::Open
    } else {
        ShutterState::Closed
    }
}

/// The shutter is where it should be, or on its way there.
fn heads_for(shutter: Option<ShutterState>, open: bool) -> bool {
    match shutter {
        Some(ShutterState::Open | ShutterState::Opening) => open,
        Some(ShutterState::Closed | ShutterState::Closing) => !open,
        Some(ShutterState::Error) | None => false,
    }
}

/// Wait for a shutter that already moves to the wanted end. When it stops on the way it is not
/// started again: somebody else controls it and may have stopped it for a reason.
async fn wait_for_foreign_move(
    dome: &DomeHandle,
    open: bool,
    cancel: &CancellationToken,
) -> DeviceResult<()> {
    let deadline = Instant::now() + FOREIGN_MOVE_TIMEOUT;
    loop {
        let shutter = dome.state().status.and_then(|status| status.shutter);
        if shutter == Some(target(open)) {
            return Ok(());
        }
        if !heads_for(shutter, open) || Instant::now() >= deadline {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "the shutter stopped before it reached its end",
            )
            .with_reason("dome-shutter-stopped"));
        }
        tokio::select! {
            () = cancel.cancelled() => {
                return Err(DeviceError::cancelled());
            }
            () = tokio::time::sleep(Duration::from_millis(250)) => (),
        }
    }
}
