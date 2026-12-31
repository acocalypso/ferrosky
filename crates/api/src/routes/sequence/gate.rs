// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What must hold before a sequence item: no light frame under a dome that closed for unsafe
//! conditions, and no picture that the disk cannot take.
//!
//! The daemon closes the dome on its own (`closeOnUnsafe`), also within one long exposure that no
//! trigger sees. The gate therefore counts the unsafe periods since the run started. After one, a
//! light frame needs an open dome and an unparked mount. A sequence that opened them itself, for
//! example in a stage of Trigger on Unsafe, passes. With `reopenAfterUnsafe` the gate undoes what
//! the daemon did, otherwise the run goes to its end area.

use super::host::{AppHost, DEFAULT_UNSAFE_WAIT, SAFETY_POLL, SafetyReading, wait_until_safe};
use super::{flip, peer};
use ferrosky_app::core::{SHUTTER_CLOSE_KIND, Secured};
use ferrosky_app::jobs::ResourceId;
use ferrosky_core::CancellationToken;
use ferrosky_equipment::state::{ShutterState, TrackingMode};
use ferrosky_proto::{CaptureRequest, Coordinates, EpochDto, FrameTypeDto, SequenceWarningKind};
use ferrosky_sequencer::Node;
use parking_lot::Mutex;
use serde_json::json;
use std::time::Duration;
use tokio::time::Instant;

/// Pictures in a row that could not be saved before a run ends.
const SAVE_FAILURES: usize = 3;
/// How long a measured free space is good for.
const SPACE_AGE: Duration = Duration::from_secs(30);
/// The warning about little space comes at this multiple of the limit.
const SPACE_WARNING: f64 = 5.0;
const BYTES_PER_GB: f64 = 1e9;
/// Longest wait for a shutter that is moving.
const SHUTTER_MOVE: Duration = Duration::from_mins(10);
/// The daemon notes what it secured right after its job.
const SECURED_GRACE: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(250);
/// Times the dome opens again in one go before the run gives up on such a sky.
const REOPEN_ATTEMPTS: u32 = 5;
/// How long a follower waits for the leader to unpark the mount.
const LEADER_UNPARK: Duration = Duration::from_mins(30);

/// What the gate remembers of the running sequence.
#[derive(Default)]
pub(super) struct Gate(Mutex<State>);

#[derive(Default)]
struct State {
    /// Unsafe periods before the run.
    periods: u64,
    /// A dome was connected during the run.
    dome_seen: bool,
    space: Option<(Instant, Option<u64>)>,
    space_warned: bool,
}

/// Why an attempt to go on ended.
enum Reopen {
    Done,
    /// Conditions turned unsafe again.
    Unsafe,
    Failed(String),
}

impl Gate {
    /// A run starts.
    pub(super) fn reset(&self, host: &AppHost) {
        let current = u64::from(host.safety() == Ok(false));
        *self.0.lock() = State {
            periods: host.core.unsafe_watch().periods.saturating_sub(current),
            dome_seen: dome_connected(host),
            ..State::default()
        };
        host.core.imaging().forget_save_failures();
    }

    /// Check an item before it runs.
    ///
    /// # Errors
    /// The run must not go on: the message says why.
    pub(super) async fn check(
        &self,
        host: &AppHost,
        item: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        let capture = match item.kind.as_str() {
            "imaging.takeExposure"
            | "imaging.takeManyExposures"
            | "imaging.takeSubframeExposure" => Some(host.params::<CaptureRequest>(item)?),
            _ => None,
        };
        let light = capture
            .as_ref()
            .is_some_and(|capture| capture.type_ == FrameTypeDto::Light);
        if light || (needs_sky(&item.kind) && reopens(host)) {
            self.check_sky(host, item, cancel).await?;
        }
        if capture.is_some_and(|capture| capture.save) && !cancel.is_cancelled() {
            self.check_disk(host).await?;
        }
        Ok(())
    }

    /// Why no light frame may be taken now, `None` when it may.
    fn blocked(&self, host: &AppHost) -> Option<&'static str> {
        let unsafe_now = host.safety() == Ok(false);
        let equipment = host.core.equipment();
        let dome = equipment.dome().filter(|dome| dome.is_connected());
        let dome_seen = {
            let mut state = self.0.lock();
            state.dome_seen |= dome.is_some();
            if !unsafe_now && host.core.unsafe_watch().periods <= state.periods {
                return None;
            }
            state.dome_seen
        };
        let Some(dome) = dome else {
            return dome_seen.then_some("the dome is not connected any more");
        };
        let state = dome.state();
        if state.capabilities.is_some_and(|caps| caps.can_set_shutter)
            && state.status.and_then(|status| status.shutter) != Some(ShutterState::Open)
        {
            return Some("the dome is not open");
        }
        let rules = host.core.profiles().active().settings.dome_safety;
        if unsafe_now && rules.close_on_unsafe {
            return Some("the dome is about to close");
        }
        equipment
            .mount()
            .filter(|mount| mount.is_connected())
            .and_then(|mount| mount.state().status)
            .is_some_and(|status| status.at_park)
            .then_some("the mount is parked")
    }

    async fn check_sky(
        &self,
        host: &AppHost,
        item: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if self.blocked(host).is_none() {
            return Ok(());
        }
        // Somebody may be opening it right now.
        settle(host, cancel).await;
        let Some(reason) = self.blocked(host) else {
            return Ok(());
        };
        if cancel.is_cancelled() {
            return Ok(());
        }
        if !reopens(host) {
            return Err(format!(
                "no light frames after unsafe conditions: {reason}. The sequence ends here"
            ));
        }
        self.go_on(host, item, cancel).await
    }

    /// Wait for a safe sky and undo what the daemon secured.
    async fn go_on(
        &self,
        host: &AppHost,
        item: &Node,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        for _ in 0..REOPEN_ATTEMPTS {
            wait_until_safe(
                || host.safety_reading(),
                DEFAULT_UNSAFE_WAIT,
                SAFETY_POLL,
                cancel,
                |note| peer::note(host, item, Some(note)),
            )
            .await?;
            let minutes = host
                .core
                .profiles()
                .active()
                .settings
                .dome_safety
                .reopen_delay_min;
            if minutes > 0 {
                peer::note(
                    host,
                    item,
                    Some("conditions are safe; waiting before opening the dome"),
                );
            }
            if !stays_safe(host, Duration::from_secs(u64::from(minutes) * 60), cancel).await {
                continue;
            }
            settle(host, cancel).await;
            if cancel.is_cancelled() {
                return Ok(());
            }
            let Some(reason) = self.blocked(host) else {
                return Ok(());
            };
            let secured = host.core.unsafe_watch().secured.unwrap_or_default();
            may_undo(host, secured, reason)?;

            peer::note(
                host,
                item,
                Some("opening the dome and returning to the target"),
            );
            host.core.set_reopening(true, false);
            let outcome = attempt(host, item, secured, cancel).await;
            host.core
                .set_reopening(false, matches!(outcome, Reopen::Done));
            if cancel.is_cancelled() {
                return Ok(());
            }
            match outcome {
                Reopen::Done => {
                    peer::note(host, item, None);
                    host.core.warn_sequence(
                        SequenceWarningKind::DomeReopened,
                        "Conditions are safe: the dome opened again and the sequence goes on"
                            .to_owned(),
                    );
                    return Ok(());
                }
                Reopen::Unsafe => {}
                Reopen::Failed(error) => {
                    let closed = close_again(host, cancel).await;
                    return Err(format!(
                        "could not go on after unsafe conditions: {error}{closed}"
                    ));
                }
            }
        }
        Err(format!(
            "conditions turned unsafe {REOPEN_ATTEMPTS} times while the dome was opening again"
        ))
    }

    async fn check_disk(&self, host: &AppHost) -> Result<(), String> {
        let failures = host.core.imaging().save_failures();
        if failures >= SAVE_FAILURES {
            return Err(format!(
                "{failures} pictures in a row could not be saved. The sequence ends here"
            ));
        }
        let limit = host
            .core
            .profiles()
            .active()
            .settings
            .imaging
            .stop_below_free_gb;
        if limit <= 0.0 {
            return Ok(());
        }
        let known = self.0.lock().space;
        let free = match known {
            Some((at, free)) if at.elapsed() < SPACE_AGE => free,
            _ => {
                let free = host.core.picture_space().await;
                self.0.lock().space = Some((Instant::now(), free));
                free
            }
        };
        // An unknown amount never stops a run.
        let Some(free) = free else { return Ok(()) };
        #[expect(clippy::cast_precision_loss, reason = "a rounded number of gigabytes")]
        let free = free as f64 / BYTES_PER_GB;
        if free < limit {
            return Err(format!(
                "only {free:.1} GB are free for pictures, less than the limit of {limit} GB"
            ));
        }
        if free < limit * SPACE_WARNING && !std::mem::replace(&mut self.0.lock().space_warned, true)
        {
            host.core.warn_sequence(
                SequenceWarningKind::DiskLow,
                format!("Little free space for pictures: {free:.1} GB"),
            );
        }
        Ok(())
    }
}

/// Items that point, solve, focus or guide. With automatic recovery they too wait for the dome.
fn needs_sky(kind: &str) -> bool {
    kind.starts_with("plateSolve.")
        || matches!(
            kind,
            "mount.slew" | "autofocus.runAutofocus" | "guider.start"
        )
}

fn reopens(host: &AppHost) -> bool {
    let rules = host.core.profiles().active().settings.dome_safety;
    rules.close_on_unsafe && rules.reopen_after_unsafe
}

fn dome_connected(host: &AppHost) -> bool {
    host.core
        .equipment()
        .dome()
        .is_some_and(|dome| dome.is_connected())
}

fn shutter(host: &AppHost) -> Option<ShutterState> {
    host.core
        .equipment()
        .dome()
        .and_then(|dome| dome.state().status)
        .and_then(|status| status.shutter)
}

fn mount_parked(host: &AppHost) -> bool {
    host.core
        .equipment()
        .mount()
        .and_then(|mount| mount.state().status)
        .is_some_and(|status| status.at_park)
}

/// Whether what stands in the way is the daemon's own doing.
fn may_undo(host: &AppHost, secured: Secured, reason: &str) -> Result<(), String> {
    if host.core.unsafe_watch().secured.is_none() {
        return Err(format!(
            "no light frames after unsafe conditions: {reason}, and it was not Ferrosky that closed the dome. \
             The sequence ends here"
        ));
    }
    if host.core.unsafe_watch().by_person {
        return Err(format!(
            "no light frames after unsafe conditions: {reason}, and a person closed the dome. The sequence ends here"
        ));
    }
    if mount_parked(host) && !secured.mount_parked && host.core.mount_writable().is_ok() {
        return Err(
            "no light frames after unsafe conditions: the mount was parked by hand. The sequence ends here".into(),
        );
    }
    Ok(())
}

/// Wait while the shutter moves, and for the job that closes it to note what it did.
async fn settle(host: &AppHost, cancel: &CancellationToken) {
    let deadline = Instant::now() + SHUTTER_MOVE;
    let mut idle_since = None;
    while !cancel.is_cancelled() && Instant::now() < deadline {
        let closing = host
            .core
            .jobs()
            .holder(&ResourceId("dome"))
            .and_then(|id| host.core.jobs().get(id))
            .is_some_and(|job| job.kind == SHUTTER_CLOSE_KIND);
        let shutter = shutter(host);
        let moving = matches!(shutter, Some(ShutterState::Opening | ShutterState::Closing));
        if closing || moving {
            idle_since = None;
        } else {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if shutter == Some(ShutterState::Open)
                || host.core.unsafe_watch().secured.is_some()
                || since.elapsed() >= SECURED_GRACE
            {
                return;
            }
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(POLL) => {}
        }
    }
}

/// Whether conditions stay safe for the whole time.
async fn stays_safe(host: &AppHost, time: Duration, cancel: &CancellationToken) -> bool {
    tokio::select! {
        () = cancel.cancelled() => true,
        () = tokio::time::sleep(time) => host.safety() != Ok(false),
        () = turns_unsafe(host) => false,
    }
}

async fn turns_unsafe(host: &AppHost) {
    while !matches!(
        host.safety_reading(),
        SafetyReading::Unsafe | SafetyReading::Lost
    ) {
        tokio::time::sleep(POLL).await;
    }
}

async fn attempt(
    host: &AppHost,
    item: &Node,
    secured: Secured,
    cancel: &CancellationToken,
) -> Reopen {
    let token = cancel.child_token();
    let steps = reopen(host, item, secured, &token);
    tokio::pin!(steps);
    tokio::select! {
        result = &mut steps => {
            // A step may fail because the watcher took the dome or the mount from it.
            if host.safety() == Ok(false) {
                Reopen::Unsafe
            } else {
                result.map_or_else(Reopen::Failed, |()| Reopen::Done)
            }
        }
        () = turns_unsafe(host) => {
            token.cancel();
            let _ = steps.await;
            Reopen::Unsafe
        }
    }
}

/// Open, unpark, track, return to the target and guide, each step with its interlocks.
async fn reopen(
    host: &AppHost,
    item: &Node,
    secured: Secured,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if shutter(host) != Some(ShutterState::Open) {
        host.core
            .check_shutter(true)
            .map_err(|error| error.to_string())?;
        let job = host
            .core
            .shutter_job(true)
            .map_err(|error| error.to_string())?;
        host.wait(job, cancel).await?;
    }
    if cancel.is_cancelled() {
        return Ok(());
    }
    if host.core.mount_writable().is_err() {
        // The mount belongs to the leader of the group, and so do pointing and guiding.
        return leader_unparks(host, cancel).await;
    }
    let mount = host
        .core
        .equipment()
        .mount()
        .filter(|mount| mount.is_connected());
    if let Some(mount) = mount {
        if mount_parked(host) {
            host.unpark(&Node::new("mount.unpark"), cancel).await?;
        }
        if cancel.is_cancelled() {
            return Ok(());
        }
        if let Some(mode) = secured
            .tracking
            .or(secured.mount_parked.then_some(TrackingMode::Sidereal))
        {
            mount
                .set_tracking(mode)
                .await
                .map_err(|error| error.to_string())?;
        }
        if secured.following {
            host.core
                .dome_follower()
                .start_from_park(&host.core)
                .map_err(|error| error.to_string())?;
        }
        point(host, item, secured, cancel).await?;
    }
    if secured.guiding && !cancel.is_cancelled() {
        host.restore_guiding(cancel).await?;
    }
    Ok(())
}

/// Return to the target of the item, or to where the telescope pointed.
async fn point(
    host: &AppHost,
    item: &Node,
    secured: Secured,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let target = peer::target(item);
    if target.is_some()
        && matches!(
            item.kind.as_str(),
            "mount.slew" | "plateSolve.center" | "plateSolve.centerAndRotate"
        )
    {
        // The item points by itself.
        return Ok(());
    }
    let before = secured.pointing.map(|at| Coordinates {
        ra_deg: at.ra.deg(),
        dec_deg: at.dec.deg(),
        epoch: EpochDto::J2000,
    });
    let centers = target.is_some();
    let Some(position) = target.or(before) else {
        return Err("the position of the target is not known".into());
    };
    if cancel.is_cancelled() {
        return Ok(());
    }
    let mut slew = Node::new("mount.slew");
    slew.params.insert("target".into(), json!(position));
    host.slew(&slew, cancel).await?;
    // Without a target of its own the sequence never centered either.
    if centers && !cancel.is_cancelled() {
        flip::center_on(host, position, cancel).await?;
    }
    Ok(())
}

async fn leader_unparks(host: &AppHost, cancel: &CancellationToken) -> Result<(), String> {
    let deadline = Instant::now() + LEADER_UNPARK;
    while mount_parked(host) && !cancel.is_cancelled() {
        if Instant::now() >= deadline {
            return Err("the group leader did not unpark the mount".into());
        }
        tokio::select! {
            () = cancel.cancelled() => {}
            () = tokio::time::sleep(SAFETY_POLL) => {}
        }
    }
    Ok(())
}

/// A failed attempt must not leave the dome open. Returns what to add to the message.
async fn close_again(host: &AppHost, cancel: &CancellationToken) -> &'static str {
    if shutter(host) == Some(ShutterState::Closed) {
        return "";
    }
    let closed = match host.core.shutter_job(false) {
        Ok(job) => host.wait(job, cancel).await.is_ok(),
        Err(_) => false,
    };
    if closed {
        ". The dome is closed again"
    } else {
        ". The dome could not be closed again, check it"
    }
}
