// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! M11 two-instance tests: the harness (roles, ports, kill and restart of both rigs), the
//! peer link (forwarding, link loss and recovery, leader restart) and, in `criteria`, every
//! exit criterion of the milestone.

use ferrosky_client::{Client, ClientConfig, StreamItem};
use ferrosky_proto::DeviceKindDto;
use ferrosky_proto::coord::{
    CoordKind, CoordPhase, CoordRequestBody, CoordRequestDto, CoordScope, HoldBody, PeerLink,
};
use ferrosky_testkit::daemon::Daemon;
use ferrosky_testkit::group::{FOLLOWER, Group, GroupOptions, LEADER, spawn_pair};
use futures::StreamExt;
use serde_json::Value;
use std::time::Duration;
use uuid::Uuid;

#[path = "m11_group/criteria.rs"]
mod criteria;
#[path = "m11_group/support.rs"]
mod support;

const WAIT: Duration = Duration::from_secs(30);
const FAST_LINK: &str = "heartbeat_s = 1\nlink_lost_s = 3\n";

async fn info(daemon: &Daemon) -> Value {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(daemon.base_url().join("api/v1/system/info").unwrap())
        .bearer_auth(&daemon.read_token)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn assert_role(daemon: &Daemon, name: &str, role: &str) {
    let info = info(daemon).await;
    assert_eq!(info["instance"]["name"], name);
    assert_eq!(info["instance"]["role"], role);
    assert_ne!(info["instance"]["port"], 7420);
}

#[tokio::test]
async fn pair_starts_with_roles() {
    let _slot = support::slot().await;
    let temp = tempfile::tempdir().unwrap();
    let group = spawn_pair(temp.path(), GroupOptions::default())
        .await
        .unwrap();
    assert_role(&group.leader, LEADER, "leader").await;
    assert_role(&group.follower, FOLLOWER, "follower").await;
    let (leader, follower) = (group.leader.listeners[0], group.follower.listeners[0]);
    assert_ne!(leader.port(), follower.port());
    assert_ne!(leader.port(), 7420);
    assert_ne!(follower.port(), 7420);
    assert_ne!(group.follower_peer_token, "");
}

#[tokio::test]
async fn pair_survives_kill_and_restart() {
    let _slot = support::slot().await;
    let temp = tempfile::tempdir().unwrap();
    let mut group = spawn_pair(temp.path(), GroupOptions::default())
        .await
        .unwrap();
    let leader_port = group.leader.listeners[0].port();
    let follower_port = group.follower.listeners[0].port();
    let leader_token = group.leader.admin_token.clone();

    group.kill_leader().await.unwrap();
    group.kill_follower().await.unwrap();
    group.restart_leader().await.unwrap();
    group.restart_follower().await.unwrap();

    assert_eq!(group.leader.listeners[0].port(), leader_port);
    assert_eq!(group.follower.listeners[0].port(), follower_port);
    assert_eq!(group.leader.admin_token, leader_token);
    assert_role(&group.leader, LEADER, "leader").await;
    assert_role(&group.follower, FOLLOWER, "follower").await;
}

fn client(daemon: &Daemon) -> Client {
    Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .unwrap()
}

fn fast_options() -> GroupOptions {
    GroupOptions {
        leader_peers: FAST_LINK.into(),
        follower_peers: FAST_LINK.into(),
        ..GroupOptions::default()
    }
}

fn dither() -> CoordRequestBody {
    CoordRequestBody {
        id: None,
        kind: CoordKind::Dither,
        params: Value::Null,
        scope: CoordScope::Group,
        reason: None,
    }
}

async fn until<F, Fut>(what: &str, mut probe: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    while !probe().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The leader sees `rig-b` with `link`.
async fn leader_sees_follower(leader: &Client, link: PeerLink) -> bool {
    leader.coordination().await.is_ok_and(|snapshot| {
        snapshot
            .peers
            .iter()
            .any(|peer| peer.instance == FOLLOWER && peer.link == link)
    })
}

/// The follower reports its link to the leader as `link`.
async fn follower_sees_leader(follower: &Client, link: PeerLink) -> bool {
    follower
        .coordination()
        .await
        .is_ok_and(|snapshot| snapshot.leader_link == Some(link))
}

async fn connected_pair(root: &std::path::Path) -> (Group, Client, Client) {
    let group = spawn_pair(root, fast_options()).await.unwrap();
    let leader = client(&group.leader);
    let follower = client(&group.follower);
    until("the link to come up", || async {
        leader_sees_follower(&leader, PeerLink::Up).await
            && follower_sees_leader(&follower, PeerLink::Up).await
    })
    .await;
    (group, leader, follower)
}

#[tokio::test]
async fn follower_request_is_forwarded_to_the_leader() {
    let _slot = support::slot().await;
    let temp = tempfile::tempdir().unwrap();
    let (_group, leader, follower) = connected_pair(temp.path()).await;
    // Connected, the leader's mount lets the dither run to its release.
    leader
        .connect_and_wait(DeviceKindDto::Mount, None, WAIT)
        .await
        .unwrap();
    let snapshot = follower.coordination().await.unwrap();
    assert_eq!(snapshot.group.as_deref(), Some("rig-pair"));
    assert_eq!(snapshot.leader_link, Some(PeerLink::Up));

    let id = Uuid::now_v7();
    let accepted = follower
        .coord_request(&CoordRequestBody {
            id: Some(id),
            ..dither()
        })
        .await
        .unwrap();
    assert_eq!(accepted.id, id);
    assert_eq!(accepted.initiator.instance, FOLLOWER);
    // The same id again is the same request (a retry after a lost reply).
    let again = follower
        .coord_request(&CoordRequestBody {
            id: Some(id),
            ..dither()
        })
        .await
        .unwrap();
    assert_eq!(again.id, id);

    until("the leader to release the dither", || async {
        leader
            .coord_request_get(id)
            .await
            .is_ok_and(|request: CoordRequestDto| request.phase == CoordPhase::Released)
    })
    .await;
    let history = leader.coord_history(Some(10)).await.unwrap();
    assert!(history.requests.iter().any(|request| request.id == id));
    // The follower reads the same request through its own daemon.
    let mirrored = follower.coord_request_get(id).await.unwrap();
    assert_eq!(mirrored.id, id);
    assert_eq!(mirrored.phase, CoordPhase::Released);
}

#[tokio::test]
async fn link_is_lost_and_recovers() {
    let _slot = support::slot().await;
    let temp = tempfile::tempdir().unwrap();
    let (mut group, leader, follower) = connected_pair(temp.path()).await;
    drop(follower);
    group.kill_follower().await.unwrap();
    until("the leader to see the link lost", || async {
        leader_sees_follower(&leader, PeerLink::Lost).await
    })
    .await;
    group.restart_follower().await.unwrap();
    let follower = client(&group.follower);
    until("the link to come up again", || async {
        leader_sees_follower(&leader, PeerLink::Up).await
            && follower_sees_leader(&follower, PeerLink::Up).await
    })
    .await;
}

#[tokio::test]
async fn follower_resyncs_after_leader_restart() {
    let _slot = support::slot().await;
    let temp = tempfile::tempdir().unwrap();
    let (mut group, leader, follower) = connected_pair(temp.path()).await;
    let mut events = follower.events(&["coord.request"], None).await.unwrap();

    // A hold keeps the follower's dither queued on the leader: it is in flight.
    leader
        .coord_hold(&HoldBody {
            reason: "test".into(),
            ttl_s: 300,
        })
        .await
        .unwrap();
    let id = Uuid::now_v7();
    follower
        .coord_request(&CoordRequestBody {
            id: Some(id),
            ..dither()
        })
        .await
        .unwrap();
    wait_request_event(&mut events, id, CoordPhase::Requested).await;

    drop(leader);
    group.kill_leader().await.unwrap();
    group.restart_leader().await.unwrap();
    let leader = client(&group.leader);

    // The restarted leader forgot the request: the follower ends it as cancelled and the
    // link comes back with the new session.
    wait_request_event(&mut events, id, CoordPhase::Cancelled).await;
    until("the link to come up again", || async {
        leader_sees_follower(&leader, PeerLink::Up).await
            && follower_sees_leader(&follower, PeerLink::Up).await
    })
    .await;
    let snapshot = follower.coordination().await.unwrap();
    assert!(snapshot.queued.is_empty() && snapshot.active.is_none());

    // The group works again.
    let fresh = follower.coord_request(&dither()).await.unwrap();
    assert_eq!(fresh.initiator.instance, FOLLOWER);
}

async fn wait_request_event(
    events: &mut ferrosky_client::EventStream,
    id: Uuid,
    phase: CoordPhase,
) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let item = tokio::time::timeout_at(deadline, events.next())
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {phase:?} of {id}"))
            .expect("the stream ended")
            .expect("stream error");
        if let StreamItem::Event(frame) = item
            && frame.topic == "coord.request"
            && let Ok(request) = serde_json::from_value::<CoordRequestDto>(frame.data)
            && request.id == id
            && request.phase == phase
        {
            return;
        }
    }
}

/// The problem a refused call carries, or a panic naming the call.
fn refusal<T: std::fmt::Debug>(
    what: &str,
    result: Result<T, ferrosky_client::ClientError>,
) -> ferrosky_proto::Problem {
    match result {
        Err(ferrosky_client::ClientError::Problem(problem)) => problem,
        other => panic!("{what} was not refused: {other:?}"),
    }
}

#[tokio::test]
async fn follower_mount_writes_are_peer_read_only() {
    use ferrosky_proto::mount::{PulseDirectionDto, PulseRequest, SlewRequest, SyncRequest};
    use ferrosky_proto::{Coordinates, EpochDto, ProblemCode};
    let _slot = support::slot().await;
    let temp = tempfile::tempdir().unwrap();
    let (_group, leader, follower) = connected_pair(temp.path()).await;
    leader
        .connect_and_wait(DeviceKindDto::Mount, None, WAIT)
        .await
        .unwrap();
    until("the follower's peer mount to connect", || async {
        follower
            .mount_state()
            .await
            .is_ok_and(|state| state.connected)
    })
    .await;
    let before = leader.mount_state().await.unwrap();
    let target = Coordinates {
        ra_deg: 10.0,
        dec_deg: 20.0,
        epoch: EpochDto::default(),
    };
    let mut problems = vec![
        refusal(
            "slew",
            follower
                .mount_slew(&SlewRequest {
                    target: Some(target.clone()),
                    alt_az: None,
                    guard: None,
                })
                .await,
        ),
        refusal("park", follower.mount_park().await),
        refusal(
            "sync",
            follower
                .mount_sync(&SyncRequest {
                    target: target.clone(),
                })
                .await,
        ),
        refusal(
            "pulse",
            follower
                .mount_pulse(&PulseRequest {
                    direction: PulseDirectionDto::North,
                    duration_s: 0.5,
                })
                .await,
        ),
    ];
    problems.push(refusal(
        "dither",
        follower
            .guider_dither(&ferrosky_proto::guider::DitherRequest::default(), None)
            .await,
    ));
    for problem in problems {
        assert_eq!(problem.status, 409, "{problem:?}");
        assert_eq!(problem.code, ProblemCode::PeerReadOnly, "{problem:?}");
        assert_eq!(
            problem.reason.as_deref(),
            Some("peer-read-only"),
            "{problem:?}"
        );
    }
    let after = leader.mount_state().await.unwrap();
    assert_eq!(
        serde_json::to_value(&before.status).unwrap(),
        serde_json::to_value(&after.status).unwrap(),
        "the leader's mount must not move"
    );
}
