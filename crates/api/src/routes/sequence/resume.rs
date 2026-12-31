// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Continue a run that a crash or stop of the daemon interrupted.
//!
//! The running sequence stores itself and its progress in one file. After a restart the daemon
//! only offers the run: nothing connects or moves until a client continues it.

use super::{
    RESOURCE, SequenceApi, Start, dome, ensure_idle, flip,
    host::{AppHost, message},
    launch, peer, profile, recovery,
    variables::SavedValue,
};
use crate::extract::PreferWait;
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::{guider, mount};
use crate::server::{RouteTable, job_response};
use axum::extract::State as CoreState;
use axum::http::StatusCode;
use axum::response::Response;
use axum::{Extension, Json};
use ferrosky_app::jobs::{JobCtx, JobOutcome};
use ferrosky_app::{CoreHandle, paths::atomic_write};
use ferrosky_core::{CancellationToken, coords::PierSide, error::ErrorKind, kind::DeviceKind};
use ferrosky_equipment::{AnyHandle, CameraStatus, SlewTarget, TrackingMode};
use ferrosky_guiding::GuiderState;
use ferrosky_proto::{
    Coordinates, EpochDto, GuiderStartRequest, Job, Problem, ProblemCode, Scope, SequenceResume,
    SequenceResumeItem, SequenceResumeOffer,
};
use ferrosky_sequencer::{
    Node, SequenceDoc,
    registry::Registry,
    runtime::{Checkpoint, Next, NodeProgress, RunStatus},
};
use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};
use utoipa::OpenApi;
use uuid::Uuid;

/// Format of the stored run. A file of another version is not offered.
const VERSION: u32 = 1;
/// How often the equipment is looked at. This only reads cached states.
const SAMPLE: Duration = Duration::from_secs(5);
/// Changed progress is written at most this often, to spare an SD card. After a crash at most
/// this much work is repeated.
const WRITE_PAUSE: Duration = Duration::from_secs(30);
/// A long item is confirmed this often, so that `savedAt` stays meaningful.
const HEARTBEAT: Duration = Duration::from_mins(10);
/// Older runs are not offered. Their file stays until the next run replaces it, because the
/// clock of a small computer can be wrong after a start.
const OFFER_DAYS: i64 = 7;
/// How long a safety monitor may take to report after it connected.
const SAFETY_WAIT: Duration = Duration::from_secs(10);
/// Farther than this from the target, the mount was deliberately somewhere else.
const SAME_TARGET_DEG: f64 = 2.0;

/// The interrupted run as stored on disk.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stored {
    version: u32,
    started_at: Timestamp,
    saved_at: Timestamp,
    /// The active equipment profile.
    profile_id: Uuid,
    checkpoint: Checkpoint,
    equipment: Equipment,
    variables: BTreeMap<Uuid, SavedValue>,
}

/// What the equipment did when the run was last stored.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Equipment {
    /// Slots with a connected device.
    devices: Vec<String>,
    cameras: Vec<Camera>,
    /// Where a tracking mount pointed.
    mount: Option<Pointing>,
    guiding: bool,
    /// The run let the dome follow the mount.
    dome_follows: bool,
    /// Pier side on which pictures are shown turned after a flip.
    rotated_side: Option<PierSide>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Camera {
    slot: String,
    cooler_on: bool,
    target_temperature_c: Option<f64>,
    dew_heater_on: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pointing {
    ra_deg: f64,
    dec_deg: f64,
    /// Sidereal tracking. The Moon and the Sun have moved since, so their position is no
    /// target to return to.
    sidereal: bool,
}

impl Stored {
    pub(super) fn document(&self) -> &SequenceDoc {
        &self.checkpoint.document
    }

    pub(super) fn skip_validation(&self) -> bool {
        self.checkpoint.skip_validation
    }

    pub(super) fn started_at(&self) -> Timestamp {
        self.started_at
    }

    pub(super) fn progress(&self) -> &BTreeMap<Uuid, NodeProgress> {
        &self.checkpoint.progress
    }
}

impl Equipment {
    fn sample(host: &AppHost, previous: Option<&Self>) -> Self {
        let core = &host.core;
        let equipment = core.equipment();
        // A flip stops guiding and tracking only for a while.
        let before = previous.filter(|_| host.flipping.load(Ordering::Relaxed));
        let mut now = Self {
            guiding: before.is_some_and(|before| before.guiding)
                || matches!(
                    core.guider().status().state,
                    GuiderState::Guiding
                        | GuiderState::LostLock
                        | GuiderState::Reacquiring
                        | GuiderState::Paused
                ),
            dome_follows: host.dome.started(),
            rotated_side: core.imaging().rotated_side(),
            ..Self::default()
        };
        for kind in DeviceKind::ALL {
            let handle = equipment.handle(kind).filter(AnyHandle::is_connected);
            if kind == DeviceKind::Guider || handle.is_none() && !equipment.is_lost(kind) {
                continue;
            }
            let slot = kind.api_path().to_owned();
            match handle {
                Some(AnyHandle::Camera(camera)) => {
                    if let Some(status) = camera.state().status {
                        now.cameras.push(Camera {
                            slot: slot.clone(),
                            cooler_on: status.cooler_on,
                            target_temperature_c: status
                                .target_temperature_c
                                .filter(|value| value.is_finite()),
                            dew_heater_on: status.dew_heater_on,
                        });
                    }
                }
                Some(AnyHandle::Mount(mount)) => match mount.state().status {
                    Some(status) if status.slewing || before.is_some() => {
                        now.mount = previous.and_then(|previous| previous.mount);
                    }
                    Some(status) if status.tracking && !status.at_park => {
                        now.mount = status.pointing().map(|position| Pointing {
                            ra_deg: position.ra.deg(),
                            dec_deg: position.dec.deg(),
                            sidereal: matches!(
                                status.tracking_mode,
                                TrackingMode::Sidereal | TrackingMode::King
                            ),
                        });
                    }
                    _ => {}
                },
                _ => {}
            }
            now.devices.push(slot);
        }
        now
    }

    /// Whether a new file would say the same. Dithers and noise do not count.
    fn same_as(&self, other: &Self) -> bool {
        let same_mount = match (self.mount, other.mount) {
            (Some(a), Some(b)) => {
                a.sidereal == b.sidereal
                    && peer::separation_deg((a.ra_deg, a.dec_deg), (b.ra_deg, b.dec_deg)) < 0.1
            }
            (a, b) => a.is_none() && b.is_none(),
        };
        same_mount
            && self.devices == other.devices
            && self.cameras == other.cameras
            && self.guiding == other.guiding
            && self.dome_follows == other.dome_follows
            && self.rotated_side == other.rotated_side
    }
}

/// What is known about the state file.
#[derive(Default)]
enum Offer {
    /// No client has asked yet. The start of the daemon never depends on the file.
    #[default]
    Unread,
    Known(Option<Arc<Stored>>),
}

/// The state file and the attempts to continue its run.
pub(super) struct ResumeStore {
    path: PathBuf,
    offer: tokio::sync::Mutex<Offer>,
    /// The last job that tried to continue it.
    attempt: Mutex<Option<Uuid>>,
}

impl ResumeStore {
    pub(super) fn new(core: &CoreHandle) -> Self {
        Self {
            path: core.paths().data.join("sequence-run.json"),
            offer: tokio::sync::Mutex::default(),
            attempt: Mutex::default(),
        }
    }

    /// The interrupted run, unless it is too old.
    async fn offer(&self, now: Timestamp) -> Option<Arc<Stored>> {
        let mut offer = self.offer.lock().await;
        if matches!(*offer, Offer::Unread) {
            let path = self.path.clone();
            let read = tokio::task::spawn_blocking(move || read(&path)).await;
            *offer = Offer::Known(read.unwrap_or_default().map(Arc::new));
        }
        let Offer::Known(stored) = &*offer else {
            return None;
        };
        stored.clone().filter(|stored| {
            now.duration_since(stored.saved_at) < SignedDuration::from_hours(24 * OFFER_DAYS)
        })
    }

    async fn discard(&self) {
        *self.offer.lock().await = Offer::Known(None);
        let path = self.path.clone();
        let removed = tokio::task::spawn_blocking(move || std::fs::remove_file(path)).await;
        if let Ok(Err(error)) = removed
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not delete the stored sequence run");
        }
    }

    async fn write(&self, stored: Stored) {
        let path = self.path.clone();
        let written =
            tokio::task::spawn_blocking(move || atomic_write(&path, &serde_json::to_vec(&stored)?))
                .await;
        if let Ok(Err(error)) = written {
            tracing::warn!(%error, "could not store the progress of the sequence");
        }
    }
}

/// Read the stored run. A file that cannot be used is set aside, never an error.
fn read(path: &Path) -> Option<Stored> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(%error, "could not read the stored sequence run");
            }
            return None;
        }
    };
    let parsed = serde_json::from_slice::<Stored>(&bytes)
        .map_err(|error| error.to_string())
        .and_then(|stored| {
            if stored.version != VERSION {
                return Err(format!("unknown version {}", stored.version));
            }
            stored
                .checkpoint
                .document
                .validate()
                .map_err(|error| error.to_string())?;
            Ok(stored)
        });
    match parsed {
        Ok(stored) => Some(stored),
        Err(error) => {
            let aside = path.with_extension("damaged");
            tracing::warn!(%error, file = %aside.display(), "the stored sequence run is damaged and was set aside");
            if let Err(error) = std::fs::rename(path, aside) {
                tracing::warn!(%error, "could not set the damaged sequence run aside");
            }
            None
        }
    }
}

/// Store the run while it goes on, until `done`. A stop of the daemon stores it a last time.
pub(super) async fn keep_stored(
    api: &SequenceApi,
    started_at: Timestamp,
    done: &CancellationToken,
) {
    if done.is_cancelled() {
        // The checks refused the run, so an earlier one stays on offer.
        return;
    }
    let host = &api.0.host;
    let store = &api.0.resume;
    let shutdown = host.core.shutdown_token();
    // The file now belongs to this run.
    *store.offer.lock().await = Offer::Known(None);
    let mut equipment = Equipment::sample(host, None);
    let mut written: Option<(Instant, (u64, u64), Equipment)> = None;
    loop {
        let stopping = shutdown.is_cancelled();
        let version = api.0.runner.checkpoint_version();
        let due = written.as_ref().is_none_or(|(at, last, before)| {
            let changed = *last != version || !equipment.same_as(before);
            changed && (stopping || at.elapsed() >= WRITE_PAUSE) || at.elapsed() >= HEARTBEAT
        });
        if due {
            store
                .write(Stored {
                    version: VERSION,
                    started_at,
                    saved_at: host.core.clock().now(),
                    profile_id: host.core.profiles().active().id,
                    checkpoint: api.0.runner.checkpoint(),
                    equipment: equipment.clone(),
                    variables: host.variables.save(),
                })
                .await;
            written = Some((Instant::now(), version, equipment.clone()));
        }
        if stopping {
            return;
        }
        tokio::select! {
            biased;
            () = shutdown.cancelled() => {}
            () = done.cancelled() => return,
            () = tokio::time::sleep(SAMPLE) => {}
        }
        // Taken together with the progress: an older position could belong to the target before.
        // On shutdown the devices disconnect only after this job has ended.
        equipment = Equipment::sample(host, Some(&equipment));
    }
}

/// The run ended. Only a run that the daemon's own stop interrupted can be continued.
pub(super) async fn run_ended(api: &SequenceApi, status: RunStatus) {
    let interrupted =
        status == RunStatus::Stopped && api.0.host.core.shutdown_token().is_cancelled();
    if !interrupted {
        api.0.resume.discard().await;
    }
}

/// Why a run cannot go on. The offer stays.
pub(super) struct Refusal {
    reason: &'static str,
    message: String,
    args: Vec<(String, String)>,
}

impl Refusal {
    fn with_reason(reason: &'static str, message: impl Into<String>) -> Self {
        let message = message.into();
        Self {
            reason,
            args: vec![("detail".into(), message.clone())],
            message,
        }
    }

    pub(super) fn outcome(self) -> JobOutcome {
        JobOutcome::Failed {
            kind: ErrorKind::Conflict,
            message: self.message,
            extra: serde_json::Map::new(),
        }
        .with_reason(self.reason, self.args)
    }
}

/// Where the mount has to point before the next item starts. `None` when the item does not
/// need it or moves the mount itself.
fn pointing(stored: &Stored, next: Option<&Next<'_>>, registry: &Registry) -> Option<Coordinates> {
    let next = next?;
    let last = stored.equipment.mount.filter(|last| last.sidereal)?;
    if next.end_area
        || flip::repositions_mount(next.node)
        || registry.traits(&next.node.kind).dynamic_children
    {
        return None;
    }
    let last = Coordinates {
        ra_deg: last.ra_deg,
        dec_deg: last.dec_deg,
        epoch: EpochDto::J2000,
    };
    // The coordinates of the target are exact. The mount's own reading can be off.
    let target = next.target.and_then(peer::target).filter(|target| {
        peer::separation_deg((target.ra_deg, target.dec_deg), (last.ra_deg, last.dec_deg))
            <= SAME_TARGET_DEG
    });
    Some(target.unwrap_or(last))
}

/// Bring the equipment back to where the run needs it. Every step stops at `ctx.token`.
pub(super) async fn prepare(
    host: &AppHost,
    stored: &Stored,
    registry: &Registry,
    ctx: &JobCtx,
) -> Result<(), Refusal> {
    let next = stored.checkpoint.next(registry);
    let end_area = next.as_ref().is_some_and(|next| next.end_area);
    let result = async {
        connect(host, stored, ctx).await?;
        if ctx.token.is_cancelled() {
            return Ok(());
        }
        // The end area parks and closes, which must work in bad weather too.
        if !end_area {
            require_safe(host, stored, &ctx.token).await?;
        }
        restore_cameras(host, stored, ctx).await;
        let target = pointing(stored, next.as_ref(), registry);
        let writable = host.core.mount_writable().is_ok();
        if stored.equipment.dome_follows && !end_area && !ctx.token.is_cancelled() {
            host.dome
                .execute(&host.core, &Node::new(dome::ENABLE), &ctx.token)
                .await
                .map_err(|error| Refusal::with_reason("sequence-resume-dome", error))?;
        }
        if let (Some(target), Some(next)) = (target, &next) {
            if writable {
                point(host, target, next.node, ctx).await?;
            }
            if stored.equipment.guiding && !ctx.token.is_cancelled() {
                ctx.progress(None, Some("starting guiding"));
                start_guiding(host, &ctx.token)
                    .await
                    .map_err(|error| Refusal::with_reason("sequence-resume-guiding", error))?;
            }
        }
        host.core
            .imaging()
            .set_rotated_side(stored.equipment.rotated_side);
        host.variables.restore_next(stored.variables.clone());
        Ok(())
    }
    .await;
    if result.is_err() || ctx.token.is_cancelled() {
        // Following belongs to the run, which does not start.
        host.dome.run_ended(&host.core);
    }
    result
}

/// Connect every device that the run used.
async fn connect(host: &AppHost, stored: &Stored, ctx: &JobCtx) -> Result<(), Refusal> {
    let equipment = host.core.equipment();
    for slot in &stored.equipment.devices {
        let Some(kind) = DeviceKind::from_api_path(slot) else {
            continue;
        };
        let connected = || {
            equipment
                .handle(kind)
                .is_some_and(|handle| handle.is_connected())
        };
        if ctx.token.is_cancelled() || connected() {
            continue;
        }
        ctx.progress(None, Some("connecting equipment"));
        let result = match host.core.connect_job(kind, None) {
            Ok(job) => host.wait(job, &ctx.token).await,
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result
            && !ctx.token.is_cancelled()
        {
            let mut refusal = Refusal::with_reason("sequence-resume-device", error);
            refusal.message = format!("could not connect {slot}: {}", refusal.message);
            refusal.args.push(("device".into(), slot.clone()));
            return Err(refusal);
        }
    }
    Ok(())
}

/// The safety monitor of the run has to report safe conditions before anything moves.
async fn require_safe(
    host: &AppHost,
    stored: &Stored,
    cancel: &CancellationToken,
) -> Result<(), Refusal> {
    let monitor = DeviceKind::SafetyMonitor;
    let used = stored
        .equipment
        .devices
        .iter()
        .any(|slot| slot == monitor.api_path());
    let connected = host
        .core
        .equipment()
        .safety_monitor()
        .is_some_and(|handle| handle.is_connected());
    if !used && !connected {
        return Ok(());
    }
    let started = Instant::now();
    loop {
        match host.safety() {
            Ok(true) => return Ok(()),
            Ok(false) => {
                return Err(Refusal::with_reason(
                    "sequence-resume-unsafe",
                    "the safety monitor reports unsafe conditions",
                ));
            }
            Err(error) if started.elapsed() >= SAFETY_WAIT => {
                return Err(Refusal::with_reason("sequence-resume-unsafe", error));
            }
            Err(_) => {}
        }
        tokio::select! {
            () = cancel.cancelled() => return Ok(()),
            () = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

/// Cool again. A camera that was only disconnected keeps its settings anyway.
async fn restore_cameras(host: &AppHost, stored: &Stored, ctx: &JobCtx) {
    for camera in &stored.equipment.cameras {
        let handle = DeviceKind::from_api_path(&camera.slot)
            .and_then(|kind| host.core.equipment().handle(kind));
        let Some(AnyHandle::Camera(handle)) = handle else {
            continue;
        };
        let settings = CameraStatus {
            cooler_on: camera.cooler_on,
            target_temperature_c: camera.target_temperature_c,
            dew_heater_on: camera.dew_heater_on,
            ..CameraStatus::default()
        };
        if let Err(error) = recovery::restore_camera_settings(&handle, settings, &ctx.token).await {
            tracing::warn!(slot = %camera.slot, %error, "could not restore the camera settings");
        }
    }
}

/// A dome that closes on its own in unsafe conditions may have done so before the restart.
fn dome_closed(host: &AppHost) -> bool {
    host.core
        .profiles()
        .active()
        .settings
        .dome_safety
        .close_on_unsafe
        && host
            .core
            .equipment()
            .dome()
            .filter(|dome| dome.is_connected())
            .map(|dome| dome.state())
            .is_some_and(|state| {
                state.capabilities.is_some_and(|caps| caps.can_set_shutter)
                    && state.status.and_then(|status| status.shutter)
                        != Some(ferrosky_equipment::state::ShutterState::Open)
            })
}

/// Slew to the target and center it.
async fn point(
    host: &AppHost,
    target: Coordinates,
    next: &Node,
    ctx: &JobCtx,
) -> Result<(), Refusal> {
    let slew_failed = |error: String| Refusal::with_reason("sequence-resume-slew", error);
    let handle = host
        .core
        .equipment()
        .mount()
        .filter(|mount| mount.is_connected())
        .ok_or_else(|| slew_failed("the mount is not connected".into()))?;
    if recovery::settled(&handle, &ctx.token).await {
        // Only a person knows whether the mount may leave its park position now.
        return Err(Refusal::with_reason(
            "sequence-resume-parked",
            "the mount is parked: unpark it, then continue the sequence",
        ));
    }
    if dome_closed(host) {
        return Err(Refusal::with_reason(
            "sequence-resume-dome-closed",
            "the dome is not open: open it, then continue the sequence",
        ));
    }
    if ctx.token.is_cancelled() {
        return Ok(());
    }
    mount::equatorial(&target, "/target")
        .and_then(|target| mount::above_horizon(&host.core, &SlewTarget::Equatorial(target)))
        .map_err(|problem| Refusal::with_reason("sequence-resume-target-set", message(problem)))?;
    ctx.progress(None, Some("slewing to the target"));
    handle
        .set_tracking(TrackingMode::Sidereal)
        .await
        .map_err(|error| slew_failed(error.to_string()))?;
    let mut slew = Node::new("mount.slew");
    slew.params.insert("target".into(), json!(target));
    let result = host.slew(&slew, &ctx.token).await;
    if ctx.token.is_cancelled() {
        return Ok(());
    }
    result.map_err(slew_failed)?;
    // A twilight sky has no stars to solve.
    if !next.kind.starts_with("flatDevice.") {
        ctx.progress(None, Some("centering the target"));
        if let Err(error) = flip::center_on(host, target, &ctx.token).await {
            tracing::warn!(%error, "could not center the target again. The sequence goes on where the mount points");
        }
    }
    Ok(())
}

async fn start_guiding(host: &AppHost, cancel: &CancellationToken) -> Result<(), String> {
    recovery::connect_guider(host, cancel).await?;
    let job = guider::start_job(&host.core, &GuiderStartRequest::default()).map_err(message)?;
    host.wait(job, cancel).await
}

fn describe(core: &CoreHandle, stored: &Stored, registry: &Registry) -> SequenceResumeOffer {
    let next = stored.checkpoint.next(registry);
    let (done, total) = stored.checkpoint.counts(registry);
    let whole = |count: usize| u32::try_from(count).unwrap_or(u32::MAX);
    let longitude = core.profiles().active().settings.site.longitude_deg;
    let earlier_night = super::twilight::observing_night(core.clock().now(), longitude)
        .is_ok_and(|[start, _]| stored.saved_at < start);
    SequenceResumeOffer {
        started_at: stored.started_at.into(),
        saved_at: stored.saved_at.into(),
        earlier_night,
        done: whole(done),
        total: whole(total),
        moves_mount: core.coord().role() != ferrosky_proto::InstanceRole::Follower
            && pointing(stored, next.as_ref(), registry).is_some(),
        needs_admin: !profile::switches(&stored.checkpoint.document.root).is_empty(),
        job_id: None,
        error: None,
        target_name: next
            .as_ref()
            .and_then(|next| next.target)
            .and_then(|target| target.params.get("name")?.as_str().map(str::to_owned)),
        next: next.map(|next| SequenceResumeItem {
            id: next.node.id,
            kind: next.node.kind.clone(),
            completed: next.repetitions,
            count: next
                .node
                .params
                .get("count")
                .and_then(serde_json::Value::as_u64)
                .and_then(|count| u32::try_from(count).ok()),
        }),
    }
}

fn nothing_stored() -> ApiProblem {
    ApiProblem::new(
        ProblemCode::NotFound,
        "there is no interrupted sequence to continue",
    )
    .with_reason("sequence-resume-none", &[])
}

/// The sequence that a restart of the daemon interrupted, if it can be continued.
#[utoipa::path(get, path = "/sequencer/resume", operation_id = "getSequenceResume", tag = "sequencer",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "The interrupted run, or `offer: null`", body = SequenceResume)))]
async fn get_resume(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
) -> Json<SequenceResume> {
    let attempt = *api.0.resume.attempt.lock();
    let holder = core.jobs().holder(&RESOURCE);
    if holder.is_some() && holder != attempt || api.0.runner.state().status == RunStatus::Running {
        return Json(SequenceResume::default());
    }
    let Some(stored) = api.0.resume.offer(core.clock().now()).await else {
        return Json(SequenceResume::default());
    };
    let mut offer = describe(&core, &stored, &api.catalogue());
    if let Some(job) = attempt.and_then(|id| core.jobs().get(id)) {
        let job = crate::map::job_dto(&job);
        offer.job_id = (!job.state.is_terminal()).then_some(job.id);
        offer.error = job.error;
    }
    Json(SequenceResume { offer: Some(offer) })
}

/// Continue the interrupted sequence.
///
/// Connects the equipment of the run, checks the safety monitor, returns to the target, centers
/// it, restarts guiding and goes on with the item that was interrupted. It never unparks the
/// mount. When a step fails, the job fails with a reason and the offer stays.
#[utoipa::path(post, path = "/sequencer/resume", operation_id = "resumeSequence", tag = "sequencer",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished run when waiting", body = Job),
        (status = 202, description = "Sequence job accepted", body = Job),
        (status = 404, description = "No interrupted run (`sequence-resume-none`)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "A sequence is running, or another equipment profile is active (`sequence-resume-profile`)", body = Problem, content_type = "application/problem+json")
    ))]
async fn resume(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
    principal: crate::auth::Principal,
    wait: PreferWait,
) -> ApiResult<Response> {
    ensure_idle(&core)?;
    let stored = api
        .0
        .resume
        .offer(core.clock().now())
        .await
        .ok_or_else(nothing_stored)?;
    if core.profiles().active().id != stored.profile_id {
        let name = core.profiles().get(stored.profile_id).map_or_else(
            || stored.profile_id.to_string(),
            |profile| profile.name.clone(),
        );
        return Err(ApiProblem::new(
            ProblemCode::InvalidState,
            format!("the interrupted sequence belongs to the equipment profile {name}"),
        )
        .with_reason("sequence-resume-profile", &[("profile", name)]));
    }
    let job = launch(&api, &core, Start::Resume(stored), |switches| {
        if switches {
            crate::auth::require(Scope::Admin)(&principal)?;
        }
        Ok(())
    })?;
    *api.0.resume.attempt.lock() = Some(job.id);
    // Every client shows that the run is being continued.
    core.emit_sequence_state(api.0.runner.state().status);
    Ok(job_response(&core, job, wait).await)
}

/// Discard the interrupted sequence.
#[utoipa::path(delete, path = "/sequencer/resume", operation_id = "discardSequenceResume", tag = "sequencer",
    security(("bearer" = ["control"])),
    responses(
        (status = 204, description = "Nothing is offered any more"),
        (status = 409, description = "A sequence is running", body = Problem, content_type = "application/problem+json")
    ))]
async fn discard(
    CoreState(core): CoreState<CoreHandle>,
    Extension(api): Extension<SequenceApi>,
) -> ApiResult<StatusCode> {
    ensure_idle(&core)?;
    api.0.resume.discard().await;
    core.emit_sequence_state(api.0.runner.state().status);
    Ok(StatusCode::NO_CONTENT)
}

pub(super) fn routes() -> RouteTable<CoreHandle> {
    let table = RouteTable::new();
    let table = route!(table, GET "/sequencer/resume" => get_resume, Scope::Read);
    let table = route!(table, POST "/sequencer/resume" => resume, Scope::Control);
    route!(table, DELETE "/sequencer/resume" => discard, Scope::Control)
}

#[derive(OpenApi)]
#[openapi(paths(get_resume, resume, discard))]
pub(super) struct Doc;
