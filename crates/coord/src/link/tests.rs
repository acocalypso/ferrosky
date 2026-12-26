// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Link tests against a stub axum leader.

use super::*;
use crate::engine::PeerRef;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use ferrosky_proto::InstanceRole;
use ferrosky_proto::coord::{
    CoordInstanceRef, CoordPhase, CoordPolicies, CoordScope, OnLeaderLostDto, PeerHeartbeatReply,
};
use parking_lot::Mutex;
use std::net::SocketAddr;

#[derive(Default)]
struct Stub {
    beats: Mutex<Vec<Instant>>,
    ids: Mutex<Vec<Option<Uuid>>>,
    fail_beats: Mutex<bool>,
    fail_requests: Mutex<u32>,
    session: Mutex<Uuid>,
}

type Shared = Arc<Stub>;

fn policies() -> CoordPolicies {
    CoordPolicies {
        max_wait_s: 60,
        prepare_timeout_s: 90,
        settle_timeout_s: 60,
        coalesce_s: 5,
        on_leader_lost: OnLeaderLostDto::Continue,
        pause_on_guiding_lost: false,
        follow_target: false,
        follow_group_sequence: false,
        follower_may_move_mount: false,
    }
}

async fn heartbeat(
    State(stub): State<Shared>,
    Json(beat): Json<PeerHeartbeat>,
) -> Result<Json<PeerHeartbeatReply>, StatusCode> {
    assert_eq!(beat.instance, "rig-b");
    stub.beats.lock().push(Instant::now());
    if *stub.fail_beats.lock() {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok(Json(PeerHeartbeatReply {
        group: "duo".into(),
        leader: CoordInstanceRef {
            instance: "rig-a".into(),
            id: Uuid::from_u128(1),
        },
        session_id: *stub.session.lock(),
        policies: policies(),
    }))
}

async fn snapshot() -> Json<CoordinationDto> {
    Json(CoordinationDto {
        group: Some("duo".into()),
        role: InstanceRole::Leader,
        peers: Vec::new(),
        leader_link: None,
        active: None,
        queued: Vec::new(),
        holds: Vec::new(),
        policies: Some(policies()),
        shared_target: None,
    })
}

async fn request(
    State(stub): State<Shared>,
    Json(body): Json<CoordRequestBody>,
) -> Result<Json<CoordRequestDto>, StatusCode> {
    stub.ids.lock().push(body.id);
    {
        let mut left = stub.fail_requests.lock();
        if *left > 0 {
            *left -= 1;
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
    }
    Ok(Json(CoordRequestDto {
        id: body.id.unwrap_or_default(),
        kind: body.kind,
        initiator: CoordInstanceRef {
            instance: "rig-b".into(),
            id: Uuid::from_u128(2),
        },
        phase: CoordPhase::Preparing,
        params: body.params,
        created_at: Timestamp(jiff::Timestamp::now()),
        deadline_at: None,
        executing_at: None,
        released_at: None,
        peers: Vec::new(),
        merged_with: Vec::new(),
        result: None,
        error: None,
    }))
}

struct Rig {
    stub: Shared,
    handle: PeerLinkHandle,
    events: mpsc::Receiver<LinkEvent>,
    shutdown: CancellationToken,
    server: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
}

async fn serve(stub: &Shared, addr: &str) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let app = Router::new()
        .route("/api/v1/coordination/peers/heartbeat", post(heartbeat))
        .route("/api/v1/coordination", get(snapshot))
        .route("/api/v1/coordination/requests", post(request))
        .with_state(stub.clone());
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind");
    let addr = listener.local_addr().expect("addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (addr, server)
}

impl Rig {
    async fn start(heartbeat: Duration, link_lost: Duration) -> Self {
        let stub = Shared::default();
        *stub.session.lock() = Uuid::from_u128(100);
        let (addr, server) = serve(&stub, "127.0.0.1:0").await;
        let cfg = LinkConfig {
            leader: format!("http://{addr}"),
            token: "t".into(),
            heartbeat,
            link_lost,
            session_id: Uuid::from_u128(200),
            info: Arc::new(HeartbeatInfo::default),
        };
        let (tx, events) = mpsc::channel(EVENT_QUEUE);
        let shutdown = CancellationToken::new();
        let me = PeerRef {
            instance: "rig-b".into(),
            id: Uuid::from_u128(2),
            role: InstanceRole::Follower,
        };
        let handle = PeerLinkHandle::spawn(cfg, me, tx, shutdown.clone());
        Self {
            stub,
            handle,
            events,
            shutdown,
            server,
            addr,
        }
    }

    async fn next_link_event(&mut self) -> LinkEvent {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(10), self.events.recv())
                .await
                .expect("a link event within 10 s")
                .expect("link open");
            if matches!(event, LinkEvent::Up { .. } | LinkEvent::Lost) {
                return event;
            }
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.shutdown.cancel();
        self.server.abort();
    }
}

#[tokio::test]
async fn heartbeat_runs_at_the_configured_cadence() {
    let mut rig = Rig::start(Duration::from_millis(100), Duration::from_secs(2)).await;
    assert!(matches!(
        rig.next_link_event().await,
        LinkEvent::Up {
            session_changed: false,
            ..
        }
    ));
    assert_eq!(*rig.handle.link().borrow(), PeerLink::Up);
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let beats = rig.stub.beats.lock().clone();
    assert!(
        (7..=12).contains(&beats.len()),
        "{} heartbeats",
        beats.len()
    );
    for pair in beats.windows(2) {
        assert!(pair[1] - pair[0] >= Duration::from_millis(60), "too dense");
    }
}

#[tokio::test]
async fn link_is_lost_after_link_lost_and_recovers() {
    let mut rig = Rig::start(Duration::from_millis(100), Duration::from_millis(600)).await;
    assert!(matches!(rig.next_link_event().await, LinkEvent::Up { .. }));
    *rig.stub.fail_beats.lock() = true;
    let failing_since = Instant::now();
    assert!(matches!(rig.next_link_event().await, LinkEvent::Lost));
    assert!(failing_since.elapsed() >= Duration::from_millis(500));
    assert_eq!(*rig.handle.link().borrow(), PeerLink::Lost);
    *rig.stub.fail_beats.lock() = false;
    assert!(matches!(
        rig.next_link_event().await,
        LinkEvent::Up {
            session_changed: false,
            ..
        }
    ));
}

#[tokio::test]
async fn forwarded_request_reuses_its_id_on_retry() {
    let rig = Rig::start(Duration::from_millis(100), Duration::from_secs(5)).await;
    *rig.stub.fail_requests.lock() = 2;
    let dto = rig
        .handle
        .forward(CoordRequestBody {
            id: None,
            kind: CoordKind::Dither,
            params: serde_json::Value::Null,
            scope: CoordScope::Group,
            reason: None,
        })
        .await
        .expect("forwarded after retries");
    let ids = rig.stub.ids.lock().clone();
    assert_eq!(ids.len(), 3);
    assert!(ids[0].is_some());
    assert!(ids.iter().all(|id| *id == ids[0]));
    assert_eq!(Some(dto.id), ids[0]);
}

#[tokio::test]
async fn forward_reports_an_unreachable_leader() {
    let rig = Rig::start(Duration::from_millis(100), Duration::from_secs(5)).await;
    *rig.stub.fail_requests.lock() = 100;
    let error = rig
        .handle
        .forward(CoordRequestBody {
            id: None,
            kind: CoordKind::Dither,
            params: serde_json::Value::Null,
            scope: CoordScope::Group,
            reason: None,
        })
        .await
        .expect_err("leader keeps failing");
    assert!(matches!(error, CoordError::LeaderUnreachable(_)), "{error}");
    assert_eq!(rig.stub.ids.lock().len(), FORWARD_ATTEMPTS as usize);
}

#[tokio::test]
async fn session_change_is_reported_with_the_snapshot() {
    let mut rig = Rig::start(Duration::from_millis(100), Duration::from_secs(5)).await;
    assert!(matches!(
        rig.next_link_event().await,
        LinkEvent::Up {
            session_changed: false,
            ..
        }
    ));
    *rig.stub.session.lock() = Uuid::from_u128(101);
    match rig.next_link_event().await {
        LinkEvent::Up {
            session_changed,
            snapshot,
            ..
        } => {
            assert!(session_changed);
            assert_eq!(snapshot.group.as_deref(), Some("duo"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn requested_resync_rereads_the_snapshot() {
    let mut rig = Rig::start(Duration::from_millis(100), Duration::from_secs(5)).await;
    assert!(matches!(rig.next_link_event().await, LinkEvent::Up { .. }));
    rig.handle.request_resync();
    assert!(matches!(
        rig.next_link_event().await,
        LinkEvent::Up {
            session_changed: false,
            ..
        }
    ));
    assert_ne!(rig.addr.port(), 0);
}

#[test]
fn frames_decode_by_topic() {
    let at = Timestamp(jiff::Timestamp::from_second(1_800_000_000).expect("ts"));
    let frame = |topic: &str, data: serde_json::Value| EventFrame {
        seq: 1,
        at,
        topic: topic.into(),
        data,
    };
    let peer = serde_json::json!({
        "instance": "rig-b", "id": Uuid::from_u128(2), "link": "up", "role": "follower"
    });
    assert!(matches!(
        decode(frame("coord.peer", peer)),
        Some(LinkEvent::Peer(_))
    ));
    assert!(decode(frame("coord.peer", serde_json::json!({"bad": 1}))).is_none());
    assert!(matches!(
        decode(frame("device.state", serde_json::json!({"kind": "mount"}))),
        Some(LinkEvent::Remote(_))
    ));
    assert!(decode(frame("device.state", serde_json::json!({"kind": "camera"}))).is_none());
    assert!(matches!(
        decode(frame("guider.state", serde_json::json!({}))),
        Some(LinkEvent::Remote(_))
    ));
    assert!(decode(frame("job.created", serde_json::json!({}))).is_none());
}

#[test]
fn leader_refusals_map_to_coord_errors() {
    use ferrosky_proto::Problem;
    let problem = |reason: &str| {
        ClientError::Problem(
            Problem::new(ProblemCode::Forbidden, "no").with_reason(reason, std::iter::empty()),
        )
    };
    assert!(matches!(
        map_client_error(
            &problem("coordination-not-permitted"),
            CoordKind::Park,
            None
        ),
        CoordError::NotPermitted(CoordKind::Park)
    ));
    assert!(matches!(
        map_client_error(&problem("coordination-not-leader"), CoordKind::Park, None),
        CoordError::NotLeader
    ));
    assert!(matches!(
        map_client_error(&ClientError::Timeout, CoordKind::Park, None),
        CoordError::LeaderUnreachable(_)
    ));
}
