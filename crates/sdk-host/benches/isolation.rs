// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What a helper process costs: a camera that delivers frames as fast as they are taken, and
//! one with a fixed rate, in this process and in a helper.

#[path = "../tests/fake/mod.rs"]
mod fake;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use fake::Fake;
use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    CameraHandle, DeviceManager, DeviceProvider, FrameSink, ManagerConfig, StreamRequest,
};
use ferrosky_sdk_host::Isolation;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tokio::sync::mpsc;

const RUN: Duration = Duration::from_secs(5);

/// CPU time and memory of the processes.
fn usage(pids: &[Pid]) -> (Duration, u64) {
    let mut system = System::new().expect("system");
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(pids),
        true,
        ProcessRefreshKind::nothing().with_cpu().with_memory(),
    );
    pids.iter().filter_map(|pid| system.process(*pid)).fold(
        (Duration::ZERO, 0),
        |(cpu, memory), process| {
            (
                cpu + Duration::from_millis(process.accumulated_cpu_time()),
                memory + process.memory(),
            )
        },
    )
}

struct Measured {
    frames: u32,
    lost: u64,
    seconds: f64,
    /// From the finished frame in the driver to the receiver.
    latency_us: Vec<i128>,
}

async fn stream(camera: &CameraHandle, period: Duration) -> Measured {
    let (sender, mut frames) = mpsc::channel(4);
    let sink = FrameSink::from(sender);
    let lost = sink.lost();
    let ct = CancellationToken::new();
    let (camera, stop) = (camera.clone(), ct.clone());
    let request = StreamRequest {
        duration: period,
        subframe: None,
        gain: None,
        offset: None,
        usb_limit: None,
        binning: None,
    };
    let running = tokio::spawn(async move { camera.stream(request, sink, &stop).await });
    let receiver = tokio::spawn(async move {
        let started = Instant::now();
        let mut latency_us = Vec::new();
        while started.elapsed() < RUN {
            let Some(frame) = frames.recv().await else {
                break;
            };
            let age = jiff::Timestamp::now().as_nanosecond() - frame.exposure_start.as_nanosecond();
            latency_us.push(age / 1000);
        }
        (latency_us, started.elapsed())
    });
    let (mut latency_us, elapsed) = receiver.await.expect("receiver");
    ct.cancel();
    let _ = running.await;
    latency_us.sort_unstable();
    Measured {
        frames: u32::try_from(latency_us.len()).expect("few frames"),
        // The fake library itself claims to lose 3.
        lost: lost.load(Ordering::Relaxed).saturating_sub(3),
        seconds: elapsed.as_secs_f64(),
        latency_us,
    }
}

async fn measure(label: &str, provider: Arc<dyn DeviceProvider>, id: &str, paced: Duration) {
    let manager = DeviceManager::new(ManagerConfig::default());
    manager.register_provider(provider);
    let ct = CancellationToken::new();
    let handle = manager
        .connect(DeviceKind::Camera, Some(id), &ct)
        .await
        .expect("connect");
    let camera = handle.as_camera().expect("a camera");
    let helper = camera.properties().await.expect("properties")[0]
        .value
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .expect("pid");
    let mut pids = vec![Pid::from_u32(std::process::id())];
    if helper != std::process::id() {
        pids.push(Pid::from_u32(helper));
    }
    for (mode, period) in [("free", Duration::ZERO), ("paced", paced)] {
        let (before, _) = usage(&pids);
        let run = stream(camera, period).await;
        let (after, memory) = usage(&pids);
        let at = |part: usize| run.latency_us[(run.latency_us.len() - 1) * part / 100];
        println!(
            "{label:<9} {mode:<5} {:>8.1} fps  lost {:>4}  cpu {:>7.3} ms/frame  latency p50 {:>6} \
             p99 {:>6} us  memory {:>5} MiB",
            f64::from(run.frames) / run.seconds,
            run.lost,
            after.saturating_sub(before).as_secs_f64() * 1000.0 / f64::from(run.frames),
            at(50),
            at(99),
            memory >> 20,
        );
    }
}

fn main() {
    // The helper is this program again.
    if std::env::args().nth(1).as_deref() == Some("--sdk-host") {
        let _ = ferrosky_sdk_host::serve(fake::open);
        return;
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        for (width, height, paced_ms) in [(640, 480, 10), (6248, 4176, 200)] {
            println!("{width}x{height}, 16 bit");
            let fake = Fake {
                stamped: true,
                ..Fake::new(width, height)
            };
            let id = fake.id(DeviceKind::Camera);
            let paced = Duration::from_millis(paced_ms);
            measure("direct", Arc::new(fake.clone()), &id, paced).await;
            let isolated = fake.isolated(Isolation::new("sdk-host-bench", ["--sdk-host"]));
            measure("isolated", Arc::new(isolated), &id, paced).await;
        }
    });
}
