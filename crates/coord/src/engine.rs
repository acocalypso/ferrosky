// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Leader-side coordination engine (ARCHITECTURE 15.3).
//!
//! The engine is sans-IO: callers pass the current time ([`Now`]) with every input and collect
//! the resulting [`Output`]s with [`Engine::drain`]. It owns barriers ([`barrier`]), holds
//! ([`lease`]) and notifications ([`notify`]). No task, timer or socket lives here; the service
//! sleeps until [`Engine::next_deadline`] and calls [`Engine::tick`].

mod barrier;
mod lease;
mod notify;
#[cfg(test)]
mod tests;

use crate::config::Policies;
use ferrosky_proto::coord::{
    CoordHoldEvent, CoordInstanceRef, CoordKind, CoordNotificationEvent, CoordPeerEvent,
    CoordPeerLinkDto, CoordPhaseEvent, CoordRequestDto, CoordinationDto, PeerLink,
};
use ferrosky_proto::{InstanceRole, Timestamp};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// Number of finished requests kept for [`Engine::history`].
const HISTORY_LEN: usize = 256;
/// Fixed prepare timeout of priority kinds.
const PRIORITY_PREPARE: Duration = Duration::from_secs(5);
/// Default watchdog for a barrier stuck in `executing` (the action never reported back).
pub const EXECUTE_TIMEOUT: Duration = Duration::from_mins(15);

/// A point in time on both clocks: monotonic for deadlines, wall for timestamps on the wire.
#[derive(Clone, Copy, Debug)]
pub struct Now {
    /// Monotonic time, used for every deadline.
    pub mono: Instant,
    /// Wall-clock time, used only for the timestamps in DTOs.
    pub wall: jiff::Timestamp,
}

impl Now {
    /// Wall-clock time as a wire timestamp.
    #[must_use]
    pub fn timestamp(&self) -> Timestamp {
        Timestamp(self.wall)
    }

    /// Wall-clock time `delta` from now as a wire timestamp.
    #[must_use]
    pub fn timestamp_after(&self, delta: Duration) -> Timestamp {
        Timestamp(self.wall.checked_add(delta).unwrap_or(self.wall))
    }
}

/// Identity of an instance taking part in a group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerRef {
    /// Instance name.
    pub instance: String,
    /// Persistent instance id.
    pub id: Uuid,
    /// Role in the group.
    pub role: InstanceRole,
}

impl PeerRef {
    /// The wire form of this reference.
    #[must_use]
    pub fn to_instance_ref(&self) -> CoordInstanceRef {
        CoordInstanceRef {
            instance: self.instance.clone(),
            id: self.id,
        }
    }
}

/// Something the engine wants the caller to do or publish.
#[derive(Clone, Debug)]
pub enum Output {
    /// A request was created, merged into, or finished (`coord.request`).
    Request(CoordRequestDto),
    /// A request changed phase; peers react to this (`coord.phase`).
    Phase(CoordPhaseEvent),
    /// A hold changed (`coord.hold`).
    Hold(CoordHoldEvent),
    /// A peer link changed (`coord.peer`).
    Peer(CoordPeerEvent),
    /// A notification to fan out to every peer (`coord.notification`).
    Notification(CoordNotificationEvent),
    /// The leader runs the action of a barrier and reports back with [`Engine::executed`].
    Execute {
        /// Request id.
        id: Uuid,
        /// Kind.
        kind: CoordKind,
        /// Kind-specific parameters.
        params: Value,
    },
    /// The leader waits for the mount to settle and reports back with [`Engine::settled`].
    Settle {
        /// Request id.
        id: Uuid,
        /// Kind.
        kind: CoordKind,
    },
}

/// Why the engine refused an input.
#[derive(Debug, thiserror::Error)]
pub enum CoordError {
    /// The instance is not part of a group.
    #[error("this instance is not part of a coordination group")]
    NoGroup,
    /// Only the leader runs the engine.
    #[error("this instance is not the group leader")]
    NotLeader,
    /// The sender may not request this kind.
    #[error("a follower may not request {0:?} without follower_may_move_mount")]
    NotPermitted(CoordKind),
    /// The kind does not fit the call (for example a notification submitted as a barrier).
    #[error("kind {0} is not valid here")]
    UnknownKind(String),
    /// No such request.
    #[error("coordination request {0} not found")]
    RequestNotFound(Uuid),
    /// No such hold.
    #[error("hold {0} not found")]
    HoldNotFound(Uuid),
    /// The action of a barrier failed on the leader.
    #[error("coordination barrier failed: {0}")]
    Failed(String),
    /// A wait ran out of time.
    #[error("the coordination wait timed out")]
    Timeout,
    /// The wait was cancelled by the caller or the daemon is shutting down.
    #[error("the coordination wait was cancelled")]
    Cancelled,
    /// The caller is not the peer it claims to be (heartbeat body against token name).
    #[error("{0} may not act for another instance")]
    PeerMismatch(String),
    /// A peer token for this instance already exists.
    #[error("a peer token for {0} already exists")]
    PeerTokenExists(String),
    /// Hold lifetime outside `1..=600` seconds.
    #[error("hold ttl {0} s is outside 1..=600")]
    HoldTtl(u32),
    /// The leader cannot be reached (used by the peer link, not by the engine itself).
    #[error("leader unreachable: {0}")]
    LeaderUnreachable(String),
    /// The input is malformed.
    #[error("invalid coordination input: {0}")]
    Invalid(String),
}

/// Link state of a known peer.
#[derive(Clone, Debug)]
struct PeerEntry {
    peer: PeerRef,
    link: PeerLink,
    last_seen: Option<Timestamp>,
}

/// A finished request kept in the history ring.
#[derive(Clone, Debug)]
struct Finished {
    dto: CoordRequestDto,
    created: Instant,
}

/// The leader's coordination authority.
#[derive(Debug)]
pub struct Engine {
    leader: PeerRef,
    group: String,
    policies: Policies,
    execute_timeout: Duration,
    peers: BTreeMap<String, PeerEntry>,
    active: Option<barrier::Barrier>,
    queue: VecDeque<barrier::Barrier>,
    /// Merged request id to the id of the request it was merged into.
    aliases: HashMap<Uuid, Uuid>,
    history: VecDeque<Finished>,
    holds: Vec<lease::Hold>,
    shared_target: Option<ferrosky_proto::coord::SharedTargetDto>,
    out: Vec<Output>,
}

impl Engine {
    /// Create the engine of `leader` for `group`. An empty group name makes every submission
    /// fail with [`CoordError::NoGroup`].
    #[must_use]
    pub fn new(leader: PeerRef, group: String, policies: Policies) -> Self {
        Self {
            leader,
            group,
            policies,
            execute_timeout: EXECUTE_TIMEOUT,
            peers: BTreeMap::new(),
            active: None,
            queue: VecDeque::new(),
            aliases: HashMap::new(),
            history: VecDeque::new(),
            holds: Vec::new(),
            shared_target: None,
            out: Vec::new(),
        }
    }

    /// Change the watchdog for barriers in `executing` (default [`EXECUTE_TIMEOUT`]); it
    /// applies to barriers that start executing afterwards.
    pub fn set_execute_timeout(&mut self, timeout: Duration) {
        self.execute_timeout = timeout;
    }

    /// Record a successful round trip with `peer` (joining is implicit in the first one).
    pub fn peer_seen(&mut self, now: Now, peer: PeerRef) {
        let came_up = self
            .peers
            .get(&peer.instance)
            .is_none_or(|entry| entry.link != PeerLink::Up);
        let event = CoordPeerEvent {
            instance: peer.instance.clone(),
            id: peer.id,
            link: PeerLink::Up,
            role: peer.role,
        };
        self.peers.insert(
            peer.instance.clone(),
            PeerEntry {
                peer,
                link: PeerLink::Up,
                last_seen: Some(now.timestamp()),
            },
        );
        if came_up {
            self.out.push(Output::Peer(event));
        }
    }

    /// The link to `instance` is lost: drop it from pending barriers and release its holds.
    pub fn peer_lost(&mut self, now: Now, instance: &str) {
        let Some(entry) = self.peers.get_mut(instance) else {
            return;
        };
        if entry.link == PeerLink::Lost {
            return;
        }
        entry.link = PeerLink::Lost;
        let event = CoordPeerEvent {
            instance: entry.peer.instance.clone(),
            id: entry.peer.id,
            link: PeerLink::Lost,
            role: entry.peer.role,
        };
        self.out.push(Output::Peer(event));
        self.drop_peer_from_barrier(instance);
        self.release_holds_of(instance);
        self.progress(now);
        self.advance(now);
    }

    /// Advance timers: hold expiry, prepare and settle timeouts, queue activation.
    pub fn tick(&mut self, now: Now) {
        self.expire_holds(now);
        self.progress(now);
        self.advance(now);
    }

    /// The next instant at which [`Engine::tick`] has something to do.
    #[must_use]
    pub fn next_deadline(&self) -> Option<Instant> {
        let barrier = self.active.as_ref().and_then(barrier::Barrier::deadline);
        let hold = self.holds.iter().map(|hold| hold.expires).min();
        [barrier, hold].into_iter().flatten().min()
    }

    /// Take every output produced since the last call.
    pub fn drain(&mut self) -> Vec<Output> {
        std::mem::take(&mut self.out)
    }

    /// Look a request up by id, also by the id of a request merged into another one.
    #[must_use]
    pub fn request(&self, id: Uuid) -> Option<CoordRequestDto> {
        let id = self.aliases.get(&id).copied().unwrap_or(id);
        self.active
            .iter()
            .chain(self.queue.iter())
            .find(|b| b.dto.id == id)
            .map(|b| b.dto.clone())
            .or_else(|| {
                self.history
                    .iter()
                    .find(|f| f.dto.id == id)
                    .map(|f| f.dto.clone())
            })
    }

    /// Everything `GET coordination` reports on the leader.
    #[must_use]
    pub fn snapshot(&self) -> CoordinationDto {
        CoordinationDto {
            group: (!self.group.is_empty()).then(|| self.group.clone()),
            role: self.leader.role,
            peers: self
                .peers
                .values()
                .map(|entry| CoordPeerLinkDto {
                    instance: entry.peer.instance.clone(),
                    id: entry.peer.id,
                    role: entry.peer.role,
                    link: entry.link,
                    last_seen_at: entry.last_seen,
                })
                .collect(),
            leader_link: None,
            active: self.active.as_ref().map(|b| b.dto.clone()),
            queued: self.queue.iter().map(|b| b.dto.clone()).collect(),
            holds: self.holds.iter().map(|hold| hold.dto.clone()).collect(),
            policies: Some(self.policies.to_dto()),
            shared_target: self.shared_target.clone(),
        }
    }

    /// Finished requests, newest first (ring of 256).
    #[must_use]
    pub fn history(&self, limit: usize) -> Vec<CoordRequestDto> {
        self.history
            .iter()
            .rev()
            .take(limit)
            .map(|f| f.dto.clone())
            .collect()
    }

    /// Set the target shared with the group (reported by [`Engine::snapshot`]).
    pub fn set_shared_target(&mut self, target: Option<ferrosky_proto::coord::SharedTargetDto>) {
        self.shared_target = target;
    }

    fn push_history(&mut self, finished: Finished) {
        self.history.push_back(finished);
        while self.history.len() > HISTORY_LEN {
            if let Some(old) = self.history.pop_front() {
                self.aliases.retain(|_, primary| *primary != old.dto.id);
            }
        }
    }
}
