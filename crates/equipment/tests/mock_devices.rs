// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Actor, handle, manager and device-thread tests against mock drivers.

#![allow(
    clippy::unused_async_trait_impl,
    clippy::similar_names,
    clippy::collapsible_if,
    clippy::unnecessary_literal_bound,
    clippy::assert_is_empty
)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::{EventBus, Stamped};
use ferrosky_core::clock::ManualClock;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_equipment::*;
use futures::future::BoxFuture;
use parking_lot::Mutex;
use tokio::sync::broadcast::Receiver;

const POLL: Duration = Duration::from_millis(10);

fn desc(kind: DeviceKind, id: &str) -> DeviceDescriptor {
    DeviceDescriptor::new(id, format!("Mock {id}"), "mock", kind)
}

fn bus() -> (EventBus<EquipmentEvent>, Receiver<Stamped<EquipmentEvent>>) {
    let b = EventBus::new(256, Arc::new(ManualClock::default()));
    let rx = b.subscribe();
    (b, rx)
}

fn ctx(kind: DeviceKind, id: &str, b: &EventBus<EquipmentEvent>) -> ActorCtx {
    let mut c = ActorCtx::new(kind, desc(kind, id));
    c.emitter = b.emitter(|e| e);
    c.poll_interval = POLL;
    c
}

fn events(rx: &mut Receiver<Stamped<EquipmentEvent>>) -> Vec<EquipmentEvent> {
    let mut v = Vec::new();
    while let Ok(e) = rx.try_recv() {
        v.push(e.event);
    }
    v
}

async fn eventually(mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(
            t.elapsed() < Duration::from_secs(3),
            "condition not reached"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn nct() -> CancellationToken {
    CancellationToken::new()
}

// ---------------------------------------------------------------- camera

#[derive(Default)]
struct CamShared {
    exposing_until: Option<Instant>,
    aborted: u32,
    gain: i32,
    offset: i32,
    usb_limit: i32,
    binning: u8,
    temp: f64,
    target: Option<f64>,
    cooler: bool,
    props: serde_json::Map<String, serde_json::Value>,
    lost: bool,
    panic_on_status: bool,
    download: Download,
}

#[derive(Default, PartialEq, Eq)]
enum Download {
    #[default]
    Ready,
    HoldNext,
    Held,
}

struct MockCamera(Arc<Mutex<CamShared>>);

impl CameraDriver for MockCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        Ok(CameraCaps {
            width: 8,
            height: 4,
            sensor_type: SensorType::Monochrome,
            binning_modes: vec![1, 2],
            max_bin: 2,
            can_set_temperature: true,
            gain: RangeCaps {
                can_set: true,
                min: 0,
                max: 100,
                default: 10,
                presets: vec![],
            },
            exposure_min_s: 0.0,
            exposure_max_s: 10.0,
            ..CameraCaps::default()
        })
    }
    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        let s = self.0.lock();
        assert!(!s.panic_on_status, "boom");
        if s.lost {
            return Err(DeviceError::new(ErrorKind::Disconnected, "unplugged"));
        }
        Ok(CameraStatus {
            temperature_c: Some(s.temp),
            target_temperature_c: s.target,
            cooler_on: s.cooler,
            gain: Some(s.gain),
            offset: Some(s.offset),
            usb_limit: Some(s.usb_limit),
            binning: s.binning.max(1),
            ..CameraStatus::default()
        })
    }
    async fn start_exposure(&mut self, req: &ExposureRequest) -> DeviceResult<()> {
        self.0.lock().exposing_until = Some(Instant::now() + req.duration);
        Ok(())
    }
    async fn image_ready(&mut self) -> DeviceResult<bool> {
        Ok(self
            .0
            .lock()
            .exposing_until
            .is_some_and(|t| Instant::now() >= t))
    }
    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let hold = {
            let mut state = self.0.lock();
            if state.download == Download::Ready {
                false
            } else {
                state.download = Download::Held;
                true
            }
        };
        if hold {
            std::future::pending::<()>().await;
        }
        self.0.lock().exposing_until = None;
        let mut px = pool.acquire(32);
        px.as_mut_slice().fill(7);
        Ok(RawFrame {
            width: 8,
            height: 4,
            bit_depth: 16,
            pixels: px.freeze(),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        })
    }
    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.aborted += 1;
        s.exposing_until = None;
        Ok(())
    }
    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.0.lock().gain = gain;
        Ok(())
    }
    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.0.lock().offset = offset;
        Ok(())
    }
    async fn set_usb_limit(&mut self, limit: i32) -> DeviceResult<()> {
        self.0.lock().usb_limit = limit;
        Ok(())
    }
    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.0.lock().binning = bin;
        Ok(())
    }
    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.0.lock().cooler = on;
        Ok(())
    }
    async fn set_target_temperature(&mut self, c: f64) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.target = Some(c);
        s.temp = c;
        Ok(())
    }
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let v = self.0.lock().props.get("fanSpeed").cloned();
        Ok(vec![DeviceProperty {
            name: "fanSpeed".into(),
            label: "Fan speed".into(),
            ty: PropertyType::Integer,
            value: v.unwrap_or(serde_json::json!(1)),
            writable: true,
            min: Some(0.0),
            max: Some(3.0),
            step: Some(1.0),
            choices: None,
            unit: None,
        }])
    }
    async fn set_properties(
        &mut self,
        values: serde_json::Map<String, serde_json::Value>,
    ) -> DeviceResult<()> {
        for (k, v) in values {
            if k != "fanSpeed" {
                return Err(DeviceError::invalid(format!("unknown property {k}")));
            }
            self.0.lock().props.insert(k, v);
        }
        Ok(())
    }
}

async fn camera() -> (
    CameraHandle,
    Arc<Mutex<CamShared>>,
    Receiver<Stamped<EquipmentEvent>>,
) {
    let (b, rx) = bus();
    let shared = Arc::new(Mutex::new(CamShared {
        temp: 20.0,
        ..CamShared::default()
    }));
    let h = spawn_camera(
        MockCamera(shared.clone()),
        ctx(DeviceKind::Camera, "mock:cam", &b),
    );
    h.connect(&nct()).await.unwrap();
    (h, shared, rx)
}

#[tokio::test]
async fn camera_connect_publishes_caps_and_events() {
    let (h, _s, mut rx) = camera().await;
    let st = h.state();
    assert!(st.connected && !st.faulted);
    assert_eq!(st.capabilities.unwrap().width, 8);
    assert!(st.status.is_some());
    let ev = events(&mut rx);
    assert!(
        matches!(&ev[0], EquipmentEvent::Connected { device_id, .. } if device_id == "mock:cam")
    );
    h.disconnect(DisconnectReason::User).await.unwrap();
    assert!(!h.is_connected());
    assert!(h.state().status.is_none());
    let ev = events(&mut rx);
    assert!(ev.iter().any(|e| matches!(
        e,
        EquipmentEvent::Disconnected {
            reason: DisconnectReason::User,
            ..
        }
    )));
}

fn stream_of(ms: u64) -> StreamRequest {
    StreamRequest {
        duration: Duration::from_millis(ms),
        subframe: None,
        gain: Some(50),
        offset: Some(12),
        usb_limit: Some(40),
        binning: Some(2),
    }
}

#[tokio::test]
async fn a_camera_without_video_mode_streams_single_exposures() {
    let (h, shared, _rx) = camera().await;
    let (frames, mut received) = tokio::sync::mpsc::channel(2);
    let ct = nct();
    let task = {
        let (h, ct) = (h.clone(), ct.clone());
        tokio::spawn(async move { h.stream(stream_of(5), frames, &ct).await })
    };
    let settings = || {
        let camera = shared.lock();
        (camera.gain, camera.binning, camera.offset, camera.usb_limit)
    };
    for _ in 0..5 {
        assert_eq!(received.recv().await.unwrap().pixels.len(), 32);
    }
    assert_eq!(settings(), (50, 2, 12, 40));
    // Nothing else can expose meanwhile, but the guider may correct.
    let error = h
        .expose(ExposureRequest::light(Duration::ZERO), &nct())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    ct.cancel();
    let error = task.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(settings(), (0, 1, 0, 0));
    h.expose(ExposureRequest::light(Duration::ZERO), &nct())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_stream_ends_with_its_receiver_and_checks_the_sub_frame() {
    let (h, _shared, _rx) = camera().await;
    let (frames, mut received) = tokio::sync::mpsc::channel(1);
    let frames = FrameSink::from(frames);
    let lost = frames.lost();
    let task = {
        let h = h.clone();
        tokio::spawn(async move { h.stream(stream_of(1), frames, &nct()).await })
    };
    received.recv().await.unwrap();
    // The camera goes on while nobody takes its frames.
    tokio::time::timeout(Duration::from_secs(10), async {
        while lost.load(std::sync::atomic::Ordering::Relaxed) < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    drop(received);
    task.await.unwrap().unwrap();

    let (frames, _received) = tokio::sync::mpsc::channel(1);
    let outside = StreamRequest {
        // Inside without binning, outside with it.
        subframe: Some(SubFrame {
            x: 2,
            y: 0,
            width: 4,
            height: 2,
        }),
        ..stream_of(1)
    };
    let error = h.stream(outside, frames, &nct()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn camera_exposure_reports_progress_and_returns_frame() {
    let (h, _s, _rx) = camera().await;
    let mut watch = h.watch();
    let hh = h.clone();
    let task = tokio::spawn(async move {
        hh.expose(ExposureRequest::light(Duration::from_millis(120)), &nct())
            .await
    });
    let mut saw_exposing = false;
    while watch.changed().await.is_ok() {
        let s = watch.borrow().status.clone();
        if let Some(s) = s {
            if s.state == CameraActivity::Exposing {
                let e = s.exposure.expect("exposure progress");
                assert_eq!(e.duration, Duration::from_millis(120));
                assert!(e.ends_at > e.started_at);
                saw_exposing = true;
                break;
            }
        }
    }
    assert!(saw_exposing);
    let frame = task.await.unwrap().unwrap();
    assert_eq!((frame.width, frame.height), (8, 4));
    assert!(frame.pixels.iter().all(|p| *p == 7));
    eventually(|| {
        h.state()
            .status
            .is_some_and(|s| s.state == CameraActivity::Idle)
    })
    .await;
    assert!(h.state().status.unwrap().exposure.is_none());
}

#[tokio::test]
async fn camera_cancel_and_abort_stop_exposure() {
    let (h, s, _rx) = camera().await;
    let ct = nct();
    let hh = h.clone();
    let ct2 = ct.clone();
    let t = tokio::spawn(async move {
        hh.expose(ExposureRequest::light(Duration::from_secs(5)), &ct2)
            .await
    });
    eventually(|| {
        h.state()
            .status
            .is_some_and(|s| s.state == CameraActivity::Exposing)
    })
    .await;
    ct.cancel();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(s.lock().aborted, 1);

    let hh = h.clone();
    let t = tokio::spawn(async move {
        hh.expose(ExposureRequest::light(Duration::from_secs(5)), &nct())
            .await
    });
    eventually(|| {
        h.state()
            .status
            .is_some_and(|s| s.state == CameraActivity::Exposing)
    })
    .await;
    h.abort().await.unwrap();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(s.lock().aborted, 2);
    assert_eq!(h.abort().await.unwrap_err().kind, ErrorKind::Conflict);
}

#[tokio::test]
async fn camera_cancel_stops_pending_download_and_allows_retry() {
    let (bus, _) = bus();
    let shared = Arc::new(Mutex::new(CamShared {
        download: Download::HoldNext,
        ..CamShared::default()
    }));
    let h = spawn_camera(
        MockCamera(shared.clone()),
        ctx(DeviceKind::Camera, "cancel-read", &bus),
    );
    h.connect(&nct()).await.unwrap();
    let cancel = nct();
    let req = ExposureRequest::light(Duration::from_millis(20));
    let pending = {
        let (h, cancel) = (h.clone(), cancel.clone());
        tokio::spawn(async move { h.expose(req, &cancel).await })
    };
    eventually(|| shared.lock().download == Download::Held).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(1), pending)
        .await
        .expect("cancelled download did not return")
        .unwrap();
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(shared.lock().aborted, 1);
    assert!(h.state().status.unwrap().exposure.is_none());
    shared.lock().download = Download::Ready;
    assert_eq!(h.expose(req, &nct()).await.unwrap().width, 8);
}

#[tokio::test]
async fn camera_busy_and_validation() {
    let (h, _s, _rx) = camera().await;
    let ct = nct();
    let hh = h.clone();
    let ct2 = ct.clone();
    let t = tokio::spawn(async move {
        hh.expose(ExposureRequest::light(Duration::from_secs(5)), &ct2)
            .await
    });
    eventually(|| {
        h.state()
            .status
            .is_some_and(|s| s.state == CameraActivity::Exposing)
    })
    .await;
    let e = h.configure(CameraConfig::default()).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    ct.cancel();
    let _ = t.await;
    let e = h
        .expose(ExposureRequest::light(Duration::from_secs(60)), &nct())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn camera_configure_range_and_not_supported() {
    let (h, s, _rx) = camera().await;
    h.configure(CameraConfig {
        gain: Some(50),
        binning: Some(2),
        ..CameraConfig::default()
    })
    .await
    .unwrap();
    assert_eq!(s.lock().gain, 50);
    assert_eq!(h.state().status.unwrap().binning, 2);
    let e = h
        .configure(CameraConfig {
            gain: Some(500),
            ..CameraConfig::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::InvalidArgument);
    let e = h
        .configure(CameraConfig {
            readout_mode: Some(0),
            ..CameraConfig::default()
        })
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotSupported);
    let e = h
        .pulse_guide(GuideDirection::North, Duration::from_millis(1), &nct())
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotSupported);
}

#[tokio::test]
async fn camera_cooling_ramp_and_warming() {
    let (h, s, _rx) = camera().await;
    let hh = h.clone();
    let t = tokio::spawn(async move { hh.cool(-10.0, Duration::from_millis(150), &nct()).await });
    eventually(|| {
        h.state().status.is_some_and(|s| {
            s.temperature_ramp.active && s.temperature_ramp.target_c == Some(-10.0)
        })
    })
    .await;
    t.await.unwrap().unwrap();
    assert!((s.lock().target.unwrap() + 10.0).abs() < 1e-9);
    assert!(s.lock().cooler);
    eventually(|| h.state().status.is_some_and(|s| !s.temperature_ramp.active)).await;
    h.warm(15.0, Duration::from_millis(30), &nct())
        .await
        .unwrap();
    assert!(!s.lock().cooler);
}

#[tokio::test]
async fn exposures_and_cooling_run_side_by_side() {
    let (h, s, _rx) = camera().await;
    let ramping = |h: &CameraHandle| {
        h.state()
            .status
            .is_some_and(|status| status.temperature_ramp.active)
    };
    // An exposure during a ramp.
    let hh = h.clone();
    let ramp = tokio::spawn(async move { hh.cool(-10.0, Duration::from_secs(60), &nct()).await });
    eventually(|| ramping(&h)).await;
    h.expose(ExposureRequest::light(Duration::from_millis(20)), &nct())
        .await
        .unwrap();
    assert!(ramping(&h), "the ramp goes on");
    let error = h.cool(-5.0, Duration::ZERO, &nct()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    // Switching the cooler off ends the ramp.
    h.set_cooler(false).await.unwrap();
    assert_eq!(ramp.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert!(!ramping(&h) && !s.lock().cooler);

    // A ramp that starts and ends during an exposure.
    let hh = h.clone();
    let exposure = tokio::spawn(async move {
        hh.expose(ExposureRequest::light(Duration::from_millis(400)), &nct())
            .await
    });
    eventually(|| {
        h.state()
            .status
            .is_some_and(|status| status.state == CameraActivity::Exposing)
    })
    .await;
    h.cool(-15.0, Duration::from_millis(50), &nct())
        .await
        .unwrap();
    assert!(!exposure.is_finished());
    assert!((s.lock().target.unwrap() + 15.0).abs() < 1e-9);
    exposure.await.unwrap().unwrap();

    // A cancelled ramp and a disconnect.
    let ct = nct();
    let (hh, token) = (h.clone(), ct.clone());
    let ramp = tokio::spawn(async move { hh.warm(15.0, Duration::from_secs(60), &token).await });
    eventually(|| ramping(&h)).await;
    ct.cancel();
    assert_eq!(ramp.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    let hh = h.clone();
    let ramp = tokio::spawn(async move { hh.warm(15.0, Duration::from_secs(60), &nct()).await });
    eventually(|| ramping(&h)).await;
    h.disconnect(DisconnectReason::User).await.unwrap();
    assert_eq!(ramp.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
}

#[tokio::test]
async fn properties_round_trip_and_rejection() {
    let (h, _s, _rx) = camera().await;
    let p = h.properties().await.unwrap();
    assert_eq!(p[0].name, "fanSpeed");
    assert_eq!(p[0].value, serde_json::json!(1));
    let mut m = serde_json::Map::new();
    m.insert("fanSpeed".into(), serde_json::json!(3));
    h.set_properties(m).await.unwrap();
    assert_eq!(h.properties().await.unwrap()[0].value, serde_json::json!(3));
    let mut bad = serde_json::Map::new();
    bad.insert("nope".into(), serde_json::json!(1));
    assert_eq!(
        h.set_properties(bad).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
}

#[tokio::test]
async fn commands_when_disconnected_fail() {
    let (b, _rx) = bus();
    let shared = Arc::new(Mutex::new(CamShared::default()));
    let h = spawn_camera(MockCamera(shared), ctx(DeviceKind::Camera, "mock:cam", &b));
    assert_eq!(
        h.expose(ExposureRequest::light(Duration::from_millis(1)), &nct())
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotConnected
    );
    assert!(h.state().capabilities.is_none());
}

#[tokio::test]
async fn lost_device_emits_disconnected_lost() {
    let (h, s, mut rx) = camera().await;
    s.lock().lost = true;
    eventually(|| !h.is_alive()).await;
    let ev = events(&mut rx);
    assert!(ev.iter().any(|e| matches!(
        e,
        EquipmentEvent::Disconnected {
            reason: DisconnectReason::Lost,
            ..
        }
    )));
    assert!(!h.is_connected());
    assert_eq!(h.abort().await.unwrap_err().kind, ErrorKind::Disconnected);
}

#[tokio::test]
async fn panic_marks_faulted_and_daemon_survives() {
    let (h, s, mut rx) = camera().await;
    s.lock().panic_on_status = true;
    eventually(|| h.is_faulted()).await;
    assert!(!h.is_connected());
    assert!(
        events(&mut rx)
            .iter()
            .any(|e| matches!(e, EquipmentEvent::Faulted { .. }))
    );
    assert_eq!(h.abort().await.unwrap_err().kind, ErrorKind::Disconnected);
}

#[tokio::test]
async fn shutdown_token_disconnects_with_shutdown_reason() {
    let (b, mut rx) = bus();
    let shared = Arc::new(Mutex::new(CamShared::default()));
    let c = ctx(DeviceKind::GuideCamera, "mock:g", &b);
    let token = c.shutdown.clone();
    let h = spawn_camera(MockCamera(shared), c);
    assert_eq!(h.kind(), DeviceKind::GuideCamera);
    h.connect(&nct()).await.unwrap();
    token.cancel();
    eventually(|| !h.is_alive()).await;
    assert!(events(&mut rx).iter().any(|e| matches!(
        e,
        EquipmentEvent::Disconnected {
            reason: DisconnectReason::Shutdown,
            kind: DeviceKind::GuideCamera,
            ..
        }
    )));
}

// ----------------------------------------------------------------- mount

struct MountShared {
    ra_deg: f64,
    slew_until: Option<Instant>,
    slew_len: Duration,
    parked: bool,
    park_busy_until: Option<Instant>,
    /// Delay between `Slewing` clearing and `AtPark` rising after a park.
    park_flag_lag: Duration,
    parked_at: Option<Instant>,
    side: PierSide,
    tracking: TrackingMode,
    aborted: u32,
    synced: Option<Equatorial>,
    /// How long a status call takes.
    answer: Duration,
    /// First stop past a running call.
    stopped: Option<Instant>,
    /// Folded like a Seestar at first: it looks below the horizon and refuses to track there.
    folded: bool,
    /// Whether it takes a goto to sky coordinates while it does not track.
    goto_untracked: bool,
    site: Option<ferrosky_core::coords::Site>,
}

struct MockMount(Arc<Mutex<MountShared>>);

fn jnow(ra: f64, dec: f64) -> Equatorial {
    Equatorial {
        ra: Angle::from_deg(ra),
        dec: Angle::from_deg(dec),
        epoch: Epoch::JNow,
    }
}

impl MountDriver for MockMount {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        Ok(MountCaps {
            can_slew_alt_az: true,
            can_set_tracking: true,
            can_park: true,
            can_unpark: true,
            can_set_pier_side: true,
            ..MountCaps::default()
        })
    }
    fn stopper(&self) -> Option<MountStopper> {
        let shared = self.0.clone();
        Some(Arc::new(move || {
            shared.lock().stopped.get_or_insert_with(Instant::now);
            Box::pin(async { Ok(()) })
        }))
    }
    async fn status(&mut self) -> DeviceResult<MountStatus> {
        let answer = self.0.lock().answer;
        tokio::time::sleep(answer).await;
        let mut s = self.0.lock();
        if s.slew_until.is_some_and(|t| Instant::now() >= t) {
            s.slew_until = None;
        }
        if s.park_busy_until.is_some_and(|t| Instant::now() >= t) {
            s.park_busy_until = None;
            s.parked_at = Some(Instant::now() + s.park_flag_lag);
        }
        if s.parked_at.is_some_and(|t| Instant::now() >= t) {
            s.parked_at = None;
            s.parked = true;
        }
        Ok(MountStatus {
            coordinates: jnow(s.ra_deg, 10.0),
            coordinates_j2000: jnow(s.ra_deg, 10.0),
            pointing_known: true,
            clock_offset_s: None,
            alt: Angle::from_deg(45.0),
            az: Angle::from_deg(180.0),
            sidereal_time: Angle::ZERO,
            hour_angle: Angle::ZERO,
            pier_side: s.side,
            slewing: s.slew_until.is_some() || s.park_busy_until.is_some(),
            tracking: s.tracking != TrackingMode::Stopped,
            tracking_mode: s.tracking,
            tracking_offset: None,
            at_park: s.parked,
            at_home: false,
            pulse_guiding: false,
            time_to_meridian_s: None,
            time_to_flip_s: None,
            site: s.site,
            utc: None,
            guide_rate_ra_sidereal: None,
            guide_rate_dec_sidereal: None,
        })
    }
    async fn slew_to(&mut self, t: Equatorial) -> DeviceResult<()> {
        let mut s = self.0.lock();
        if s.tracking == TrackingMode::Stopped && !s.goto_untracked {
            return Err(DeviceError::new(ErrorKind::Driver, "not tracking"));
        }
        s.folded = false;
        s.ra_deg = t.ra.deg();
        s.slew_until = Some(Instant::now() + s.slew_len);
        Ok(())
    }
    async fn slew_to_alt_az(&mut self, _t: Horizontal) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.folded = false;
        s.slew_until = Some(Instant::now() + s.slew_len);
        Ok(())
    }
    async fn abort_slew(&mut self) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.aborted += 1;
        s.slew_until = None;
        Ok(())
    }
    async fn sync(&mut self, t: Equatorial) -> DeviceResult<()> {
        self.0.lock().synced = Some(t);
        Ok(())
    }
    async fn park(&mut self) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.park_busy_until = Some(Instant::now() + Duration::from_millis(40));
        Ok(())
    }
    async fn unpark(&mut self) -> DeviceResult<()> {
        self.0.lock().parked = false;
        Ok(())
    }
    async fn set_tracking(&mut self, m: TrackingMode) -> DeviceResult<()> {
        let mut s = self.0.lock();
        if s.folded && m != TrackingMode::Stopped {
            return Err(DeviceError::new(ErrorKind::Driver, "fail: below horizon"));
        }
        s.tracking = m;
        Ok(())
    }
    async fn set_pier_side(&mut self, side: PierSide) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.side = side;
        s.slew_until = Some(Instant::now() + s.slew_len);
        Ok(())
    }
}

async fn mount(
    slew_ms: u64,
) -> (
    MountHandle,
    Arc<Mutex<MountShared>>,
    Receiver<Stamped<EquipmentEvent>>,
) {
    let (b, rx) = bus();
    let s = Arc::new(Mutex::new(MountShared {
        ra_deg: 0.0,
        slew_until: None,
        slew_len: Duration::from_millis(slew_ms),
        parked: false,
        park_busy_until: None,
        park_flag_lag: Duration::ZERO,
        parked_at: None,
        side: PierSide::East,
        tracking: TrackingMode::Sidereal,
        aborted: 0,
        synced: None,
        answer: Duration::ZERO,
        stopped: None,
        folded: false,
        goto_untracked: true,
        site: None,
    }));
    let mut c = ctx(DeviceKind::Mount, "mock:mount", &b);
    c.clock = Arc::new(ManualClock::new(
        jiff::Timestamp::from_second(946_728_000).unwrap(),
    ));
    let h = spawn_mount(MockMount(s.clone()), c);
    h.connect(&nct()).await.unwrap();
    (h, s, rx)
}

#[tokio::test]
async fn a_stop_overtakes_a_mount_that_does_not_answer() {
    let (h, s, _rx) = mount(20).await;
    s.lock().answer = Duration::from_secs(2);
    // A status poll is running now.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let asked = Instant::now();
    h.stop().await.unwrap();
    let sent = s.lock().stopped.unwrap() - asked;
    assert!(sent < Duration::from_millis(100), "{sent:?}");
    assert_eq!(s.lock().aborted, 1, "the driver confirms the stop later");
    s.lock().answer = Duration::ZERO;
    s.lock().stopped = None;
    h.disconnect(DisconnectReason::User).await.unwrap();
    h.stop().await.unwrap_err();
    assert!(s.lock().stopped.is_none());
}

#[tokio::test]
async fn mount_slew_completes_with_events_and_j2000() {
    let (h, _s, mut rx) = mount(80).await;
    let target = jnow(83.0, 10.0);
    h.slew(target, &nct()).await.unwrap();
    let st = h.state().status.unwrap();
    assert!(!st.slewing);
    // Clock sits at the J2000 instant, so the J2000 copy equals the JNow value up to
    // frame bias and nutation (tens of arcseconds).
    assert_eq!(st.coordinates_j2000.epoch, Epoch::J2000);
    assert!((st.coordinates_j2000.ra.deg() - 83.0).abs() < 1e-2);
    let ev = events(&mut rx);
    assert!(
        ev.iter()
            .any(|e| matches!(e, EquipmentEvent::SlewStarted { .. }))
    );
    assert!(
        ev.iter()
            .any(|e| matches!(e, EquipmentEvent::SlewFinished { .. }))
    );
}

/// A Seestar that is still folded refuses to track, so tracking follows the goto.
#[tokio::test]
async fn a_mount_that_cannot_track_yet_goes_to_the_target_first() {
    use ferrosky_core::coords::Site;
    let site = Site {
        latitude: Angle::from_deg(48.0),
        longitude: Angle::from_deg(11.0),
        elevation_m: 500.0,
    };
    let clock = jiff::Timestamp::from_second(946_728_000).unwrap();
    let up = ferrosky_astrometry::local_sidereal_time(clock, site.longitude);
    let target = jnow(up.deg(), 10.0);
    let below = jnow((up + Angle::from_deg(180.0)).wrap_0_360().deg(), 10.0);
    for (goto_untracked, known, goal, works) in [
        (true, None, target, true),
        (false, Some(site), target, true),
        (false, None, target, false),
        (false, Some(site), below, false),
    ] {
        let (h, s, _rx) = mount(20).await;
        {
            let mut s = s.lock();
            s.folded = true;
            s.tracking = TrackingMode::Stopped;
            s.goto_untracked = goto_untracked;
            s.site = known;
            s.ra_deg = (up.deg() + 90.0) % 360.0;
        }
        h.set_tracking(TrackingMode::Stopped).await.unwrap();
        let result = h.slew(goal, &nct()).await;
        if works {
            result.unwrap();
            assert_eq!(s.lock().tracking, TrackingMode::Sidereal);
            assert!((s.lock().ra_deg - goal.ra.deg()).abs() < 0.01);
        } else {
            let error = result.unwrap_err();
            assert_eq!(error.reason.as_ref().unwrap().id, "mount-tracking-refused");
            assert!(error.message.contains("below horizon"), "{error}");
        }
    }
}

#[tokio::test]
async fn mount_slew_alt_az_and_sync_and_tracking() {
    let (h, s, mut rx) = mount(20).await;
    h.slew_alt_az(
        Horizontal {
            alt: Angle::from_deg(50.0),
            az: Angle::from_deg(90.0),
        },
        &nct(),
    )
    .await
    .unwrap();
    h.sync(jnow(1.0, 2.0)).await.unwrap();
    assert!(s.lock().synced.is_some());
    h.set_tracking(TrackingMode::Stopped).await.unwrap();
    assert!(!h.state().status.unwrap().tracking);
    assert!(events(&mut rx).iter().any(|e| matches!(
        e,
        EquipmentEvent::TrackingChanged {
            tracking: false,
            mode: TrackingMode::Stopped
        }
    )));
    assert_eq!(
        h.find_home(&nct()).await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
}

#[tokio::test]
async fn a_slew_switches_tracking_as_its_target_needs() {
    let (h, s, mut rx) = mount(20).await;
    let up = Horizontal {
        alt: Angle::from_deg(50.0),
        az: Angle::from_deg(90.0),
    };
    h.slew_alt_az(up, &nct()).await.unwrap();
    assert_eq!(s.lock().tracking, TrackingMode::Stopped);
    h.slew(jnow(10.0, 10.0), &nct()).await.unwrap();
    assert_eq!(s.lock().tracking, TrackingMode::Sidereal);
    // A chosen rate stays.
    h.set_tracking(TrackingMode::Lunar).await.unwrap();
    h.slew(jnow(11.0, 10.0), &nct()).await.unwrap();
    assert_eq!(s.lock().tracking, TrackingMode::Lunar);
    let changes = events(&mut rx)
        .iter()
        .filter(|e| matches!(e, EquipmentEvent::TrackingChanged { .. }))
        .count();
    assert_eq!(changes, 3);
}

#[tokio::test]
async fn mount_stop_and_cancel_abort_slew() {
    let (h, s, _rx) = mount(5000).await;
    let hh = h.clone();
    let t = tokio::spawn(async move { hh.slew(jnow(10.0, 10.0), &nct()).await });
    eventually(|| h.state().status.is_some_and(|s| s.slewing)).await;
    h.stop().await.unwrap();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(s.lock().aborted, 1);
    assert!(!h.state().status.unwrap().slewing);

    let ct = nct();
    let (hh, c2) = (h.clone(), ct.clone());
    let t = tokio::spawn(async move { hh.slew(jnow(20.0, 10.0), &c2).await });
    eventually(|| h.state().status.is_some_and(|s| s.slewing)).await;
    ct.cancel();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(s.lock().aborted, 2);
}

#[tokio::test]
async fn mount_park_blocks_slew_until_unpark() {
    let (h, _s, mut rx) = mount(10).await;
    h.park(&nct()).await.unwrap();
    assert!(h.state().status.unwrap().at_park);
    assert_eq!(
        h.slew(jnow(1.0, 1.0), &nct()).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    h.unpark().await.unwrap();
    h.slew(jnow(1.0, 1.0), &nct()).await.unwrap();
    let ev = events(&mut rx);
    assert!(ev.contains(&EquipmentEvent::Parked));
    assert!(ev.contains(&EquipmentEvent::Unparked));
}

#[tokio::test]
async fn mount_park_waits_for_the_park_flag_after_slewing_stops() {
    // The ASCOM Sky Simulator clears Slewing about 0.7 s before it raises AtPark.
    let (h, s, mut rx) = mount(10).await;
    s.lock().park_flag_lag = Duration::from_millis(600);
    h.park(&nct()).await.unwrap();
    assert!(h.state().status.unwrap().at_park);
    assert!(events(&mut rx).contains(&EquipmentEvent::Parked));
}

#[tokio::test(start_paused = true)]
async fn mount_park_without_the_park_flag_is_unconfirmed_after_the_grace_period() {
    // A mount with CanPark that stops slewing but never raises AtPark.
    let (h, s, mut rx) = mount(10).await;
    s.lock().park_flag_lag = Duration::from_secs(3600);
    let error = h.park(&nct()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(error.message.contains("park unconfirmed"), "{error:?}");
    assert!(!h.state().status.unwrap().at_park);
    assert!(!events(&mut rx).contains(&EquipmentEvent::Parked));
}

/// Wait until the mock stopped slewing after a park and the actor waits for `AtPark`.
async fn awaiting_park_flag(h: &MountHandle, s: &Arc<Mutex<MountShared>>) {
    eventually(|| s.lock().parked_at.is_some() && h.state().status.is_some_and(|st| !st.slewing))
        .await;
}

#[tokio::test]
async fn mount_park_flag_wait_can_be_aborted_or_cancelled() {
    let (h, s, mut rx) = mount(10).await;
    s.lock().park_flag_lag = Duration::from_secs(3600);

    let hh = h.clone();
    let parking = tokio::spawn(async move { hh.park(&nct()).await });
    awaiting_park_flag(&h, &s).await;
    h.stop().await.unwrap();
    assert_eq!(
        parking.await.unwrap().unwrap_err().kind,
        ErrorKind::Cancelled
    );

    s.lock().parked_at = None;
    let ct = nct();
    let (hh, c2) = (h.clone(), ct.clone());
    let parking = tokio::spawn(async move { hh.park(&c2).await });
    awaiting_park_flag(&h, &s).await;
    ct.cancel();
    assert_eq!(
        parking.await.unwrap().unwrap_err().kind,
        ErrorKind::Cancelled
    );
    assert!(!events(&mut rx).contains(&EquipmentEvent::Parked));
}

#[tokio::test]
async fn mount_flip_changes_pier_side() {
    let (h, _s, mut rx) = mount(20).await;
    assert!(h.flip(&nct()).await.unwrap());
    assert_eq!(h.state().status.unwrap().pier_side, PierSide::West);
    let ev = events(&mut rx);
    assert!(ev.contains(&EquipmentEvent::FlipStarted));
    assert!(ev.contains(&EquipmentEvent::FlipFinished));
}

// --------------------------------------------------------------- focuser

struct FocShared {
    pos: i32,
    target: i32,
    until: Option<Instant>,
    halted: u32,
}

struct MockFocuser(Arc<Mutex<FocShared>>);

impl FocuserDriver for MockFocuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        Ok(FocuserCaps {
            absolute: true,
            max_step: 50_000,
            max_increment: 50_000,
            ..FocuserCaps::default()
        })
    }
    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        let mut s = self.0.lock();
        if s.until.is_some_and(|t| Instant::now() >= t) {
            s.until = None;
            s.pos = s.target;
        }
        Ok(FocuserStatus {
            position: s.pos,
            moving: s.until.is_some(),
            ..FocuserStatus::default()
        })
    }
    async fn move_to(&mut self, p: i32) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.target = p;
        s.until = Some(Instant::now() + Duration::from_millis(40));
        Ok(())
    }
    async fn halt(&mut self) -> DeviceResult<()> {
        let mut s = self.0.lock();
        s.halted += 1;
        s.until = None;
        Ok(())
    }
}

#[tokio::test]
async fn focuser_move_relative_halt_and_events() {
    let (b, mut rx) = bus();
    let s = Arc::new(Mutex::new(FocShared {
        pos: 1000,
        target: 1000,
        until: None,
        halted: 0,
    }));
    let h = spawn_focuser(
        MockFocuser(s.clone()),
        ctx(DeviceKind::Focuser, "mock:foc", &b),
    );
    h.connect(&nct()).await.unwrap();
    assert_eq!(h.move_to(2000, &nct()).await.unwrap(), 2000);
    assert_eq!(h.move_relative(-500, &nct()).await.unwrap(), 1500);
    assert!(events(&mut rx).contains(&EquipmentEvent::FocuserMoved {
        from: 2000,
        to: 1500
    }));
    assert_eq!(
        h.move_to(60_000, &nct()).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        h.set_temperature_compensation(true).await.unwrap_err().kind,
        ErrorKind::NotSupported
    );

    s.lock().until = None;
    let hh = h.clone();
    let t = tokio::spawn(async move { hh.move_to(100, &nct()).await });
    eventually(|| h.state().status.is_some_and(|s| s.moving)).await;
    h.halt().await.unwrap();
    assert_eq!(t.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    assert!(s.lock().halted >= 1);
}

// ----------------------------------------------------------- filter wheel

struct MockWheel {
    slot: u16,
    target: u16,
    until: Option<Instant>,
}

impl FilterWheelDriver for MockWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        Ok(FilterWheelCaps {
            names: ["L", "R", "G", "B"].map(String::from).to_vec(),
            focus_offsets: vec![],
        })
    }
    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        if self.until.is_some_and(|t| Instant::now() >= t) {
            self.until = None;
            self.slot = self.target;
        }
        let moving = self.until.is_some();
        Ok(FilterWheelStatus {
            slot: (!moving).then_some(self.slot),
            filter_name: (!moving).then(|| ["L", "R", "G", "B"][usize::from(self.slot)].into()),
            moving,
        })
    }
    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.target = slot;
        self.until = Some(Instant::now() + Duration::from_millis(30));
        Ok(())
    }
}

#[tokio::test]
async fn filter_wheel_select_emits_change() {
    let (b, mut rx) = bus();
    let h = spawn_filter_wheel(
        MockWheel {
            slot: 0,
            target: 0,
            until: None,
        },
        ctx(DeviceKind::FilterWheel, "mock:fw", &b),
    );
    h.connect(&nct()).await.unwrap();
    assert_eq!(h.select(2, &nct()).await.unwrap(), 2);
    let st = h.state().status.unwrap();
    assert_eq!(st.filter_name.as_deref(), Some("G"));
    assert!(events(&mut rx).iter().any(|e| matches!(
        e,
        EquipmentEvent::FilterWheelChanged { from: Some(f), to }
            if f.slot == 0 && to.slot == 2 && to.name == "G"
    )));
    assert_eq!(
        h.select(9, &nct()).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
}

// --------------------------------------------------------------- manager

struct MockProvider {
    fail_connect: bool,
}

impl DeviceProvider for MockProvider {
    fn backend(&self) -> &str {
        "mock"
    }
    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            Ok(match kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    vec![desc(DeviceKind::Camera, "mock:cam")]
                }
                DeviceKind::Focuser => vec![desc(DeviceKind::Focuser, "mock:foc")],
                _ => vec![],
            })
        })
    }
    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        (id == "mock:cam-alias" && matches!(kind, DeviceKind::Camera | DeviceKind::GuideCamera))
            .then(|| desc(kind, id))
    }
    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        let fail = self.fail_connect;
        Box::pin(async move {
            match ctx.kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    let s = Arc::new(Mutex::new(CamShared {
                        lost: fail,
                        ..CamShared::default()
                    }));
                    Ok(spawn_camera(MockCamera(s), ctx).into())
                }
                DeviceKind::Focuser => {
                    let s = Arc::new(Mutex::new(FocShared {
                        pos: 0,
                        target: 0,
                        until: None,
                        halted: 0,
                    }));
                    Ok(spawn_focuser(MockFocuser(s), ctx).into())
                }
                _ => Err(DeviceError::not_supported("kind")),
            }
        })
    }
}

fn manager(fail: bool) -> (DeviceManager, Receiver<Stamped<EquipmentEvent>>) {
    let (b, rx) = bus();
    let m = DeviceManager::new(ManagerConfig {
        emitter: b.emitter(|e| e),
        poll_interval: POLL,
        ..ManagerConfig::default()
    });
    m.register_provider(Arc::new(MockProvider { fail_connect: fail }));
    (m, rx)
}

#[tokio::test]
async fn manager_tells_a_lost_device_from_a_disconnected_one() {
    let (m, _rx) = manager(false);
    let cancel = nct();
    let connect = || m.connect(DeviceKind::Camera, Some("mock:cam"), &cancel);
    assert!(!m.is_lost(DeviceKind::Camera));
    let h = connect().await.unwrap();
    assert!(!m.is_lost(DeviceKind::Camera));
    h.disconnect(DisconnectReason::Lost).await.unwrap();
    assert!(m.is_lost(DeviceKind::Camera));
    connect().await.unwrap();
    assert!(!m.is_lost(DeviceKind::Camera));
    m.disconnect(DeviceKind::Camera).await.unwrap();
    assert!(!m.is_lost(DeviceKind::Camera));
}

#[tokio::test]
async fn manager_rescan_select_connect_disconnect() {
    let (m, mut rx) = manager(false);
    assert!(m.available(DeviceKind::Camera).is_empty());
    let items = m.rescan(DeviceKind::Camera).await.unwrap();
    assert_eq!(items.len(), 1);
    assert!(events(&mut rx).iter().any(|e| matches!(
        e,
        EquipmentEvent::AvailableChanged { kind: DeviceKind::Camera, items } if items.len() == 1
    )));
    // unchanged rescan emits nothing
    m.rescan(DeviceKind::Camera).await.unwrap();
    assert!(events(&mut rx).is_empty());

    m.select(DeviceKind::Camera, Some("mock:cam".into()));
    let h = m.connect(DeviceKind::Camera, None, &nct()).await.unwrap();
    assert!(h.is_connected());
    assert!(m.camera().unwrap().is_connected());
    assert!(m.summary(DeviceKind::Camera).connected);
    // idempotent
    m.connect(DeviceKind::Camera, Some("mock:cam"), &nct())
        .await
        .unwrap();
    // same device cannot also be the guide camera
    let e = m
        .connect(DeviceKind::GuideCamera, Some("mock:cam"), &nct())
        .await
        .err()
        .unwrap();
    assert_eq!(e.kind, ErrorKind::Conflict);
    // a different device in an occupied slot conflicts
    let e = m
        .connect(DeviceKind::Camera, Some("mock:other"), &nct())
        .await
        .err()
        .unwrap();
    assert_eq!(e.kind, ErrorKind::Conflict);

    m.disconnect(DeviceKind::Camera).await.unwrap();
    assert!(m.camera().is_none());
    assert!(!m.summary(DeviceKind::Camera).connected);
    assert_eq!(m.summaries().len(), 12);
    m.disconnect(DeviceKind::Camera).await.unwrap();
    assert!(events(&mut rx).iter().any(|e| matches!(
        e,
        EquipmentEvent::Disconnected {
            reason: DisconnectReason::User,
            ..
        }
    )));
}

#[tokio::test]
async fn manager_opens_an_unlisted_alias_the_provider_resolves() {
    let (m, _rx) = manager(false);
    let listed = m.rescan(DeviceKind::Camera).await.unwrap();
    assert!(listed.iter().all(|d| d.id != "mock:cam-alias"));
    let h = m
        .connect(DeviceKind::Camera, Some("mock:cam-alias"), &nct())
        .await
        .unwrap();
    assert!(h.is_connected());
    assert_eq!(h.descriptor().id, "mock:cam-alias");
    // reconnecting with the same saved ID is idempotent
    m.connect(DeviceKind::Camera, Some("mock:cam-alias"), &nct())
        .await
        .unwrap();
    m.disconnect(DeviceKind::Camera).await.unwrap();
    // an ID no provider knows still fails
    assert_eq!(
        m.connect(DeviceKind::Camera, Some("mock:unknown"), &nct())
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn manager_errors() {
    let (m, _rx) = manager(false);
    assert_eq!(
        m.connect(DeviceKind::Camera, None, &nct())
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        m.connect(DeviceKind::Camera, Some("mock:nope"), &nct())
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::NotFound
    );
    assert!(m.rescan(DeviceKind::Rotator).await.unwrap().is_empty());
    assert_eq!(
        m.connect(DeviceKind::Rotator, Some("mock:x"), &nct())
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn manager_failed_connect_leaves_slot_empty_and_shutdown_disconnects() {
    let (m, mut rx) = manager(true);
    // the failing mock reports Disconnected on status, so connect fails during setup
    let e = m
        .connect(DeviceKind::Camera, Some("mock:cam"), &nct())
        .await
        .err()
        .unwrap();
    assert_eq!(e.kind, ErrorKind::Disconnected);
    assert!(m.camera().is_none());

    let (m, mut rx2) = manager(false);
    m.connect(DeviceKind::Focuser, Some("mock:foc"), &nct())
        .await
        .unwrap();
    m.connect(DeviceKind::Camera, Some("mock:cam"), &nct())
        .await
        .unwrap();
    m.shutdown().await;
    assert!(m.focuser().is_none() && m.camera().is_none());
    let n = events(&mut rx2)
        .iter()
        .filter(|e| {
            matches!(
                e,
                EquipmentEvent::Disconnected {
                    reason: DisconnectReason::Shutdown,
                    ..
                }
            )
        })
        .count();
    assert_eq!(n, 2);
    let _ = events(&mut rx);
}

#[tokio::test]
async fn manager_connect_can_be_cancelled() {
    struct Slow;
    impl DeviceProvider for Slow {
        fn backend(&self) -> &str {
            "mock"
        }
        fn discover(&self, k: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
            Box::pin(async move { Ok(vec![desc(k, "mock:slow")]) })
        }
        fn open(&self, _ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Err(DeviceError::not_supported("never"))
            })
        }
    }
    let (b, _rx) = bus();
    let m = DeviceManager::new(ManagerConfig {
        emitter: b.emitter(|e| e),
        ..ManagerConfig::default()
    });
    m.register_provider(Arc::new(Slow));
    let m2 = m.clone();
    let t = tokio::spawn(async move {
        m2.connect(DeviceKind::Camera, Some("mock:slow"), &nct())
            .await
            .err()
            .map(|e| e.kind)
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        m.connect(DeviceKind::Camera, Some("mock:slow"), &nct())
            .await
            .err()
            .unwrap()
            .kind,
        ErrorKind::Busy
    );
    m.cancel_connect(DeviceKind::Camera);
    assert_eq!(t.await.unwrap(), Some(ErrorKind::Cancelled));
    assert!(m.camera().is_none());
}

// ---------------------------------------------------------- physical device claims

#[derive(Default)]
struct ClaimedMock {
    camera: Arc<Mutex<CamShared>>,
    open_started: Option<Arc<tokio::sync::Notify>>,
}

impl DeviceProvider for ClaimedMock {
    fn backend(&self) -> &str {
        "mock"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            Ok(match kind {
                DeviceKind::Camera => vec![desc(kind, "mock:cam")],
                DeviceKind::GuideCamera => vec![desc(kind, "mock:guide-alias")],
                DeviceKind::Focuser => vec![desc(kind, "mock:foc")],
                _ => Vec::new(),
            })
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        Some(match descriptor.kind {
            DeviceKind::Camera | DeviceKind::GuideCamera => "test:physical-camera".to_owned(),
            _ => descriptor.id.clone(),
        })
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if let Some(started) = &self.open_started {
                started.notify_one();
                std::future::pending::<()>().await;
            }
            if matches!(ctx.kind, DeviceKind::Camera | DeviceKind::GuideCamera) {
                Ok(spawn_camera(MockCamera(self.camera.clone()), ctx).into())
            } else {
                MockProvider {
                    fail_connect: false,
                }
                .open(ctx)
                .await
            }
        })
    }
}

fn claiming_manager(
    directory: &std::path::Path,
    instance: &str,
    provider: Arc<ClaimedMock>,
) -> DeviceManager {
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(claims::ClaimConfig::new(directory.to_path_buf(), instance)),
        poll_interval: POLL,
        ..ManagerConfig::default()
    });
    manager.register_provider(provider);
    manager
}

#[tokio::test]
async fn claim_child_process() {
    let Some(directory) = std::env::var_os("FERROSKY_TEST_DEVICE_CLAIM_DIR") else {
        return;
    };
    let manager = claiming_manager(std::path::Path::new(&directory), "rig-b", Arc::default());
    manager
        .connect(DeviceKind::Camera, Some("mock:cam"), &nct())
        .await
        .unwrap();
    println!("FERROSKY_CLAIM_READY");
    let line = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).unwrap();
        line
    })
    .await
    .unwrap();
    assert_eq!(line.trim(), "disconnect");
    manager.disconnect(DeviceKind::Camera).await.unwrap();
}

async fn start_claim_child(
    directory: &std::path::Path,
    working_directory: &std::path::Path,
) -> tokio::process::Child {
    use std::process::Stdio;
    use tokio::io::{AsyncBufReadExt as _, BufReader};

    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "claim_child_process", "--nocapture"])
        .current_dir(working_directory)
        .env("FERROSKY_TEST_DEVICE_CLAIM_DIR", directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut output = BufReader::new(stdout).lines();
    tokio::time::timeout(Duration::from_secs(10), async {
        while let Some(line) = output.next_line().await.unwrap() {
            if line.ends_with("FERROSKY_CLAIM_READY") {
                return;
            }
        }
        panic!("child stopped before claiming the camera");
    })
    .await
    .unwrap();
    // Read libtest's completion messages before waiting for status.
    tokio::spawn(async move { while output.next_line().await.ok().flatten().is_some() {} });
    child
}

#[tokio::test]
async fn claims_cross_process_and_slot_and_release_on_disconnect_or_exit() {
    use tokio::io::AsyncWriteExt as _;

    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path().join("device-locks");
    let child_dir = fixture.path().join("rig-b");
    tokio::fs::create_dir(&child_dir).await.unwrap();
    let mut child = start_claim_child(&directory, &child_dir).await;
    let manager = claiming_manager(&directory, "default", Arc::default());
    let guide = DeviceKind::GuideCamera;
    let pid = child.id().unwrap();
    let owner = manager
        .rescan(guide)
        .await
        .unwrap()
        .remove(0)
        .claimed_by
        .unwrap();
    assert_eq!((owner.instance.as_str(), owner.pid), ("rig-b", pid));
    let error = manager
        .check_connect_claim(guide, "mock:guide-alias")
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::DeviceClaimed);
    let error = manager
        .connect(guide, Some("mock:guide-alias"), &nct())
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::DeviceClaimed);
    let conflict = error
        .source
        .unwrap()
        .downcast::<claims::DeviceClaimConflict>()
        .unwrap();
    assert_eq!(conflict.owner, owner);

    manager
        .connect(DeviceKind::Focuser, Some("mock:foc"), &nct())
        .await
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"disconnect\n")
        .await
        .unwrap();
    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
    assert!(
        manager.available_with_claims(guide).await.unwrap()[0]
            .claimed_by
            .is_none()
    );
    manager
        .connect(guide, Some("mock:guide-alias"), &nct())
        .await
        .unwrap();
    manager.disconnect(guide).await.unwrap();

    let mut child = start_claim_child(&directory, &child_dir).await;
    assert!(
        manager.available_with_claims(guide).await.unwrap()[0]
            .claimed_by
            .is_some()
    );
    child.kill().await.unwrap();
    wait_for_unclaimed(&manager, guide).await;
    manager
        .connect(guide, Some("mock:guide-alias"), &nct())
        .await
        .unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn claim_releases_after_failed_connect_actor_loss_and_cancelled_open() {
    let fixture = tempfile::tempdir().unwrap();
    let camera = Arc::new(Mutex::new(CamShared {
        lost: true,
        ..CamShared::default()
    }));
    let a = claiming_manager(
        fixture.path(),
        "a",
        Arc::new(ClaimedMock {
            camera: camera.clone(),
            ..ClaimedMock::default()
        }),
    );
    let b = claiming_manager(fixture.path(), "b", Arc::default());
    let kind = DeviceKind::Camera;
    let id = Some("mock:cam");
    let error = a.connect(kind, id, &nct()).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    b.rescan(kind).await.unwrap();
    assert!(
        b.available_with_claims(kind).await.unwrap()[0]
            .claimed_by
            .is_none()
    );

    camera.lock().lost = false;
    a.connect(kind, id, &nct()).await.unwrap();
    camera.lock().lost = true;
    wait_for_unclaimed(&b, kind).await;
    assert!(a.handle(kind).is_none());

    let opened = Arc::new(tokio::sync::Notify::new());
    let waiting = claiming_manager(
        fixture.path(),
        "waiting",
        Arc::new(ClaimedMock {
            open_started: Some(opened.clone()),
            ..ClaimedMock::default()
        }),
    );
    let contender = waiting.clone();
    let future = tokio::spawn(async move { contender.connect(kind, id, &nct()).await });
    tokio::time::timeout(Duration::from_secs(3), opened.notified())
        .await
        .unwrap();
    assert!(
        b.available_with_claims(kind).await.unwrap()[0]
            .claimed_by
            .is_some()
    );
    future.abort();
    assert!(future.await.err().unwrap().is_cancelled());
    wait_for_unclaimed(&b, kind).await;
    let cancelled = nct();
    cancelled.cancel();
    let error = waiting.connect(kind, id, &cancelled).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    // The cancelled open releases its claim on its own task.
    wait_for_unclaimed(&b, kind).await;
    b.connect(kind, id, &nct()).await.unwrap();
    b.shutdown().await;
}

async fn wait_for_unclaimed(manager: &DeviceManager, kind: DeviceKind) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while manager.available_with_claims(kind).await.unwrap()[0]
            .claimed_by
            .is_some()
        {
            tokio::time::sleep(POLL).await;
        }
    })
    .await
    .unwrap();
}

/// An Alpaca-like backend whose mount is claimed by its physical identity.
struct AlpacaLikeMount(Arc<Mutex<MountShared>>);

impl DeviceProvider for AlpacaLikeMount {
    fn backend(&self) -> &str {
        "alpaca"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            Ok(match kind {
                DeviceKind::Mount => vec![DeviceDescriptor::new(
                    "alpaca:mount",
                    "Mount",
                    "alpaca",
                    kind,
                )],
                _ => Vec::new(),
            })
        })
    }

    fn claim_key(&self, _descriptor: &DeviceDescriptor) -> Option<String> {
        Some("test:physical-mount".to_owned())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move { Ok(spawn_mount(MockMount(self.0.clone()), ctx).into()) })
    }
}

#[tokio::test]
async fn read_only_open_skips_the_claim() {
    let fixture = tempfile::tempdir().unwrap();
    let shared = || {
        Arc::new(Mutex::new(MountShared {
            ra_deg: 0.0,
            slew_until: None,
            slew_len: Duration::from_millis(10),
            parked: false,
            park_busy_until: None,
            park_flag_lag: Duration::ZERO,
            parked_at: None,
            side: PierSide::East,
            tracking: TrackingMode::Sidereal,
            aborted: 0,
            synced: None,
            answer: Duration::ZERO,
            stopped: None,
            folded: false,
            goto_untracked: true,
            site: None,
        }))
    };
    let manager = |instance: &str| {
        let manager = DeviceManager::new(ManagerConfig {
            claims: Some(claims::ClaimConfig::new(
                fixture.path().to_path_buf(),
                instance,
            )),
            poll_interval: POLL,
            ..ManagerConfig::default()
        });
        manager.register_provider(Arc::new(AlpacaLikeMount(shared())));
        manager
    };
    let kind = DeviceKind::Mount;
    let id = Some("alpaca:mount");
    let writer = manager("writer");
    writer.connect(kind, id, &nct()).await.unwrap();

    // A second writable open is refused by the claim ...
    let other = manager("other");
    let error = other.connect(kind, id, &nct()).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::DeviceClaimed);
    // ... a read-only open is not, and then refuses every write.
    let reader = manager("reader");
    reader.set_read_only(kind, true);
    let handle = reader.connect(kind, id, &nct()).await.unwrap();
    assert!(handle.descriptor().read_only);
    let mount = reader.mount().unwrap();
    let error = mount.unpark().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::PeerReadOnly);
}

// ---------------------------------------------------------- device thread

#[tokio::test]
async fn device_thread_runs_calls_on_one_thread_with_non_send_state() {
    use std::rc::Rc;
    let t =
        DeviceThread::spawn("test-device", || Ok(Rc::new(std::cell::Cell::new(0_i32)))).unwrap();
    let id1 = t
        .call(|c| {
            c.set(c.get() + 1);
            Ok(std::thread::current().id())
        })
        .await
        .unwrap();
    let (n, id2) = t
        .call(|c| {
            c.set(c.get() + 1);
            Ok((c.get(), std::thread::current().id()))
        })
        .await
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(id1, id2);
    assert_ne!(id1, std::thread::current().id());
    let e = t
        .call(|_| -> DeviceResult<()> { panic!("driver bug") })
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Internal);
    assert!(t.call(|_| Ok(1)).await.is_ok());
    tokio::task::spawn_blocking(move || t.shutdown())
        .await
        .unwrap();
}

#[tokio::test]
async fn device_thread_init_error_and_pump() {
    let t = DeviceThread::<u8>::spawn("bad", || Err(DeviceError::new(ErrorKind::Driver, "no sdk")))
        .unwrap();
    assert_eq!(
        t.call(|_| Ok(())).await.unwrap_err().kind,
        ErrorKind::Driver
    );

    let ticks = Arc::new(Mutex::new(0_u32));
    let t2 = ticks.clone();
    let t = DeviceThread::spawn_pumped(
        "pump",
        Duration::from_millis(5),
        || Ok(()),
        move |()| {
            *t2.lock() += 1;
        },
    )
    .unwrap();
    eventually(|| *ticks.lock() >= 3).await;
    drop(t);
}

#[tokio::test]
async fn read_only_mount_rejects_every_write() {
    let (b, _rx) = bus();
    let s = Arc::new(Mutex::new(MountShared {
        ra_deg: 0.0,
        slew_until: None,
        slew_len: Duration::from_millis(10),
        parked: false,
        park_busy_until: None,
        park_flag_lag: Duration::ZERO,
        parked_at: None,
        side: PierSide::East,
        tracking: TrackingMode::Sidereal,
        aborted: 0,
        synced: None,
        answer: Duration::ZERO,
        stopped: None,
        folded: false,
        goto_untracked: true,
        site: None,
    }));
    let mut c = ctx(DeviceKind::Mount, "mock:mount", &b);
    c.descriptor.read_only = true;
    let h = spawn_mount(MockMount(s.clone()), c);
    // Reads and the connection itself keep working.
    h.connect(&nct()).await.unwrap();
    assert!(h.state().status.is_some());

    let refused = |r: DeviceResult<()>| {
        let error = r.expect_err("a write to a read-only mount must fail");
        assert_eq!(error.kind, ErrorKind::PeerReadOnly);
        assert_eq!(
            error.reason.as_ref().map(|r| &*r.id),
            Some("peer-read-only")
        );
    };
    refused(h.slew(jnow(10.0, 5.0), &nct()).await);
    refused(
        h.slew_alt_az(
            Horizontal {
                alt: Angle::from_deg(40.0),
                az: Angle::from_deg(90.0),
            },
            &nct(),
        )
        .await,
    );
    refused(h.sync(jnow(10.0, 5.0)).await);
    refused(h.park(&nct()).await);
    refused(h.unpark().await);
    refused(h.find_home(&nct()).await);
    refused(h.set_park_position().await);
    refused(h.flip(&nct()).await.map(|_| ()));
    refused(h.stop().await);
    refused(h.set_tracking(TrackingMode::Stopped).await);
    refused(
        h.pulse_guide(GuideDirection::North, Duration::from_millis(10), &nct())
            .await,
    );
    refused(h.move_axis(MountAxis::Primary, 0.5).await);
    // Nothing reached the driver.
    let shared = s.lock();
    assert_eq!(shared.aborted, 0);
    assert!(shared.synced.is_none() && !shared.parked && shared.slew_until.is_none());
}
