// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The coordination service of a dual-rig group (M11, ARCHITECTURE 15.3).
//!
//! One [`CoordService`] per daemon. Without `[peers]` it is inert: [`CoordService::barrier`]
//! runs the action directly and every other call refuses with [`CoordError::NoGroup`] or does
//! nothing. In a group it wires the sans-IO pieces of `ferrosky-coord` to the daemon:
//!
//! - the **leader** owns the [`Engine`]: it runs barrier actions (`executors`), answers
//!   heartbeats, watches peer links and records mount motion (`leader`, `motion`);
//! - a **follower** owns a [`PeerLinkHandle`] to the leader: it forwards requests, mirrors the
//!   leader's events into its own bus and resolves in-flight requests after a link loss or a
//!   leader restart (`follower`);
//! - both own a [`Participant`] (the gate that pauses the local sequence at instruction
//!   boundaries) and a [`FlagTracker`] (what each exposure saw of the group);
//! - `safety` turns the local safety monitor and the leader's guider into coordination
//!   events.

mod executors;
mod follower;
mod gate;
mod leader;
mod motion;
mod safety;
#[cfg(test)]
mod tests;

pub use gate::{CoordGate, group_headers};

use crate::events::Event;
use crate::tokens::TokenStore;
use ferrosky_coord::config::Policies;
use ferrosky_coord::engine::{CoordError, Engine, Now, PeerRef};
use ferrosky_coord::flags::{FlagTracker, FrameFlags};
use ferrosky_coord::link::PeerLinkHandle;
use ferrosky_coord::participant::{GateState, Participant, ParticipantAction};
use ferrosky_core::CancellationToken;
use ferrosky_core::bus::EventBus;
use ferrosky_equipment::DeviceManager;
use ferrosky_proto::coord::{
    CoordClass, CoordHistoryDto, CoordHoldEvent, CoordKind, CoordNotificationEvent, CoordPeerEvent,
    CoordPhase, CoordPhaseEvent, CoordRequestBody, CoordRequestDto, CoordScope, CoordinationDto,
    HoldBody, HoldDto, PeerHeartbeat, PeerHeartbeatReply, PeerLink, PeerTokenDto,
    SequenceRunStateDto, SharedTargetDto,
};
use ferrosky_proto::{InstanceRole, Scope, Timestamp};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, broadcast, watch};
use tokio::time::Instant;
use uuid::Uuid;

/// Capacity of the group-action channel (slow consumers miss the oldest actions).
const ACTION_CAPACITY: usize = 64;
/// Prefix of the token name a follower authenticates with.
const PEER_TOKEN_PREFIX: &str = "peer-";

/// A coordination event on the application bus (topics `coord.*`).
#[derive(Clone, Debug)]
pub enum CoordEvent {
    /// A request was created, merged into another one or finished.
    Request(CoordRequestDto),
    /// A request changed phase (a state event keyed `coord.phase:<id>`).
    Phase(CoordPhaseEvent),
    /// A notification was fanned out.
    Notification(CoordNotificationEvent),
    /// A hold was created, released or expired.
    Hold(CoordHoldEvent),
    /// A peer link came up or was lost.
    Peer(CoordPeerEvent),
}

/// Who a coordination call is made for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// This instance itself (a local client, the sequencer, the safety watcher).
    Local,
    /// A follower, identified by its token name `peer-<instance>`.
    Peer(String),
}

impl Caller {
    /// The caller behind an authenticated token name: `peer-<instance>` is a follower, every
    /// other name (including `loopback`) is local.
    #[must_use]
    pub fn from_token_name(name: &str) -> Self {
        name.strip_prefix(PEER_TOKEN_PREFIX)
            .filter(|instance| !instance.is_empty())
            .map_or(Self::Local, |instance| Self::Peer(instance.to_owned()))
    }
}

/// Why a barrier ended without running the caller's action to completion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The request was cancelled, preempted or superseded by a leader restart.
    Cancelled,
}

/// Result of [`CoordService::barrier`].
#[derive(Debug)]
pub enum BarrierOutcome<T> {
    /// The barrier was released. `value` is the action's result when this instance ran it.
    Done {
        /// The request that ran (the request this call merged into, if any).
        id: Uuid,
        /// Result of the caller's action; `None` for a follower, a merged call or a request
        /// the leader executed.
        value: Option<T>,
    },
    /// The barrier did not run to completion.
    Skipped(SkipReason),
}

/// Something the local sequence or capture gate has to do because of the group.
#[derive(Clone, Debug, PartialEq)]
pub enum GroupAction {
    /// Stop the local sequence (`abort` also cancels the running instruction).
    StopSequence {
        /// Cancel the running instruction instead of finishing it.
        abort: bool,
    },
    /// Start the local sequence (the leader started its own).
    StartSequence,
    /// Abort the running coordinated exposure; the capture is retaken after the release.
    AbortExposure,
    /// Adopt the shared target for the next slew and the frame headers.
    AdoptTarget(SharedTargetDto),
}

/// A hold that releases itself when dropped.
#[derive(Debug)]
pub struct HoldGuard {
    service: CoordService,
    id: Option<Uuid>,
}

impl HoldGuard {
    /// Id of the hold (`None` on an instance without a group).
    #[must_use]
    pub fn id(&self) -> Option<Uuid> {
        self.id
    }

    /// Release the hold now.
    pub async fn release(mut self) {
        if let Some(id) = self.id.take()
            && let Err(error) = self.service.release_hold(id).await
        {
            tracing::debug!(%error, "releasing a coordination hold failed");
        }
    }
}

impl Drop for HoldGuard {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let service = self.service.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if let Err(error) = service.release_hold(id).await {
                    tracing::debug!(%error, "releasing a dropped coordination hold failed");
                }
            });
        }
    }
}

/// What the service needs from the rest of the daemon.
pub(crate) struct CoordDeps {
    pub(crate) peers: Option<ferrosky_coord::config::PeersConfig>,
    pub(crate) instance: crate::core::InstanceIdentity,
    pub(crate) session_id: Uuid,
    pub(crate) bus: EventBus<Event>,
    pub(crate) tokens: Arc<TokenStore>,
    pub(crate) equipment: Arc<DeviceManager>,
    pub(crate) guider: crate::guider::GuiderService,
    /// Mirror of the leader's mount and guider (followers only; fed from the peer link).
    pub(crate) peer_mirror: Option<Arc<ferrosky_dev_peer::PeerMirror>>,
    pub(crate) shutdown: CancellationToken,
}

/// How a forwarded request ended, as seen by the follower that forwarded it.
#[derive(Clone, Debug)]
struct Outcome {
    id: Uuid,
    phase: CoordPhase,
    error: Option<String>,
}

/// A peer the leader heard from.
#[derive(Clone, Debug)]
struct PeerSeen {
    peer: PeerRef,
    seen: Instant,
    up: bool,
}

/// State shared by every clone of the service and its tasks.
struct Shared {
    role: InstanceRole,
    me: PeerRef,
    group: String,
    policies: Option<Policies>,
    bus: EventBus<Event>,
    shutdown: CancellationToken,
    session_id: Uuid,
    tokens: Arc<TokenStore>,
    equipment: Arc<DeviceManager>,
    guider: crate::guider::GuiderService,
    peer_mirror: Option<Arc<ferrosky_dev_peer::PeerMirror>>,
    engine: Option<Mutex<Engine>>,
    participant: Option<Mutex<Participant>>,
    flags: Option<Mutex<FlagTracker>>,
    link: std::sync::OnceLock<PeerLinkHandle>,
    /// Serialises the draining of the engine outputs so they are handled in order.
    pump_lock: Mutex<()>,
    wake: Notify,
    changed: watch::Sender<u64>,
    /// Requests whose action runs in a local [`CoordService::barrier`] call.
    local: Mutex<HashSet<Uuid>>,
    /// Cancellation of the built-in executor of each executing request.
    exec: Mutex<HashMap<Uuid, CancellationToken>>,
    peers: Mutex<HashMap<String, PeerSeen>>,
    inflight: Mutex<HashMap<Uuid, watch::Sender<Option<Outcome>>>>,
    mirror: Mutex<follower::Mirror>,
    actions: broadcast::Sender<GroupAction>,
    motion: Mutex<motion::MotionLog>,
    exposure: Mutex<Option<Timestamp>>,
    guiding_lost: watch::Sender<bool>,
    adopted_target: Mutex<Option<SharedTargetDto>>,
    safety: safety::State,
    /// State of the local sequence run (reported in the follower's heartbeat).
    sequence: Mutex<Option<SequenceRunStateDto>>,
}

/// The coordination service. Cheap to clone.
#[derive(Clone)]
pub struct CoordService(Arc<Shared>);

impl std::fmt::Debug for CoordService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoordService")
            .field("role", &self.0.role)
            .field("group", &self.0.group)
            .finish_non_exhaustive()
    }
}

/// Monotonic and wall-clock time now.
fn now() -> Now {
    Now {
        mono: Instant::now(),
        wall: jiff::Timestamp::now(),
    }
}

impl CoordService {
    /// Create the service and start its tasks. Must run inside a tokio runtime.
    ///
    /// # Errors
    /// The `[peers]` section is invalid.
    pub(crate) fn start(deps: CoordDeps) -> anyhow::Result<Self> {
        let CoordDeps {
            peers,
            instance,
            session_id,
            bus,
            tokens,
            equipment,
            guider,
            peer_mirror,
            shutdown,
        } = deps;
        let policies = peers
            .as_ref()
            .map(|config| config.validate(&instance.name))
            .transpose()
            .map_err(|error| anyhow::anyhow!("invalid [peers] configuration: {error}"))?;
        let role = peers.as_ref().map_or(InstanceRole::Standalone, |config| {
            config.role.instance_role()
        });
        let me = PeerRef {
            instance: peers.as_ref().map_or_else(
                || instance.name.clone(),
                |peers| peers.member_name(&instance.name).to_owned(),
            ),
            id: instance.id,
            role,
        };
        let group = policies.as_ref().map_or_default(|p| p.group.clone());
        let engine = (role == InstanceRole::Leader)
            .then(|| policies.clone())
            .flatten()
            .map(|p| Mutex::new(Engine::new(me.clone(), group.clone(), p)));
        let participant = policies
            .clone()
            .map(|p| Mutex::new(Participant::new(me.clone(), p)));
        let flags = policies
            .is_some()
            .then(|| Mutex::new(FlagTracker::new(group.clone())));
        let shared = Arc::new(Shared {
            role,
            me,
            group,
            policies,
            bus,
            shutdown,
            session_id,
            tokens,
            equipment,
            guider,
            peer_mirror,
            engine,
            participant,
            flags,
            link: std::sync::OnceLock::new(),
            pump_lock: Mutex::new(()),
            wake: Notify::new(),
            changed: watch::channel(0).0,
            local: Mutex::new(HashSet::new()),
            exec: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            inflight: Mutex::new(HashMap::new()),
            mirror: Mutex::new(follower::Mirror::default()),
            actions: broadcast::channel(ACTION_CAPACITY).0,
            motion: Mutex::new(motion::MotionLog::default()),
            exposure: Mutex::new(None),
            guiding_lost: watch::channel(false).0,
            adopted_target: Mutex::new(None),
            safety: safety::State::default(),
            sequence: Mutex::new(None),
        });
        if role != InstanceRole::Standalone {
            safety::spawn(&shared);
        }
        match role {
            InstanceRole::Leader => leader::spawn_driver(&shared),
            InstanceRole::Follower => follower::spawn(&shared)?,
            InstanceRole::Standalone => {}
        }
        Ok(Self(shared))
    }

    /// Role of this instance.
    #[must_use]
    pub fn role(&self) -> InstanceRole {
        self.0.role
    }

    /// Name of this instance.
    #[must_use]
    pub fn instance(&self) -> &str {
        &self.0.me.instance
    }

    /// Name of the group (empty without `[peers]`).
    #[must_use]
    pub fn group(&self) -> &str {
        &self.0.group
    }

    /// Everything `GET coordination` reports.
    #[must_use]
    pub fn snapshot(&self) -> CoordinationDto {
        match self.0.role {
            InstanceRole::Leader => self.0.leader_snapshot(),
            InstanceRole::Follower => self.0.follower_snapshot(),
            InstanceRole::Standalone => CoordinationDto {
                group: None,
                role: InstanceRole::Standalone,
                peers: Vec::new(),
                leader_link: None,
                active: None,
                queued: Vec::new(),
                holds: Vec::new(),
                policies: None,
                shared_target: None,
            },
        }
    }

    /// Create a request (or send a notification). A follower forwards the call to the leader.
    ///
    /// # Errors
    /// [`CoordError::NoGroup`] without `[peers]`, [`CoordError::NotPermitted`] for a follower
    /// that may not request the kind, [`CoordError::LeaderUnreachable`] when a follower cannot
    /// reach its leader, and the engine's refusals.
    pub async fn request(
        &self,
        caller: Caller,
        body: CoordRequestBody,
    ) -> Result<CoordRequestDto, CoordError> {
        match self.0.role {
            InstanceRole::Standalone => Err(CoordError::NoGroup),
            InstanceRole::Leader => self.0.leader_request(&caller, body),
            InstanceRole::Follower => {
                if caller != Caller::Local {
                    return Err(CoordError::NotLeader);
                }
                self.0.follower_forward(body).await
            }
        }
    }

    /// Read a request the leader knows (also the request a call was merged into). On a
    /// follower only mirrored requests are known, see [`CoordService::fetch`].
    ///
    /// # Errors
    /// [`CoordError::RequestNotFound`].
    pub fn get(&self, id: Uuid) -> Result<CoordRequestDto, CoordError> {
        match &self.0.engine {
            Some(engine) => engine
                .lock()
                .request(id)
                .ok_or(CoordError::RequestNotFound(id)),
            None if self.0.role == InstanceRole::Standalone => Err(CoordError::RequestNotFound(id)),
            None => self
                .0
                .mirror
                .lock()
                .find(id)
                .ok_or(CoordError::RequestNotFound(id)),
        }
    }

    /// Like [`CoordService::get`], but a follower asks its leader.
    ///
    /// # Errors
    /// [`CoordError::RequestNotFound`], [`CoordError::LeaderUnreachable`].
    pub async fn fetch(&self, id: Uuid) -> Result<CoordRequestDto, CoordError> {
        if self.0.role == InstanceRole::Follower {
            return match self.0.link.get() {
                Some(link) => link.request(id).await,
                None => Err(CoordError::LeaderUnreachable("no link".into())),
            };
        }
        self.get(id)
    }

    /// A peer (or the leader itself) answers a barrier in `preparing`.
    ///
    /// # Errors
    /// [`CoordError::NotLeader`] on a follower, [`CoordError::RequestNotFound`] and the
    /// engine's refusals.
    pub fn ack(
        &self,
        caller: &Caller,
        id: Uuid,
        body: ferrosky_proto::coord::CoordAckBody,
    ) -> Result<CoordRequestDto, CoordError> {
        let from = self.0.caller_ref(caller);
        let dto = self
            .0
            .engine_op(|engine, now| engine.ack(now, &from, id, body))??;
        self.0.pump();
        Ok(self.get(dto.id).unwrap_or(dto))
    }

    /// Cancel a request. Peers get `released` first.
    ///
    /// # Errors
    /// [`CoordError::RequestNotFound`], [`CoordError::LeaderUnreachable`].
    pub async fn cancel(&self, id: Uuid) -> Result<CoordRequestDto, CoordError> {
        if self.0.role == InstanceRole::Follower {
            return match self.0.link.get() {
                Some(link) => link.cancel(id).await,
                None => Err(CoordError::LeaderUnreachable("no link".into())),
            };
        }
        let dto = self.0.engine_op(|engine, now| engine.cancel(now, id))??;
        self.0.pump();
        Ok(self.get(dto.id).unwrap_or(dto))
    }

    /// Place a hold: non-priority barriers wait until it is released or expires.
    ///
    /// # Errors
    /// [`CoordError::HoldTtl`] outside `1..=600` seconds, [`CoordError::NoGroup`],
    /// [`CoordError::LeaderUnreachable`].
    pub async fn create_hold(&self, caller: Caller, body: HoldBody) -> Result<HoldDto, CoordError> {
        if self.0.role == InstanceRole::Follower {
            if caller != Caller::Local {
                return Err(CoordError::NotLeader);
            }
            return match self.0.link.get() {
                Some(link) => link.hold(body).await,
                None => Err(CoordError::LeaderUnreachable("no link".into())),
            };
        }
        let from = self.0.caller_ref(&caller);
        let dto = self
            .0
            .engine_op(|engine, now| engine.create_hold(now, &from, body))??;
        self.0.pump();
        Ok(dto)
    }

    /// Release a hold.
    ///
    /// # Errors
    /// [`CoordError::HoldNotFound`], [`CoordError::LeaderUnreachable`].
    pub async fn release_hold(&self, id: Uuid) -> Result<(), CoordError> {
        if self.0.role == InstanceRole::Follower {
            return match self.0.link.get() {
                Some(link) => link.release_hold(id).await,
                None => Err(CoordError::LeaderUnreachable("no link".into())),
            };
        }
        self.0
            .engine_op(|engine, now| engine.release_hold(now, id))??;
        self.0.pump();
        Ok(())
    }

    /// Finished requests (newest first) and the mount motion windows of the leader. A
    /// follower has no history of its own.
    #[must_use]
    pub fn history(&self, limit: usize) -> CoordHistoryDto {
        match &self.0.engine {
            Some(engine) => CoordHistoryDto {
                requests: engine.lock().history(limit),
                motion: self.0.motion.lock().windows(limit),
            },
            None => CoordHistoryDto {
                requests: Vec::new(),
                motion: Vec::new(),
            },
        }
    }

    /// A follower's heartbeat (joining is implicit in the first one).
    ///
    /// # Errors
    /// [`CoordError::NotLeader`] on a follower, [`CoordError::PeerMismatch`] when the token does
    /// not belong to the instance in the body.
    pub fn heartbeat(
        &self,
        caller: &Caller,
        beat: &PeerHeartbeat,
    ) -> Result<PeerHeartbeatReply, CoordError> {
        self.0.leader_heartbeat(caller, beat)
    }

    /// Create the control token `peer-<instance>` a follower authenticates with. The token
    /// store hashes with Argon2: call this from `spawn_blocking`.
    ///
    /// # Errors
    /// [`CoordError::NotLeader`] on a follower, [`CoordError::PeerTokenExists`],
    /// [`CoordError::Invalid`] for an unusable instance name.
    pub fn issue_peer_token(&self, instance: &str) -> Result<PeerTokenDto, CoordError> {
        match self.0.role {
            InstanceRole::Leader => {}
            InstanceRole::Follower => return Err(CoordError::NotLeader),
            InstanceRole::Standalone => return Err(CoordError::NoGroup),
        }
        let valid = !instance.is_empty()
            && instance.len() <= 48
            && instance
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !valid {
            return Err(CoordError::Invalid(format!(
                "instance name {instance:?} must be 1 to 48 letters, digits, '-' or '_'"
            )));
        }
        let name = format!("{PEER_TOKEN_PREFIX}{instance}");
        if self.0.tokens.list().iter().any(|meta| meta.name == name) {
            return Err(CoordError::PeerTokenExists(instance.to_owned()));
        }
        let token = self
            .0
            .tokens
            .create(&name, Scope::Control, None)
            .map_err(|error| CoordError::Invalid(error.to_string()))?;
        Ok(PeerTokenDto { name, token })
    }

    /// Run `execute` as a coordinated action.
    ///
    /// - Without a group the action runs at once.
    /// - On the leader the request is submitted and `execute` runs when the barrier reaches
    ///   `executing`; the barrier settles and releases afterwards. A request that merged into
    ///   another one waits for that one instead and returns `value: None`.
    /// - On a follower the request is forwarded; the leader runs the action and `execute` is
    ///   dropped unused. The call returns when the leader released (or ended) the request.
    ///
    /// Dropping the future cancels the request.
    ///
    /// # Errors
    /// [`CoordError::Failed`] when the action or the leader's executor failed,
    /// [`CoordError::LeaderUnreachable`] and the refusals of [`CoordService::request`].
    pub async fn barrier<T: Send, F>(
        &self,
        kind: CoordKind,
        params: Value,
        execute: impl FnOnce(CancellationToken) -> F + Send,
        cancel: &CancellationToken,
    ) -> Result<BarrierOutcome<T>, CoordError>
    where
        F: Future<Output = Result<T, String>> + Send,
    {
        match self.0.role {
            InstanceRole::Standalone => {
                let token = cancel.child_token();
                let value = execute(token).await.map_err(CoordError::Failed)?;
                Ok(BarrierOutcome::Done {
                    id: Uuid::nil(),
                    value: Some(value),
                })
            }
            InstanceRole::Leader => self.0.leader_barrier(kind, params, execute, cancel).await,
            InstanceRole::Follower => self.0.follower_barrier(kind, params, cancel).await,
        }
    }

    /// Hold non-priority barriers back for up to `ttl` while the guard lives.
    ///
    /// # Errors
    /// See [`CoordService::create_hold`].
    pub async fn hold(&self, reason: &str, ttl: Duration) -> Result<HoldGuard, CoordError> {
        if self.0.role == InstanceRole::Standalone {
            return Ok(HoldGuard {
                service: self.clone(),
                id: None,
            });
        }
        let ttl_s = u32::try_from(ttl.as_secs().max(1)).unwrap_or(u32::MAX);
        let hold = self
            .create_hold(
                Caller::Local,
                HoldBody {
                    reason: reason.to_owned(),
                    ttl_s,
                },
            )
            .await?;
        Ok(HoldGuard {
            service: self.clone(),
            id: Some(hold.id),
        })
    }

    /// Instruction or frame boundary of the local sequence: acknowledges a pending barrier and
    /// waits while the group asks this instance to pause (a barrier is running, the leader is
    /// lost with `on_leader_lost = pause`, or leader guiding is lost with
    /// `pause_on_guiding_lost`).
    ///
    /// # Errors
    /// [`CoordError::Cancelled`] when `cancel` fires or the leader is lost with
    /// `on_leader_lost = abort`.
    pub async fn boundary(&self, cancel: &CancellationToken) -> Result<(), CoordError> {
        let Some(participant) = &self.0.participant else {
            return Ok(());
        };
        let actions = participant.lock().at_boundary(now());
        self.0.run_actions(actions);
        self.0.pump();
        let mut gate = participant.lock().gate();
        let mut guiding = self.0.guiding_lost.subscribe();
        let pause_on_guiding = self
            .0
            .policies
            .as_ref()
            .is_some_and(|p| p.pause_on_guiding_lost)
            && self.0.role == InstanceRole::Follower;
        loop {
            let state = *gate.borrow_and_update();
            let guiding_lost = pause_on_guiding && *guiding.borrow_and_update();
            match state {
                GateState::Open if !guiding_lost => {
                    // Wait for a release that is still being handled (see `observe_phase`).
                    drop(participant.lock());
                    return Ok(());
                }
                GateState::LeaderLost(ferrosky_coord::config::OnLeaderLost::Abort) => {
                    return Err(CoordError::Cancelled);
                }
                _ => {}
            }
            tokio::select! {
                () = cancel.cancelled() => return Err(CoordError::Cancelled),
                () = self.0.shutdown.cancelled() => return Err(CoordError::Cancelled),
                result = gate.changed() => if result.is_err() { return Err(CoordError::Cancelled) },
                result = guiding.changed() => if result.is_err() { return Err(CoordError::Cancelled) },
            }
        }
    }

    /// Whether [`CoordService::boundary`] would wait right now: the gate is not open, or the
    /// leader's guiding is lost and `pauseOnGuidingLost` is set (followers).
    #[must_use]
    pub fn paused(&self) -> bool {
        let gate_closed = self
            .gate_state()
            .is_some_and(|state| state != GateState::Open);
        let guiding = self.0.role == InstanceRole::Follower
            && self
                .0
                .policies
                .as_ref()
                .is_some_and(|p| p.pause_on_guiding_lost)
            && *self.0.guiding_lost.borrow();
        gate_closed || guiding
    }

    /// The local `[peers]` policies (`None` without a group).
    #[must_use]
    pub fn policies(&self) -> Option<&Policies> {
        self.0.policies.as_ref()
    }

    /// Run the leader's built-in action of `kind` (a dither through the guider or by mount
    /// pulses, a park, a slew to `raDeg`/`decDeg`, a flip) outside a barrier. Used as the
    /// action of the leader's own coordinated sequence items when no job of their own fits.
    ///
    /// # Errors
    /// The action failed; on an instance that is not the leader the action is refused.
    pub async fn run_builtin(
        &self,
        kind: CoordKind,
        params: Value,
        ct: &CancellationToken,
    ) -> Result<Value, String> {
        if self.0.role != InstanceRole::Leader {
            return Err("only the group leader moves the mount".into());
        }
        executors::run(&self.0, kind, &params, ct).await
    }

    /// Record the state of the local sequence run; a follower reports it in its heartbeat.
    pub fn set_sequence_state(&self, state: Option<SequenceRunStateDto>) {
        *self.0.sequence.lock() = state;
    }

    /// The state of the local pause gate (`None` without a group).
    #[must_use]
    pub fn gate_state(&self) -> Option<GateState> {
        self.0
            .participant
            .as_ref()
            .map(|participant| *participant.lock().gate().borrow())
    }

    /// Whether a dither can be requested right now (the group exists and the link is up).
    #[must_use]
    pub fn dither_available(&self) -> bool {
        self.0
            .participant
            .as_ref()
            .is_some_and(|participant| participant.lock().dither_available())
    }

    /// The coordinated exposure that started ends at `until`; a pending barrier waits for it
    /// (or aborts it, see [`GroupAction::AbortExposure`]).
    pub fn exposure_started(&self, until: Timestamp) {
        *self.0.exposure.lock() = Some(until);
    }

    /// The coordinated exposure ended or was aborted: acknowledge a pending barrier.
    pub fn exposure_ended(&self) {
        *self.0.exposure.lock() = None;
        if let Some(participant) = &self.0.participant {
            let actions = participant.lock().at_boundary(now());
            self.0.run_actions(actions);
            self.0.pump();
        }
    }

    /// Send a notification to the group (fire and forget; failures are logged).
    pub fn notify(&self, kind: CoordKind, payload: Value) {
        if kind.class() != CoordClass::Notification {
            tracing::warn!(?kind, "not a notification kind");
            return;
        }
        match self.0.role {
            InstanceRole::Standalone => {}
            InstanceRole::Leader => self.0.leader_notify(kind, payload),
            InstanceRole::Follower => {
                let shared = self.0.clone();
                tokio::spawn(async move {
                    let body = CoordRequestBody {
                        id: None,
                        kind,
                        params: payload,
                        scope: CoordScope::Group,
                        reason: None,
                    };
                    if let Err(error) = shared.follower_forward(body).await {
                        tracing::debug!(%error, ?kind, "notification not delivered");
                    }
                });
            }
        }
    }

    /// Wait for a `custom` notification named `name` (a signal received earlier and not yet
    /// consumed counts) and return its `data`.
    ///
    /// # Errors
    /// [`CoordError::Timeout`], [`CoordError::Cancelled`], [`CoordError::NoGroup`].
    pub async fn wait_signal(
        &self,
        name: &str,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Value, CoordError> {
        let Some(participant) = &self.0.participant else {
            return Err(CoordError::NoGroup);
        };
        let mut changes = self.0.changed.subscribe();
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(value) = participant.lock().take_signal(name) {
                return Ok(value);
            }
            self.0.wait_change(&mut changes, deadline, cancel).await?;
        }
    }

    /// Wait until every expected instance has its link up (a follower waits for its own link;
    /// a leader without an `expected` list waits for at least one follower).
    ///
    /// # Errors
    /// [`CoordError::Timeout`], [`CoordError::Cancelled`], [`CoordError::NoGroup`].
    pub async fn wait_for_group(
        &self,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<(), CoordError> {
        if self.0.role == InstanceRole::Standalone {
            return Err(CoordError::NoGroup);
        }
        let mut changes = self.0.changed.subscribe();
        let deadline = Instant::now() + timeout;
        loop {
            if self.0.group_complete() {
                return Ok(());
            }
            self.0.wait_change(&mut changes, deadline, cancel).await?;
        }
    }

    /// The target shared with the group, if any.
    #[must_use]
    pub fn shared_target(&self) -> Option<SharedTargetDto> {
        self.snapshot().shared_target
    }

    /// What an exposure from `start` to `end` saw of the group; `None` without a group.
    #[must_use]
    pub fn frame_flags(&self, start: Timestamp, end: Timestamp) -> Option<FrameFlags> {
        self.0
            .flags
            .as_ref()
            .map(|flags| flags.lock().flags(start, end))
    }

    /// Stop, start and abort requests for the local sequence and capture gate.
    #[must_use]
    pub fn group_actions(&self) -> broadcast::Receiver<GroupAction> {
        self.0.actions.subscribe()
    }

    /// The link to the leader (followers only).
    #[must_use]
    pub fn link(&self) -> Option<&PeerLinkHandle> {
        self.0.link.get()
    }

    /// The local safety monitor turned unsafe: stop the local sequence at once and raise
    /// `safetyUnsafe` in the group. Called by the safety watcher; public for tests.
    pub fn raise_unsafe(&self) {
        self.0.raise_unsafe();
    }
}

impl Shared {
    /// Run `f` on the engine (leader only). Does not pump the outputs.
    fn engine_op<R>(&self, f: impl FnOnce(&mut Engine, Now) -> R) -> Result<R, CoordError> {
        match &self.engine {
            Some(engine) => Ok(f(&mut engine.lock(), now())),
            None if self.role == InstanceRole::Follower => Err(CoordError::NotLeader),
            None => Err(CoordError::NoGroup),
        }
    }

    /// Wake the waiters of `wait_signal`, `wait_for_group` and `barrier`.
    fn bump(&self) {
        self.changed.send_modify(|version| *version += 1);
    }

    fn emit(&self, event: CoordEvent) {
        self.bus.emit(Event::Coord(Arc::new(event)));
    }

    /// Wait for the next change, the deadline or cancellation.
    async fn wait_change(
        &self,
        changes: &mut watch::Receiver<u64>,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<(), CoordError> {
        tokio::select! {
            () = cancel.cancelled() => Err(CoordError::Cancelled),
            () = self.shutdown.cancelled() => Err(CoordError::Cancelled),
            () = tokio::time::sleep_until(deadline) => Err(CoordError::Timeout),
            result = changes.changed() => result.map_err(|_| CoordError::Cancelled),
        }
    }

    /// The reference of a caller as the engine knows it.
    fn caller_ref(&self, caller: &Caller) -> PeerRef {
        match caller {
            Caller::Local => self.me.clone(),
            Caller::Peer(name) => self.peers.lock().get(name).map_or_else(
                || PeerRef {
                    instance: name.clone(),
                    id: Uuid::nil(),
                    role: InstanceRole::Follower,
                },
                |seen| seen.peer.clone(),
            ),
        }
    }

    /// Whether the group is complete for `wait_for_group`.
    fn group_complete(&self) -> bool {
        match &self.engine {
            Some(engine) => {
                let snapshot = engine.lock().snapshot();
                let expected = self.policies.as_ref().map_or(&[][..], |p| &p.expected[..]);
                if expected.is_empty() {
                    snapshot.peers.iter().any(|peer| peer.link == PeerLink::Up)
                } else {
                    expected.iter().all(|name| {
                        snapshot
                            .peers
                            .iter()
                            .any(|peer| &peer.instance == name && peer.link == PeerLink::Up)
                    })
                }
            }
            None => self
                .link
                .get()
                .is_some_and(|link| *link.link().borrow() == PeerLink::Up),
        }
    }

    /// Run the actions a participant asks for. On the leader the acknowledgements go to the
    /// engine; the caller pumps afterwards.
    fn run_actions(&self, actions: Vec<ParticipantAction>) {
        for action in actions {
            match action {
                ParticipantAction::Ack { id, ack } => match (&self.engine, self.link.get()) {
                    (Some(engine), _) => {
                        let result = engine.lock().ack(now(), &self.me, id, ack);
                        if let Err(error) = result {
                            tracing::debug!(%error, %id, "leader acknowledgement refused");
                        }
                    }
                    (None, Some(link)) => {
                        let link = link.clone();
                        tokio::spawn(async move {
                            if let Err(error) = link.ack(id, ack).await {
                                tracing::debug!(%error, %id, "acknowledgement not delivered");
                            }
                        });
                    }
                    (None, None) => {}
                },
                ParticipantAction::AbortExposure => self.send_action(GroupAction::AbortExposure),
                ParticipantAction::StopSequence { abort } => {
                    self.send_action(GroupAction::StopSequence { abort });
                }
                ParticipantAction::StartSequence => self.send_action(GroupAction::StartSequence),
                ParticipantAction::AdoptTarget(target) => {
                    *self.adopted_target.lock() = Some(target.clone());
                    self.send_action(GroupAction::AdoptTarget(target));
                }
            }
        }
    }

    fn send_action(&self, action: GroupAction) {
        // No receiver is fine: nobody runs a sequence that needs to follow.
        let _ = self.actions.send(action);
    }

    /// A barrier changed phase on the leader or was mirrored from it: feed the tracker, the
    /// motion log and the participant.
    fn observe_phase(&self, ev: &CoordPhaseEvent) {
        let at = Timestamp(jiff::Timestamp::now());
        if let Some(flags) = &self.flags {
            flags.lock().barrier_phase(at, ev);
        }
        if self.role == InstanceRole::Leader {
            self.motion.lock().barrier_phase(at, ev);
        }
        if matches!(
            ev.phase,
            CoordPhase::Released | CoordPhase::Failed | CoordPhase::Cancelled
        ) && let Some(token) = self.exec.lock().remove(&ev.id)
        {
            token.cancel();
        }
        if let Some(participant) = &self.participant {
            let exposing_until = *self.exposure.lock();
            let mut participant = participant.lock();
            let actions = participant.on_phase(now(), ev, exposing_until);
            // Adopt the target before the participant lock is released: a boundary that the
            // release just opened synchronises on that lock, so the next capture sees it.
            for action in &actions {
                if let ParticipantAction::AdoptTarget(target) = action {
                    *self.adopted_target.lock() = Some(target.clone());
                }
            }
            drop(participant);
            self.run_actions(actions);
        }
        self.bump();
    }

    /// A notification reached this instance.
    fn observe_notification(&self, ev: &CoordNotificationEvent) {
        let at = Timestamp(jiff::Timestamp::now());
        if matches!(
            ev.kind,
            CoordKind::GuidingStarted
                | CoordKind::GuidingStopped
                | CoordKind::GuidingLost
                | CoordKind::GuidingRecovered
        ) {
            if let Some(flags) = &self.flags {
                flags.lock().guiding_event(at, ev.kind);
            }
            if self.role == InstanceRole::Follower {
                self.guiding_lost
                    .send_replace(ev.kind == CoordKind::GuidingLost);
            }
        }
        // The leader never follows its own group: only followers adopt targets and
        // start or stop with the leader's sequence.
        let leader_ignores = self.role == InstanceRole::Leader
            && matches!(
                ev.kind,
                CoordKind::SequenceStart
                    | CoordKind::SequenceStop
                    | CoordKind::SequenceAbort
                    | CoordKind::TargetChanged
            );
        if !leader_ignores && let Some(participant) = &self.participant {
            let actions = participant.lock().on_notification(now(), ev);
            self.run_actions(actions);
        }
        self.bump();
    }

    /// The local safety monitor turned unsafe: stop the local sequence at once and tell the
    /// group.
    fn raise_unsafe(self: &Arc<Self>) {
        self.send_action(GroupAction::StopSequence { abort: false });
        let body = CoordRequestBody {
            id: None,
            kind: CoordKind::SafetyUnsafe,
            params: json!({ "reason": "local safety monitor", "instance": self.me.instance }),
            scope: CoordScope::Group,
            reason: Some("safetyUnsafe".to_owned()),
        };
        match self.role {
            InstanceRole::Leader => {
                if let Err(error) = self.leader_request(&Caller::Local, body) {
                    tracing::warn!(%error, "could not raise safetyUnsafe");
                }
            }
            InstanceRole::Follower => {
                let shared = self.clone();
                tokio::spawn(async move {
                    if let Err(error) = shared.follower_forward(body).await {
                        tracing::warn!(%error, "could not forward safetyUnsafe to the leader");
                    }
                });
            }
            InstanceRole::Standalone => {}
        }
    }
}
