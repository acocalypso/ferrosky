// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared helpers of the M11 two-instance tests: a connected pair with simulator devices,
//! sequence builders, frame records (exposure interval plus the group keywords read from the
//! saved FITS file) and the overlap check against the leader's mount-move log.

#![allow(
    dead_code,
    reason = "each test binary uses a different subset of the helpers"
)]

use ferrosky_client::{Client, ClientConfig};
use ferrosky_core::frame::FramePool;
use ferrosky_imageio::{Card, CardValue};
use ferrosky_proto::coord::{CoordHistoryDto, CoordKind, CoordPhase, PeerLink};
use ferrosky_proto::{DeviceKindDto, ImageListQuery, JobState};
use ferrosky_sequencer::{Node, SequenceDoc};
use ferrosky_testkit::daemon::Daemon;
use ferrosky_testkit::group::{FOLLOWER, Group, GroupOptions, spawn_pair};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;
use tokio::sync::{Semaphore, SemaphorePermit};
use uuid::Uuid;

/// Generous limit of every wait (a criterion test itself runs well under a minute).
pub const WAIT: Duration = Duration::from_secs(60);
/// One-second heartbeats, link lost after three seconds.
pub const FAST_LINK: &str = "heartbeat_s = 1\nlink_lost_s = 3\n";
/// Simulator setup of both rigs: small frames, a fast mount, the plate-solve simulator.
const SIM: &str =
    "[platesolve]\nsimulator = true\n[sim.mount]\nslewRateDegS = 60.0\nflipSeconds = 1.0\n";
/// Clock and event-path slack when exposure intervals are compared with motion windows.
pub const SLACK_MS: i64 = 100;

/// At most this many pairs run at once, so real-time exposures keep their timing on a loaded
/// build machine.
static SLOTS: Semaphore = Semaphore::const_new(4);

/// A slot for one pair; hold it for the whole test.
pub async fn slot() -> SemaphorePermit<'static> {
    SLOTS
        .acquire()
        .await
        .expect("the slot semaphore is never closed")
}

/// A client with the admin token of `daemon`.
pub fn client(daemon: &Daemon) -> Client {
    Client::with_http_builder(
        ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        reqwest::Client::builder().no_proxy(),
    )
    .expect("client")
}

/// Wait until `probe` holds.
pub async fn until<F, Fut>(what: &str, mut probe: F)
where
    F: FnMut() -> Fut,
    Fut: Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    while !probe().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Extra configuration of a pair.
#[derive(Default)]
pub struct PairOptions<'a> {
    /// Extra `[peers]` lines of the leader.
    pub leader_peers: &'a str,
    /// Extra `[peers]` lines of the follower.
    pub follower_peers: &'a str,
    /// Extra `[sim]` sub-sections of the follower (for example its safety flag).
    pub follower_sim: &'a str,
    /// Connect the leader's mount and unpark it.
    pub leader_mount: bool,
}

/// A running pair with its clients.
pub struct Pair {
    /// The processes.
    pub group: Group,
    /// Client of `rig-a`.
    pub leader: Client,
    /// Client of `rig-b`.
    pub follower: Client,
}

/// Start a pair, wait for the link, connect both cameras (and the leader's mount).
pub async fn pair(root: &Path, options: PairOptions<'_>) -> Pair {
    let group = spawn_pair(
        root,
        GroupOptions {
            leader_peers: format!("{FAST_LINK}{}", options.leader_peers),
            follower_peers: format!("{FAST_LINK}{}", options.follower_peers),
            leader_deployment: Some(SIM.to_owned()),
            follower_deployment: Some(format!("{SIM}{}", options.follower_sim)),
        },
    )
    .await
    .expect("pair");
    let leader = client(&group.leader);
    let follower = client(&group.follower);
    until("the link to come up", || async {
        link_up(&leader, &follower).await
    })
    .await;
    for client in [&leader, &follower] {
        client
            .connect_and_wait(DeviceKindDto::Camera, None, WAIT)
            .await
            .expect("camera");
    }
    if options.leader_mount {
        leader
            .connect_and_wait(DeviceKindDto::Mount, None, WAIT)
            .await
            .expect("mount");
        leader.mount_unpark().await.expect("unpark");
    }
    Pair {
        group,
        leader,
        follower,
    }
}

/// Both sides see the link up.
pub async fn link_up(leader: &Client, follower: &Client) -> bool {
    let leader_sees = leader.coordination().await.is_ok_and(|snapshot| {
        snapshot
            .peers
            .iter()
            .any(|peer| peer.instance == FOLLOWER && peer.link == PeerLink::Up)
    });
    leader_sees
        && follower
            .coordination()
            .await
            .is_ok_and(|snapshot| snapshot.leader_link == Some(PeerLink::Up))
}

/// A node with parameters.
pub fn node(kind: &str, params: Value) -> Node {
    let mut node = Node::new(kind);
    if let Value::Object(params) = params {
        node.params = params;
    }
    node
}

/// A saved light batch of `count` frames.
pub fn lights(exposure_s: f64, count: u32) -> Node {
    node(
        "imaging.takeExposure",
        json!({"exposureS": exposure_s, "count": count, "type": "light", "save": true}),
    )
}

/// A sequential container.
pub fn sequential(items: Vec<Node>, triggers: Vec<Node>) -> Node {
    let mut root = Node::new("container.sequential");
    root.items = items;
    root.triggers = triggers;
    root
}

/// A dither trigger after every `count` exposures.
pub fn dither_every(count: u32) -> Node {
    node("trigger.ditherAfterExposures", json!({"count": count}))
}

/// Load `root` and start it; returns the run job id.
pub async fn start(client: &Client, root: Node) -> Uuid {
    client
        .sequencer_load(&SequenceDoc::new(root), None)
        .await
        .expect("load");
    client.sequencer_start(false, None).await.expect("start").id
}

/// Wait for a run and assert its final state.
pub async fn finish(client: &Client, job: Uuid, expected: JobState) {
    let done = client.wait_job(job, WAIT * 2).await.expect("job");
    assert_eq!(done.state, expected, "{:?}", done.error);
}

/// One frame: exposure interval and the group keywords.
#[derive(Clone, Debug)]
pub struct Frame {
    /// Image id.
    pub id: Uuid,
    /// Exposure start, ms since the epoch.
    pub start_ms: i64,
    /// Exposure end, ms since the epoch.
    pub end_ms: i64,
    /// FITS cards of the saved file.
    pub cards: Vec<Card>,
}

impl Frame {
    /// A logical card.
    pub fn flag(&self, key: &str) -> Option<bool> {
        self.cards
            .iter()
            .find(|card| card.key == key)
            .and_then(|card| match card.value {
                CardValue::Bool(value) => Some(value),
                _ => None,
            })
    }

    /// A string card.
    pub fn text(&self, key: &str) -> Option<&str> {
        self.cards
            .iter()
            .find(|card| card.key == key)
            .and_then(|card| match &card.value {
                CardValue::Str(value) => Some(value.as_str()),
                _ => None,
            })
    }
}

/// Every saved light frame of `client`, oldest first. Waits until `at_least` are saved.
pub async fn frames(client: &Client, at_least: usize) -> Vec<Frame> {
    let query = ImageListQuery {
        saved_only: Some(true),
        limit: Some(500),
        ..ImageListQuery::default()
    };
    let deadline = tokio::time::Instant::now() + WAIT;
    let ids: Vec<Uuid> = loop {
        let ids: Vec<Uuid> = client.images(&query).await.map_or_else(
            |_| Vec::new(),
            |page| page.items.into_iter().map(|item| item.id).collect(),
        );
        if ids.len() >= at_least {
            break ids;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {at_least} saved frames ({} so far)",
            ids.len()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let mut frames = Vec::new();
    for id in ids {
        let image = client.image(id).await.expect("image");
        let exposure = image.metadata.exposure.expect("exposure metadata");
        let start_ms = exposure.started_at.0.as_millisecond();
        let end_ms = start_ms + (exposure.duration_s * 1000.0).round() as i64;
        let path = image.file.expect("saved file").path;
        let (_, cards) =
            ferrosky_imageio::read_fits(Path::new(&path), &FramePool::new(1)).expect("fits");
        frames.push(Frame {
            id,
            start_ms,
            end_ms,
            cards,
        });
    }
    frames.sort_by_key(|frame| frame.start_ms);
    frames
}

/// A mount-move window in ms since the epoch.
#[derive(Clone, Copy, Debug)]
pub struct Window {
    /// Start.
    pub from_ms: i64,
    /// End.
    pub to_ms: i64,
    /// Whether a barrier (not an observed mount state) produced it.
    pub barrier: bool,
}

/// The leader's mount-move log: barrier windows, and observed slews and pulses. An observed
/// window that starts inside a barrier window ends at the latest when the barrier released:
/// the release waited for the mount to report it stopped, and the observation of that report
/// can lag it by an event hop.
pub fn motion(history: &CoordHistoryDto) -> Vec<Window> {
    let barriers: Vec<Window> = history
        .motion
        .iter()
        .filter(|window| window.request_id.is_some())
        .map(|window| Window {
            from_ms: window.from.0.as_millisecond(),
            to_ms: window.to.0.as_millisecond(),
            barrier: true,
        })
        .collect();
    let observed = history
        .motion
        .iter()
        .filter(|window| window.request_id.is_none())
        .map(|window| {
            let from_ms = window.from.0.as_millisecond();
            let mut to_ms = window.to.0.as_millisecond();
            if let Some(barrier) = barriers
                .iter()
                .find(|barrier| barrier.from_ms <= from_ms && from_ms <= barrier.to_ms)
            {
                to_ms = to_ms.min(barrier.to_ms);
            }
            Window {
                from_ms,
                to_ms,
                barrier: false,
            }
        });
    barriers.iter().copied().chain(observed).collect()
}

/// Whether `frame` overlaps `window` (beyond the slack).
pub fn overlaps(frame: &Frame, window: &Window) -> bool {
    frame.start_ms + SLACK_MS < window.to_ms && window.from_ms + SLACK_MS < frame.end_ms
}

/// Assert that no frame overlaps a mount move; with `allow_flagged`, frames flagged
/// `FSKDIST=T` are exempt.
pub fn assert_no_overlap(who: &str, frames: &[Frame], windows: &[Window], allow_flagged: bool) {
    for frame in frames {
        if allow_flagged && frame.flag("FSKDIST") == Some(true) {
            continue;
        }
        for window in windows {
            assert!(
                !overlaps(frame, window),
                "{who} frame {} ({}..{}) overlaps a mount move {window:?}",
                frame.id,
                frame.start_ms,
                frame.end_ms
            );
        }
    }
}

/// Released requests of `kind` in the leader's history.
pub fn released(
    history: &CoordHistoryDto,
    kind: CoordKind,
) -> Vec<ferrosky_proto::coord::CoordRequestDto> {
    history
        .requests
        .iter()
        .filter(|request| request.kind == kind && request.phase == CoordPhase::Released)
        .cloned()
        .collect()
}

/// Release time of a request in ms.
pub fn released_ms(request: &ferrosky_proto::coord::CoordRequestDto) -> i64 {
    request.released_at.expect("released").0.as_millisecond()
}

/// Executing time of a request in ms.
pub fn executing_ms(request: &ferrosky_proto::coord::CoordRequestDto) -> i64 {
    request.executing_at.expect("executing").0.as_millisecond()
}

/// Wait until the camera of `client` is exposing.
pub async fn exposing(client: &Client) {
    until("an exposure", || async {
        client.camera_state().await.is_ok_and(|state| {
            state
                .status
                .is_some_and(|status| status.state == ferrosky_proto::CameraStateKind::Exposing)
        })
    })
    .await;
}

/// A `dither` request of the group.
pub fn dither_request() -> ferrosky_proto::coord::CoordRequestBody {
    ferrosky_proto::coord::CoordRequestBody {
        id: None,
        kind: CoordKind::Dither,
        params: Value::Null,
        scope: ferrosky_proto::coord::CoordScope::Group,
        reason: None,
    }
}

/// Count of saved light frames.
pub async fn saved(client: &Client) -> usize {
    client
        .images(&ImageListQuery {
            saved_only: Some(true),
            limit: Some(500),
            ..ImageListQuery::default()
        })
        .await
        .map_or(0, |page| page.items.len())
}
