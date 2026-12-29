// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The follower's side of the service: the link events, in-flight requests and the mirror of
//! the leader's state.

use super::{BarrierOutcome, CoordEvent, Outcome, Shared, SkipReason, now};
use ferrosky_coord::engine::CoordError;
use ferrosky_coord::link::{EVENT_QUEUE, HeartbeatInfo, LinkConfig, LinkEvent, PeerLinkHandle};
use ferrosky_coord::participant::ParticipantAction;
use ferrosky_core::CancellationToken;
use ferrosky_proto::InstanceRole;
use ferrosky_proto::Timestamp;
use ferrosky_proto::coord::{
    CoordHoldEvent, CoordKind, CoordPeerEvent, CoordPeerLinkDto, CoordPhase, CoordPhaseEvent,
    CoordPolicies, CoordRequestBody, CoordRequestDto, CoordScope, CoordinationDto, HoldDto,
    HoldState, PeerLink,
};
use serde_json::Value;
use std::sync::{Arc, Weak};
use tokio::sync::{mpsc, watch};
use uuid::Uuid;

fn terminal(phase: CoordPhase) -> bool {
    matches!(
        phase,
        CoordPhase::Released | CoordPhase::Failed | CoordPhase::Cancelled
    )
}

/// What the follower knows of the leader's state, kept current from the link events.
#[derive(Debug, Default)]
pub(super) struct Mirror {
    link: Option<PeerLink>,
    group: Option<String>,
    peers: Vec<CoordPeerLinkDto>,
    active: Option<CoordRequestDto>,
    queued: Vec<CoordRequestDto>,
    holds: Vec<HoldDto>,
    policies: Option<CoordPolicies>,
    shared_target: Option<ferrosky_proto::coord::SharedTargetDto>,
}

impl Mirror {
    fn replace(&mut self, snapshot: &CoordinationDto) {
        self.group.clone_from(&snapshot.group);
        self.peers.clone_from(&snapshot.peers);
        self.active.clone_from(&snapshot.active);
        self.queued.clone_from(&snapshot.queued);
        self.holds.clone_from(&snapshot.holds);
        self.policies.clone_from(&snapshot.policies);
        self.shared_target.clone_from(&snapshot.shared_target);
    }

    fn request(&mut self, dto: &CoordRequestDto) {
        self.queued.retain(|queued| queued.id != dto.id);
        if terminal(dto.phase) {
            if self
                .active
                .as_ref()
                .is_some_and(|active| active.id == dto.id)
            {
                self.active = None;
            }
        } else if dto.phase == CoordPhase::Requested {
            self.queued.push(dto.clone());
        } else {
            self.active = Some(dto.clone());
        }
    }

    fn phase(&mut self, ev: &CoordPhaseEvent) {
        if let Some(active) = self.active.as_mut().filter(|active| active.id == ev.id) {
            active.phase = ev.phase;
            active.peers.clone_from(&ev.peers);
        }
    }

    fn hold(&mut self, ev: &CoordHoldEvent) {
        self.holds.retain(|hold| hold.id != ev.hold.id);
        if ev.state == HoldState::Created {
            self.holds.push(ev.hold.clone());
        }
    }

    fn peer(&mut self, ev: &CoordPeerEvent) {
        match self
            .peers
            .iter_mut()
            .find(|peer| peer.instance == ev.instance)
        {
            Some(peer) => peer.link = ev.link,
            None => self.peers.push(CoordPeerLinkDto {
                instance: ev.instance.clone(),
                id: ev.id,
                role: ev.role,
                link: ev.link,
                last_seen_at: None,
            }),
        }
    }

    /// A mirrored request by id, also by the id of a request merged into it.
    pub(super) fn find(&self, id: Uuid) -> Option<CoordRequestDto> {
        self.active
            .iter()
            .chain(self.queued.iter())
            .find(|dto| dto.id == id || dto.merged_with.contains(&id))
            .cloned()
    }
}

/// Create the link and the task that handles its events.
pub(super) fn spawn(shared: &Arc<Shared>) -> anyhow::Result<()> {
    let Some(policies) = &shared.policies else {
        return Ok(());
    };
    let weak: Weak<Shared> = Arc::downgrade(shared);
    let info = Arc::new(move || {
        weak.upgrade()
            .map_or_else(HeartbeatInfo::default, |shared| HeartbeatInfo {
                sequence: *shared.sequence.lock(),
                exposing_until: *shared.exposure.lock(),
            })
    });
    let config = LinkConfig::from_policies(policies, shared.session_id, info)
        .map_err(|error| anyhow::anyhow!("invalid [peers] configuration: {error}"))?;
    let (tx, mut rx) = mpsc::channel(EVENT_QUEUE);
    let link = PeerLinkHandle::spawn(config, shared.me.clone(), tx, shared.shutdown.clone());
    if let Some(mirror) = &shared.peer_mirror {
        mirror.attach_link(link.clone());
    }
    if shared.link.set(link).is_err() {
        return Ok(());
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                () = shared.shutdown.cancelled() => break,
                event = rx.recv() => match event {
                    Some(event) => shared.on_link_event(event),
                    None => break,
                },
            }
        }
    });
    Ok(())
}

impl Shared {
    pub(super) fn follower_snapshot(&self) -> CoordinationDto {
        let mirror = self.mirror.lock();
        let mut shared_target = self.adopted_target.lock().clone();
        if shared_target.is_none() {
            shared_target.clone_from(&mirror.shared_target);
        }
        CoordinationDto {
            group: Some(self.group.clone()),
            role: InstanceRole::Follower,
            peers: mirror.peers.clone(),
            leader_link: Some(mirror.link.unwrap_or(PeerLink::Lost)),
            active: mirror.active.clone(),
            queued: mirror.queued.clone(),
            holds: mirror.holds.clone(),
            policies: mirror.policies.clone().or_else(|| {
                self.policies
                    .as_ref()
                    .map(ferrosky_coord::config::Policies::to_dto)
            }),
            shared_target,
        }
    }

    /// Forward a request to the leader and track it until it ends.
    pub(super) async fn follower_forward(
        &self,
        mut body: CoordRequestBody,
    ) -> Result<CoordRequestDto, CoordError> {
        let Some(link) = self.link.get() else {
            return Err(CoordError::LeaderUnreachable("no link".into()));
        };
        let id = *body.id.get_or_insert_with(Uuid::now_v7);
        let dto = link.forward(body).await?;
        if dto.id != id {
            tracing::debug!(request = %id, merged = %dto.id, "request merged by the leader");
        }
        Ok(dto)
    }

    /// A follower's coordinated action: the leader runs it, this call waits for the release.
    pub(super) async fn follower_barrier<T: Send>(
        self: &Arc<Self>,
        kind: CoordKind,
        params: Value,
        cancel: &CancellationToken,
    ) -> Result<BarrierOutcome<T>, CoordError> {
        let id = Uuid::now_v7();
        let (tx, mut rx) = watch::channel(None);
        self.inflight.lock().insert(id, tx);
        let _guard = InflightGuard {
            shared: self.clone(),
            id,
        };
        let dto = self
            .follower_forward(CoordRequestBody {
                id: Some(id),
                kind,
                params,
                scope: CoordScope::Group,
                reason: None,
            })
            .await?;
        self.settle_inflight(&dto);
        let outcome = loop {
            if let Some(outcome) = rx.borrow_and_update().clone() {
                break outcome;
            }
            tokio::select! {
                result = rx.changed() => {
                    if result.is_err() { return Err(CoordError::Cancelled); }
                }
                () = cancel.cancelled() => {
                    if let Some(link) = self.link.get() {
                        let link = link.clone();
                        let target = dto.id;
                        tokio::spawn(async move {
                            if let Err(error) = link.cancel(target).await {
                                tracing::debug!(%error, "cancelling a request failed");
                            }
                        });
                    }
                    return Ok(BarrierOutcome::Skipped(SkipReason::Cancelled));
                }
                () = self.shutdown.cancelled() => return Err(CoordError::Cancelled),
            }
        };
        match outcome.phase {
            CoordPhase::Released => Ok(BarrierOutcome::Done {
                id: outcome.id,
                value: None,
            }),
            CoordPhase::Failed => Err(CoordError::Failed(
                outcome.error.unwrap_or_else(|| "barrier failed".into()),
            )),
            _ => Ok(BarrierOutcome::Skipped(SkipReason::Cancelled)),
        }
    }

    /// Wake the waiter of every forwarded request `dto` finishes (the request itself or one
    /// merged into it).
    fn settle_inflight(&self, dto: &CoordRequestDto) {
        if !terminal(dto.phase) {
            return;
        }
        let waiting = self.inflight.lock();
        for (id, tx) in waiting.iter() {
            if *id == dto.id || dto.merged_with.contains(id) {
                tx.send_replace(Some(Outcome {
                    id: dto.id,
                    phase: dto.phase,
                    error: dto.error.clone(),
                }));
            }
        }
    }

    /// The leader restarted and forgot its requests: announce the ones this instance still
    /// mirrors as cancelled, so clients of this daemon stop waiting for them.
    fn end_mirrored_requests(&self, reason: &str) {
        let stale: Vec<CoordRequestDto> = {
            let mirror = self.mirror.lock();
            mirror
                .active
                .iter()
                .chain(mirror.queued.iter())
                .cloned()
                .collect()
        };
        let at = Timestamp(jiff::Timestamp::now());
        for mut dto in stale {
            dto.phase = CoordPhase::Cancelled;
            dto.released_at = Some(at);
            dto.error = Some(reason.to_owned());
            self.emit(CoordEvent::Request(dto));
        }
    }

    /// End every forwarded request: the leader restarted and forgot them.
    fn cancel_inflight(&self, reason: &str) {
        for (id, tx) in self.inflight.lock().iter() {
            tx.send_if_modified(|slot| {
                if slot.is_some() {
                    return false;
                }
                *slot = Some(Outcome {
                    id: *id,
                    phase: CoordPhase::Cancelled,
                    error: Some(reason.to_owned()),
                });
                true
            });
        }
    }

    /// Resolve forwarded requests after the link came back without a restart: from the
    /// snapshot when the leader still runs them, otherwise by asking for their final state.
    fn resolve_inflight(self: &Arc<Self>, snapshot: &CoordinationDto) {
        let pending: Vec<Uuid> = self
            .inflight
            .lock()
            .iter()
            .filter(|(_, tx)| tx.borrow().is_none())
            .map(|(id, _)| *id)
            .collect();
        let running = |id: Uuid| {
            snapshot
                .active
                .iter()
                .chain(snapshot.queued.iter())
                .any(|dto| dto.id == id || dto.merged_with.contains(&id))
        };
        for id in pending.into_iter().filter(|id| !running(*id)) {
            let shared = self.clone();
            tokio::spawn(async move {
                let Some(link) = shared.link.get() else {
                    return;
                };
                match link.request(id).await {
                    Ok(dto) => shared.settle_inflight(&dto),
                    Err(CoordError::RequestNotFound(_)) => {
                        shared.cancel_inflight_one(id, "the leader no longer knows the request");
                    }
                    Err(error) => tracing::debug!(%error, %id, "could not resolve a request"),
                }
            });
        }
    }

    fn cancel_inflight_one(&self, id: Uuid, reason: &str) {
        if let Some(tx) = self.inflight.lock().get(&id) {
            tx.send_replace(Some(Outcome {
                id,
                phase: CoordPhase::Cancelled,
                error: Some(reason.to_owned()),
            }));
        }
    }

    /// Handle one event of the link.
    pub(super) fn on_link_event(self: &Arc<Self>, event: LinkEvent) {
        let at = Timestamp(jiff::Timestamp::now());
        match event {
            LinkEvent::Up {
                session_changed,
                snapshot,
                leader,
            } => {
                if let Some(mirror) = &self.peer_mirror {
                    if let Some(leader) = leader {
                        mirror.set_leader(leader);
                    }
                    mirror.set_link_up(true);
                    // The events only carry changes: read the leader's current state once.
                    let mirror = mirror.clone();
                    tokio::spawn(async move { mirror.refresh().await });
                }
                if session_changed {
                    self.end_mirrored_requests("the leader restarted");
                }
                {
                    let mut mirror = self.mirror.lock();
                    mirror.replace(&snapshot);
                    mirror.link = Some(PeerLink::Up);
                }
                if let Some(flags) = &self.flags {
                    flags.lock().leader_link(at, true);
                }
                if let Some(participant) = &self.participant {
                    let mut participant = participant.lock();
                    if let Some(rules) = &snapshot.policies {
                        participant.adopt_rules(rules);
                    }
                    let actions: Vec<ParticipantAction> =
                        participant.leader_link(now(), PeerLink::Up, session_changed);
                    drop(participant);
                    self.run_actions(actions);
                }
                if session_changed {
                    self.cancel_inflight("the leader restarted");
                    self.guiding_lost.send_replace(false);
                } else {
                    self.resolve_inflight(&snapshot);
                }
            }
            LinkEvent::Lost => {
                if let Some(mirror) = &self.peer_mirror {
                    mirror.set_link_up(false);
                }
                self.mirror.lock().link = Some(PeerLink::Lost);
                if let Some(flags) = &self.flags {
                    flags.lock().leader_link(at, false);
                }
                if let Some(participant) = &self.participant {
                    let actions = participant.lock().leader_link(now(), PeerLink::Lost, false);
                    self.run_actions(actions);
                }
                // Nobody can release a forwarded request now: its waiters go on as the policy
                // says (a dither is skipped; `pause` holds the next boundary).
                self.cancel_inflight("the leader link is lost");
            }
            LinkEvent::Phase(ev) => {
                self.emit(CoordEvent::Phase(ev.clone()));
                self.mirror.lock().phase(&ev);
                self.observe_phase(&ev);
            }
            LinkEvent::Request(dto) => {
                self.mirror.lock().request(&dto);
                self.settle_inflight(&dto);
                self.emit(CoordEvent::Request(dto));
            }
            LinkEvent::Notification(ev) => {
                self.emit(CoordEvent::Notification(ev.clone()));
                self.observe_notification(&ev);
            }
            LinkEvent::Hold(ev) => {
                self.mirror.lock().hold(&ev);
                self.emit(CoordEvent::Hold(ev));
            }
            LinkEvent::Peer(ev) => {
                self.mirror.lock().peer(&ev);
                self.emit(CoordEvent::Peer(ev));
            }
            // The leader's mount and guider state feed the `peer:mount` device and the `peer`
            // guider source.
            LinkEvent::Remote(frame) => {
                if let Some(mirror) = &self.peer_mirror {
                    mirror.apply_remote(&frame);
                }
            }
        }
        self.bump();
    }
}

/// Removes a forwarded request from the in-flight table when its waiter goes away.
struct InflightGuard {
    shared: Arc<Shared>,
    id: Uuid,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.shared.inflight.lock().remove(&self.id);
    }
}
