// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A library in a helper process: the same results as in this process, and its crashes and
//! endless calls stay there. The helper is this test program, running the test [`helper`].

mod fake;

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fake::{CRASH, Fake, HANG, REFUSED, SLOW, SLOW_DOWNLOAD};
use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    CameraConfig, CameraHandle, DeviceManager, DeviceProvider, ExposureRequest, FrameSink,
    ManagerConfig, StreamRequest, SubFrame,
};
use ferrosky_sdk_host::{Isolation, Limits};
use tokio::sync::mpsc;

const CAMERA: DeviceKind = DeviceKind::Camera;
const GUIDE: DeviceKind = DeviceKind::GuideCamera;
const PATIENCE: Duration = Duration::from_secs(20);

#[test]
#[ignore = "the helper process of the other tests"]
fn helper() {
    if std::env::args().any(|arg| arg.starts_with("fake")) {
        let _ = ferrosky_sdk_host::serve(fake::open);
    }
}

fn isolation() -> Isolation {
    let args = ["helper", "--exact", "--ignored", "--nocapture"];
    Isolation::new("sdk-host-test", args)
}

fn quick() -> Limits {
    Limits {
        quick: Duration::from_millis(500),
        slow: Duration::from_secs(5),
        idle: Duration::from_millis(500),
        ..Limits::default()
    }
}

fn manager(providers: Vec<Arc<dyn DeviceProvider>>) -> DeviceManager {
    let manager = DeviceManager::new(ManagerConfig {
        poll_interval: Duration::from_millis(50),
        discovery_timeout: PATIENCE,
        ..ManagerConfig::default()
    });
    for provider in providers {
        manager.register_provider(provider);
    }
    manager
}

async fn camera(manager: &DeviceManager, fake: &Fake, kind: DeviceKind) -> CameraHandle {
    let ct = CancellationToken::new();
    let handle = manager
        .connect(kind, Some(&fake.id(kind)), &ct)
        .await
        .unwrap();
    handle.as_camera().unwrap().clone()
}

async fn pid(camera: &CameraHandle) -> u32 {
    let properties = camera.properties().await.unwrap();
    u32::try_from(properties[0].value.as_u64().unwrap()).unwrap()
}

fn runs(pid: u32) -> bool {
    let pid = sysinfo::Pid::from_u32(pid);
    let mut system = sysinfo::System::new().unwrap();
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[pid]),
        true,
        sysinfo::ProcessRefreshKind::nothing(),
    );
    system.process(pid).is_some()
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < PATIENCE, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn expose(
    camera: &CameraHandle,
    subframe: Option<SubFrame>,
) -> Result<RawFrame, DeviceError> {
    let request = ExposureRequest {
        subframe,
        ..ExposureRequest::light(Duration::from_millis(30))
    };
    camera.expose(request, &CancellationToken::new()).await
}

fn gain(gain: i32) -> CameraConfig {
    CameraConfig {
        gain: Some(gain),
        ..CameraConfig::default()
    }
}

fn reason(error: &DeviceError) -> &str {
    error.reason.as_ref().map_or("", |reason| &reason.id)
}

fn assert_same(a: &RawFrame, b: &RawFrame) {
    assert!(*a.pixels == *b.pixels, "the pixels differ");
    assert_eq!((a.width, a.height), (b.width, b.height));
    assert_eq!(
        (a.bit_depth, a.sensor_type, a.bayer_offset),
        (b.bit_depth, b.sensor_type, b.bayer_offset)
    );
    assert_eq!(
        (a.exposure_start, a.exposure_duration),
        (b.exposure_start, b.exposure_duration)
    );
}

#[tokio::test]
async fn exposures_and_settings_are_the_same_as_without_a_helper() {
    let fake = Fake::new(1001, 701);
    let direct = manager(vec![Arc::new(fake.clone())]);
    let pool = FramePool::new(2);
    let isolated = DeviceManager::new(ManagerConfig {
        frame_pool: pool.clone(),
        ..ManagerConfig::default()
    });
    isolated.register_provider(Arc::new(fake.isolated(isolation())));
    let a = camera(&direct, &fake, CAMERA).await;
    let b = camera(&isolated, &fake, CAMERA).await;
    assert_eq!(pid(&a).await, std::process::id());
    assert_ne!(pid(&b).await, std::process::id());
    assert_eq!(a.state().capabilities, b.state().capabilities);

    // A larger frame after a smaller one needs new shared memory.
    let part = SubFrame {
        x: 3,
        y: 5,
        width: 333,
        height: 7,
    };
    for area in [Some(part), None, None, Some(part), None] {
        let (a, b) = (expose(&a, area).await, expose(&b, area).await);
        assert_same(&a.unwrap(), &b.unwrap());
    }
    assert_eq!(pool.allocations(), 2, "the frames use the pool again");

    b.configure(gain(17)).await.unwrap();
    assert_eq!(b.state().status.unwrap().gain, Some(17));
    let error = b.configure(gain(REFUSED)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(error.message, "gain refused");
    assert_eq!(error.reason.unwrap().args["gain"], "1004");
    let error = b.set_cooler(true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotSupported);
    assert!(b.is_connected());
}

#[tokio::test]
async fn a_filter_wheel_and_a_focuser_work_in_a_helper() {
    let fake = Fake::new(8, 8);
    let manager = manager(vec![Arc::new(fake.isolated(isolation()))]);
    let ct = CancellationToken::new();
    for kind in [DeviceKind::FilterWheel, DeviceKind::Focuser] {
        manager
            .connect(kind, Some(&fake.id(kind)), &ct)
            .await
            .unwrap();
    }
    let wheel = manager.filter_wheel().unwrap();
    assert_eq!(wheel.state().capabilities.unwrap().names, ["L", "Hα"]);
    assert_eq!(wheel.select(1, &ct).await.unwrap(), 1);
    let focuser = manager.focuser().unwrap();
    assert_eq!(focuser.move_to(321, &ct).await.unwrap(), 321);
}

#[tokio::test]
async fn a_stream_keeps_every_frame_while_other_calls_come_between() {
    let fake = Fake::new(64, 48);
    let manager = manager(vec![Arc::new(fake.isolated(isolation()))]);
    let camera = camera(&manager, &fake, CAMERA).await;
    let (sender, mut frames) = mpsc::channel(1000);
    let sink = FrameSink::from(sender);
    let lost = sink.lost();
    let ct = CancellationToken::new();
    let request = StreamRequest {
        duration: Duration::from_millis(5),
        subframe: None,
        gain: Some(5),
        offset: None,
        usb_limit: None,
        binning: None,
    };
    let (streaming, stop) = (camera.clone(), ct.clone());
    let stream = tokio::spawn(async move { streaming.stream(request, sink, &stop).await });
    let started = Instant::now();
    let mut expected = 1;
    while started.elapsed() < Duration::from_millis(2500) {
        // These calls interrupt the wait for a frame, and so does the status every second.
        let _ = camera.properties().await;
        let frame = tokio::time::timeout(PATIENCE, frames.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.pixels[0], expected, "a frame is missing");
        expected += 1;
    }
    assert!(expected > 50, "only {expected} frames");
    ct.cancel();
    assert_eq!(
        stream.await.unwrap().unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert_eq!(lost.load(std::sync::atomic::Ordering::Relaxed), 3);
    // The camera takes single exposures again.
    assert_eq!(expose(&camera, None).await.unwrap().width, 64);
}

#[tokio::test]
async fn a_crash_costs_only_the_devices_of_its_library() {
    let fake = Fake::new(32, 32);
    let other = Fake {
        backend: "fake2".to_owned(),
        ..Fake::new(32, 32)
    };
    let manager = manager(vec![
        Arc::new(fake.isolated(isolation())),
        Arc::new(other.isolated(isolation())),
    ]);
    let main = camera(&manager, &fake, CAMERA).await;
    let guide = camera(&manager, &other, GUIDE).await;
    let old = pid(&main).await;
    let guide_pid = pid(&guide).await;
    assert_ne!(old, guide_pid);

    let error = main.configure(gain(CRASH)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(reason(&error), "vendor-library-crashed");
    wait_until("the camera is lost", || manager.is_lost(CAMERA)).await;
    wait_until("the helper is gone", || !runs(old)).await;
    assert!(!manager.is_lost(GUIDE));
    expose(&guide, None).await.unwrap();
    assert_eq!(pid(&guide).await, guide_pid);

    let main = camera(&manager, &fake, CAMERA).await;
    assert_ne!(pid(&main).await, old);
    expose(&main, None).await.unwrap();
    // The second crash in a row: the next start has to wait.
    main.configure(gain(CRASH)).await.unwrap_err();
    wait_until("the camera is lost", || manager.is_lost(CAMERA)).await;
    let ct = CancellationToken::new();
    let error = manager
        .connect(CAMERA, Some(&fake.id(CAMERA)), &ct)
        .await
        .err()
        .unwrap();
    assert_eq!(reason(&error), "vendor-library-paused");
}

#[tokio::test]
async fn a_crash_during_the_exposure_ends_it_at_once() {
    let fake = Fake::new(32, 32);
    let manager = manager(vec![Arc::new(fake.isolated(isolation()))]);
    let main = camera(&manager, &fake, CAMERA).await;
    let guide = camera(&manager, &fake, GUIDE).await;
    assert_eq!(pid(&main).await, pid(&guide).await, "one helper per vendor");
    let exposing = tokio::spawn(async move {
        let request = ExposureRequest::light(Duration::from_mins(10));
        main.expose(request, &CancellationToken::new()).await
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    guide.configure(gain(CRASH)).await.unwrap_err();
    let error = tokio::time::timeout(PATIENCE, exposing)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(reason(&error), "vendor-library-crashed");
    wait_until("both are lost", || {
        manager.is_lost(CAMERA) && manager.is_lost(GUIDE)
    })
    .await;
}

#[tokio::test]
async fn a_hanging_library_is_ended_and_comes_back() {
    let fake = Fake::new(32, 32);
    let isolation = isolation().with_limits(quick());
    let manager = manager(vec![Arc::new(fake.isolated(isolation))]);
    let main = camera(&manager, &fake, CAMERA).await;
    let old = pid(&main).await;
    let started = Instant::now();
    let error = main.configure(gain(HANG)).await.unwrap_err();
    assert_eq!(reason(&error), "vendor-library-hung");
    assert!(started.elapsed() < Duration::from_secs(3));
    wait_until("the camera is lost", || manager.is_lost(CAMERA)).await;
    wait_until("the helper is gone", || !runs(old)).await;
    let main = camera(&manager, &fake, CAMERA).await;
    expose(&main, None).await.unwrap();
}

#[tokio::test]
async fn two_devices_of_a_vendor_do_not_wait_for_each_other() {
    let fake = Fake::new(32, 32);
    let manager = manager(vec![Arc::new(fake.isolated(isolation()))]);
    let main = camera(&manager, &fake, CAMERA).await;
    let guide = camera(&manager, &fake, GUIDE).await;
    main.configure(gain(SLOW_DOWNLOAD)).await.unwrap();
    let started = Instant::now();
    let slow = tokio::spawn(async move { expose(&main, None).await });
    for _ in 0..5 {
        expose(&guide, None).await.unwrap();
    }
    assert!(started.elapsed() < SLOW);
    slow.await.unwrap().unwrap();
    assert!(started.elapsed() >= SLOW);
}

#[tokio::test]
async fn a_download_that_is_given_up_does_not_disturb_the_next_exposure() {
    let fake = Fake::new(32, 32);
    let manager = manager(vec![Arc::new(fake.isolated(isolation()))]);
    let main = camera(&manager, &fake, CAMERA).await;
    main.configure(gain(SLOW_DOWNLOAD)).await.unwrap();
    let ct = CancellationToken::new();
    let stop = ct.clone();
    tokio::spawn(async move {
        tokio::time::sleep(SLOW / 2).await;
        stop.cancel();
    });
    let request = ExposureRequest::light(Duration::from_millis(10));
    let error = main.expose(request, &ct).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    main.configure(gain(0)).await.unwrap();
    assert_eq!(expose(&main, None).await.unwrap().pixels[0], 2);
}

#[tokio::test]
async fn an_unused_helper_stops_and_starts_again() {
    let fake = Fake::new(32, 32);
    let isolation = isolation().with_limits(quick());
    let manager = manager(vec![Arc::new(fake.isolated(isolation))]);
    let main = camera(&manager, &fake, CAMERA).await;
    let first = pid(&main).await;
    // An open device keeps it.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(runs(first));
    manager.disconnect(CAMERA).await.unwrap();
    let ct = CancellationToken::new();
    drop(main);
    wait_until("the helper stops", || !runs(first)).await;
    let again = manager
        .connect(CAMERA, Some(&fake.id(CAMERA)), &ct)
        .await
        .unwrap();
    assert_ne!(pid(again.as_camera().unwrap()).await, first);
}

#[tokio::test]
async fn a_helper_starts_only_for_an_installed_library_and_its_own_kinds() {
    let crashing = Fake {
        crash_on_search: true,
        ..Fake::new(8, 8)
    };
    let provider = crashing.isolated(isolation());
    assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap(), []);
    let error = provider.discover(CAMERA).await.unwrap_err();
    assert_eq!(reason(&error), "vendor-library-crashed");

    // Without the library the provider answers in this process.
    let missing = std::env::temp_dir().join("ferrosky-no-such-library");
    let program = isolation().with_program("ferrosky-no-such-program");
    let fake = Fake::new(8, 8);
    let provider = fake.isolated_at(missing, program.clone());
    assert_eq!(provider.discover(CAMERA).await.unwrap().len(), 1);
    let error = fake.isolated(program).discover(CAMERA).await.unwrap_err();
    assert_eq!(reason(&error), "vendor-library-not-started");
}

#[test]
#[ignore = "the daemon of the test below"]
fn daemon() {
    if std::env::var_os("SDK_HOST_TEST_DAEMON").is_none() {
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let fake = Fake::new(32, 32);
        let manager = manager(vec![Arc::new(fake.isolated(isolation()))]);
        let camera = camera(&manager, &fake, CAMERA).await;
        println!("\npid {}", pid(&camera).await);
        // The driver hangs when the daemon is killed.
        let _ = camera.configure(gain(HANG)).await;
    });
}

#[test]
fn the_helper_ends_with_a_killed_daemon() {
    use std::io::{BufRead, BufReader};
    let mut daemon = Command::new(std::env::current_exe().unwrap())
        .args(["daemon", "--exact", "--ignored", "--nocapture"])
        .env("SDK_HOST_TEST_DAEMON", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let helper = BufReader::new(daemon.stdout.take().unwrap())
        .lines()
        .find_map(|line| line.unwrap().strip_prefix("pid ")?.parse::<u32>().ok())
        .unwrap();
    assert!(runs(helper));
    std::thread::sleep(Duration::from_millis(300));
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    let started = Instant::now();
    while runs(helper) {
        assert!(started.elapsed() < PATIENCE, "the helper is an orphan");
        std::thread::sleep(Duration::from_millis(50));
    }
}
