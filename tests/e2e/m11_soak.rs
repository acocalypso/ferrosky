// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! M11 soak test (T96): two simulator daemons run randomized dithering sequences for a long
//! time, with random follower holds and one leader and one follower restart per ten minutes.
//!
//! ```sh
//! FERROSKY_M11_SOAK_MINUTES=30 FERROSKY_M11_SOAK_SEED=<n> \
//!   cargo test -p ferrosky-e2e --test m11_soak -- --ignored --nocapture
//! ```

#[path = "m11_group/support.rs"]
mod support;

use ferrosky_client::Client;
use ferrosky_proto::DeviceKindDto;
use ferrosky_proto::coord::{CoordHistoryDto, CoordPhase, CoordRequestDto, HoldBody};
use ferrosky_testkit::group::{FOLLOWER, LEADER};
use std::collections::HashMap;
use std::time::{Duration, Instant};
use support::{
    Frame, PairOptions, WAIT, Window, client, dither_every, lights, link_up, motion, pair,
    sequential, start, until,
};
use uuid::Uuid;

/// Barrier timeouts of the soak group (seconds).
const PREPARE_S: i64 = 8;
const SETTLE_S: i64 = 10;

/// `xorshift64*`: small, seeded and good enough for test schedules.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn range(&mut self, low: u64, high: u64) -> u64 {
        low + self.next() % (high - low + 1)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.range(1, 100) <= percent
    }
}

fn env_u64(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
}

/// A random plan: 2 to 5 frames of 1 to 8 s, a dither every 1 to 3 frames.
fn plan(rng: &mut Rng) -> ferrosky_sequencer::Node {
    let frames = rng.range(2, 5);
    let items = (0..frames)
        .map(|_| lights(rng.range(1, 8) as f64, 1))
        .collect();
    let every = rng.range(1, 3) as u32;
    sequential(items, vec![dither_every(every)])
}

/// Everything collected across restarts.
#[derive(Default)]
struct Record {
    requests: HashMap<Uuid, CoordRequestDto>,
    windows: Vec<Window>,
    frames: HashMap<Uuid, (String, Frame)>,
}

impl Record {
    fn history(&mut self, history: &CoordHistoryDto) {
        for request in &history.requests {
            self.requests.insert(request.id, request.clone());
        }
        self.windows.extend(motion(history));
    }

    async fn collect(&mut self, leader: Option<&Client>, follower: Option<&Client>) {
        if let Some(leader) = leader {
            if let Ok(history) = leader.coord_history(Some(256)).await {
                self.history(&history);
            }
            for frame in support::frames(leader, 0).await {
                self.frames.insert(frame.id, (LEADER.to_owned(), frame));
            }
        }
        if let Some(follower) = follower {
            for frame in support::frames(follower, 0).await {
                self.frames.insert(frame.id, (FOLLOWER.to_owned(), frame));
            }
        }
    }
}

async fn ready_leader(leader: &Client) {
    leader
        .connect_and_wait(DeviceKindDto::Camera, None, WAIT)
        .await
        .expect("camera");
    leader
        .connect_and_wait(DeviceKindDto::Mount, None, WAIT)
        .await
        .expect("mount");
}

async fn wait_run(client: &Client, job: Option<Uuid>) {
    if let Some(job) = job {
        // The run may end in any state: a restarted peer or a failed dither is allowed.
        let _ = client.wait_job(job, Duration::from_secs(600)).await;
    }
}

#[tokio::test]
#[ignore = "soak test: runs FERROSKY_M11_SOAK_MINUTES (default 30) minutes; run on demand with --ignored"]
#[expect(
    clippy::too_many_lines,
    reason = "the soak loop reads best as one scenario script"
)]
async fn randomized_dual_rig_soak() {
    let minutes = env_u64("FERROSKY_M11_SOAK_MINUTES").unwrap_or(30).max(1);
    let seed = env_u64("FERROSKY_M11_SOAK_SEED").unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |since| since.as_secs())
    });
    println!("m11 soak: seed {seed}, {minutes} min");
    let mut rng = Rng(seed.max(1));
    let temp = tempfile::tempdir().unwrap();
    let peers = format!(
        "coalesce_s = 3\nmax_wait_s = 4\nprepare_timeout_s = {PREPARE_S}\nsettle_timeout_s = {SETTLE_S}\n"
    );
    let mut pair = pair(
        temp.path(),
        PairOptions {
            leader_peers: &peers,
            follower_peers: &peers,
            leader_mount: true,
            ..PairOptions::default()
        },
    )
    .await;
    let started = Instant::now();
    let total = Duration::from_secs(minutes * 60);
    // One leader and one follower restart per ten minutes (at 40 % and 70 % of each block).
    let block = total.min(Duration::from_secs(600));
    let mut leader_restarts: Vec<Duration> = Vec::new();
    let mut follower_restarts: Vec<Duration> = Vec::new();
    let mut at = Duration::ZERO;
    while at < total {
        leader_restarts.push(at + block.mul_f64(0.4));
        follower_restarts.push(at + block.mul_f64(0.7));
        at += block;
    }
    let mut record = Record::default();
    let (mut rounds, mut restarts, mut holds) = (0_u32, 0_u32, 0_u32);
    while started.elapsed() < total {
        rounds += 1;
        let leader_run = Some(start(&pair.leader, plan(&mut rng)).await);
        let mut follower_run = Some(start(&pair.follower, plan(&mut rng)).await);
        if rng.chance(30) {
            tokio::time::sleep(Duration::from_secs(rng.range(1, 4))).await;
            if let Ok(hold) = pair
                .follower
                .coord_hold(&HoldBody {
                    reason: "autofocus".into(),
                    ttl_s: u32::try_from(rng.range(3, 10)).unwrap_or(5),
                })
                .await
            {
                holds += 1;
                tokio::time::sleep(Duration::from_secs(rng.range(1, 5))).await;
                let _ = pair.follower.coord_release_hold(hold.id).await;
            }
        }
        let mut leader_restarted = false;
        if leader_restarts
            .first()
            .is_some_and(|at| started.elapsed() >= *at)
        {
            leader_restarts.remove(0);
            tokio::time::sleep(Duration::from_secs(rng.range(0, 3))).await;
            record.collect(Some(&pair.leader), None).await;
            pair.group.kill_leader().await.unwrap();
            pair.group.restart_leader().await.unwrap();
            pair.leader = client(&pair.group.leader);
            ready_leader(&pair.leader).await;
            leader_restarted = true;
            restarts += 1;
        }
        if follower_restarts
            .first()
            .is_some_and(|at| started.elapsed() >= *at)
        {
            follower_restarts.remove(0);
            tokio::time::sleep(Duration::from_secs(rng.range(0, 3))).await;
            record.collect(None, Some(&pair.follower)).await;
            pair.group.kill_follower().await.unwrap();
            pair.group.restart_follower().await.unwrap();
            pair.follower = client(&pair.group.follower);
            pair.follower
                .connect_and_wait(DeviceKindDto::Camera, None, WAIT)
                .await
                .expect("camera");
            follower_run = None;
            restarts += 1;
        }
        if !leader_restarted {
            wait_run(&pair.leader, leader_run).await;
        }
        wait_run(&pair.follower, follower_run).await;
        if leader_restarted {
            // The restarted simulator mount is parked; unpark it while nothing exposes.
            pair.leader.mount_unpark().await.expect("unpark");
        }
        until("the link", || async {
            link_up(&pair.leader, &pair.follower).await
        })
        .await;
        record
            .collect(Some(&pair.leader), Some(&pair.follower))
            .await;
    }

    // Invariants.
    let mut disturbed = 0;
    for (who, frame) in record.frames.values() {
        if frame.flag("FSKDIST") == Some(true) {
            disturbed += 1;
        }
        support::assert_no_overlap(who, std::slice::from_ref(frame), &record.windows, true);
    }
    let limit_ms = (PREPARE_S + SETTLE_S + 600) * 1000;
    let mut phases: HashMap<String, usize> = HashMap::new();
    for request in record.requests.values() {
        assert!(
            matches!(
                request.phase,
                CoordPhase::Released | CoordPhase::Failed | CoordPhase::Cancelled
            ),
            "a request never ended: {request:?}"
        );
        if let Some(released) = request.released_at {
            let open = released.0.as_millisecond() - request.created_at.0.as_millisecond();
            assert!(
                open <= limit_ms,
                "a gate stayed closed {open} ms: {request:?}"
            );
        }
        *phases.entry(format!("{:?}", request.phase)).or_default() += 1;
    }
    let history = pair
        .leader
        .coord_history(Some(256))
        .await
        .expect("history (limit 256)");
    assert!(history.requests.len() <= 256, "history is bounded");
    assert!(history.motion.len() <= 10_000, "motion log is bounded");
    for client in [&pair.leader, &pair.follower] {
        let health = client.system_health().await.expect("health");
        assert_eq!(health.status, "ok");
    }
    println!(
        "m11 soak: seed {seed}, {minutes} min, {rounds} rounds, {restarts} restarts, {holds} holds, \
         {} barriers {phases:?}, {} frames ({disturbed} flagged FSKDIST), {} motion windows",
        record.requests.len(),
        record.frames.len(),
        record.windows.len()
    );
}
