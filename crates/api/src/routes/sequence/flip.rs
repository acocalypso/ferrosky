// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/MeridianFlip/MeridianFlipTrigger.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.WPF.Base/ViewModel/MeridianFlipVM.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyTelescope/AscomTelescope.cs

//! Schedule a pier-side change before a sequence item crosses the configured limit.
//!
//! Hour angles are in degrees, normalized to `[-180, 180)`: negative before upper
//! transit (target east of the meridian), positive after it. The flip window is given in
//! sidereal minutes after upper transit.
//!
//! The post-transit pier side is resolved in this order: the trigger's explicit
//! `postTransitSide`, the opposite of the side the mount reported while the target was at
//! least [`LEARN_MARGIN_MINUTES`] before transit (remembered per mount for the daemon
//! process), and finally the backend's convention. ASCOM, Alpaca and INDI report `east`
//! for the normal pointing state west of the meridian, so their post-transit side is
//! `east`; the Ferrosky simulator reports `west` there.
//!
//! With a pause before the meridian in the profile the mount stops that many minutes before
//! transit and goes to the target on the other side once the window opens. After N.I.N.A.'s
//! `MeridianFlipTrigger`, `MeridianFlipVM` and `AscomTelescope.MeridianFlip`.

use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ferrosky_app::{
    CoreHandle,
    jobs::{JobCtx, JobOutcome, JobSpec, ResourceId},
};
use ferrosky_autofocus::run::RunRequest;
use ferrosky_core::{
    CancellationToken,
    coords::PierSide,
    error::{DeviceError, ErrorKind},
};
use ferrosky_equipment::{AlignmentMode, MountHandle, MountState, MountStatus, TrackingMode};
use ferrosky_guiding::GuiderState;
use ferrosky_profile::TelescopeSettings;
use ferrosky_proto::{
    CaptureCamera, CaptureRequest, CenterRequest, Coordinates, EpochDto, GuiderStartRequest,
    InstanceRole, LiveViewRequest, coord::CoordKind,
};
use ferrosky_sequencer::Node;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;

use super::host::{AppHost, message};
use super::peer;
use crate::routes::{guider, platesolve};

const SIDEREAL_DEGREES_PER_MINUTE: f64 = 360.0 / 1_436.068_183;
const POLL: Duration = Duration::from_secs(1);
/// A pier side reported at least this many sidereal minutes before transit is remembered
/// as the mount's pre-transit side.
const LEARN_MARGIN_MINUTES: f64 = 15.0;
/// Longest capture batch the flip can protect as one block.
const MAX_RESERVED_MINUTES: f64 = 360.0;
/// Default plate-solve exposure for the recenter after the flip.
const RECENTER_EXPOSURE_S: f64 = 2.0;

/// Pre-transit pier side observed per mount device ID during this daemon process.
static PRE_TRANSIT_SIDES: LazyLock<Mutex<HashMap<String, PierSide>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Side {
    East,
    West,
}

impl From<Side> for PierSide {
    fn from(value: Side) -> Self {
        match value {
            Side::East => Self::East,
            Side::West => Self::West,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inputs {
    post_transit_side: Option<Side>,
    earliest_minutes_after_meridian: Option<f64>,
    latest_minutes_after_meridian: Option<f64>,
    settle_seconds: Option<f64>,
    recenter: Option<bool>,
    target: Option<Coordinates>,
    capture: Option<LiveViewRequest>,
}

#[derive(Clone, Copy)]
struct Policy {
    upper_side: Option<PierSide>,
    earliest_minutes: f64,
    latest_minutes: f64,
    /// Sidereal minutes before transit at which the mount stops until the flip; 0 = never.
    pause_minutes: f64,
    settle: Duration,
}

impl Inputs {
    /// Take what the trigger leaves open from the profile: the window and the pier side.
    fn with_profile(mut self, telescope: &TelescopeSettings) -> Self {
        self.earliest_minutes_after_meridian = self
            .earliest_minutes_after_meridian
            .or(telescope.flip_earliest_minutes);
        self.latest_minutes_after_meridian = self
            .latest_minutes_after_meridian
            .or(telescope.flip_latest_minutes);
        if telescope.pier_side_reversed {
            self.post_transit_side.get_or_insert(Side::West);
        }
        self
    }

    fn policy(&self, simulator: bool) -> Result<Policy, String> {
        let (earliest, latest) = match (
            self.earliest_minutes_after_meridian,
            self.latest_minutes_after_meridian,
        ) {
            (earliest, latest) if simulator => (earliest.unwrap_or(5.0), latest.unwrap_or(10.0)),
            (Some(earliest), Some(latest)) => (earliest, latest),
            _ => {
                return Err("meridian flip requires a window: set the earliest and latest flip in the mount settings, or earliestMinutesAfterMeridian and latestMinutesAfterMeridian on the trigger".into());
            }
        };
        if !(0.0..=60.0).contains(&latest) || !(0.0..=latest).contains(&earliest) {
            return Err(
                "meridian flip requires 0 <= earliest minutes <= latest minutes <= 60".into(),
            );
        }
        let settle = self
            .settle_seconds
            .unwrap_or(if simulator { 0.0 } else { 30.0 });
        if !(0.0..=300.0).contains(&settle) {
            return Err("meridian flip settleSeconds must be in [0, 300]".into());
        }
        if let Some(target) = &self.target
            && (target.epoch != EpochDto::J2000
                || !(0.0..360.0).contains(&target.ra_deg)
                || !(-90.0..=90.0).contains(&target.dec_deg))
        {
            return Err("meridian flip recenter target must be valid J2000 coordinates".into());
        }
        if let Some(capture) = &self.capture
            && !(capture.exposure_s.is_finite() && capture.exposure_s > 0.0)
        {
            return Err("meridian flip recenter exposure must be positive".into());
        }
        Ok(Policy {
            upper_side: self.post_transit_side.map(Into::into),
            earliest_minutes: earliest,
            latest_minutes: latest,
            pause_minutes: 0.0,
            settle: Duration::from_secs_f64(settle),
        })
    }
}

#[derive(Debug, PartialEq)]
enum Action {
    Continue,
    Wait(Duration),
    Flip(PierSide),
    Missed,
}

impl Policy {
    /// Minutes after transit at which tracking before the flip has to end.
    fn tracking_limit(self) -> f64 {
        if self.pause_minutes > 0.0 {
            -self.pause_minutes
        } else {
            self.latest_minutes
        }
    }

    fn action(
        self,
        hour_angle_deg: f64,
        current_side: PierSide,
        upper_side: PierSide,
        reserved_minutes: f64,
    ) -> Action {
        // This policy is calibrated for upper transit. A circumpolar lower transit needs
        // equipment-specific limits before it can command motion.
        let minutes = hour_angle_deg / SIDEREAL_DEGREES_PER_MINUTE;
        if !(-90.0..90.0).contains(&hour_angle_deg) || current_side == upper_side {
            Action::Continue
        } else if minutes > self.latest_minutes {
            Action::Missed
        } else if minutes >= self.earliest_minutes {
            Action::Flip(upper_side)
        } else if minutes + reserved_minutes > self.tracking_limit() {
            Action::Wait(Duration::from_secs_f64(
                (self.earliest_minutes - minutes) * 60.0,
            ))
        } else {
            Action::Continue
        }
    }
}

fn opposite(side: PierSide) -> PierSide {
    match side {
        PierSide::East => PierSide::West,
        PierSide::West => PierSide::East,
        PierSide::Unknown => PierSide::Unknown,
    }
}

fn normalized_hour_angle(degrees: f64) -> f64 {
    (degrees + 180.0).rem_euclid(360.0) - 180.0
}

/// Post-transit side reported by a backend for the normal pointing state west of the meridian.
fn backend_post_transit_side(backend: &str) -> PierSide {
    if backend == "sim" {
        PierSide::West
    } else {
        PierSide::East
    }
}

/// Resolve the post-transit side from the explicit input, the learned pre-transit side, or the
/// backend convention, and remember a pre-transit observation.
fn post_transit_side(
    explicit: Option<PierSide>,
    device_id: &str,
    backend: &str,
    hour_angle_deg: f64,
    current_side: PierSide,
    learned: &mut HashMap<String, PierSide>,
) -> PierSide {
    let pre_transit = (-90.0..0.0).contains(&hour_angle_deg) && current_side != PierSide::Unknown;
    if pre_transit && hour_angle_deg <= -LEARN_MARGIN_MINUTES * SIDEREAL_DEGREES_PER_MINUTE {
        learned.insert(device_id.to_owned(), current_side);
    }
    if let Some(side) = explicit {
        return side;
    }
    match learned.get(device_id) {
        Some(side) => opposite(*side),
        None if pre_transit => opposite(current_side),
        None => backend_post_transit_side(backend),
    }
}

/// Validate the window and require explicit timing for a connected physical mount.
fn inputs(host: &AppHost, trigger: &Node) -> Result<Inputs, String> {
    let inputs = host.params::<Inputs>(trigger)?;
    let profile = host.core.profiles().active();
    Ok(inputs.with_profile(&profile.settings.telescope))
}

/// The simple trigger takes its extra steps from the profile. The programmable one runs its own.
fn is_simple(trigger: &Node) -> bool {
    trigger.kind == "trigger.meridianFlip"
}

pub(super) fn validate(host: &AppHost, trigger: &Node) -> Result<(), String> {
    let inputs = inputs(host, trigger)?;
    // A follower never flips: the leader's sequence owns the mount.
    if peer::role(host) == InstanceRole::Follower {
        return Ok(());
    }
    let mount = host
        .core
        .equipment()
        .mount()
        .filter(|handle| handle.is_connected());
    inputs
        .policy(mount.is_none_or(|handle| {
            let state = handle.state();
            state.device.backend == "sim"
                || state
                    .capabilities
                    .is_some_and(|caps| caps.alignment_mode != AlignmentMode::GermanPolar)
        }))
        .map(|_| ())
}

struct ItemWindow {
    mount: MountHandle,
    policy: Policy,
    reserved_minutes: f64,
}

/// Minutes of mount tracking an item needs without interruption.
///
/// Every capture is reserved, whatever its frame type or camera: the mount keeps tracking
/// through darks, flats and guide-camera frames as well, so the pier limit applies to them
/// too. Other items reserve nothing; they are protected when the window is already open
/// before they start, and a missed window afterwards stops tracking.
fn reserved_minutes(host: &AppHost, item: &Node) -> Result<f64, String> {
    if matches!(
        item.kind.as_str(),
        "imaging.takeExposure" | "imaging.takeManyExposures" | "imaging.takeSubframeExposure"
    ) {
        let capture = host.params::<CaptureRequest>(item)?;
        return Ok(capture.exposure_s * f64::from(capture.count) / 60.0);
    }
    Ok(0.0)
}

/// Whether an item starts by moving the mount to a new position.
///
/// The current hour angle says nothing about such an item: at the start of a target the mount
/// still points wherever the night left it. The item after the move is checked again.
pub(super) fn repositions_mount(item: &Node) -> bool {
    matches!(
        item.kind.as_str(),
        "mount.slew"
            | "mount.slewAltAz"
            | "mount.home"
            | "mount.park"
            | "plateSolve.center"
            | "plateSolve.centerAndRotate"
    ) || item
        .items
        .iter()
        .find(|child| child.enabled)
        .is_some_and(repositions_mount)
}

fn item_window(host: &AppHost, trigger: &Node, item: &Node) -> Result<Option<ItemWindow>, String> {
    if !item.enabled || repositions_mount(item) {
        return Ok(None);
    }
    let Some(mount) = host
        .core
        .equipment()
        .mount()
        .filter(|handle| handle.is_connected())
    else {
        return Ok(None);
    };
    let state = mount.state();
    if state
        .capabilities
        .is_some_and(|caps| caps.alignment_mode != AlignmentMode::GermanPolar)
    {
        return Ok(None);
    }
    let reserved_minutes = reserved_minutes(host, item)?;
    if !reserved_minutes.is_finite() || reserved_minutes < 0.0 {
        return Err("meridian flip cannot reserve the item's duration".into());
    }
    let mut policy = inputs(host, trigger)?.policy(state.device.backend == "sim")?;
    if is_simple(trigger) {
        let profile = host.core.profiles().active();
        policy.pause_minutes = profile.settings.telescope.flip_pause_minutes;
    }
    Ok(Some(ItemWindow {
        mount,
        policy,
        reserved_minutes,
    }))
}

/// Check whether an item plus extra work reaches the active flip window.
pub(super) fn capture_window_near(
    host: &AppHost,
    trigger: &Node,
    capture: &Node,
    margin: Duration,
) -> Result<bool, String> {
    if peer::role(host) == InstanceRole::Follower {
        return Ok(false);
    }
    let Some(window) = item_window(host, trigger, capture)? else {
        return Ok(false);
    };
    let reserved_minutes = window.reserved_minutes + margin.as_secs_f64() / 60.0;
    Ok(action(&window.mount, window.policy, reserved_minutes)? != Action::Continue)
}

/// Flip state shared between the exclusive mount job and the sequence host.
#[derive(Default)]
struct Progress {
    guiding_stopped: AtomicBool,
    flipped: AtomicBool,
}

/// Protect the next item and run the flip on the mount's exclusive job resource.
pub(super) async fn before(
    host: &AppHost,
    trigger: &Node,
    item: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    run(host, trigger, item, cancel).await.map(|_| ())
}

/// Protect the next item, flip when due, then recenter and resume guiding. In a group the
/// leader flips inside a `meridianFlip` barrier, so every follower pauses; on a follower the
/// trigger does nothing (the leader owns the mount).
///
/// Returns `true` when the mount changed its pier side before this item.
pub(super) async fn run(
    host: &AppHost,
    trigger: &Node,
    item: &Node,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    match peer::role(host) {
        InstanceRole::Standalone => run_local(host, trigger, item, cancel).await,
        InstanceRole::Follower => Ok(false),
        InstanceRole::Leader => {
            if cancel.is_cancelled() || !due(host, trigger, item)? {
                return Ok(false);
            }
            peer::barrier(
                host,
                CoordKind::MeridianFlip,
                serde_json::json!({}),
                cancel,
                |ct| async move { run_local(host, trigger, item, &ct).await },
            )
            .await
            .map(|flipped| flipped.unwrap_or(false))
        }
    }
}

/// Whether the flip (or the wait for its window) starts before this item.
fn due(host: &AppHost, trigger: &Node, item: &Node) -> Result<bool, String> {
    let Some(ItemWindow {
        mount,
        policy,
        reserved_minutes,
    }) = item_window(host, trigger, item)?
    else {
        return Ok(false);
    };
    Ok(action(&mount, policy, reserved_minutes)? != Action::Continue)
}

/// Where the mount points now.
fn position(mount: &MountHandle) -> Option<Coordinates> {
    let position = mount.state().status?.pointing()?;
    Some(Coordinates {
        ra_deg: position.ra.deg(),
        dec_deg: position.dec.deg(),
        epoch: EpochDto::J2000,
    })
}

/// Clears the flag when the flip ends in any way.
struct Flipping<'a>(&'a AtomicBool);

impl Drop for Flipping<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

async fn run_local(
    host: &AppHost,
    trigger: &Node,
    item: &Node,
    cancel: &CancellationToken,
) -> Result<bool, String> {
    if cancel.is_cancelled() {
        return Ok(false);
    }
    let Some(ItemWindow {
        mount,
        policy,
        reserved_minutes,
    }) = item_window(host, trigger, item)?
    else {
        return Ok(false);
    };
    if action(&mount, policy, reserved_minutes)? == Action::Continue {
        return Ok(false);
    }
    let inputs = inputs(host, trigger)?;
    host.flipping.store(true, Ordering::Relaxed);
    let _flipping = Flipping(&host.flipping);
    // N.I.N.A. recenters on the target of the enclosing block, or on the mount's position
    // before the flip when there is no target.
    let recenter_target = inputs.target.clone().or_else(|| position(&mount));
    let progress = Arc::new(Progress::default());
    let core = host.core.clone();
    let job_mount = mount.clone();
    let job_progress = progress.clone();
    let job = host
        .core
        .jobs()
        .spawn(
            JobSpec {
                kind: "mount.meridianFlip",
                resources: vec![
                    ResourceId("mount"),
                    ResourceId("camera"),
                    ResourceId("guideCamera"),
                    ResourceId("guider"),
                ],
                preempt: false,
            },
            move |ctx| async move {
                match run_job(
                    &core,
                    &job_mount,
                    policy,
                    reserved_minutes,
                    &job_progress,
                    &ctx,
                )
                .await
                {
                    _ if ctx.token.is_cancelled() => JobOutcome::Cancelled,
                    Ok(flipped) => JobOutcome::Succeeded(json!({"flipped": flipped})),
                    Err(message) => JobOutcome::Failed {
                        kind: ErrorKind::Conflict,
                        message,
                        extra: serde_json::Map::new(),
                    },
                }
            },
        )
        .map_err(|error| error.to_string())?;
    let mut result = host.wait(job, cancel).await;
    let flipped = progress.flipped.load(Ordering::Acquire);
    if cancel.is_cancelled() {
        return result.map(|()| flipped);
    }
    if flipped && is_simple(trigger) {
        after_simple_flip(host, trigger, &mount, result.is_ok(), cancel).await;
    }
    if result.is_ok() && flipped && !cancel.is_cancelled() && inputs.recenter.unwrap_or(true) {
        match recenter_target {
            Some(target) => {
                let capture = inputs.capture.unwrap_or(LiveViewRequest {
                    camera: CaptureCamera::Camera,
                    exposure_s: RECENTER_EXPOSURE_S,
                    binning: None,
                    subframe: None,
                });
                // Recentering is best effort, as in N.I.N.A.: a failed solve keeps the run going.
                if let Err(error) = recenter(host, target, capture, None, cancel).await {
                    recenter_failed(host, &error);
                }
            }
            None => {
                recenter_failed(host, "the position of the target is not known");
            }
        }
    }
    if progress.guiding_stopped.load(Ordering::Acquire)
        && !cancel.is_cancelled()
        && let Err(error) = resume_guiding(host, &mount, cancel).await
    {
        if result.is_ok() {
            result = Err(error);
        } else {
            tracing::warn!(trigger = %trigger.id, %error, "could not resume guiding after the meridian flip");
        }
    }
    result.map(|()| flipped)
}

fn recenter_failed(host: &AppHost, error: &str) {
    host.core.warn_sequence(
        ferrosky_proto::SequenceWarningKind::RecenterFailed,
        format!("Centering after the meridian flip failed: {error}"),
    );
}

/// What the profile adds to the simple flip: pictures turned to match those before it, and
/// autofocus.
async fn after_simple_flip(
    host: &AppHost,
    trigger: &Node,
    mount: &MountHandle,
    completed: bool,
    cancel: &CancellationToken,
) {
    let telescope = &host.core.profiles().active().settings.telescope;
    host.core.imaging().set_rotated_side(
        telescope
            .flip_rotate_image
            .then(|| mount.state().status.map(|status| status.pier_side))
            .flatten(),
    );
    // Before recentering, as in N.I.N.A.: a sharp picture is easier to solve.
    if telescope.flip_autofocus
        && completed
        && host.safety() != Ok(false)
        && let Err(error) = host.run_autofocus(RunRequest::default(), cancel).await
    {
        tracing::warn!(trigger = %trigger.id, %error, "autofocus after the meridian flip failed");
    }
}

/// Center on a position with the default solving exposure, unless conditions are unsafe.
pub(super) async fn center_on(
    host: &AppHost,
    target: Coordinates,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let capture = LiveViewRequest {
        camera: CaptureCamera::Camera,
        exposure_s: RECENTER_EXPOSURE_S,
        binning: None,
        subframe: None,
    };
    // Few attempts: a sky that cannot be solved must not cost the rest of the night.
    recenter(host, target, capture, Some(2), cancel).await
}

async fn recenter(
    host: &AppHost,
    target: Coordinates,
    capture: LiveViewRequest,
    max_attempts: Option<u8>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if host.safety() == Ok(false) {
        return Ok(());
    }
    let request = CenterRequest {
        target,
        capture,
        tolerance_arcsec: None,
        position_angle_deg: None,
        rotation_tolerance_deg: None,
        max_attempts,
        sync: None,
        guard: None,
    };
    let job = platesolve::center_job(&host.core, request, false).map_err(message)?;
    host.wait(job, cancel).await
}

/// Restart guiding stopped for the flip, unless tracking stopped or conditions are unsafe.
async fn resume_guiding(
    host: &AppHost,
    mount: &MountHandle,
    cancel: &CancellationToken,
) -> Result<(), String> {
    if host.safety() == Ok(false) {
        tracing::warn!("guiding stays stopped after the meridian flip: conditions are unsafe");
        return Ok(());
    }
    if mount.state().status.is_none_or(|status| !status.tracking) {
        tracing::warn!("guiding stays stopped after the meridian flip: mount is not tracking");
        return Ok(());
    }
    let job = guider::start_job(&host.core, &GuiderStartRequest::default()).map_err(message)?;
    host.wait(job, cancel).await
}

fn action(mount: &MountHandle, policy: Policy, reserved_minutes: f64) -> Result<Action, String> {
    let state = mount.state();
    let capabilities = state
        .capabilities
        .as_ref()
        .ok_or("meridian flip has no mount capabilities")?;
    if capabilities.alignment_mode != AlignmentMode::GermanPolar {
        return Ok(Action::Continue);
    }
    let status = state
        .status
        .as_ref()
        .ok_or("meridian flip has no mount status")?;
    if status.at_park || status.at_home || !status.tracking {
        return Ok(Action::Continue);
    }
    if status.slewing
        || !status.hour_angle.deg().is_finite()
        || status.pier_side == PierSide::Unknown
    {
        return Err(
            "meridian flip requires an idle mount with a known hour angle and pier side".into(),
        );
    }
    if reserved_minutes > MAX_RESERVED_MINUTES {
        return Err("a single meridian-protected capture batch must last at most six hours".into());
    }
    let hour_angle = normalized_hour_angle(status.hour_angle.deg());
    let upper_side = upper_side(policy, &state, status, hour_angle);
    let action = policy.action(hour_angle, status.pier_side, upper_side, reserved_minutes);
    if matches!(action, Action::Wait(_) | Action::Flip(_)) {
        if !capabilities.can_set_pier_side && !capabilities.can_slew {
            return Err(
                "mount supports neither setting pier side nor slewing for the automatic flip"
                    .into(),
            );
        }
        if !(0.0..=90.0).contains(&status.alt.deg()) {
            return Err(
                "automatic meridian flip requires the mount to be above the horizon".into(),
            );
        }
    }
    Ok(action)
}

fn upper_side(
    policy: Policy,
    state: &MountState,
    status: &MountStatus,
    hour_angle: f64,
) -> PierSide {
    post_transit_side(
        policy.upper_side,
        &state.device.id,
        &state.device.backend,
        hour_angle,
        status.pier_side,
        &mut PRE_TRANSIT_SIDES.lock(),
    )
}

async fn run_job(
    core: &CoreHandle,
    mount: &MountHandle,
    policy: Policy,
    reserved_minutes: f64,
    progress: &Progress,
    ctx: &JobCtx,
) -> Result<bool, String> {
    let safety_required = core
        .profiles()
        .active()
        .settings
        .devices
        .safety_monitor
        .device_id
        .is_some()
        || core.equipment().safety_monitor().is_some();
    while !ctx.token.is_cancelled() {
        match action(mount, policy, reserved_minutes)? {
            Action::Continue => return Ok(false),
            Action::Wait(delay) if policy.pause_minutes > 0.0 => {
                let result =
                    pause_and_flip(core, mount, delay, policy, safety_required, progress, ctx)
                        .await;
                return stop_after_failure(mount, progress, ctx, result).await;
            }
            Action::Wait(delay) => {
                require_safe(core, mount, safety_required).await?;
                ctx.progress(None, Some("waiting for the meridian flip window"));
                wait(delay.min(POLL), &ctx.token).await;
            }
            Action::Flip(desired) => {
                require_safe(core, mount, safety_required).await?;
                let result =
                    flip(core, mount, desired, policy, safety_required, progress, ctx).await;
                return stop_after_failure(mount, progress, ctx, result).await;
            }
            Action::Missed => {
                stop_tracking(mount).await?;
                return Err(missed(mount));
            }
        }
    }
    Ok(false)
}

/// Only a failed pier-side change leaves the mount tracking toward the pier, so it stops the mount.
/// Errors after a completed flip keep tracking on; unsafe conditions stop it in `require_safe`.
async fn stop_after_failure(
    mount: &MountHandle,
    progress: &Progress,
    ctx: &JobCtx,
    result: Result<bool, String>,
) -> Result<bool, String> {
    if let Err(error) = &result
        && !progress.flipped.load(Ordering::Acquire)
        && !ctx.token.is_cancelled()
        && let Err(stop_error) = stop_tracking(mount).await
    {
        return Err(format!(
            "{error}; could not stop mount tracking: {stop_error}"
        ));
    }
    result
}

/// Stop the mount until the target has passed the meridian far enough, then go to the target on
/// the other pier side. A cancelled pause leaves the mount stopped: tracking on is what the pause
/// protects the telescope from.
async fn pause_and_flip(
    core: &CoreHandle,
    mount: &MountHandle,
    delay: Duration,
    policy: Policy,
    safety_required: bool,
    progress: &Progress,
    ctx: &JobCtx,
) -> Result<bool, String> {
    let before = mount
        .state()
        .status
        .ok_or("mount status became unavailable")?;
    // The caller waits only while the mount is not on the post-transit side yet.
    let desired = opposite(before.pier_side);
    stop_guiding(core, progress).await?;
    stop_tracking(mount).await?;
    let end = tokio::time::Instant::now() + delay;
    ctx.progress(
        None,
        Some("the mount waits until the target passed the meridian"),
    );
    while tokio::time::Instant::now() < end {
        require_safe(core, mount, safety_required).await?;
        wait(
            end.saturating_duration_since(tokio::time::Instant::now())
                .min(POLL),
            &ctx.token,
        )
        .await;
        if ctx.token.is_cancelled() {
            return Ok(false);
        }
        // Somebody parked, slewed or started the mount: it is not ours to move any more.
        if mount
            .state()
            .status
            .is_none_or(|now| now.at_park || now.slewing || now.tracking)
        {
            return Err("mount state changed during the pause before the meridian".into());
        }
    }
    require_safe(core, mount, safety_required).await?;
    ctx.progress(None, Some("changing pier side"));
    mount
        .set_tracking(before.tracking_mode)
        .await
        .map_err(|error| error.to_string())?;
    let side = || mount.state().status.map(|status| status.pier_side);
    let token = ctx.token.child_token();
    // The mount still points before the meridian, where changing the side alone would lift the
    // counterweight. Going to the target makes most mounts change sides by themselves (N.I.N.A.).
    guarded(core, mount, safety_required, &token, async {
        mount.slew(before.coordinates, &token).await
    })
    .await?;
    let can_set = mount
        .state()
        .capabilities
        .is_some_and(|capabilities| capabilities.can_set_pier_side);
    if side() != Some(desired) && can_set && !ctx.token.is_cancelled() {
        guarded(core, mount, safety_required, &token, async {
            mount.flip(&token).await.map(|_| ())
        })
        .await?;
    }
    if side() != Some(desired) {
        return Err("mount did not report the requested post-transit pier side".into());
    }
    progress.flipped.store(true, Ordering::Release);
    // The pause stopped tracking, which ended the rate of a comet.
    if let Some(offset) = before.tracking_offset {
        mount
            .set_tracking_offset(offset.ra_arcsec_per_s, offset.dec_arcsec_per_s)
            .await
            .map_err(|error| error.to_string())?;
    }
    settle(core, mount, policy, safety_required, ctx).await?;
    Ok(true)
}

/// Stop a running guider and remember it for the time after the flip.
async fn stop_guiding(core: &CoreHandle, progress: &Progress) -> Result<(), String> {
    let guider = core.guider();
    let guiding = match guider.status().state {
        GuiderState::Guiding | GuiderState::LostLock | GuiderState::Reacquiring => true,
        GuiderState::Calibrating | GuiderState::Connecting => {
            return Err(
                "wait for the guider to finish connecting or calibrating before the flip".into(),
            );
        }
        _ => false,
    };
    if guiding {
        guider.stop().await.map_err(|error| error.to_string())?;
        progress.guiding_stopped.store(true, Ordering::Release);
    }
    Ok(())
}

async fn flip(
    core: &CoreHandle,
    mount: &MountHandle,
    desired: PierSide,
    policy: Policy,
    safety_required: bool,
    progress: &Progress,
    ctx: &JobCtx,
) -> Result<bool, String> {
    stop_guiding(core, progress).await?;
    require_safe(core, mount, safety_required).await?;
    let status = mount
        .state()
        .status
        .ok_or("mount status became unavailable")?;
    let changed = status.pier_side != desired;
    if changed {
        verify_motion_state(&status, opposite(desired))?;
        let hour_angle = normalized_hour_angle(status.hour_angle.deg());
        if policy.action(hour_angle, status.pier_side, desired, 0.0) != Action::Flip(desired) {
            return Err("meridian flip window is no longer open".into());
        }
        ctx.progress(None, Some("changing pier side"));
        change_side(core, mount, &status, safety_required, ctx).await?;
        if mount
            .state()
            .status
            .is_none_or(|status| status.pier_side != desired)
        {
            return Err("mount did not report the requested post-transit pier side".into());
        }
        progress.flipped.store(true, Ordering::Release);
    }
    settle(core, mount, policy, safety_required, ctx).await?;
    Ok(changed)
}

async fn settle(
    core: &CoreHandle,
    mount: &MountHandle,
    policy: Policy,
    safety_required: bool,
    ctx: &JobCtx,
) -> Result<(), String> {
    require_safe(core, mount, safety_required).await?;
    ctx.progress(None, Some("settling after the meridian flip"));
    let end = tokio::time::Instant::now() + policy.settle;
    while !ctx.token.is_cancelled() && tokio::time::Instant::now() < end {
        require_safe(core, mount, safety_required).await?;
        wait(
            end.saturating_duration_since(tokio::time::Instant::now())
                .min(POLL),
            &ctx.token,
        )
        .await;
    }
    Ok(())
}

/// Explain a missed window with the values that decided it.
fn missed(mount: &MountHandle) -> String {
    let position = mount.state().status.map_or_else(String::new, |status| {
        let minutes = normalized_hour_angle(status.hour_angle.deg()) / SIDEREAL_DEGREES_PER_MINUTE;
        let side = match status.pier_side {
            PierSide::East => "east",
            PierSide::West => "west",
            PierSide::Unknown => "unknown",
        };
        format!(" ({minutes:.0} minutes after transit, reported pier side {side})")
    });
    format!(
        "meridian flip window was missed{position}; mount tracking was stopped. If the mount already points the right way, its driver reports the pier side reversed: set this in the mount settings"
    )
}

fn verify_motion_state(status: &MountStatus, expected_side: PierSide) -> Result<(), String> {
    if status.pier_side != expected_side
        || !status.tracking
        || status.slewing
        || status.at_park
        || status.at_home
    {
        return Err("mount state changed before the scheduled meridian flip".into());
    }
    Ok(())
}

async fn change_side(
    core: &CoreHandle,
    mount: &MountHandle,
    status: &MountStatus,
    safety_required: bool,
    ctx: &JobCtx,
) -> Result<(), String> {
    let token = ctx.token.child_token();
    let capabilities = mount
        .state()
        .capabilities
        .ok_or("mount capabilities became unavailable")?;
    guarded(core, mount, safety_required, &token, async {
        if capabilities.can_set_pier_side {
            mount.flip(&token).await.map(|_| ())
        } else {
            mount.slew(status.coordinates, &token).await
        }
    })
    .await
}

/// Wait for a mount motion and end it, with tracking off, as soon as conditions are unsafe.
async fn guarded(
    core: &CoreHandle,
    mount: &MountHandle,
    safety_required: bool,
    token: &CancellationToken,
    motion: impl Future<Output = Result<(), DeviceError>>,
) -> Result<(), String> {
    tokio::pin!(motion);
    loop {
        tokio::select! {
            result = &mut motion => return result.map_err(|error| error.to_string()),
            () = tokio::time::sleep(POLL) => {
                if let Err(error) = safety(core, safety_required) {
                    token.cancel();
                    let _ = motion.await;
                    stop_tracking(mount).await?;
                    return Err(error);
                }
            }
        }
    }
}

async fn wait(duration: Duration, token: &CancellationToken) {
    tokio::select! {
        () = tokio::time::sleep(duration) => {}
        () = token.cancelled() => {}
    }
}

fn safety(core: &CoreHandle, required: bool) -> Result<(), String> {
    let monitor = core
        .equipment()
        .safety_monitor()
        .filter(|monitor| monitor.is_connected());
    if let Some(monitor) = monitor {
        match monitor.state().status.and_then(|status| status.safe) {
            Some(true) => {}
            Some(false) => {
                return Err(
                    "safety monitor reports unsafe conditions for the meridian flip".into(),
                );
            }
            None => return Err("safety monitor status is unavailable for the meridian flip".into()),
        }
    } else if required {
        return Err("safety monitor disconnected before the meridian flip completed".into());
    }
    Ok(())
}

async fn stop_tracking(mount: &MountHandle) -> Result<(), String> {
    mount
        .set_tracking(TrackingMode::Stopped)
        .await
        .map_err(|error| error.to_string())
}

async fn require_safe(
    core: &CoreHandle,
    mount: &MountHandle,
    required: bool,
) -> Result<(), String> {
    if let Err(error) = safety(core, required) {
        stop_tracking(mount).await?;
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
