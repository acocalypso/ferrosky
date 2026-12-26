// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The M11 exit criteria with two simulator daemons on one host (T96). Overlap is judged from
//! each saved frame's exposure interval (image metadata) against the leader's mount-move log
//! (`GET coordination/history`); both daemons share the host clock.

use super::support::{
    Frame, PairOptions, WAIT, assert_no_overlap, dither_every, dither_request, executing_ms,
    exposing, finish, frames, lights, link_up, motion, node, pair, released, released_ms, saved,
    sequential, slot, start, until,
};
use ferrosky_proto::coord::{
    CoordKind, CoordPhase, CoordRequestBody, CoordScope, HoldBody, PeerAckState, PeerLink,
};
use ferrosky_proto::{DeviceKindDto, JobState, PierSideDto};
use ferrosky_sequencer::runtime::RunStatus;
use ferrosky_testkit::group::{FOLLOWER, Group, LEADER};
use serde_json::json;
use std::time::Duration;

fn now_ms() -> i64 {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock after 1970");
    i64::try_from(since.as_millis()).expect("milliseconds fit")
}

fn notification(kind: CoordKind) -> CoordRequestBody {
    CoordRequestBody {
        id: None,
        kind,
        params: json!({}),
        scope: CoordScope::Group,
        reason: None,
    }
}

/// Frames that ended before `ms` and frames that started after it.
fn around(frames: &[Frame], before_ms: i64, after_ms: i64) -> (usize, usize) {
    (
        frames.iter().filter(|f| f.end_ms <= before_ms).count(),
        frames.iter().filter(|f| f.start_ms >= after_ms).count(),
    )
}

// Criterion 1 -----------------------------------------------------------------------------

#[tokio::test]
async fn follower_dither_trigger_dithers_once_without_overlap() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let leader_run = start(&pair.leader, sequential(vec![lights(1.5, 5)], Vec::new())).await;
    exposing(&pair.leader).await;
    let follower_run = start(
        &pair.follower,
        sequential(
            vec![
                sequential(vec![lights(1.0, 1)], vec![dither_every(1)]),
                lights(1.0, 2),
            ],
            Vec::new(),
        ),
    )
    .await;
    finish(&pair.follower, follower_run, JobState::Succeeded).await;
    finish(&pair.leader, leader_run, JobState::Succeeded).await;

    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    let dithers = released(&history, CoordKind::Dither);
    assert_eq!(dithers.len(), 1, "exactly one dither: {history:?}");
    assert_eq!(
        history
            .requests
            .iter()
            .filter(|r| r.kind == CoordKind::Dither)
            .count(),
        1
    );
    let dither = &dithers[0];
    assert_eq!(dither.initiator.instance, FOLLOWER);
    let windows = motion(&history);
    assert!(windows.iter().any(|w| w.barrier), "{history:?}");
    let leader_frames = frames(&pair.leader, 5).await;
    let follower_frames = frames(&pair.follower, 3).await;
    assert_eq!(follower_frames.len(), 3);
    assert_no_overlap(LEADER, &leader_frames, &windows, false);
    assert_no_overlap(FOLLOWER, &follower_frames, &windows, false);
    // Both sequences paused before the dither and resumed after its settle.
    let (exec, rel) = (executing_ms(dither), released_ms(dither));
    for (who, frames) in [(LEADER, &leader_frames), (FOLLOWER, &follower_frames)] {
        let (before, after) = around(frames, exec, rel);
        assert!(
            before >= 1 && after >= 1,
            "{who}: {before} before, {after} after"
        );
    }
}

#[tokio::test]
async fn simultaneous_dither_triggers_coalesce() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_peers: "coalesce_s = 10\n",
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let plan = || {
        sequential(
            vec![
                sequential(vec![lights(1.0, 1)], vec![dither_every(1)]),
                lights(1.0, 1),
            ],
            Vec::new(),
        )
    };
    let (leader_run, follower_run) =
        tokio::join!(start(&pair.leader, plan()), start(&pair.follower, plan()));
    finish(&pair.leader, leader_run, JobState::Succeeded).await;
    finish(&pair.follower, follower_run, JobState::Succeeded).await;
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    let dithers: Vec<_> = history
        .requests
        .iter()
        .filter(|r| r.kind == CoordKind::Dither)
        .collect();
    assert_eq!(dithers.len(), 1, "two triggers, one dither: {history:?}");
    assert_eq!(dithers[0].phase, CoordPhase::Released);
    let windows = motion(&history);
    assert_no_overlap(LEADER, &frames(&pair.leader, 2).await, &windows, false);
    assert_no_overlap(FOLLOWER, &frames(&pair.follower, 2).await, &windows, false);
}

// Criterion 2 -----------------------------------------------------------------------------

#[tokio::test]
async fn max_wait_exceeded_aborts_the_follower_exposure() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            follower_peers: "max_wait_s = 1\n",
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let run = start(&pair.follower, sequential(vec![lights(5.0, 2)], Vec::new())).await;
    exposing(&pair.follower).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let request = pair.leader.coord_request(&dither_request()).await.unwrap();
    until("the dither release", || async {
        pair.leader
            .coord_request_get(request.id)
            .await
            .is_ok_and(|r| r.phase == CoordPhase::Released)
    })
    .await;
    finish(&pair.follower, run, JobState::Succeeded).await;
    let dither = pair.leader.coord_request_get(request.id).await.unwrap();
    let frames = frames(&pair.follower, 2).await;
    // The aborted exposure was discarded and retaken after the release: the batch still has
    // two frames, and both started after the dither.
    assert_eq!(frames.len(), 2, "{frames:?}");
    assert!(
        frames.iter().all(|f| f.start_ms >= released_ms(&dither)),
        "the first exposure was aborted and retaken: {frames:?} {dither:?}"
    );
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    assert_no_overlap(FOLLOWER, &frames, &motion(&history), false);
    assert!(frames.iter().all(|f| f.flag("FSKDIST") == Some(false)));
}

#[tokio::test]
async fn late_follower_frame_is_flagged_disturbed() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_peers: "max_wait_s = 1\nprepare_timeout_s = 2\n",
            follower_peers: "max_wait_s = 60\n",
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let run = start(&pair.follower, sequential(vec![lights(8.0, 1)], Vec::new())).await;
    exposing(&pair.follower).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let request = pair.leader.coord_request(&dither_request()).await.unwrap();
    finish(&pair.follower, run, JobState::Succeeded).await;
    let dither = pair.leader.coord_request_get(request.id).await.unwrap();
    assert_eq!(dither.phase, CoordPhase::Released, "{dither:?}");
    let follower = dither
        .peers
        .iter()
        .find(|peer| peer.instance == FOLLOWER)
        .expect("the follower took part");
    assert_eq!(follower.state, PeerAckState::Late, "{dither:?}");
    let frames = frames(&pair.follower, 1).await;
    assert_eq!(frames.len(), 1);
    // The leader did not wait for the exposure: the frame overlaps the dither and says so.
    assert!(frames[0].start_ms < executing_ms(&dither) && released_ms(&dither) < frames[0].end_ms);
    assert_eq!(
        frames[0].flag("FSKDIST"),
        Some(true),
        "{:?}",
        frames[0].cards
    );
}

// Criterion 3 -----------------------------------------------------------------------------

/// Put the leader's mount six sidereal minutes past upper transit on the pre-flip side.
async fn before_flip(pair: &super::support::Pair) {
    let leader = &pair.leader;
    // The flip checks the safety monitor before and while it moves the mount.
    leader
        .connect_and_wait(DeviceKindDto::SafetyMonitor, None, WAIT)
        .await
        .unwrap();
    let status = leader.mount_state().await.unwrap().status.unwrap();
    let st = status.sidereal_time_deg.unwrap();
    let latitude = status.site.unwrap().latitude_deg;
    let job = leader
        .mount_slew(&ferrosky_proto::mount::SlewRequest {
            target: Some(ferrosky_proto::Coordinates {
                ra_deg: (st - 1.5).rem_euclid(360.0),
                dec_deg: latitude,
                epoch: ferrosky_proto::EpochDto::Jnow,
            }),
            alt_az: None,
            guard: None,
        })
        .await
        .unwrap();
    assert_eq!(
        leader.wait_job(job.id, WAIT).await.unwrap().state,
        JobState::Succeeded
    );
    let job = leader.mount_flip().await.unwrap();
    assert_eq!(
        leader.wait_job(job.id, WAIT).await.unwrap().state,
        JobState::Succeeded
    );
    let status = leader.mount_state().await.unwrap().status.unwrap();
    assert_eq!(status.pier_side, PierSideDto::East);
}

#[tokio::test]
async fn meridian_flip_pauses_and_resumes_both() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    before_flip(&pair).await;
    let follower_run = start(&pair.follower, sequential(vec![lights(1.0, 6)], Vec::new())).await;
    exposing(&pair.follower).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let flip = node("trigger.meridianFlip", json!({"recenter": false}));
    let leader_run = start(
        &pair.leader,
        sequential(
            vec![sequential(vec![lights(1.0, 2)], vec![flip])],
            Vec::new(),
        ),
    )
    .await;
    finish(&pair.leader, leader_run, JobState::Succeeded).await;
    finish(&pair.follower, follower_run, JobState::Succeeded).await;
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    let flips = released(&history, CoordKind::MeridianFlip);
    assert_eq!(flips.len(), 1, "{history:?}");
    let status = pair.leader.mount_state().await.unwrap().status.unwrap();
    assert_eq!(status.pier_side, PierSideDto::West, "the leader flipped");
    let windows = motion(&history);
    let leader_frames = frames(&pair.leader, 2).await;
    let follower_frames = frames(&pair.follower, 6).await;
    assert_no_overlap(LEADER, &leader_frames, &windows, false);
    assert_no_overlap(FOLLOWER, &follower_frames, &windows, false);
    let (exec, rel) = (executing_ms(&flips[0]), released_ms(&flips[0]));
    let (before, after) = around(&follower_frames, exec, rel);
    assert!(
        before >= 1 && after >= 1,
        "follower paused and resumed: {before} {after}"
    );
    assert!(leader_frames.iter().all(|f| f.start_ms >= rel));
}

#[tokio::test]
async fn centering_pauses_and_resumes_both() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let status = pair.leader.mount_state().await.unwrap().status.unwrap();
    let here = status.coordinates_j2000.unwrap();
    let target = json!({"raDeg": (here.ra_deg + 3.0).rem_euclid(360.0), "decDeg": here.dec_deg, "epoch": "j2000"});
    let follower_run = start(&pair.follower, sequential(vec![lights(1.0, 8)], Vec::new())).await;
    exposing(&pair.follower).await;
    let leader_run = start(
        &pair.leader,
        sequential(
            vec![
                node("mount.slew", json!({ "target": target })),
                lights(1.0, 1),
                node(
                    "plateSolve.center",
                    json!({"target": target, "capture": {"exposureS": 1.0}}),
                ),
                lights(1.0, 1),
            ],
            Vec::new(),
        ),
    )
    .await;
    finish(&pair.leader, leader_run, JobState::Succeeded).await;
    finish(&pair.follower, follower_run, JobState::Succeeded).await;
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    assert_eq!(
        released(&history, CoordKind::TargetChange).len(),
        1,
        "{history:?}"
    );
    let centering = released(&history, CoordKind::Centering);
    assert_eq!(centering.len(), 1, "{history:?}");
    let windows = motion(&history);
    let follower_frames = frames(&pair.follower, 8).await;
    assert_no_overlap(LEADER, &frames(&pair.leader, 2).await, &windows, false);
    assert_no_overlap(FOLLOWER, &follower_frames, &windows, false);
    let (exec, rel) = (executing_ms(&centering[0]), released_ms(&centering[0]));
    let (before, after) = around(&follower_frames, exec, rel);
    assert!(
        before >= 1 && after >= 1,
        "follower paused and resumed: {before} {after}"
    );
}

// Criterion 4 -----------------------------------------------------------------------------

#[tokio::test]
async fn follower_autofocus_hold_defers_the_leader_dither() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let hold = pair
        .follower
        .coord_hold(&HoldBody {
            reason: "autofocus".into(),
            ttl_s: 120,
        })
        .await
        .unwrap();
    let snapshot = pair.leader.coordination().await.unwrap();
    assert!(
        snapshot
            .holds
            .iter()
            .any(|h| h.id == hold.id && h.reason == "autofocus" && h.instance == FOLLOWER),
        "{snapshot:?}"
    );
    let request = pair.leader.coord_request(&dither_request()).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let waiting = pair.leader.coord_request_get(request.id).await.unwrap();
    assert_eq!(
        waiting.phase,
        CoordPhase::Requested,
        "the hold defers the dither"
    );
    let released_hold = now_ms();
    pair.follower.coord_release_hold(hold.id).await.unwrap();
    until("the dither release", || async {
        pair.leader
            .coord_request_get(request.id)
            .await
            .is_ok_and(|r| r.phase == CoordPhase::Released)
    })
    .await;
    let dither = pair.leader.coord_request_get(request.id).await.unwrap();
    assert!(executing_ms(&dither) >= released_hold, "{dither:?}");
}

// Criterion 6 -----------------------------------------------------------------------------

/// Right ascension in degrees from an `OBJCTRA` card (`HH MM SS.ss`).
fn ra_deg(text: &str) -> Option<f64> {
    let parts: Vec<f64> = text
        .split_whitespace()
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [h, m, s] = parts[..] else { return None };
    Some((h + m / 60.0 + s / 3600.0) * 15.0)
}

async fn target_change(follow: bool) {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let policy = if follow {
        "follow_target = true\n"
    } else {
        "follow_target = false\n"
    };
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_peers: policy,
            follower_peers: policy,
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let status = pair.leader.mount_state().await.unwrap().status.unwrap();
    let here = status.coordinates_j2000.unwrap();
    let ra = (here.ra_deg + 5.0).rem_euclid(360.0);
    // One item per frame: a capture item takes the target when it starts.
    let follower_run = start(
        &pair.follower,
        sequential((0..6).map(|_| lights(1.0, 1)).collect(), Vec::new()),
    )
    .await;
    exposing(&pair.follower).await;
    let leader_run = start(
        &pair.leader,
        sequential(
            vec![node(
                "mount.slew",
                json!({"target": {"raDeg": ra, "decDeg": here.dec_deg, "epoch": "j2000"}}),
            )],
            Vec::new(),
        ),
    )
    .await;
    finish(&pair.leader, leader_run, JobState::Succeeded).await;
    finish(&pair.follower, follower_run, JobState::Succeeded).await;
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    let change = released(&history, CoordKind::TargetChange);
    assert_eq!(change.len(), 1, "{history:?}");
    let shared = pair.leader.coordination().await.unwrap().shared_target;
    assert!(shared.is_some_and(|t| (t.ra_deg - ra).abs() < 1e-6));
    let frames = frames(&pair.follower, 6).await;
    let after: Vec<&Frame> = frames
        .iter()
        .filter(|f| f.start_ms >= released_ms(&change[0]))
        .collect();
    assert!(!after.is_empty(), "frames after the target change");
    for frame in after {
        let adopted = frame
            .text("OBJCTRA")
            .and_then(ra_deg)
            .is_some_and(|value| (value - ra).abs() < 1.0 / 60.0);
        assert_eq!(adopted, follow, "{:?}", frame.cards);
    }
    assert_no_overlap(FOLLOWER, &frames, &motion(&history), false);
}

#[tokio::test]
async fn target_change_propagates_with_follow_target() {
    target_change(true).await;
}

#[tokio::test]
async fn target_change_ignored_without_follow_target() {
    target_change(false).await;
}

// Criterion 7 -----------------------------------------------------------------------------

fn dithering_plan(frames: usize) -> ferrosky_sequencer::Node {
    sequential(
        (0..frames).map(|_| lights(1.0, 1)).collect(),
        vec![dither_every(1)],
    )
}

#[tokio::test]
async fn leader_kill_continue_policy_marks_frames_without_dither() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let mut pair = pair(
        temp.path(),
        PairOptions {
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let run = start(&pair.follower, dithering_plan(7)).await;
    until("the first frame", || async {
        saved(&pair.follower).await >= 1
    })
    .await;
    pair.group.kill_leader().await.unwrap();
    let killed = now_ms();
    finish(&pair.follower, run, JobState::Succeeded).await;
    let snapshot = pair.follower.coordination().await.unwrap();
    assert_eq!(snapshot.leader_link, Some(PeerLink::Lost));
    let frames = frames(&pair.follower, 7).await;
    assert_eq!(frames.len(), 7);
    let lost: Vec<&Frame> = frames
        .iter()
        .filter(|f| f.start_ms > killed + 3_000 + 1_000)
        .collect();
    assert!(!lost.is_empty(), "frames taken without the leader");
    for frame in lost {
        assert_eq!(frame.flag("FSKDITH"), Some(false), "{:?}", frame.cards);
    }
    assert_eq!(
        frames[0].flag("FSKDITH"),
        Some(true),
        "{:?}",
        frames[0].cards
    );
}

#[tokio::test]
async fn leader_kill_pause_policy_pauses_the_follower() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let mut pair = pair(
        temp.path(),
        PairOptions {
            follower_peers: "on_leader_lost = \"pause\"\n",
            ..PairOptions::default()
        },
    )
    .await;
    let run = start(
        &pair.follower,
        sequential(vec![lights(1.0, 40)], Vec::new()),
    )
    .await;
    until("the first frame", || async {
        saved(&pair.follower).await >= 1
    })
    .await;
    pair.group.kill_leader().await.unwrap();
    until("the follower to see the leader lost", || async {
        pair.follower
            .coordination()
            .await
            .is_ok_and(|s| s.leader_link == Some(PeerLink::Lost))
    })
    .await;
    // The exposure in flight finishes; then the follower waits at the frame boundary.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let paused = saved(&pair.follower).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(saved(&pair.follower).await, paused, "the follower paused");
    pair.group.restart_leader().await.unwrap();
    let leader = super::support::client(&pair.group.leader);
    until("the link to come back", || async {
        link_up(&leader, &pair.follower).await
    })
    .await;
    until("the follower to resume", || async {
        saved(&pair.follower).await > paused
    })
    .await;
    pair.follower.sequencer_stop().await.unwrap();
    finish(&pair.follower, run, JobState::Cancelled).await;
}

#[tokio::test]
async fn follower_resumes_dithering_after_leader_restart() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let mut pair = pair(
        temp.path(),
        PairOptions {
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    pair.group.kill_leader().await.unwrap();
    until("the follower to see the leader lost", || async {
        pair.follower
            .coordination()
            .await
            .is_ok_and(|s| s.leader_link == Some(PeerLink::Lost))
    })
    .await;
    pair.group.restart_leader().await.unwrap();
    let leader = super::support::client(&pair.group.leader);
    until("the link to come back", || async {
        link_up(&leader, &pair.follower).await
    })
    .await;
    leader
        .connect_and_wait(DeviceKindDto::Mount, None, WAIT)
        .await
        .unwrap();
    leader.mount_unpark().await.unwrap();
    let run = start(&pair.follower, dithering_plan(2)).await;
    finish(&pair.follower, run, JobState::Succeeded).await;
    let history = leader.coord_history(Some(100)).await.unwrap();
    let dithers = released(&history, CoordKind::Dither);
    assert!(!dithers.is_empty(), "{history:?}");
    assert!(dithers.iter().all(|d| d.initiator.instance == FOLLOWER));
    let frames = frames(&pair.follower, 2).await;
    assert!(frames.iter().all(|f| f.flag("FSKDITH") == Some(true)));
}

// Criterion 8 -----------------------------------------------------------------------------

#[tokio::test]
async fn follower_kill_leader_drops_it_from_barriers() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let mut pair = pair(
        temp.path(),
        PairOptions {
            leader_peers: "prepare_timeout_s = 50\n",
            follower_peers: "max_wait_s = 60\n",
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let _run = start(
        &pair.follower,
        sequential(vec![lights(30.0, 1)], Vec::new()),
    )
    .await;
    exposing(&pair.follower).await;
    let request = pair.leader.coord_request(&dither_request()).await.unwrap();
    until("the dither to wait for the follower", || async {
        pair.leader
            .coord_request_get(request.id)
            .await
            .is_ok_and(|r| {
                r.phase == CoordPhase::Preparing
                    && r.peers
                        .iter()
                        .any(|p| p.instance == FOLLOWER && p.state == PeerAckState::Pending)
            })
    })
    .await;
    pair.group.kill_follower().await.unwrap();
    let killed = now_ms();
    until("the dither release", || async {
        pair.leader
            .coord_request_get(request.id)
            .await
            .is_ok_and(|r| r.phase == CoordPhase::Released)
    })
    .await;
    let dither = pair.leader.coord_request_get(request.id).await.unwrap();
    assert!(
        released_ms(&dither) - killed < 20_000,
        "dropped after the link loss, not the 50 s prepare timeout: {dither:?}"
    );
    let follower = dither
        .peers
        .iter()
        .find(|p| p.instance == FOLLOWER)
        .unwrap();
    assert_eq!(follower.state, PeerAckState::Dropped, "{dither:?}");
    // The leader keeps imaging and dithering alone. A dither within 5 s (`coalesce_s`) of the
    // request above would count as the same one.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let run = start(&pair.leader, dithering_plan(2)).await;
    finish(&pair.leader, run, JobState::Succeeded).await;
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    let later = released(&history, CoordKind::Dither)
        .into_iter()
        .filter(|d| d.id != request.id)
        .collect::<Vec<_>>();
    assert_ne!(later.len(), 0, "no dither was released: {history:?}");
    assert!(
        later
            .iter()
            .all(|d| d.peers.iter().all(|p| p.instance != FOLLOWER)),
        "{later:?}"
    );
}

// Criterion 9 -----------------------------------------------------------------------------

#[tokio::test]
async fn follower_safety_unsafe_parks_leader_and_stops_both() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let flag_config = Group::safety_flag_config(temp.path(), FOLLOWER);
    let pair = pair(
        temp.path(),
        PairOptions {
            follower_sim: &flag_config,
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    pair.follower
        .connect_and_wait(DeviceKindDto::SafetyMonitor, None, WAIT)
        .await
        .unwrap();
    let leader_run = start(&pair.leader, sequential(vec![lights(1.0, 60)], Vec::new())).await;
    let follower_run = start(
        &pair.follower,
        sequential(vec![lights(1.0, 60)], Vec::new()),
    )
    .await;
    exposing(&pair.leader).await;
    exposing(&pair.follower).await;
    std::fs::write(pair.group.safety_flag(FOLLOWER), b"unsafe").unwrap();
    finish(&pair.follower, follower_run, JobState::Cancelled).await;
    finish(&pair.leader, leader_run, JobState::Cancelled).await;
    until("the leader's park", || async {
        pair.leader
            .mount_state()
            .await
            .is_ok_and(|s| s.status.is_some_and(|status| status.at_park))
    })
    .await;
    // The device publishes at_park before the park executor returns and the
    // coordinator releases the barrier. Wait for that separate transition.
    until("the safety release", || async {
        pair.leader
            .coord_history(Some(100))
            .await
            .is_ok_and(|h| !released(&h, CoordKind::SafetyUnsafe).is_empty())
    })
    .await;
    let history = pair.leader.coord_history(Some(100)).await.unwrap();
    let unsafe_requests = released(&history, CoordKind::SafetyUnsafe);
    assert_eq!(unsafe_requests.len(), 1, "{history:?}");
    assert_eq!(unsafe_requests[0].initiator.instance, FOLLOWER);
    for client in [&pair.leader, &pair.follower] {
        let state = client.sequencer_state().await.unwrap();
        assert_ne!(state.status, RunStatus::Running);
    }
}

// Policies ---------------------------------------------------------------------------------

#[tokio::test]
async fn guiding_lost_pauses_and_flags_frames() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(temp.path(), PairOptions::default()).await;
    pair.leader
        .coord_request(&notification(CoordKind::GuidingStarted))
        .await
        .unwrap();
    let run = start(
        &pair.follower,
        sequential(vec![lights(1.0, 40)], Vec::new()),
    )
    .await;
    until("two frames", || async { saved(&pair.follower).await >= 2 }).await;
    let lost_at = now_ms();
    pair.leader
        .coord_request(&notification(CoordKind::GuidingLost))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let paused = saved(&pair.follower).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(saved(&pair.follower).await, paused, "the follower paused");
    pair.leader
        .coord_request(&notification(CoordKind::GuidingRecovered))
        .await
        .unwrap();
    until("the follower to resume", || async {
        saved(&pair.follower).await > paused + 1
    })
    .await;
    pair.follower.sequencer_stop().await.unwrap();
    finish(&pair.follower, run, JobState::Cancelled).await;
    let frames = frames(&pair.follower, paused + 2).await;
    assert!(
        frames
            .iter()
            .any(|f| f.end_ms < lost_at && f.flag("FSKGUIDE") == Some(true)),
        "a steady frame before the loss"
    );
    assert!(
        frames
            .iter()
            .any(|f| f.end_ms >= lost_at && f.flag("FSKGUIDE") == Some(false)),
        "the frame during the loss is flagged"
    );
}

#[tokio::test]
async fn group_sequence_start_and_stop_follow_the_leader() {
    let _slot = slot().await;
    let temp = tempfile::tempdir().unwrap();
    let pair = pair(
        temp.path(),
        PairOptions {
            leader_peers: "follow_group_sequence = true\n",
            follower_peers: "follow_group_sequence = true\n",
            ..PairOptions::default()
        },
    )
    .await;
    pair.follower
        .sequencer_load(
            &ferrosky_sequencer::SequenceDoc::new(sequential(vec![lights(1.0, 40)], Vec::new())),
            None,
        )
        .await
        .unwrap();
    let leader_run = start(&pair.leader, sequential(vec![lights(1.0, 40)], Vec::new())).await;
    until("the follower to start with the leader", || async {
        pair.follower
            .sequencer_state()
            .await
            .is_ok_and(|s| s.status == RunStatus::Running)
    })
    .await;
    pair.leader.sequencer_stop().await.unwrap();
    finish(&pair.leader, leader_run, JobState::Cancelled).await;
    until("the follower to stop with the leader", || async {
        pair.follower
            .sequencer_state()
            .await
            .is_ok_and(|s| s.status != RunStatus::Running)
    })
    .await;
}
