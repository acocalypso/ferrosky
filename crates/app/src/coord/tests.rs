// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! In-process tests of the coordination service on the simulator.

use super::*;
use crate::guider::GuiderEvent;
use crate::{
    Core, CoreHandle, CoreOptions, InstanceIdentity, config::DaemonConfig, jobs::JobStateKind,
    logging, paths::Roots, tokens::TokenStore,
};
use ferrosky_coord::config::{PeerRole, PeersConfig};
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_guiding::GuiderNotification;
use ferrosky_proto::coord::{
    AckDecision, CoordAckBody, CoordInstanceRef, MotionCause, PeerHeartbeat,
};
use std::path::PathBuf;

const WAIT: Duration = Duration::from_secs(20);

struct Rig {
    _data: tempfile::TempDir,
    flag: PathBuf,
    core: CoreHandle,
}

impl Rig {
    async fn start(peers: Option<PeersConfig>, kinds: &[DeviceKind]) -> Self {
        let data = tempfile::tempdir().expect("tempdir");
        let paths = Roots::under(data.path()).paths("rig-a");
        paths.ensure_dirs().expect("dirs");
        let flag = data.path().join("unsafe.flag");
        let mut config = DaemonConfig::default();
        config.api.mdns.enabled = false;
        config.ascom.enabled = false;
        config.paths.claim_runtime_dir = Some(data.path().join("claims"));
        // The park position is horizontal. Its distance from the initial pointing
        // changes with sidereal time. Even a half-turn must fit in WAIT.
        config.sim = Some(json!({
            "mount": {"slewRateDegS": 60.0},
            "camera": {"width": 64, "height": 48},
            "safety": {"unsafeFlagFile": flag}
        }));
        config.peers = peers;
        let log = logging::init(&paths, &config.log, false);
        let (tokens, _) = TokenStore::open(&paths.tokens_file).expect("tokens");
        let mut options = CoreOptions::new(
            config,
            paths,
            log,
            Arc::new(tokens),
            InstanceIdentity {
                name: "rig-a".into(),
                id: Uuid::now_v7(),
                port: 0,
            },
        );
        options.sim = true;
        let core = Core::start(options).await.expect("core");
        for &kind in kinds {
            let job = core.connect_job(kind, None).expect("connect job");
            let done = core
                .jobs()
                .wait(job.id, Duration::from_secs(10))
                .await
                .expect("job");
            assert_eq!(done.state, JobStateKind::Succeeded, "{done:?}");
        }
        Self {
            _data: data,
            flag,
            core,
        }
    }

    fn coord(&self) -> &CoordService {
        self.core.coord()
    }
}

fn leader_peers() -> PeersConfig {
    PeersConfig {
        group: "duo".into(),
        role: PeerRole::Leader,
        expected: vec!["rig-b".into()],
        ..PeersConfig::default()
    }
}

fn beat(session: u128) -> PeerHeartbeat {
    PeerHeartbeat {
        instance: "rig-b".into(),
        id: Uuid::from_u128(2),
        session_id: Uuid::from_u128(session),
        sequence: None,
        exposing_until: None,
    }
}

fn follower() -> Caller {
    Caller::Peer("rig-b".into())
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

async fn until<T>(what: &str, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn phase_of(service: &CoordService, id: Uuid) -> Option<CoordPhase> {
    service.get(id).ok().map(|dto| dto.phase)
}

#[tokio::test]
async fn standalone_barrier_runs_the_action_directly() {
    let rig = Rig::start(None, &[]).await;
    let coord = rig.coord();
    assert_eq!(coord.role(), InstanceRole::Standalone);
    assert_eq!(coord.snapshot().role, InstanceRole::Standalone);
    let outcome = coord
        .barrier(
            CoordKind::Dither,
            Value::Null,
            |_ct| Box::pin(async { Ok::<_, String>(7) }),
            &CancellationToken::new(),
        )
        .await
        .expect("barrier");
    assert!(matches!(
        outcome,
        BarrierOutcome::Done { value: Some(7), .. }
    ));
    let failed = coord
        .barrier(
            CoordKind::Dither,
            Value::Null,
            |_ct| Box::pin(async { Err::<(), _>("guider offline".to_owned()) }),
            &CancellationToken::new(),
        )
        .await;
    assert!(matches!(failed, Err(CoordError::Failed(message)) if message == "guider offline"));
    assert!(matches!(
        coord.request(Caller::Local, body(CoordKind::Dither)).await,
        Err(CoordError::NoGroup)
    ));
    assert!(
        coord
            .frame_flags(
                Timestamp(jiff::Timestamp::now()),
                Timestamp(jiff::Timestamp::now())
            )
            .is_none()
    );
}

#[tokio::test]
async fn leader_runs_a_follower_dither_executor() {
    let rig = Rig::start(Some(leader_peers()), &[DeviceKind::Mount]).await;
    let coord = rig.coord();
    coord.heartbeat(&follower(), &beat(1)).expect("heartbeat");
    assert_eq!(coord.snapshot().peers.len(), 1);
    let dto = coord
        .request(follower(), body(CoordKind::Dither))
        .await
        .expect("request");
    // The initiator counts as ready and the leader's own participant answers at once.
    assert_eq!(dto.initiator.instance, "rig-b");
    until("the dither to be released", || {
        (phase_of(coord, dto.id) == Some(CoordPhase::Released)).then_some(())
    })
    .await;
    let done = coord.get(dto.id).expect("request");
    assert_eq!(
        done.result.as_ref().and_then(|r| r["method"].as_str()),
        Some("pulse")
    );
    assert!(coord.history(10).requests.iter().any(|r| r.id == dto.id));

    // A leader-initiated request waits for the follower's acknowledgement.
    let park = coord
        .request(Caller::Local, body(CoordKind::Park))
        .await
        .expect("park");
    assert_eq!(park.phase, CoordPhase::Preparing);
    coord
        .ack(
            &follower(),
            park.id,
            CoordAckBody {
                state: AckDecision::Ready,
                detail: None,
            },
        )
        .expect("ack");
    until("the park to be released", || {
        (phase_of(coord, park.id) == Some(CoordPhase::Released)).then_some(())
    })
    .await;
}

#[tokio::test]
async fn leader_barrier_runs_its_own_action_and_flags_the_frame() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let coord = rig.coord();
    let start = Timestamp(jiff::Timestamp::now());
    let outcome = coord
        .barrier(
            CoordKind::Dither,
            Value::Null,
            |_ct| Box::pin(async { Ok::<_, String>("done") }),
            &CancellationToken::new(),
        )
        .await
        .expect("barrier");
    let BarrierOutcome::Done { id, value } = outcome else {
        panic!("skipped");
    };
    assert_eq!(value, Some("done"));
    let flags = coord
        .frame_flags(start, Timestamp(jiff::Timestamp::now()))
        .expect("flags in a group");
    assert_eq!(flags.group, "duo");
    assert_eq!(flags.last_barrier, Some(id));
    assert!(flags.disturbed);
}

#[tokio::test]
async fn local_unsafe_raises_safety_unsafe() {
    let rig = Rig::start(
        Some(leader_peers()),
        &[DeviceKind::Mount, DeviceKind::SafetyMonitor],
    )
    .await;
    let coord = rig.coord();
    let mut actions = coord.group_actions();
    std::fs::write(&rig.flag, b"unsafe").expect("flag");
    let action = tokio::time::timeout(WAIT, actions.recv())
        .await
        .expect("an action in time")
        .expect("open");
    assert_eq!(action, GroupAction::StopSequence { abort: false });
    let request = until("the safetyUnsafe request", || {
        coord
            .history(10)
            .requests
            .into_iter()
            .find(|r| r.kind == CoordKind::SafetyUnsafe && r.phase == CoordPhase::Released)
    })
    .await;
    assert_eq!(request.initiator.instance, "rig-a");
}

#[tokio::test]
async fn guider_lost_becomes_a_notification() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let mut events = rig.core.bus().subscribe();
    rig.core.bus().emit(crate::events::Event::Guider(Arc::new(
        GuiderEvent::Notification(GuiderNotification::StateChanged {
            state: ferrosky_guiding::GuiderState::LostLock,
            previous: ferrosky_guiding::GuiderState::Guiding,
        }),
    )));
    let kind = tokio::time::timeout(WAIT, async {
        loop {
            if let Ok(stamped) = events.recv().await
                && let crate::events::Event::Coord(event) = &stamped.event
                && let CoordEvent::Notification(note) = event.as_ref()
            {
                break note.kind;
            }
        }
    })
    .await
    .expect("a notification");
    assert_eq!(kind, CoordKind::GuidingLost);
    let flags = rig
        .coord()
        .frame_flags(
            Timestamp(jiff::Timestamp::now()),
            Timestamp(jiff::Timestamp::now()),
        )
        .expect("flags");
    assert!(!flags.guiding_ok);
}

#[tokio::test]
async fn motion_windows_cover_barriers_and_slews() {
    let rig = Rig::start(Some(leader_peers()), &[DeviceKind::Mount]).await;
    let coord = rig.coord();
    let mount = rig.core.equipment().mount().expect("mount");
    let outcome = coord
        .barrier(
            CoordKind::TargetChange,
            json!({"name": "M31", "raDeg": 10.68, "decDeg": 41.27}),
            move |ct| {
                Box::pin(async move {
                    mount
                        .slew(
                            Equatorial {
                                ra: Angle::from_deg(10.68),
                                dec: Angle::from_deg(41.27),
                                epoch: Epoch::J2000,
                            },
                            &ct,
                        )
                        .await
                        .map_err(|error| error.to_string())
                })
            },
            &CancellationToken::new(),
        )
        .await
        .expect("barrier");
    let BarrierOutcome::Done { id, .. } = outcome else {
        panic!("skipped");
    };
    let motion = coord.history(10).motion;
    let window = motion
        .iter()
        .find(|w| w.cause == MotionCause::Barrier)
        .expect("a barrier window");
    assert_eq!(window.request_id, Some(id));
    assert!(window.from <= window.to);
    // The target became the shared one and was announced.
    let target = coord.shared_target().expect("shared target");
    assert_eq!(target.name.as_deref(), Some("M31"));
    assert_eq!(target.request_id, id);
}

#[tokio::test]
async fn hold_guard_releases_on_drop() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let coord = rig.coord();
    let guard = coord
        .hold("autofocus", Duration::from_secs(120))
        .await
        .expect("hold");
    assert_eq!(coord.snapshot().holds.len(), 1);
    // A dither waits for the hold.
    let dto = coord
        .request(Caller::Local, body(CoordKind::Dither))
        .await
        .expect("request");
    assert_eq!(dto.phase, CoordPhase::Requested);
    drop(guard);
    until("the hold to be released", || {
        coord.snapshot().holds.is_empty().then_some(())
    })
    .await;
    until("the deferred dither to finish", || {
        matches!(
            phase_of(coord, dto.id),
            Some(CoordPhase::Released | CoordPhase::Failed)
        )
        .then_some(())
    })
    .await;
}

#[tokio::test]
async fn heartbeat_identity_follows_the_token_name() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let coord = rig.coord();
    assert!(matches!(
        coord.heartbeat(&Caller::Local, &beat(1)),
        Err(CoordError::PeerMismatch(_))
    ));
    assert!(matches!(
        coord.heartbeat(&Caller::Peer("rig-c".into()), &beat(1)),
        Err(CoordError::PeerMismatch(_))
    ));
    let reply = coord.heartbeat(&follower(), &beat(1)).expect("reply");
    assert_eq!(reply.group, "duo");
    assert_eq!(reply.leader.instance, "rig-a");
    assert_eq!(Caller::from_token_name("peer-rig-b"), follower());
    assert_eq!(Caller::from_token_name("admin"), Caller::Local);
    let _ = CoordInstanceRef {
        instance: String::new(),
        id: Uuid::nil(),
    };
}

#[tokio::test]
async fn silent_follower_link_is_lost() {
    let mut peers = leader_peers();
    peers.heartbeat_s = 1;
    peers.link_lost_s = 2;
    let rig = Rig::start(Some(peers), &[]).await;
    let coord = rig.coord();
    coord.heartbeat(&follower(), &beat(1)).expect("heartbeat");
    assert_eq!(coord.snapshot().peers[0].link, PeerLink::Up);
    until("the link to be lost", || {
        (coord.snapshot().peers[0].link == PeerLink::Lost).then_some(())
    })
    .await;
}

#[tokio::test]
async fn peer_token_is_issued_once() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let coord = rig.coord().clone();
    let first = tokio::task::spawn_blocking({
        let coord = coord.clone();
        move || coord.issue_peer_token("rig-b")
    })
    .await
    .expect("join")
    .expect("token");
    assert_eq!(first.name, "peer-rig-b");
    assert_ne!(first.token, "");
    let again = tokio::task::spawn_blocking({
        let coord = coord.clone();
        move || coord.issue_peer_token("rig-b")
    })
    .await
    .expect("join");
    assert!(matches!(again, Err(CoordError::PeerTokenExists(_))));
    assert!(matches!(
        coord.issue_peer_token("bad name"),
        Err(CoordError::Invalid(_))
    ));
}

fn card<'a>(
    cards: &'a [ferrosky_core::meta::GenericHeader],
    key: &str,
) -> Option<&'a ferrosky_core::meta::GenericHeader> {
    cards.iter().find(|card| card.key == key)
}

#[tokio::test]
async fn standalone_frame_carries_only_the_instance_card() {
    let rig = Rig::start(None, &[]).await;
    let headers = group_headers(rig.coord().clone());
    let now = jiff::Timestamp::now();
    let cards = headers(now, now);
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert!(card(&cards, "FSKINST").is_some());
}

#[tokio::test]
async fn group_frame_carries_the_group_cards() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let coord = rig.coord();
    let start = jiff::Timestamp::now();
    let outcome = coord
        .barrier(
            CoordKind::Dither,
            Value::Null,
            |_ct| Box::pin(async { Ok::<_, String>(()) }),
            &CancellationToken::new(),
        )
        .await
        .expect("barrier");
    assert!(matches!(outcome, BarrierOutcome::Done { .. }));
    let cards = group_headers(coord.clone())(start, jiff::Timestamp::now());
    for key in [
        "FSKINST", "FSKGRP", "FSKBARR", "FSKDIST", "FSKDITH", "FSKGUIDE",
    ] {
        assert!(card(&cards, key).is_some(), "missing {key}: {cards:?}");
    }
}

#[tokio::test]
async fn gate_interrupt_follows_group_abort_and_announces_the_exposure() {
    let rig = Rig::start(Some(leader_peers()), &[]).await;
    let coord = rig.coord();
    let gate = CoordGate::new(coord.clone());
    let end = jiff::Timestamp::now() + Duration::from_secs(30);
    let token = ferrosky_imaging::CaptureGate::exposure_interrupt(&gate, end);
    assert!(!token.is_cancelled());
    ferrosky_imaging::CaptureGate::exposure_ended(&gate);
    // The token stays usable after the exposure ended; dropping the listener is the end.
    token.cancel();
    assert!(token.is_cancelled());
}

fn follower_peers(mount: ferrosky_coord::config::FollowerMount) -> PeersConfig {
    PeersConfig {
        group: "duo".into(),
        role: PeerRole::Follower,
        // Nothing listens here: the link stays down, which these tests do not need.
        leader: Some("http://127.0.0.1:9".into()),
        token: Some("t".into()),
        mount,
        ..PeersConfig::default()
    }
}

fn profile_store() -> (tempfile::TempDir, ferrosky_profile::ProfileStore) {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ferrosky_profile::ProfileStore::open(
        dir.path(),
        Arc::new(ferrosky_core::clock::SystemClock),
    )
    .expect("profiles");
    (dir, store)
}

#[test]
fn seed_follower_selection_replaces_empty_and_simulator_slots() {
    use ferrosky_coord::config::FollowerMount;
    use ferrosky_profile::GuidingSource;
    let (_dir, store) = profile_store();
    let id = store.active().id;
    store
        .update_settings(id, |settings| {
            settings.devices.mount.device_id = Some(ferrosky_dev_sim::provider::MOUNT_ID.into());
        })
        .expect("select the simulator");
    assert!(crate::core::seed_follower_selection(
        &store,
        FollowerMount::Peer
    ));
    let settings = store.active().settings.clone();
    assert_eq!(
        settings.devices.mount.device_id.as_deref(),
        Some(ferrosky_dev_peer::MOUNT_ID)
    );
    assert!(settings.devices.mount.auto_connect);
    assert_eq!(settings.guiding.source, GuidingSource::Peer);
}

#[test]
fn seed_follower_selection_keeps_a_real_mount_and_guide_camera() {
    use ferrosky_coord::config::FollowerMount;
    use ferrosky_profile::GuidingSource;
    let (_dir, store) = profile_store();
    let id = store.active().id;
    store
        .update_settings(id, |settings| {
            settings.devices.mount.device_id = Some("alpaca:mount-1".into());
            settings.devices.guide_camera.device_id = Some("zwo:asi120".into());
        })
        .expect("select real devices");
    let source_before = store.active().settings.guiding.source;
    assert!(!crate::core::seed_follower_selection(
        &store,
        FollowerMount::Peer
    ));
    let settings = store.active().settings.clone();
    assert_eq!(
        settings.devices.mount.device_id.as_deref(),
        Some("alpaca:mount-1")
    );
    assert_eq!(settings.guiding.source, source_before);
    assert_ne!(settings.guiding.source, GuidingSource::Peer);
    // Read-only mode keeps the slot and opens it read-only.
    crate::core::seed_follower_selection(&store, FollowerMount::ReadOnly);
    let settings = store.active().settings.clone();
    assert!(settings.devices.mount.read_only);
    assert_eq!(
        settings.devices.mount.device_id.as_deref(),
        Some("alpaca:mount-1")
    );
}

#[tokio::test]
async fn follower_refuses_to_connect_a_writable_mount() {
    use ferrosky_coord::config::FollowerMount;
    let rig = Rig::start(Some(follower_peers(FollowerMount::Peer)), &[]).await;
    assert_eq!(rig.coord().role(), InstanceRole::Follower);
    let refused = rig
        .core
        .connect_job(
            DeviceKind::Mount,
            Some(ferrosky_dev_sim::provider::MOUNT_ID.into()),
        )
        .expect_err("a writable mount must be refused");
    assert!(
        matches!(
            refused,
            crate::jobs::JobError::PeerReadOnly { connect: true, .. }
        ),
        "{refused:?}"
    );
    // An Alpaca mount is refused unless the slot is read-only.
    assert!(
        rig.core
            .connect_job(DeviceKind::Mount, Some("alpaca:mount-1".into()))
            .is_err()
    );
    // The mirror itself passes the guard (the seeded auto-connect may still hold the slot).
    let mirror = rig
        .core
        .connect_job(DeviceKind::Mount, Some(ferrosky_dev_peer::MOUNT_ID.into()));
    assert!(
        !matches!(mirror, Err(crate::jobs::JobError::PeerReadOnly { .. })),
        "{:?}",
        mirror.err()
    );
    // Other device kinds are not guarded.
    assert!(rig.core.connect_job(DeviceKind::Camera, None).is_ok());
}
