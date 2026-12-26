// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The leader's side of the service: the engine driver, output handling, heartbeats and
//! local barriers.

use super::{BarrierOutcome, Caller, CoordEvent, PeerSeen, Shared, SkipReason, executors, now};
use ferrosky_coord::engine::{CoordError, Output, PeerRef};
use ferrosky_core::CancellationToken;
use ferrosky_proto::coord::{
    CoordClass, CoordInstanceRef, CoordKind, CoordPhase, CoordRequestBody, CoordRequestDto,
    CoordScope, CoordinationDto, PeerHeartbeat, PeerHeartbeatReply, SharedTargetDto,
};
use ferrosky_proto::{InstanceRole, Timestamp};
use serde_json::Value;
use std::sync::Arc;
use tokio::time::Instant;
use uuid::Uuid;

/// Start the task that sleeps until the engine's next deadline and ticks it.
pub(super) fn spawn_driver(shared: &Arc<Shared>) {
    let shared = shared.clone();
    tokio::spawn(async move {
        loop {
            let deadline = shared.next_wake();
            let sleep = async {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = shared.shutdown.cancelled() => break,
                () = shared.wake.notified() => {}
                () = sleep => {}
            }
            shared.tick();
        }
    });
}

impl Shared {
    /// The earlier of the engine's next deadline and the next peer link expiry.
    fn next_wake(&self) -> Option<Instant> {
        let engine = self.engine.as_ref()?.lock().next_deadline();
        let link_lost = self.policies.as_ref()?.link_lost;
        let peers = self
            .peers
            .lock()
            .values()
            .filter(|seen| seen.up)
            .map(|seen| seen.seen + link_lost)
            .min();
        [engine, peers].into_iter().flatten().min()
    }

    /// Advance the engine timers and expire silent peers.
    fn tick(self: &Arc<Self>) {
        let Some(engine) = &self.engine else { return };
        let Some(policies) = &self.policies else {
            return;
        };
        let at = now();
        let silent: Vec<String> = self
            .peers
            .lock()
            .iter_mut()
            .filter(|(_, seen)| {
                seen.up && at.mono.saturating_duration_since(seen.seen) >= policies.link_lost
            })
            .map(|(name, seen)| {
                seen.up = false;
                name.clone()
            })
            .collect();
        {
            let mut engine = engine.lock();
            engine.tick(at);
            for name in &silent {
                engine.peer_lost(at, name);
            }
        }
        // Not `pump`: waking the driver from its own tick would spin.
        self.drain_outputs();
    }

    /// Handle every pending engine output, in order, wake the waiters and let the driver
    /// recompute its next deadline.
    pub(super) fn pump(self: &Arc<Self>) {
        self.drain_outputs();
        self.wake.notify_one();
    }

    fn drain_outputs(self: &Arc<Self>) {
        let Some(engine) = &self.engine else { return };
        let _order = self.pump_lock.lock();
        loop {
            let outputs = engine.lock().drain();
            if outputs.is_empty() {
                break;
            }
            for output in outputs {
                self.handle_output(output);
            }
        }
        self.bump();
    }

    fn handle_output(self: &Arc<Self>, output: Output) {
        match output {
            Output::Request(dto) => self.emit(CoordEvent::Request(dto)),
            Output::Phase(ev) => {
                self.emit(CoordEvent::Phase(ev.clone()));
                self.observe_phase(&ev);
            }
            Output::Hold(ev) => self.emit(CoordEvent::Hold(ev)),
            Output::Peer(ev) => {
                let up = ev.link == ferrosky_proto::coord::PeerLink::Up;
                self.emit(CoordEvent::Peer(ev));
                if up {
                    self.reannounce_guiding();
                }
            }
            Output::Notification(ev) => {
                self.emit(CoordEvent::Notification(ev.clone()));
                self.observe_notification(&ev);
            }
            Output::Execute { id, kind, params } => {
                if kind == CoordKind::TargetChange {
                    self.publish_target(id, &params);
                }
                if !self.local.lock().contains(&id) {
                    executors::spawn_execute(self, id, kind, params);
                }
            }
            Output::Settle { id, kind } => executors::spawn_settle(self, id, kind),
        }
    }

    /// A `targetChange` barrier starts executing: the new target becomes the shared one and
    /// is announced so followers adopt it when the barrier releases.
    fn publish_target(&self, request_id: Uuid, params: &Value) {
        let (Some(ra_deg), Some(dec_deg)) = (
            params.get("raDeg").and_then(Value::as_f64),
            params.get("decDeg").and_then(Value::as_f64),
        ) else {
            return;
        };
        let target = SharedTargetDto {
            name: params
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_owned),
            ra_deg,
            dec_deg,
            position_angle_deg: params.get("positionAngleDeg").and_then(Value::as_f64),
            request_id,
        };
        let Ok(payload) = serde_json::to_value(&target) else {
            return;
        };
        if let Some(engine) = &self.engine {
            let mut engine = engine.lock();
            engine.set_shared_target(Some(target));
            if let Err(error) = engine.notify(now(), &self.me, CoordKind::TargetChanged, payload) {
                tracing::debug!(%error, "target change not announced");
            }
        }
    }

    /// A peer came up: repeat the last guiding notification so its frame flags are right.
    fn reannounce_guiding(&self) {
        let last = *self.safety.last_guiding.lock();
        if let Some(kind) = last
            && let Some(engine) = &self.engine
            && let Err(error) = engine.lock().notify(now(), &self.me, kind, Value::Null)
        {
            tracing::debug!(%error, "guiding state not repeated");
        }
    }

    pub(super) fn leader_snapshot(&self) -> CoordinationDto {
        self.engine.as_ref().map_or_else(
            || CoordinationDto {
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
            |engine| engine.lock().snapshot(),
        )
    }

    /// A request or notification from a local client or a follower.
    pub(super) fn leader_request(
        self: &Arc<Self>,
        caller: &Caller,
        body: CoordRequestBody,
    ) -> Result<CoordRequestDto, CoordError> {
        let from = self.caller_ref(caller);
        let kind = body.kind;
        match kind.class() {
            CoordClass::Barrier => {
                let dto = self.engine_op(|engine, at| engine.submit(at, &from, body))??;
                self.pump();
                Ok(self
                    .engine_op(|engine, _| engine.request(dto.id))?
                    .unwrap_or(dto))
            }
            CoordClass::Notification => {
                let payload = body.params.clone();
                self.engine_op(|engine, at| engine.notify(at, &from, kind, payload))??;
                self.pump();
                let at = Timestamp(jiff::Timestamp::now());
                Ok(CoordRequestDto {
                    id: body.id.unwrap_or_else(Uuid::now_v7),
                    kind,
                    initiator: from.to_instance_ref(),
                    phase: CoordPhase::Released,
                    params: body.params,
                    created_at: at,
                    deadline_at: None,
                    executing_at: None,
                    released_at: Some(at),
                    peers: Vec::new(),
                    merged_with: Vec::new(),
                    result: None,
                    error: None,
                })
            }
            CoordClass::Lease => Err(CoordError::UnknownKind(format!("{kind:?}"))),
        }
    }

    pub(super) fn leader_notify(self: &Arc<Self>, kind: CoordKind, payload: Value) {
        let result = self.engine_op(|engine, at| engine.notify(at, &self.me, kind, payload));
        if let Err(error) | Ok(Err(error)) = result {
            tracing::debug!(%error, ?kind, "notification not sent");
        }
        self.pump();
    }

    pub(super) fn leader_heartbeat(
        self: &Arc<Self>,
        caller: &Caller,
        beat: &PeerHeartbeat,
    ) -> Result<PeerHeartbeatReply, CoordError> {
        let Some(policies) = &self.policies else {
            return Err(CoordError::NoGroup);
        };
        if self.role != InstanceRole::Leader {
            return Err(if self.role == InstanceRole::Follower {
                CoordError::NotLeader
            } else {
                CoordError::NoGroup
            });
        }
        match caller {
            Caller::Peer(name) if *name == beat.instance => {}
            Caller::Peer(name) => return Err(CoordError::PeerMismatch(name.clone())),
            Caller::Local => return Err(CoordError::PeerMismatch("a local client".into())),
        }
        let peer = PeerRef {
            instance: beat.instance.clone(),
            id: beat.id,
            role: InstanceRole::Follower,
        };
        self.peers.lock().insert(
            beat.instance.clone(),
            PeerSeen {
                peer: peer.clone(),
                seen: Instant::now(),
                up: true,
            },
        );
        self.engine_op(|engine, at| engine.peer_seen(at, peer))?;
        self.pump();
        Ok(PeerHeartbeatReply {
            group: self.group.clone(),
            leader: CoordInstanceRef {
                instance: self.me.instance.clone(),
                id: self.me.id,
            },
            session_id: self.session_id,
            policies: policies.to_dto(),
        })
    }

    /// The leader's own coordinated action (see `CoordService::barrier`).
    pub(super) async fn leader_barrier<T: Send, F>(
        self: &Arc<Self>,
        kind: CoordKind,
        params: Value,
        execute: impl FnOnce(CancellationToken) -> F + Send,
        cancel: &CancellationToken,
    ) -> Result<BarrierOutcome<T>, CoordError>
    where
        F: Future<Output = Result<T, String>> + Send,
    {
        let id = Uuid::now_v7();
        self.local.lock().insert(id);
        let mut guard = LocalGuard {
            shared: self.clone(),
            id,
            primary: id,
        };
        let dto = self.leader_request(
            &Caller::Local,
            CoordRequestBody {
                id: Some(id),
                kind,
                params,
                scope: CoordScope::Group,
                reason: None,
            },
        )?;
        let primary = dto.id;
        guard.primary = primary;
        let mut execute = Some(execute);
        let mut value = None;
        let mut changes = self.changed.subscribe();
        loop {
            let current = self
                .engine_op(|engine, _| engine.request(primary))?
                .ok_or(CoordError::RequestNotFound(primary))?;
            match current.phase {
                CoordPhase::Released => {
                    guard.finish();
                    return Ok(BarrierOutcome::Done { id: primary, value });
                }
                CoordPhase::Failed => {
                    guard.finish();
                    return Err(CoordError::Failed(
                        current.error.unwrap_or_else(|| "barrier failed".into()),
                    ));
                }
                CoordPhase::Cancelled => {
                    guard.finish();
                    return Ok(BarrierOutcome::Skipped(SkipReason::Cancelled));
                }
                CoordPhase::Executing if primary == id => {
                    if let Some(execute) = execute.take() {
                        let token = cancel.child_token();
                        let mut action = Box::pin(execute(token.clone()));
                        let result = loop {
                            tokio::select! {
                                result = &mut action => break Some(result),
                                () = cancel.cancelled() => {
                                    token.cancel();
                                    return Ok(BarrierOutcome::Skipped(SkipReason::Cancelled));
                                }
                                result = changes.changed() => {
                                    if result.is_err() { return Err(CoordError::Cancelled); }
                                    let phase = self
                                        .engine_op(|engine, _| engine.request(primary))?
                                        .map(|dto| dto.phase);
                                    if phase != Some(CoordPhase::Executing) {
                                        // Watchdog, preemption or cancellation ended it.
                                        token.cancel();
                                        break None;
                                    }
                                }
                            }
                        };
                        drop(action);
                        if let Some(result) = result {
                            let report = match result {
                                Ok(done) => {
                                    value = Some(done);
                                    Ok(Value::Null)
                                }
                                Err(message) => Err(message),
                            };
                            self.engine_op(|engine, at| engine.executed(at, id, report))?;
                            self.pump();
                        }
                        continue;
                    }
                }
                _ => {}
            }
            tokio::select! {
                result = changes.changed() => {
                    if result.is_err() { return Err(CoordError::Cancelled); }
                }
                () = cancel.cancelled() => return Ok(BarrierOutcome::Skipped(SkipReason::Cancelled)),
                () = self.shutdown.cancelled() => return Err(CoordError::Cancelled),
            }
        }
    }
}

/// Removes a local barrier from the bookkeeping and cancels the request when the caller's
/// future is dropped before the request ended.
struct LocalGuard {
    shared: Arc<Shared>,
    id: Uuid,
    primary: Uuid,
}

impl LocalGuard {
    fn finish(&mut self) {
        self.shared.local.lock().remove(&self.id);
        self.id = Uuid::nil();
    }
}

impl Drop for LocalGuard {
    fn drop(&mut self) {
        if self.id.is_nil() {
            return;
        }
        self.shared.local.lock().remove(&self.id);
        let result = self
            .shared
            .engine_op(|engine, at| engine.cancel(at, self.primary));
        if let Ok(Err(error)) = &result {
            tracing::debug!(%error, "cancelling a dropped barrier");
        }
        self.shared.pump();
    }
}
