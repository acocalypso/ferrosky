// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-instance reaction to coordination events (both roles).
//!
//! A [`Participant`] decides whether to wait for the end of the running exposure or to abort it,
//! acks barriers when the instance reached a safe point, opens and closes the gate that
//! sequences await at instruction and frame boundaries, applies the leader-lost policy and
//! latches signals. It is sans-IO: every input returns the [`ParticipantAction`]s the caller has
//! to carry out.

use crate::config::{OnLeaderLost, Policies};
use crate::engine::{Now, PeerRef};
use ferrosky_proto::Timestamp;
use ferrosky_proto::coord::{
    AckDecision, CoordAckBody, CoordKind, CoordNotificationEvent, CoordPhase, CoordPhaseEvent,
    CoordPolicies, PeerLink, SharedTargetDto,
};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

/// What sequences see at their boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    /// Imaging may proceed.
    Open,
    /// A barrier asked this instance to stop; the next boundary acks it.
    Closing {
        /// Request id.
        request: Uuid,
        /// Kind of the request.
        kind: CoordKind,
        /// The running exposure was aborted and will be retaken after release.
        abort_running: bool,
    },
    /// The instance is at a safe point and waits for `released`.
    Closed {
        /// Request id.
        request: Uuid,
    },
    /// The leader is unreachable and the policy is `pause` or `abort`.
    LeaderLost(OnLeaderLost),
}

/// Something the caller has to carry out for the participant.
#[derive(Clone, Debug, PartialEq)]
pub enum ParticipantAction {
    /// Send this ack to the leader.
    Ack {
        /// Request id.
        id: Uuid,
        /// Answer.
        ack: CoordAckBody,
    },
    /// Abort the running exposure; it is retaken after release.
    AbortExposure,
    /// Stop the local sequence (`abort` also stops the running instruction).
    StopSequence {
        /// Abort instead of a graceful stop.
        abort: bool,
    },
    /// Start the local sequence.
    StartSequence,
    /// Adopt the shared target.
    AdoptTarget(SharedTargetDto),
}

/// The request this instance currently reacts to.
#[derive(Clone, Copy, Debug)]
struct InFlight {
    id: Uuid,
}

/// Reaction logic of one instance.
#[derive(Debug)]
pub struct Participant {
    me: PeerRef,
    policies: Policies,
    gate: watch::Sender<GateState>,
    current: Option<InFlight>,
    leader_up: bool,
    signals: HashMap<String, Value>,
    pending_target: Option<SharedTargetDto>,
}

impl Participant {
    /// Create the participant of `me`; the gate starts open and the leader link up.
    #[must_use]
    pub fn new(me: PeerRef, policies: Policies) -> Self {
        Self {
            me,
            policies,
            gate: watch::channel(GateState::Open).0,
            current: None,
            leader_up: true,
            signals: HashMap::new(),
            pending_target: None,
        }
    }

    /// Take over the rules of the leader, when this instance is set up to follow them.
    pub fn adopt_rules(&mut self, leader: &CoordPolicies) {
        if !self.policies.leader_rules {
            return;
        }
        self.policies.max_wait = Duration::from_secs(leader.max_wait_s.into());
        self.policies.on_leader_lost = leader.on_leader_lost.into();
        self.policies.follow_target = leader.follow_target;
        self.policies.follow_group_sequence = leader.follow_group_sequence;
    }

    /// React to a phase event of the leader. `exposing_until` is the end of the exposure in
    /// progress, if any.
    pub fn on_phase(
        &mut self,
        now: Now,
        ev: &CoordPhaseEvent,
        exposing_until: Option<Timestamp>,
    ) -> Vec<ParticipantAction> {
        match ev.phase {
            CoordPhase::Preparing => self.prepare(now, ev, exposing_until),
            CoordPhase::Released | CoordPhase::Failed | CoordPhase::Cancelled => self.release(ev),
            _ => Vec::new(),
        }
    }

    fn prepare(
        &mut self,
        now: Now,
        ev: &CoordPhaseEvent,
        exposing_until: Option<Timestamp>,
    ) -> Vec<ParticipantAction> {
        self.current = Some(InFlight { id: ev.id });
        let mut actions = Vec::new();
        if ev.kind == CoordKind::SafetyUnsafe {
            actions.push(ParticipantAction::StopSequence { abort: false });
        }
        let Some(until) = exposing_until else {
            self.set_gate(GateState::Closed { request: ev.id });
            actions.push(ack(ev.id));
            return actions;
        };
        let remaining_ms = until.0.as_millisecond() - now.wall.as_millisecond();
        let max_wait_ms = i64::try_from(self.policies.max_wait.as_millis()).unwrap_or(i64::MAX);
        let abort_running = ev.kind.priority() || remaining_ms > max_wait_ms;
        self.set_gate(GateState::Closing {
            request: ev.id,
            kind: ev.kind,
            abort_running,
        });
        if abort_running {
            actions.push(ParticipantAction::AbortExposure);
        }
        actions
    }

    fn release(&mut self, ev: &CoordPhaseEvent) -> Vec<ParticipantAction> {
        if self.current.is_none_or(|c| c.id != ev.id) {
            return Vec::new();
        }
        self.current = None;
        if self.leader_up {
            self.set_gate(GateState::Open);
        }
        let adopts = matches!(ev.kind, CoordKind::TargetChange | CoordKind::Centering);
        match self.pending_target.take() {
            Some(target) if adopts && self.policies.follow_target => {
                vec![ParticipantAction::AdoptTarget(target)]
            }
            other => {
                self.pending_target = other;
                Vec::new()
            }
        }
    }

    /// React to a notification. Signals (`custom`) are latched; `followTarget` and
    /// `followGroupSequence` produce actions. Notifications sent by this instance are ignored.
    ///
    /// A `custom` payload is `{ "name": <string>, "data": <any> }`; the latched value is `data`
    /// (or `null`).
    pub fn on_notification(
        &mut self,
        _now: Now,
        ev: &CoordNotificationEvent,
    ) -> Vec<ParticipantAction> {
        if ev.from.id == self.me.id {
            return Vec::new();
        }
        match ev.kind {
            CoordKind::Custom => {
                if let Some(name) = ev.payload.get("name").and_then(Value::as_str) {
                    let data = ev.payload.get("data").cloned().unwrap_or(Value::Null);
                    self.signals.insert(name.to_owned(), data);
                }
                Vec::new()
            }
            CoordKind::TargetChanged if self.policies.follow_target => {
                let Ok(target) = serde_json::from_value::<SharedTargetDto>(ev.payload.clone())
                else {
                    return Vec::new();
                };
                if self.current.is_some() {
                    self.pending_target = Some(target);
                    Vec::new()
                } else {
                    vec![ParticipantAction::AdoptTarget(target)]
                }
            }
            CoordKind::SequenceStart if self.policies.follow_group_sequence => {
                vec![ParticipantAction::StartSequence]
            }
            CoordKind::SequenceStop if self.policies.follow_group_sequence => {
                vec![ParticipantAction::StopSequence { abort: false }]
            }
            CoordKind::SequenceAbort if self.policies.follow_group_sequence => {
                vec![ParticipantAction::StopSequence { abort: true }]
            }
            _ => Vec::new(),
        }
    }

    /// The sequence reached the gate (the exposure ended or was aborted): ack a pending barrier.
    pub fn at_boundary(&mut self, _now: Now) -> Vec<ParticipantAction> {
        let GateState::Closing { request, .. } = *self.gate.borrow() else {
            return Vec::new();
        };
        self.set_gate(GateState::Closed { request });
        vec![ack(request)]
    }

    /// The link to the leader changed, or the leader restarted (`session_changed`).
    pub fn leader_link(
        &mut self,
        _now: Now,
        link: PeerLink,
        session_changed: bool,
    ) -> Vec<ParticipantAction> {
        if session_changed {
            self.current = None;
            self.pending_target = None;
            if self.leader_up {
                self.set_gate(GateState::Open);
            }
        }
        let up = link == PeerLink::Up;
        if up == self.leader_up {
            return Vec::new();
        }
        self.leader_up = up;
        if up {
            if matches!(*self.gate.borrow(), GateState::LeaderLost(_)) {
                self.set_gate(GateState::Open);
            }
            return Vec::new();
        }
        self.current = None;
        match self.policies.on_leader_lost {
            OnLeaderLost::Continue => {
                self.set_gate(GateState::Open);
                Vec::new()
            }
            OnLeaderLost::Pause => {
                self.set_gate(GateState::LeaderLost(OnLeaderLost::Pause));
                Vec::new()
            }
            OnLeaderLost::Abort => {
                self.set_gate(GateState::LeaderLost(OnLeaderLost::Abort));
                vec![ParticipantAction::StopSequence { abort: true }]
            }
        }
    }

    /// A receiver for the gate state.
    #[must_use]
    pub fn gate(&self) -> watch::Receiver<GateState> {
        self.gate.subscribe()
    }

    /// Whether the leader link is up (dithers are possible).
    #[must_use]
    pub fn dither_available(&self) -> bool {
        self.leader_up
    }

    /// Consume a latched signal of that name.
    pub fn take_signal(&mut self, name: &str) -> Option<Value> {
        self.signals.remove(name)
    }

    fn set_gate(&self, state: GateState) {
        self.gate.send_replace(state);
    }
}

fn ack(id: Uuid) -> ParticipantAction {
    ParticipantAction::Ack {
        id,
        ack: CoordAckBody {
            state: AckDecision::Ready,
            detail: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{PeerRole, PeersConfig};
    use ferrosky_proto::InstanceRole;
    use ferrosky_proto::coord::CoordInstanceRef;
    use serde_json::json;
    use std::time::Duration;
    use tokio::time::Instant;

    fn now() -> Now {
        Now {
            mono: Instant::now(),
            wall: jiff::Timestamp::from_second(1_800_000_000).expect("timestamp"),
        }
    }

    fn me() -> PeerRef {
        PeerRef {
            instance: "rig-b".into(),
            id: Uuid::from_u128(2),
            role: InstanceRole::Follower,
        }
    }

    fn participant(edit: impl FnOnce(&mut PeersConfig)) -> Participant {
        let mut config = PeersConfig {
            group: "duo".into(),
            role: PeerRole::Follower,
            leader: Some("http://127.0.0.1:7421".into()),
            token: Some("t".into()),
            ..PeersConfig::default()
        };
        edit(&mut config);
        Participant::new(me(), config.validate("rig-b").expect("policies"))
    }

    fn event(id: u128, kind: CoordKind, phase: CoordPhase) -> CoordPhaseEvent {
        CoordPhaseEvent {
            id: Uuid::from_u128(id),
            kind,
            phase,
            peers: Vec::new(),
        }
    }

    fn until(n: Now, secs: u64) -> Timestamp {
        Timestamp(n.wall.checked_add(Duration::from_secs(secs)).expect("add"))
    }

    fn gate(p: &Participant) -> GateState {
        *p.gate().borrow()
    }

    fn rig_a() -> CoordInstanceRef {
        CoordInstanceRef {
            instance: "rig-a".into(),
            id: Uuid::from_u128(1),
        }
    }

    #[test]
    fn short_remaining_waits_then_acks() {
        let mut p = participant(|_| {});
        let n = now();
        let ev = event(7, CoordKind::Dither, CoordPhase::Preparing);
        assert!(p.on_phase(n, &ev, Some(until(n, 30))).is_empty());
        assert!(matches!(
            gate(&p),
            GateState::Closing {
                abort_running: false,
                ..
            }
        ));
        let actions = p.at_boundary(n);
        assert_eq!(actions, vec![ack(Uuid::from_u128(7))]);
        assert_eq!(
            gate(&p),
            GateState::Closed {
                request: Uuid::from_u128(7)
            }
        );
        assert!(p.at_boundary(n).is_empty());
    }

    #[test]
    fn long_remaining_aborts_then_acks() {
        let mut p = participant(|_| {});
        let n = now();
        let ev = event(7, CoordKind::Dither, CoordPhase::Preparing);
        let actions = p.on_phase(n, &ev, Some(until(n, 61)));
        assert_eq!(actions, vec![ParticipantAction::AbortExposure]);
        assert!(matches!(
            gate(&p),
            GateState::Closing {
                abort_running: true,
                ..
            }
        ));
        assert_eq!(p.at_boundary(n), vec![ack(Uuid::from_u128(7))]);
    }

    #[test]
    fn idle_instance_acks_immediately() {
        let mut p = participant(|_| {});
        let ev = event(3, CoordKind::MeridianFlip, CoordPhase::Preparing);
        let actions = p.on_phase(now(), &ev, None);
        assert_eq!(actions, vec![ack(Uuid::from_u128(3))]);
        assert_eq!(
            gate(&p),
            GateState::Closed {
                request: Uuid::from_u128(3)
            }
        );
    }

    #[test]
    fn priority_kind_aborts_at_once() {
        let mut p = participant(|_| {});
        let n = now();
        let ev = event(9, CoordKind::Park, CoordPhase::Preparing);
        // only 5 s remain, but a priority kind never waits
        let actions = p.on_phase(n, &ev, Some(until(n, 5)));
        assert_eq!(actions, vec![ParticipantAction::AbortExposure]);
        let ev = event(10, CoordKind::SafetyUnsafe, CoordPhase::Preparing);
        let actions = p.on_phase(n, &ev, Some(until(n, 5)));
        assert_eq!(
            actions,
            vec![
                ParticipantAction::StopSequence { abort: false },
                ParticipantAction::AbortExposure
            ]
        );
    }

    #[test]
    fn gate_reopens_on_release() {
        let mut p = participant(|_| {});
        let ev = event(3, CoordKind::Dither, CoordPhase::Preparing);
        p.on_phase(now(), &ev, None);
        // a stale release of another request changes nothing
        p.on_phase(
            now(),
            &event(4, CoordKind::Dither, CoordPhase::Released),
            None,
        );
        assert!(matches!(gate(&p), GateState::Closed { .. }));
        p.on_phase(
            now(),
            &event(3, CoordKind::Dither, CoordPhase::Released),
            None,
        );
        assert_eq!(gate(&p), GateState::Open);
    }

    #[test]
    fn leader_lost_continue_keeps_imaging_without_dither() {
        let mut p = participant(|_| {});
        assert!(p.dither_available());
        assert!(p.leader_link(now(), PeerLink::Lost, false).is_empty());
        assert_eq!(gate(&p), GateState::Open);
        assert!(!p.dither_available());
        p.leader_link(now(), PeerLink::Up, false);
        assert!(p.dither_available());
    }

    #[test]
    fn leader_lost_pause_closes_the_gate() {
        let mut p = participant(|cfg| cfg.on_leader_lost = OnLeaderLost::Pause);
        let mut rx = p.gate();
        assert!(p.leader_link(now(), PeerLink::Lost, false).is_empty());
        assert!(rx.has_changed().expect("sender alive"));
        assert_eq!(
            *rx.borrow_and_update(),
            GateState::LeaderLost(OnLeaderLost::Pause)
        );
        p.leader_link(now(), PeerLink::Up, false);
        assert_eq!(gate(&p), GateState::Open);
    }

    #[test]
    fn leader_lost_abort_stops_the_sequence() {
        let mut p = participant(|cfg| cfg.on_leader_lost = OnLeaderLost::Abort);
        let actions = p.leader_link(now(), PeerLink::Lost, false);
        assert_eq!(
            actions,
            vec![ParticipantAction::StopSequence { abort: true }]
        );
        assert_eq!(gate(&p), GateState::LeaderLost(OnLeaderLost::Abort));
        // a repeated report does not stop it twice
        assert!(p.leader_link(now(), PeerLink::Lost, false).is_empty());
    }

    #[test]
    fn leader_restart_cancels_in_flight_state() {
        let mut p = participant(|_| {});
        p.on_phase(
            now(),
            &event(3, CoordKind::Dither, CoordPhase::Preparing),
            None,
        );
        assert!(matches!(gate(&p), GateState::Closed { .. }));
        assert!(p.leader_link(now(), PeerLink::Up, true).is_empty());
        assert_eq!(gate(&p), GateState::Open);
        // the old request's release is now irrelevant
        assert!(
            p.on_phase(
                now(),
                &event(3, CoordKind::Dither, CoordPhase::Released),
                None
            )
            .is_empty()
        );
    }

    #[test]
    fn signals_are_latched_and_consumed_once() {
        let mut p = participant(|_| {});
        let ev = CoordNotificationEvent {
            kind: CoordKind::Custom,
            from: rig_a(),
            payload: json!({"name": "flats-done", "data": {"n": 5}}),
        };
        assert!(p.on_notification(now(), &ev).is_empty());
        assert_eq!(p.take_signal("other"), None);
        assert_eq!(p.take_signal("flats-done"), Some(json!({"n": 5})));
        assert_eq!(p.take_signal("flats-done"), None);
    }

    #[test]
    fn the_rules_of_the_leader_apply_only_when_asked_for() {
        for (asked, wait) in [(true, 300), (false, 60)] {
            let mut p = participant(|cfg| cfg.leader_rules = asked);
            let mut rules = p.policies.to_dto();
            rules.max_wait_s = 300;
            rules.on_leader_lost = ferrosky_proto::coord::OnLeaderLostDto::Abort;
            p.adopt_rules(&rules);
            assert_eq!(p.policies.max_wait, Duration::from_secs(wait));
            assert_eq!(p.policies.on_leader_lost == OnLeaderLost::Abort, asked);
        }
    }

    #[test]
    fn follow_target_adopts_on_release() {
        let mut p = participant(|cfg| cfg.follow_target = true);
        let target = SharedTargetDto {
            name: Some("M31".into()),
            ra_deg: 10.68,
            dec_deg: 41.27,
            position_angle_deg: None,
            request_id: Uuid::from_u128(5),
        };
        let note = CoordNotificationEvent {
            kind: CoordKind::TargetChanged,
            from: rig_a(),
            payload: serde_json::to_value(&target).expect("json"),
        };
        p.on_phase(
            now(),
            &event(5, CoordKind::TargetChange, CoordPhase::Preparing),
            None,
        );
        assert!(p.on_notification(now(), &note).is_empty());
        let actions = p.on_phase(
            now(),
            &event(5, CoordKind::TargetChange, CoordPhase::Released),
            None,
        );
        assert_eq!(
            actions,
            vec![ParticipantAction::AdoptTarget(target.clone())]
        );
        // outside a barrier the target is adopted at once
        assert_eq!(
            p.on_notification(now(), &note),
            vec![ParticipantAction::AdoptTarget(target)]
        );
        // without the policy nothing happens
        let mut off = participant(|_| {});
        assert!(off.on_notification(now(), &note).is_empty());
    }

    #[test]
    fn group_sequence_notifications_follow_the_policy() {
        let mut p = participant(|cfg| cfg.follow_group_sequence = true);
        let start = CoordNotificationEvent {
            kind: CoordKind::SequenceStart,
            from: rig_a(),
            payload: Value::Null,
        };
        assert_eq!(
            p.on_notification(now(), &start),
            vec![ParticipantAction::StartSequence]
        );
        let abort = CoordNotificationEvent {
            kind: CoordKind::SequenceAbort,
            ..start
        };
        assert_eq!(
            p.on_notification(now(), &abort),
            vec![ParticipantAction::StopSequence { abort: true }]
        );
        let mut off = participant(|_| {});
        assert!(off.on_notification(now(), &abort).is_empty());
    }
}
