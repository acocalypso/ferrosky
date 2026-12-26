// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Engine tests with a fake clock and no network.

use super::{CoordError, Engine, Now, Output, PeerRef};
use crate::config::{PeerRole, PeersConfig, Policies};
use ferrosky_proto::InstanceRole;
use ferrosky_proto::coord::{
    AckDecision, CoordAckBody, CoordKind, CoordPhase, CoordRequestBody, CoordScope, HoldBody,
    HoldState, PeerAckState,
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

struct Clock {
    mono: Instant,
    wall: jiff::Timestamp,
}

impl Clock {
    fn new() -> Self {
        Self {
            mono: Instant::now(),
            wall: jiff::Timestamp::from_second(1_800_000_000).expect("timestamp"),
        }
    }
    fn now(&self) -> Now {
        Now {
            mono: self.mono,
            wall: self.wall,
        }
    }
    fn advance(&mut self, secs: u64) -> Now {
        self.mono += Duration::from_secs(secs);
        self.wall = self
            .wall
            .checked_add(Duration::from_secs(secs))
            .expect("add");
        self.now()
    }
}

fn peer(name: &str, n: u128, role: InstanceRole) -> PeerRef {
    PeerRef {
        instance: name.into(),
        id: Uuid::from_u128(n),
        role,
    }
}

fn leader() -> PeerRef {
    peer("rig-a", 1, InstanceRole::Leader)
}
fn follower() -> PeerRef {
    peer("rig-b", 2, InstanceRole::Follower)
}
fn follower2() -> PeerRef {
    peer("rig-c", 3, InstanceRole::Follower)
}

fn policies(edit: impl FnOnce(&mut PeersConfig)) -> Policies {
    let mut config = PeersConfig {
        group: "duo".into(),
        role: PeerRole::Leader,
        ..PeersConfig::default()
    };
    edit(&mut config);
    config.validate("rig-a").expect("policies")
}

/// An engine with the given followers seen.
fn engine(followers: &[PeerRef], edit: impl FnOnce(&mut PeersConfig)) -> (Engine, Clock) {
    let clock = Clock::new();
    let mut engine = Engine::new(leader(), "duo".into(), policies(edit));
    for f in followers {
        engine.peer_seen(clock.now(), f.clone());
    }
    engine.drain();
    (engine, clock)
}

fn body(kind: CoordKind) -> CoordRequestBody {
    CoordRequestBody {
        id: None,
        kind,
        params: Value::Null,
        scope: CoordScope::Group,
        reason: None,
    }
}

fn ready() -> CoordAckBody {
    CoordAckBody {
        state: AckDecision::Ready,
        detail: None,
    }
}

fn phases(outputs: &[Output]) -> Vec<CoordPhase> {
    outputs
        .iter()
        .filter_map(|o| match o {
            Output::Phase(ev) => Some(ev.phase),
            _ => None,
        })
        .collect()
}

fn executes(outputs: &[Output]) -> usize {
    outputs
        .iter()
        .filter(|o| matches!(o, Output::Execute { .. }))
        .count()
}

fn peer_state(engine: &Engine, id: Uuid, instance: &str) -> PeerAckState {
    engine
        .request(id)
        .expect("request")
        .peers
        .iter()
        .find(|p| p.instance == instance)
        .expect("peer")
        .state
}

#[test]
fn phases_run_in_order_and_always_release() {
    let (mut e, mut c) = engine(&[follower()], |_| {});
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    let mut seen = phases(&e.drain());
    assert_eq!(seen, vec![CoordPhase::Preparing]);
    e.ack(c.now(), &follower(), dto.id, ready()).expect("ack");
    let out = e.drain();
    assert_eq!(executes(&out), 1);
    seen = phases(&out);
    assert_eq!(seen, vec![CoordPhase::Ready, CoordPhase::Executing]);
    e.executed(c.now(), dto.id, Ok(json!({"ok": true})));
    let out = e.drain();
    assert_eq!(phases(&out), vec![CoordPhase::Settling]);
    assert!(out.iter().any(|o| matches!(o, Output::Settle { .. })));
    let now = c.advance(2);
    e.settled(now, dto.id, Ok(()));
    let out = e.drain();
    // peers get `released` first, then the request itself ends released
    assert_eq!(phases(&out), vec![CoordPhase::Released]);
    let finished = e.request(dto.id).expect("request");
    assert_eq!(finished.phase, CoordPhase::Released);
    assert!(finished.executing_at.is_some() && finished.released_at.is_some());
    assert_eq!(finished.result, Some(json!({"ok": true})));
    assert!(e.snapshot().active.is_none());
    assert_eq!(e.history(10).len(), 1);
}

#[test]
fn executing_waits_for_every_peer() {
    let (mut e, c) = engine(&[follower(), follower2()], |_| {});
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    // leader initiated: itself ready, both followers pending
    assert_eq!(peer_state(&e, dto.id, "rig-a"), PeerAckState::Ready);
    e.drain();
    e.ack(c.now(), &follower(), dto.id, ready()).expect("ack");
    assert_eq!(executes(&e.drain()), 0);
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Preparing);
    e.ack(c.now(), &follower2(), dto.id, ready()).expect("ack");
    assert_eq!(executes(&e.drain()), 1);
}

#[test]
fn follower_initiator_needs_the_leader_to_ack() {
    let (mut e, c) = engine(&[follower()], |_| {});
    let dto = e
        .submit(c.now(), &follower(), body(CoordKind::Dither))
        .expect("submit");
    assert_eq!(peer_state(&e, dto.id, "rig-b"), PeerAckState::Ready);
    assert_eq!(peer_state(&e, dto.id, "rig-a"), PeerAckState::Pending);
    e.drain();
    e.ack(c.now(), &leader(), dto.id, ready()).expect("ack");
    assert_eq!(executes(&e.drain()), 1);
}

#[test]
fn prepare_timeout_marks_non_acking_peer_late() {
    let (mut e, mut c) = engine(&[follower()], |cfg| cfg.max_wait_s = 10);
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    e.drain();
    // prepare timeout is max_wait + 30 = 40 s
    assert_eq!(
        e.next_deadline().expect("deadline"),
        c.now().mono + Duration::from_secs(40)
    );
    let now = c.advance(39);
    e.tick(now);
    assert_eq!(executes(&e.drain()), 0);
    let now = c.advance(1);
    e.tick(now);
    assert_eq!(executes(&e.drain()), 1);
    assert_eq!(peer_state(&e, dto.id, "rig-b"), PeerAckState::Late);
    // a late ack does not change the verdict
    e.ack(c.now(), &follower(), dto.id, ready()).expect("ack");
    assert_eq!(peer_state(&e, dto.id, "rig-b"), PeerAckState::Late);
}

#[test]
fn declined_peer_does_not_block() {
    let (mut e, c) = engine(&[follower()], |_| {});
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    e.drain();
    let declined = CoordAckBody {
        state: AckDecision::Declined,
        detail: Some("autofocus".into()),
    };
    e.ack(c.now(), &follower(), dto.id, declined).expect("ack");
    assert_eq!(executes(&e.drain()), 1);
    let peers = e.request(dto.id).expect("r").peers;
    let b = peers.iter().find(|p| p.instance == "rig-b").expect("peer");
    assert_eq!(b.state, PeerAckState::Declined);
    assert_eq!(b.detail.as_deref(), Some("autofocus"));
}

#[test]
fn settle_timeout_still_releases() {
    let (mut e, mut c) = engine(&[], |cfg| cfg.settle_timeout_s = 20);
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    e.executed(c.now(), dto.id, Ok(Value::Null));
    e.drain();
    let now = c.advance(19);
    e.tick(now);
    assert!(e.drain().is_empty());
    let now = c.advance(1);
    e.tick(now);
    assert_eq!(phases(&e.drain()), vec![CoordPhase::Released]);
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Released);
}

#[test]
fn executing_watchdog_fails_a_stuck_barrier() {
    let (mut e, mut c) = engine(&[], |_| {});
    e.set_execute_timeout(Duration::from_secs(30));
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Executing);
    assert!(e.next_deadline().is_some());
    e.drain();
    let now = c.advance(29);
    e.tick(now);
    assert!(e.drain().is_empty());
    let now = c.advance(1);
    e.tick(now);
    assert_eq!(phases(&e.drain()), vec![CoordPhase::Released]);
    let finished = e.request(dto.id).expect("r");
    assert_eq!(finished.phase, CoordPhase::Failed);
    assert_eq!(finished.error.as_deref(), Some("execution timed out"));
    // A late report from the action changes nothing.
    e.executed(c.now(), dto.id, Ok(Value::Null));
    assert!(e.drain().is_empty());
}

#[test]
fn executor_failure_releases_and_fails() {
    let (mut e, c) = engine(&[follower()], |_| {});
    let dto = e
        .submit(c.now(), &follower(), body(CoordKind::Dither))
        .expect("submit");
    e.ack(c.now(), &leader(), dto.id, ready()).expect("ack");
    e.drain();
    e.executed(c.now(), dto.id, Err("guider offline".into()));
    let out = e.drain();
    assert_eq!(phases(&out), vec![CoordPhase::Released]);
    let finished = e.request(dto.id).expect("r");
    assert_eq!(finished.phase, CoordPhase::Failed);
    assert_eq!(finished.error.as_deref(), Some("guider offline"));
    assert!(e.snapshot().active.is_none());
}

#[test]
fn duplicate_id_returns_the_existing_request() {
    let (mut e, c) = engine(&[follower()], |_| {});
    let id = Uuid::from_u128(42);
    let mut b = body(CoordKind::MeridianFlip);
    b.id = Some(id);
    let first = e.submit(c.now(), &leader(), b.clone()).expect("submit");
    e.drain();
    let second = e.submit(c.now(), &leader(), b).expect("submit");
    assert_eq!(first.id, id);
    assert_eq!(second.id, id);
    assert!(e.drain().is_empty());
    assert!(e.snapshot().queued.is_empty());
}

#[test]
fn dithers_within_coalesce_window_merge() {
    let (mut e, mut c) = engine(&[follower()], |_| {});
    let first = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    // merges into the active barrier, also when requested by the follower
    let second = e
        .submit(c.now(), &follower(), body(CoordKind::Dither))
        .expect("submit");
    assert_eq!(second.id, first.id);
    assert_eq!(second.merged_with.len(), 1);
    let merged_id = second.merged_with[0];
    assert_eq!(e.request(merged_id).expect("by merged id").id, first.id);
    e.ack(c.now(), &follower(), first.id, ready()).expect("ack");
    e.executed(c.now(), first.id, Ok(Value::Null));
    e.settled(c.now(), first.id, Ok(()));
    e.drain();
    // finished 2 s later: still inside the 5 s window of its creation
    let now = c.advance(2);
    let third = e
        .submit(now, &leader(), body(CoordKind::Dither))
        .expect("submit");
    assert_eq!(third.id, first.id);
    assert_eq!(third.merged_with.len(), 2);
    assert!(e.snapshot().active.is_none() && e.snapshot().queued.is_empty());
}

#[test]
fn dither_after_coalesce_window_is_new() {
    let (mut e, mut c) = engine(&[], |_| {});
    let first = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    e.executed(c.now(), first.id, Ok(Value::Null));
    e.settled(c.now(), first.id, Ok(()));
    let now = c.advance(5);
    let second = e
        .submit(now, &leader(), body(CoordKind::Dither))
        .expect("submit");
    assert_ne!(second.id, first.id);
    assert_eq!(
        e.request(second.id).expect("r").phase,
        CoordPhase::Executing
    );
}

#[test]
fn barriers_queue_fifo() {
    let (mut e, c) = engine(&[], |_| {});
    let a = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("a");
    let b = e
        .submit(c.now(), &leader(), body(CoordKind::MeridianFlip))
        .expect("b");
    let d = e
        .submit(c.now(), &leader(), body(CoordKind::Centering))
        .expect("d");
    let snap = e.snapshot();
    assert_eq!(snap.active.expect("active").id, a.id);
    assert_eq!(
        snap.queued.iter().map(|r| r.id).collect::<Vec<_>>(),
        vec![b.id, d.id]
    );
    assert_eq!(snap.queued[0].phase, CoordPhase::Requested);
    e.executed(c.now(), a.id, Ok(Value::Null));
    e.settled(c.now(), a.id, Ok(()));
    let snap = e.snapshot();
    assert_eq!(snap.active.expect("active").id, b.id);
    assert_eq!(snap.queued.len(), 1);
    e.executed(c.now(), b.id, Ok(Value::Null));
    e.settled(c.now(), b.id, Ok(()));
    assert_eq!(e.snapshot().active.expect("active").id, d.id);
}

#[test]
fn safety_unsafe_preempts_an_active_dither() {
    let (mut e, c) = engine(&[follower()], |_| {});
    let dither = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("dither");
    let flip = e
        .submit(c.now(), &leader(), body(CoordKind::MeridianFlip))
        .expect("flip");
    e.drain();
    let unsafe_ = e
        .submit(c.now(), &follower(), body(CoordKind::SafetyUnsafe))
        .expect("unsafe");
    let out = e.drain();
    // dither released and cancelled, then the priority barrier is announced
    assert_eq!(
        phases(&out),
        vec![CoordPhase::Released, CoordPhase::Preparing]
    );
    assert_eq!(
        e.request(dither.id).expect("r").phase,
        CoordPhase::Cancelled
    );
    let snap = e.snapshot();
    assert_eq!(snap.active.expect("active").id, unsafe_.id);
    assert_eq!(snap.queued[0].id, flip.id);
    // fixed 5 s prepare timeout
    assert_eq!(
        e.next_deadline().expect("d"),
        c.now().mono + Duration::from_secs(5)
    );
}

#[test]
fn priority_requests_queue_before_normal_ones() {
    let (mut e, c) = engine(&[], |_| {});
    let _a = e
        .submit(c.now(), &leader(), body(CoordKind::Park))
        .expect("park");
    let b = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("dither");
    let p = e
        .submit(c.now(), &leader(), body(CoordKind::SafetyUnsafe))
        .expect("unsafe");
    let queued: Vec<_> = e.snapshot().queued.iter().map(|r| r.id).collect();
    assert_eq!(queued, vec![p.id, b.id]);
}

#[test]
fn follower_cannot_move_mount_without_permission() {
    let (mut e, c) = engine(&[follower()], |_| {});
    for kind in [
        CoordKind::Centering,
        CoordKind::TargetChange,
        CoordKind::MeridianFlip,
        CoordKind::Park,
    ] {
        let err = e
            .submit(c.now(), &follower(), body(kind))
            .expect_err("denied");
        assert!(matches!(err, CoordError::NotPermitted(k) if k == kind));
    }
    e.submit(c.now(), &follower(), body(CoordKind::Dither))
        .expect("dither");
    let (mut e, c) = engine(&[follower()], |cfg| cfg.follower_may_move_mount = true);
    e.submit(c.now(), &follower(), body(CoordKind::Centering))
        .expect("allowed");
}

#[test]
fn unknown_kind_is_rejected() {
    let (mut e, c) = engine(&[], |_| {});
    for kind in [CoordKind::Hold, CoordKind::Custom, CoordKind::GuidingLost] {
        let err = e
            .submit(c.now(), &leader(), body(kind))
            .expect_err("not a barrier");
        assert!(matches!(err, CoordError::UnknownKind(_)));
    }
    let err = e
        .notify(c.now(), &leader(), CoordKind::Dither, Value::Null)
        .expect_err("not a notification");
    assert!(matches!(err, CoordError::UnknownKind(_)));
    let mut no_group = Engine::new(leader(), String::new(), policies(|_| {}));
    let err = no_group
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect_err("no group");
    assert!(matches!(err, CoordError::NoGroup));
    let mut not_leader = Engine::new(follower(), "duo".into(), policies(|_| {}));
    let err = not_leader
        .submit(c.now(), &follower(), body(CoordKind::Dither))
        .expect_err("follower");
    assert!(matches!(err, CoordError::NotLeader));
}

#[test]
fn lost_peer_is_dropped_from_a_pending_barrier() {
    let (mut e, c) = engine(&[follower()], |_| {});
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    e.drain();
    e.peer_lost(c.now(), "rig-b");
    let out = e.drain();
    assert_eq!(peer_state(&e, dto.id, "rig-b"), PeerAckState::Dropped);
    assert_eq!(executes(&out), 1);
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Peer(ev) if ev.instance == "rig-b"))
    );
    // a barrier created afterwards does not wait for the lost peer
    e.executed(c.now(), dto.id, Ok(Value::Null));
    e.settled(c.now(), dto.id, Ok(()));
    let next = e
        .submit(c.now(), &leader(), body(CoordKind::MeridianFlip))
        .expect("next");
    assert_eq!(e.request(next.id).expect("r").peers.len(), 1);
}

#[test]
fn cancel_releases_every_peer() {
    let (mut e, c) = engine(&[follower(), follower2()], |_| {});
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    let queued = e
        .submit(c.now(), &leader(), body(CoordKind::MeridianFlip))
        .expect("queued");
    e.drain();
    let cancelled = e.cancel(c.now(), dto.id).expect("cancel");
    assert_eq!(cancelled.phase, CoordPhase::Cancelled);
    let out = e.drain();
    let released: Vec<_> = out
        .iter()
        .filter_map(|o| match o {
            Output::Phase(ev) if ev.phase == CoordPhase::Released => Some(ev.peers.len()),
            _ => None,
        })
        .collect();
    assert_eq!(released, vec![3]);
    // the queued request moved up
    assert_eq!(e.snapshot().active.expect("active").id, queued.id);
    e.cancel(c.now(), queued.id).expect("cancel queued");
    assert!(e.snapshot().active.is_none());
    assert!(matches!(
        e.cancel(c.now(), Uuid::from_u128(999)),
        Err(CoordError::RequestNotFound(_))
    ));
}

#[test]
fn hold_defers_a_dither_until_released() {
    let (mut e, c) = engine(&[], |_| {});
    let hold = e
        .create_hold(
            c.now(),
            &follower(),
            HoldBody {
                reason: "autofocus".into(),
                ttl_s: 60,
            },
        )
        .expect("hold");
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Requested);
    assert_eq!(e.snapshot().holds.len(), 1);
    e.drain();
    e.release_hold(c.now(), hold.id).expect("release");
    let out = e.drain();
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Hold(ev) if ev.state == HoldState::Released))
    );
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Executing);
    assert!(matches!(
        e.release_hold(c.now(), hold.id),
        Err(CoordError::HoldNotFound(_))
    ));
}

#[test]
fn hold_expires_after_ttl() {
    let (mut e, mut c) = engine(&[], |_| {});
    e.create_hold(
        c.now(),
        &follower(),
        HoldBody {
            reason: "flats".into(),
            ttl_s: 30,
        },
    )
    .expect("hold");
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    e.drain();
    assert_eq!(
        e.next_deadline().expect("d"),
        c.now().mono + Duration::from_secs(30)
    );
    let now = c.advance(29);
    e.tick(now);
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Requested);
    let now = c.advance(1);
    e.tick(now);
    let out = e.drain();
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Hold(ev) if ev.state == HoldState::Expired))
    );
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Executing);
    assert!(e.snapshot().holds.is_empty());
}

#[test]
fn ttl_over_600_is_rejected() {
    let (mut e, c) = engine(&[], |_| {});
    for ttl_s in [0, 601] {
        let err = e
            .create_hold(
                c.now(),
                &follower(),
                HoldBody {
                    reason: "x".into(),
                    ttl_s,
                },
            )
            .expect_err("ttl");
        assert!(matches!(err, CoordError::HoldTtl(t) if t == ttl_s));
    }
    e.create_hold(
        c.now(),
        &follower(),
        HoldBody {
            reason: "x".into(),
            ttl_s: 600,
        },
    )
    .expect("max");
    e.create_hold(
        c.now(),
        &follower(),
        HoldBody {
            reason: "x".into(),
            ttl_s: 1,
        },
    )
    .expect("min");
}

#[test]
fn lost_peer_releases_its_holds() {
    let (mut e, c) = engine(&[follower()], |_| {});
    e.create_hold(
        c.now(),
        &follower(),
        HoldBody {
            reason: "af".into(),
            ttl_s: 300,
        },
    )
    .expect("hold");
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::Dither))
        .expect("submit");
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Requested);
    e.drain();
    e.peer_lost(c.now(), "rig-b");
    let out = e.drain();
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Hold(ev) if ev.state == HoldState::Released))
    );
    assert!(e.snapshot().holds.is_empty());
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Executing);
}

#[test]
fn safety_unsafe_ignores_holds() {
    let (mut e, c) = engine(&[], |_| {});
    e.create_hold(
        c.now(),
        &follower(),
        HoldBody {
            reason: "af".into(),
            ttl_s: 300,
        },
    )
    .expect("hold");
    let dto = e
        .submit(c.now(), &leader(), body(CoordKind::SafetyUnsafe))
        .expect("submit");
    assert_eq!(e.request(dto.id).expect("r").phase, CoordPhase::Executing);
    let park = e
        .submit(c.now(), &leader(), body(CoordKind::Park))
        .expect("park");
    assert_eq!(e.request(park.id).expect("r").phase, CoordPhase::Requested);
    e.executed(c.now(), dto.id, Ok(Value::Null));
    e.settled(c.now(), dto.id, Ok(()));
    assert_eq!(e.request(park.id).expect("r").phase, CoordPhase::Executing);
}

#[test]
fn notifications_reach_every_peer() {
    let (mut e, c) = engine(&[follower(), follower2()], |_| {});
    e.notify(
        c.now(),
        &leader(),
        CoordKind::GuidingLost,
        json!({"rms": 3.2}),
    )
    .expect("notify");
    let out = e.drain();
    assert_eq!(out.len(), 1);
    match &out[0] {
        Output::Notification(ev) => {
            assert_eq!(ev.kind, CoordKind::GuidingLost);
            assert_eq!(ev.from.instance, "rig-a");
            assert_eq!(ev.payload["rms"], 3.2);
        }
        other => panic!("unexpected output {other:?}"),
    }
}
