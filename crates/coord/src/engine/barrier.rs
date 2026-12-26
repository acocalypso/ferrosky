// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Barrier lifecycle: submission, merging, queueing, preemption, acks and release.

use super::{CoordError, Engine, Finished, Now, Output, PRIORITY_PREPARE, PeerRef};
use ferrosky_proto::InstanceRole;
use ferrosky_proto::coord::{
    AckDecision, CoordAckBody, CoordClass, CoordKind, CoordPeerDto, CoordPhase, CoordPhaseEvent,
    CoordRequestBody, CoordRequestDto, PeerAckState, PeerLink,
};
use serde_json::Value;
use tokio::time::Instant;
use uuid::Uuid;

/// A barrier request while it is queued or running.
#[derive(Clone, Debug)]
pub(super) struct Barrier {
    pub(super) dto: CoordRequestDto,
    created: Instant,
    priority: bool,
    prepare_deadline: Option<Instant>,
    execute_deadline: Option<Instant>,
    settle_deadline: Option<Instant>,
}

impl Barrier {
    /// The deadline of the current phase, if it has one.
    pub(super) fn deadline(&self) -> Option<Instant> {
        match self.dto.phase {
            CoordPhase::Preparing => self.prepare_deadline,
            CoordPhase::Executing => self.execute_deadline,
            CoordPhase::Settling => self.settle_deadline,
            _ => None,
        }
    }

    fn phase_event(&self, phase: CoordPhase) -> CoordPhaseEvent {
        CoordPhaseEvent {
            id: self.dto.id,
            kind: self.dto.kind,
            phase,
            peers: self.dto.peers.clone(),
        }
    }
}

/// A follower may not request mount-moving kinds unless the policy allows it. Dithers and
/// safety alarms may come from any instance.
fn follower_may_request(kind: CoordKind) -> bool {
    !kind.moves_mount() || matches!(kind, CoordKind::Dither | CoordKind::SafetyUnsafe)
}

/// Two requests of the same kind merge when their parameters agree; a dither's parameters are
/// advisory, so dithers always merge.
fn compatible(kind: CoordKind, a: &Value, b: &Value) -> bool {
    kind == CoordKind::Dither || a == b
}

impl Engine {
    /// Submit a barrier request: returns a new request, the request it merged into, or the
    /// existing request when the id was seen before.
    ///
    /// # Errors
    /// [`CoordError::NoGroup`], [`CoordError::NotLeader`], [`CoordError::UnknownKind`] for a kind
    /// that is not a barrier and [`CoordError::NotPermitted`] for a follower without permission.
    pub fn submit(
        &mut self,
        now: Now,
        from: &PeerRef,
        body: CoordRequestBody,
    ) -> Result<CoordRequestDto, CoordError> {
        if self.group.is_empty() {
            return Err(CoordError::NoGroup);
        }
        if self.leader.role != InstanceRole::Leader {
            return Err(CoordError::NotLeader);
        }
        if let Some(existing) = body.id.and_then(|id| self.request(id)) {
            return Ok(existing);
        }
        let kind = body.kind;
        if kind.class() != CoordClass::Barrier {
            return Err(CoordError::UnknownKind(format!("{kind:?}")));
        }
        if from.role == InstanceRole::Follower
            && !self.policies.follower_may_move_mount
            && !follower_may_request(kind)
        {
            return Err(CoordError::NotPermitted(kind));
        }
        let id = body.id.unwrap_or_else(Uuid::now_v7);
        if let Some(merged) = self.try_merge(now, id, &body) {
            return Ok(merged);
        }
        let priority = kind.priority();
        let barrier = Barrier {
            dto: CoordRequestDto {
                id,
                kind,
                initiator: from.to_instance_ref(),
                phase: CoordPhase::Requested,
                params: body.params,
                created_at: now.timestamp(),
                deadline_at: None,
                executing_at: None,
                released_at: None,
                peers: Vec::new(),
                merged_with: Vec::new(),
                result: None,
                error: None,
            },
            created: now.mono,
            priority,
            prepare_deadline: None,
            execute_deadline: None,
            settle_deadline: None,
        };
        let dto = barrier.dto.clone();
        self.out.push(Output::Request(dto.clone()));
        let position = if priority {
            self.queue
                .iter()
                .position(|queued| !queued.priority)
                .unwrap_or(self.queue.len())
        } else {
            self.queue.len()
        };
        self.queue.insert(position, barrier);
        self.advance(now);
        Ok(self.request(id).unwrap_or(dto))
    }

    /// Merge into an active or queued request of the same kind, or into one that was created
    /// less than `coalesce` ago and was released.
    fn try_merge(
        &mut self,
        now: Now,
        id: Uuid,
        body: &CoordRequestBody,
    ) -> Option<CoordRequestDto> {
        let coalesce = self.policies.coalesce;
        let matches = |dto: &CoordRequestDto| {
            dto.kind == body.kind && compatible(body.kind, &dto.params, &body.params)
        };
        let primary = self
            .active
            .iter()
            .chain(self.queue.iter())
            .find(|b| matches(&b.dto))
            .map(|b| b.dto.id)
            .or_else(|| {
                self.history
                    .iter()
                    .rev()
                    .find(|f| {
                        f.dto.phase == CoordPhase::Released
                            && matches(&f.dto)
                            && now.mono.saturating_duration_since(f.created) < coalesce
                    })
                    .map(|f| f.dto.id)
            })?;
        self.aliases.insert(id, primary);
        let dto = if let Some(b) = self
            .active
            .iter_mut()
            .chain(self.queue.iter_mut())
            .find(|b| b.dto.id == primary)
        {
            b.dto.merged_with.push(id);
            b.dto.clone()
        } else {
            let finished = self.history.iter_mut().find(|f| f.dto.id == primary)?;
            finished.dto.merged_with.push(id);
            finished.dto.clone()
        };
        self.out.push(Output::Request(dto.clone()));
        Some(dto)
    }

    /// A peer answers a barrier in `preparing`.
    ///
    /// # Errors
    /// [`CoordError::RequestNotFound`] for an unknown id and [`CoordError::Invalid`] when `from`
    /// is not a participant of the request.
    pub fn ack(
        &mut self,
        now: Now,
        from: &PeerRef,
        id: Uuid,
        ack: CoordAckBody,
    ) -> Result<CoordRequestDto, CoordError> {
        let id = self.aliases.get(&id).copied().unwrap_or(id);
        let known = self.request(id).ok_or(CoordError::RequestNotFound(id))?;
        let Some(active) = self.active.as_mut().filter(|b| b.dto.id == id) else {
            return Ok(known);
        };
        if active.dto.phase != CoordPhase::Preparing {
            return Ok(known);
        }
        let peer = active
            .dto
            .peers
            .iter_mut()
            .find(|p| p.instance == from.instance)
            .ok_or_else(|| {
                CoordError::Invalid(format!("{} is not a participant of {id}", from.instance))
            })?;
        if peer.state == PeerAckState::Pending {
            peer.state = match ack.state {
                AckDecision::Ready => PeerAckState::Ready,
                AckDecision::Declined => PeerAckState::Declined,
            };
            peer.detail = ack.detail;
        }
        self.progress(now);
        self.advance(now);
        Ok(self.request(id).unwrap_or(known))
    }

    /// The leader finished (or failed) the action of the executing barrier `id`.
    pub fn executed(&mut self, now: Now, id: Uuid, result: Result<Value, String>) {
        let settle = self.policies.settle_timeout;
        let Some(active) = self
            .active
            .as_mut()
            .filter(|b| b.dto.id == id && b.dto.phase == CoordPhase::Executing)
        else {
            return;
        };
        match result {
            Ok(value) => {
                active.dto.result = Some(value);
                active.dto.phase = CoordPhase::Settling;
                active.settle_deadline = Some(now.mono + settle);
                let (kind, event) = (active.dto.kind, active.phase_event(CoordPhase::Settling));
                self.out.push(Output::Phase(event));
                self.out.push(Output::Settle { id, kind });
            }
            Err(error) => self.finish(now, CoordPhase::Failed, Some(error)),
        }
        self.progress(now);
        self.advance(now);
    }

    /// The mount settled (or failed to) after the action of barrier `id`.
    pub fn settled(&mut self, now: Now, id: Uuid, result: Result<(), String>) {
        if !self
            .active
            .as_ref()
            .is_some_and(|b| b.dto.id == id && b.dto.phase == CoordPhase::Settling)
        {
            return;
        }
        match result {
            Ok(()) => self.finish(now, CoordPhase::Released, None),
            Err(error) => self.finish(now, CoordPhase::Failed, Some(error)),
        }
        self.advance(now);
    }

    /// Cancel an active or queued request; peers get `released` first. A finished request is
    /// returned unchanged.
    ///
    /// # Errors
    /// [`CoordError::RequestNotFound`] for an unknown id.
    pub fn cancel(&mut self, now: Now, id: Uuid) -> Result<CoordRequestDto, CoordError> {
        let id = self.aliases.get(&id).copied().unwrap_or(id);
        if self.active.as_ref().is_some_and(|b| b.dto.id == id) {
            self.finish(now, CoordPhase::Cancelled, Some("cancelled".into()));
        } else if let Some(index) = self.queue.iter().position(|b| b.dto.id == id)
            && let Some(mut barrier) = self.queue.remove(index)
        {
            barrier.dto.phase = CoordPhase::Cancelled;
            barrier.dto.released_at = Some(now.timestamp());
            barrier.dto.error = Some("cancelled".into());
            self.out.push(Output::Request(barrier.dto.clone()));
            self.push_history(Finished {
                dto: barrier.dto,
                created: barrier.created,
            });
        }
        let dto = self.request(id).ok_or(CoordError::RequestNotFound(id))?;
        self.advance(now);
        Ok(dto)
    }

    /// Mark `instance` as dropped in the active barrier if it has not answered yet.
    pub(super) fn drop_peer_from_barrier(&mut self, instance: &str) {
        if let Some(active) = self.active.as_mut() {
            for peer in &mut active.dto.peers {
                if peer.instance == instance && peer.state == PeerAckState::Pending {
                    peer.state = PeerAckState::Dropped;
                }
            }
        }
    }

    /// Move the active barrier forward when its phase conditions are met.
    pub(super) fn progress(&mut self, now: Now) {
        let execute_timeout = self.execute_timeout;
        let Some(active) = self.active.as_mut() else {
            return;
        };
        match active.dto.phase {
            CoordPhase::Preparing => {
                if active.prepare_deadline.is_some_and(|d| now.mono >= d) {
                    for peer in &mut active.dto.peers {
                        if peer.state == PeerAckState::Pending {
                            peer.state = PeerAckState::Late;
                        }
                    }
                }
                if active
                    .dto
                    .peers
                    .iter()
                    .all(|p| p.state != PeerAckState::Pending)
                {
                    active.dto.phase = CoordPhase::Ready;
                    self.out
                        .push(Output::Phase(active.phase_event(CoordPhase::Ready)));
                    active.dto.phase = CoordPhase::Executing;
                    active.dto.executing_at = Some(now.timestamp());
                    active.execute_deadline = Some(now.mono + execute_timeout);
                    self.out
                        .push(Output::Phase(active.phase_event(CoordPhase::Executing)));
                    self.out.push(Output::Execute {
                        id: active.dto.id,
                        kind: active.dto.kind,
                        params: active.dto.params.clone(),
                    });
                }
            }
            CoordPhase::Executing if active.execute_deadline.is_some_and(|d| now.mono >= d) => {
                self.finish(
                    now,
                    CoordPhase::Failed,
                    Some("execution timed out".to_owned()),
                );
            }
            CoordPhase::Settling if active.settle_deadline.is_some_and(|d| now.mono >= d) => {
                self.finish(now, CoordPhase::Released, None);
            }
            _ => {}
        }
    }

    /// Preempt for priority requests and start the next queued request when the slot is free.
    pub(super) fn advance(&mut self, now: Now) {
        loop {
            if let Some(active) = &self.active {
                let preempt = !active.priority && self.queue.front().is_some_and(|b| b.priority);
                if !preempt {
                    return;
                }
                self.finish(
                    now,
                    CoordPhase::Cancelled,
                    Some("preempted by a priority request".into()),
                );
                continue;
            }
            let Some(front) = self.queue.front() else {
                return;
            };
            if !front.priority && !self.holds.is_empty() {
                return;
            }
            if let Some(barrier) = self.queue.pop_front() {
                self.start(now, barrier);
            }
        }
    }

    /// Announce a barrier to its participants and make it the active one.
    fn start(&mut self, now: Now, mut barrier: Barrier) {
        let timeout = if barrier.priority {
            PRIORITY_PREPARE
        } else {
            self.policies.prepare_timeout
        };
        let initiator = barrier.dto.initiator.instance.clone();
        let leader_entry = std::iter::once(&self.leader).chain(
            self.peers
                .values()
                .filter(|entry| {
                    entry.link == PeerLink::Up && entry.peer.instance != self.leader.instance
                })
                .map(|entry| &entry.peer),
        );
        barrier.dto.peers = leader_entry
            .map(|peer| CoordPeerDto {
                instance: peer.instance.clone(),
                role: peer.role,
                state: if peer.instance == initiator {
                    PeerAckState::Ready
                } else {
                    PeerAckState::Pending
                },
                detail: None,
            })
            .collect();
        barrier.dto.phase = CoordPhase::Preparing;
        barrier.dto.deadline_at = Some(now.timestamp_after(timeout));
        barrier.prepare_deadline = Some(now.mono + timeout);
        self.out
            .push(Output::Phase(barrier.phase_event(CoordPhase::Preparing)));
        self.active = Some(barrier);
        self.progress(now);
    }

    /// End the active barrier: peers get `released` first, then the request ends in `phase`.
    pub(super) fn finish(&mut self, now: Now, phase: CoordPhase, error: Option<String>) {
        let Some(mut barrier) = self.active.take() else {
            return;
        };
        self.out
            .push(Output::Phase(barrier.phase_event(CoordPhase::Released)));
        barrier.dto.phase = phase;
        barrier.dto.released_at = Some(now.timestamp());
        barrier.dto.error = error;
        self.out.push(Output::Request(barrier.dto.clone()));
        self.push_history(Finished {
            dto: barrier.dto,
            created: barrier.created,
        });
    }
}
