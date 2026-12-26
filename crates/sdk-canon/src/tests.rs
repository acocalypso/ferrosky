// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The provider and driver against a scripted fake of the EDSDK. The fake checks that sessions,
//! references and the shutter are balanced.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, CameraConfig, CameraDriver, CameraHandle, DeviceProvider,
    DisconnectReason, ExposureRequest, SubFrame,
};
use ferrosky_raw::{DecodedRaw, RawGeometry};
use parking_lot::Mutex;

use crate::camera::Camera;
use crate::ffi::*;
use crate::session::{Decode, Timing};
use crate::tables::{AE_BULB, AE_MANUAL, TV_BULB};
use crate::{CanonProvider, LIBRARY};

const LIMIT: Duration = Duration::from_secs(10);
const RAW: u32 = 0x0064_ff0f;
const RAW_JPEG: u32 = 0x0064_0013;
const TV_1S: u32 = 0x38;

struct Body {
    serial: &'static str,
    port: &'static str,
}

struct State {
    bodies: Vec<Body>,
    /// Live references and what they stand for: the index of a body, or a file name.
    refs: HashMap<usize, String>,
    next: usize,
    open: Vec<Ref>,
    subscribed: Vec<Ref>,
    numbers: HashMap<u32, u32>,
    choices: HashMap<u32, Vec<u32>>,
    /// Written properties and sent commands, in order.
    log: Vec<String>,
    events: Vec<(Ref, Event)>,
    /// Files an exposure gives.
    files: Vec<&'static str>,
    /// `(call, error, times)`
    fail: Vec<(String, u32, u32)>,
    shutter: Option<Instant>,
    /// How long the shutter was open.
    held: Vec<Duration>,
    dismissed: usize,
    /// The transfer runs until its watch stops it.
    endless: bool,
    transferring: bool,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn new() -> Self {
        let numbers = [
            (PROP_AE_MODE, AE_MANUAL),
            (PROP_ISO, 0x68),
            (PROP_TV, TV_1S),
            (PROP_BATTERY, 80),
            (PROP_IMAGE_QUALITY, 0x0013_ff0f),
            (PROP_SAVE_TO, 1),
        ];
        let choices = [
            (PROP_ISO, vec![0x00, 0x48, 0x50, 0x58, 0x60, 0x68]),
            // Bulb, 30 s, 8 s, 1 s, 1/4 s, 1/4000 s and an unknown code.
            (PROP_TV, vec![TV_BULB, 0x10, 0x20, TV_1S, 0x48, 0x98, 0xee]),
            (PROP_IMAGE_QUALITY, vec![0x0013_ff0f, RAW_JPEG, RAW]),
        ];
        Self(Arc::new(Mutex::new(State {
            bodies: vec![
                Body {
                    serial: "0111",
                    port: "usb1",
                },
                Body {
                    serial: "0222",
                    port: "usb2",
                },
            ],
            refs: HashMap::new(),
            next: 100,
            open: Vec::new(),
            subscribed: Vec::new(),
            numbers: numbers.into(),
            choices: choices.into(),
            log: Vec::new(),
            events: Vec::new(),
            files: vec!["IMG_0001.CR2"],
            fail: Vec::new(),
            shutter: None,
            held: Vec::new(),
            dismissed: 0,
            endless: false,
            transferring: false,
        })))
    }

    fn edit<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        f(&mut self.0.lock())
    }

    fn set(&self, property: u32, value: u32) {
        self.edit(|s| s.numbers.insert(property, value));
    }

    fn fail(&self, call: &str, error: u32, times: u32) {
        self.edit(|s| s.fail.push((call.into(), error, times)));
    }

    fn log(&self) -> Vec<String> {
        self.edit(|s| std::mem::take(&mut s.log))
    }

    /// Queues an event of the opened camera.
    fn event(&self, event: Event) {
        self.edit(|s| {
            let camera = s.subscribed[0];
            s.events.push((camera, event));
        });
    }

    fn balanced(&self) -> bool {
        self.edit(|s| s.open.is_empty() && s.refs.is_empty() && s.shutter.is_none())
    }

    fn provider(&self) -> CanonProvider {
        self.provider_with(Box::new(|| Ok(Arc::new(decode) as Decode)))
    }

    fn provider_with(&self, decoder: crate::hub::LoadDecoder) -> CanonProvider {
        let fake = self.clone();
        CanonProvider::with_loaders(
            Box::new(move || Ok(Box::new(fake.clone()) as Box<dyn Api>)),
            decoder,
            timing(),
        )
        .unwrap()
    }
}

impl State {
    fn reference(&mut self, target: String) -> Ref {
        self.next += 1;
        self.refs.insert(self.next, target);
        Ref(self.next)
    }

    fn check(&mut self, call: &str) -> EdsResult<()> {
        if let Some(entry) = self
            .fail
            .iter_mut()
            .find(|(name, _, times)| name == call && *times > 0)
        {
            entry.2 -= 1;
            return Err(EdsError(entry.1));
        }
        Ok(())
    }

    fn session(&self, camera: Ref) -> EdsResult<&Body> {
        assert!(self.open.contains(&camera), "no session for {camera:?}");
        let index: usize = self.refs[&camera.0].parse().unwrap();
        self.bodies.get(index).ok_or(EdsError(0x61))
    }

    /// The camera offers the files of an exposure.
    fn offer(&mut self, camera: Ref) {
        for file in self.files.clone() {
            let item = self.reference(file.into());
            self.events.push((camera, Event::Transfer(item)));
        }
    }

    fn open_shutter(&mut self) {
        assert!(self.shutter.is_none(), "the shutter is open already");
        self.shutter = Some(Instant::now());
    }

    fn close_shutter(&mut self, camera: Ref) {
        if let Some(opened) = self.shutter.take() {
            self.held.push(opened.elapsed());
            self.offer(camera);
        }
    }
}

fn command_name(command: u32, parameter: i32) -> &'static str {
    match (command, parameter) {
        (COMMAND_TAKE_PICTURE, 0) => "take",
        (COMMAND_EXTEND_SHUTDOWN, 0) => "stay awake",
        (COMMAND_BULB_START, 0) => "bulb start",
        (COMMAND_BULB_END, 0) => "bulb end",
        (COMMAND_SHUTTER_BUTTON, BUTTON_FULL_NO_AF) => "press",
        (COMMAND_SHUTTER_BUTTON, BUTTON_OFF) => "release",
        other => panic!("unexpected command {other:?}"),
    }
}

impl Api for Fake {
    fn pump(&self) {}
    fn events(&self) -> Vec<(Ref, Event)> {
        self.edit(|s| std::mem::take(&mut s.events))
    }
    fn cameras(&self) -> EdsResult<Vec<Listed>> {
        self.edit(|s| {
            s.check("list")?;
            Ok((0..s.bodies.len())
                .map(|index| Listed {
                    camera: s.reference(index.to_string()),
                    name: "Canon EOS 550D".into(),
                    port: s.bodies[index].port.into(),
                })
                .collect())
        })
    }
    fn release(&self, object: Ref) {
        self.edit(|s| {
            assert!(!s.open.contains(&object), "released with an open session");
            assert!(s.refs.remove(&object.0).is_some(), "released twice");
        });
    }
    fn open_session(&self, camera: Ref) -> EdsResult<()> {
        self.edit(|s| {
            s.check("open")?;
            let target = s.refs[&camera.0].clone();
            assert!(
                s.open.iter().all(|open| s.refs[&open.0] != target),
                "second session of one camera"
            );
            s.open.push(camera);
            Ok(())
        })
    }
    fn close_session(&self, camera: Ref) -> EdsResult<()> {
        self.edit(|s| {
            s.open.retain(|open| *open != camera);
            Ok(())
        })
    }
    fn subscribe(&self, camera: Ref) -> EdsResult<()> {
        self.edit(|s| {
            s.session(camera)?;
            s.subscribed = vec![camera];
            Ok(())
        })
    }
    fn number(&self, camera: Ref, property: u32) -> EdsResult<u32> {
        self.edit(|s| {
            s.session(camera)?;
            s.numbers.get(&property).copied().ok_or(EdsError(0x50))
        })
    }
    fn text(&self, camera: Ref, property: u32) -> EdsResult<String> {
        self.edit(|s| {
            let body = s.session(camera)?;
            Ok(match property {
                PROP_BODY_ID => body.serial.into(),
                PROP_FIRMWARE => "1.0.9".into(),
                other => panic!("unexpected text {other}"),
            })
        })
    }
    fn set_number(&self, camera: Ref, property: u32, value: u32) -> EdsResult<()> {
        self.edit(|s| {
            s.session(camera)?;
            s.check(&format!("set {property:x}"))?;
            s.log.push(format!("{property:x}={value:x}"));
            s.numbers.insert(property, value);
            Ok(())
        })
    }
    fn choices(&self, camera: Ref, property: u32) -> EdsResult<Vec<u32>> {
        self.edit(|s| {
            s.session(camera)?;
            s.choices.get(&property).cloned().ok_or(EdsError(0x50))
        })
    }
    fn command(&self, camera: Ref, command: u32, parameter: i32) -> EdsResult<()> {
        self.edit(|s| {
            s.session(camera)?;
            let name = command_name(command, parameter);
            s.log.push(name.into());
            s.check(name)?;
            match name {
                "bulb start" | "press" => s.open_shutter(),
                "bulb end" | "release" => s.close_shutter(camera),
                "take" => s.offer(camera),
                _ => {}
            }
            Ok(())
        })
    }
    fn announce_space(&self, camera: Ref) -> EdsResult<()> {
        self.edit(|s| {
            assert_eq!(s.numbers[&PROP_SAVE_TO], SAVE_TO_HOST);
            s.session(camera).map(|_| ())
        })
    }
    fn item(&self, item: Ref) -> EdsResult<Item> {
        self.edit(|s| {
            s.check("item")?;
            Ok(Item {
                name: s.refs[&item.0].clone(),
                size: 5,
            })
        })
    }
    fn download(
        &self,
        item: Ref,
        size: u64,
        watch: &Watch<'_>,
        sink: &mut dyn FnMut(&[u8]),
    ) -> EdsResult<()> {
        let endless = self.edit(|s| {
            assert!(s.refs.contains_key(&item.0));
            assert_eq!(size, 5);
            s.transferring = true;
            s.check("download").map(|()| s.endless)
        })?;
        if endless {
            while !watch.stop() {
                std::thread::sleep(Duration::from_millis(1));
            }
            return Err(EdsError::CANCELLED);
        }
        sink(b"image");
        Ok(())
    }
    fn cancel_download(&self, item: Ref) -> EdsResult<()> {
        self.edit(|s| {
            assert!(s.refs.contains_key(&item.0));
            s.dismissed += 1;
        });
        Ok(())
    }
}

fn timing() -> Timing {
    Timing {
        retry: Duration::from_millis(5),
        busy: Duration::from_millis(100),
        image: Duration::from_millis(200),
        aborted: Duration::from_millis(300),
        closing: Duration::from_millis(100),
        transfer: Duration::from_millis(200),
        readings: Duration::from_millis(5),
        call: Duration::from_secs(5),
    }
}

fn decode(bytes: &[u8], pool: &FramePool) -> io::Result<DecodedRaw> {
    if bytes != b"image" {
        return Err(io::Error::other("not the image of the fake"));
    }
    let mut pixels = pool.acquire(24);
    pixels.as_mut_slice().fill(7);
    Ok(DecodedRaw {
        frame: RawFrame {
            width: 6,
            height: 4,
            bit_depth: 14,
            pixels: pixels.freeze(),
            sensor_type: SensorType::Gbrg,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        },
        camera_make: "Canon".into(),
        camera_model: "EOS 550D".into(),
        geometry: RawGeometry {
            raw_width: 6,
            raw_height: 4,
            left_margin: 0,
            top_margin: 0,
        },
        black_level: Some(2048),
        white_level: 16_383,
        iso_speed: None,
        aperture: None,
        focal_length_mm: None,
    })
}

async fn open(provider: &CanonProvider, serial: &str) -> CameraHandle {
    let found = provider.discover(DeviceKind::Camera).await.unwrap();
    let id = format!("canon:camera:{serial}");
    let descriptor = found.into_iter().find(|d| d.id == id).unwrap();
    let mut ctx = ActorCtx::new(DeviceKind::Camera, descriptor);
    ctx.poll_interval = Duration::from_millis(10);
    let AnyHandle::Camera(camera) = provider.open(ctx).await.unwrap() else {
        panic!("not a camera");
    };
    camera
}

async fn try_connect(provider: &CanonProvider) -> DeviceResult<CameraHandle> {
    let camera = open(provider, "0111").await;
    camera.connect(&CancellationToken::new()).await?;
    Ok(camera)
}

/// A connected camera; the log starts empty.
async fn connect(fake: &Fake) -> CameraHandle {
    let camera = try_connect(&fake.provider()).await.unwrap();
    fake.log();
    camera
}

fn light(seconds: f64) -> ExposureRequest {
    ExposureRequest::light(Duration::from_secs_f64(seconds))
}

async fn expose(camera: &CameraHandle, seconds: f64) -> DeviceResult<RawFrame> {
    let ct = CancellationToken::new();
    tokio::time::timeout(LIMIT, camera.expose(light(seconds), &ct))
        .await
        .expect("the exposure ends")
}

async fn gain(camera: &CameraHandle, gain: i32) -> DeviceResult<()> {
    let config = CameraConfig {
        gain: Some(gain),
        ..CameraConfig::default()
    };
    camera.configure(config).await
}

async fn disconnect(camera: &CameraHandle) {
    camera.disconnect(DisconnectReason::User).await.unwrap();
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "{what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The driver without its actor, connected.
async fn driver(fake: &Fake) -> Camera {
    let provider = fake.provider();
    let clock = Arc::new(ferrosky_core::clock::SystemClock);
    let mut camera = Camera::new(provider.thread.clone(), 1, "0111".into(), clock, timing());
    camera.connect().await.unwrap();
    camera.capabilities().await.unwrap();
    fake.log();
    camera
}

async fn ready(camera: &mut Camera) -> DeviceResult<()> {
    let start = Instant::now();
    while !camera.image_ready().await? {
        assert!(start.elapsed() < LIMIT);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    Ok(())
}

fn reason(error: &DeviceError) -> &str {
    error
        .reason
        .as_ref()
        .map_or("", |reason| reason.id.as_ref())
}

#[tokio::test(flavor = "multi_thread")]
async fn cameras_are_listed_by_serial_number() {
    let fake = Fake::new();
    let provider = fake.provider();
    let ids = async || -> Vec<String> {
        let found = provider.discover(DeviceKind::GuideCamera).await.unwrap();
        found.into_iter().map(|d| d.id).collect()
    };
    assert_eq!(ids().await, ["canon:camera:0111", "canon:camera:0222"]);
    assert!(fake.balanced());
    assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap().len(), 0);
    // An open camera is reported from its session.
    let camera = try_connect(&provider).await.unwrap();
    assert_eq!(ids().await.len(), 2);
    disconnect(&camera).await;
    assert!(fake.balanced());
    // A camera without a readable serial number has no stable ID.
    fake.edit(|s| s.bodies[0].serial = "");
    assert_eq!(ids().await, ["canon:camera:0222"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_serial_number_decides_which_camera_opens() {
    let fake = Fake::new();
    let provider = fake.provider();
    let camera = open(&provider, "0222").await;
    fake.edit(|s| s.bodies.reverse());
    camera.connect(&CancellationToken::new()).await.unwrap();
    let properties = camera.properties().await.unwrap();
    let serial = properties.iter().find(|p| p.name == "serialNumber");
    assert_eq!(serial.unwrap().value, "0222");
    disconnect(&camera).await;
    fake.edit(|s| s.bodies.retain(|body| body.serial != "0222"));
    let error = camera.connect(&CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_reports_its_abilities_and_gets_its_settings_back() {
    let fake = Fake::new();
    let camera = try_connect(&fake.provider()).await.unwrap();
    assert_eq!(fake.log(), ["100=64ff0f", "b=2"]);
    let state = camera.state();
    let caps = state.capabilities.unwrap();
    assert_eq!((caps.width, caps.height), (5184, 3456));
    assert_eq!((caps.bit_depth, caps.sensor_type), (14, SensorType::Rggb));
    assert_eq!(caps.gain.presets, ["100", "200", "400", "800", "1600"]);
    assert!((caps.exposure_min_s - 1.0 / 4000.0).abs() < 1e-9);
    assert!(caps.exposure_max_s > 3600.0 && !caps.can_subframe);
    let status = state.status.unwrap();
    assert_eq!((status.gain, status.battery_pct), (Some(1600), Some(80.0)));
    expose(&camera, 0.25).await.unwrap();
    let caps = camera.properties().await.unwrap();
    let black = caps.iter().find(|p| p.name == "blackLevel");
    assert_eq!(black.unwrap().value, 2048);
    fake.log();
    disconnect(&camera).await;
    assert_eq!(fake.log(), ["406=38", "100=13ff0f"]);
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn iso_is_the_gain_and_other_values_are_refused() {
    let fake = Fake::new();
    let camera = connect(&fake).await;
    gain(&camera, 400).await.unwrap();
    assert_eq!(fake.log(), ["402=58"]);
    let error = gain(&camera, 300).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
    assert!(error.message.contains("100, 200, 400"), "{error}");
    // Auto ISO at the camera has no number.
    fake.set(PROP_ISO, 0);
    fake.event(Event::PropertyChanged(PROP_ISO));
    until("the ISO is read again", || {
        camera
            .state()
            .status
            .is_some_and(|status| status.gain.is_none())
    })
    .await;
    // A busy camera gets some time.
    fake.fail("set 402", 0x81, 2);
    gain(&camera, 800).await.unwrap();
    fake.fail("set 402", 0x81, 1000);
    let error = gain(&camera, 100).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listed_shutter_speed_is_timed_by_the_camera() {
    let fake = Fake::new();
    let camera = connect(&fake).await;
    let frame = expose(&camera, 0.27).await.unwrap();
    assert_eq!(fake.log(), ["406=48", "press", "release"]);
    assert_eq!((frame.width, frame.height, frame.bit_depth), (6, 4, 14));
    assert_eq!(frame.sensor_type, SensorType::Gbrg);
    assert_eq!(frame.exposure_duration, Duration::from_millis(250));
    assert!(frame.exposure_start > jiff::Timestamp::UNIX_EPOCH);
    let request = ExposureRequest {
        subframe: Some(SubFrame {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        }),
        ..light(1.0)
    };
    let error = driver(&Fake::new())
        .await
        .start_exposure(&request)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotSupported);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_time_without_a_shutter_speed_uses_bulb() {
    let fake = Fake::new();
    let camera = connect(&fake).await;
    let frame = expose(&camera, 1.2).await.unwrap();
    assert_eq!(fake.log(), ["406=c", "bulb start", "bulb end"]);
    assert!(frame.exposure_duration >= Duration::from_secs_f64(1.2));
    let held = fake.edit(|s| s.held[0]);
    assert!(
        held >= Duration::from_millis(1190) && held < Duration::from_millis(1700),
        "{held:?}"
    );
    // Without bulb, the nearest speed has to do.
    let mut camera = driver(&fake_without_bulb()).await;
    camera.start_exposure(&light(1.2)).await.unwrap();
    ready(&mut camera).await.unwrap();
    let frame = camera.download(&FramePool::new(2)).await.unwrap();
    assert_eq!(frame.exposure_duration, Duration::from_secs(1));
}

fn fake_without_bulb() -> Fake {
    let fake = Fake::new();
    fake.edit(|s| s.choices.insert(PROP_TV, vec![TV_1S, 0x20]));
    fake
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_exposure_selects_bulb_and_an_abort_closes_the_shutter() {
    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    camera.start_exposure(&light(45.0)).await.unwrap();
    assert_eq!(fake.log(), ["406=c", "bulb start"]);
    assert!(!camera.image_ready().await.unwrap());
    camera.abort_exposure().await.unwrap();
    assert_eq!(fake.log(), ["bulb end"]);
    // The image of the aborted exposure is not taken for the next one.
    camera.start_exposure(&light(0.25)).await.unwrap();
    assert_eq!(fake.edit(|s| s.dismissed), 1);
    ready(&mut camera).await.unwrap();
    camera.download(&FramePool::new(2)).await.unwrap();
    camera.disconnect().await.unwrap();
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn bulb_on_the_dial_and_refused_bulb_commands_use_the_button() {
    let fake = Fake::new();
    fake.set(PROP_AE_MODE, AE_BULB);
    let mut camera = driver(&fake).await;
    camera.start_exposure(&light(1.0)).await.unwrap();
    ready(&mut camera).await.unwrap();
    assert_eq!(fake.log(), ["press", "release"]);
    camera.abort_exposure().await.unwrap();
    let error = camera.start_exposure(&light(0.5)).await.unwrap_err();
    assert_eq!(reason(&error), "camera-mode-not-manual");

    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    fake.fail("bulb start", 0x07, 1);
    camera.start_exposure(&light(60.0)).await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert_eq!(fake.log(), ["406=c", "bulb start", "press", "release"]);
    // The camera is not asked again.
    camera.start_exposure(&light(60.0)).await.unwrap();
    assert_eq!(fake.log(), ["press"]);
    camera.disconnect().await.unwrap();
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_old_body_takes_the_picture_with_its_only_command() {
    let fake = Fake::new();
    let camera = connect(&fake).await;
    fake.fail("press", 0x07, 1);
    expose(&camera, 1.0).await.unwrap();
    assert_eq!(fake.log(), ["press", "release", "take"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_modes_are_explained() {
    let fake = Fake::new();
    fake.set(PROP_AE_MODE, 2);
    let provider = fake.provider();
    let error = try_connect(&provider).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(reason(&error), "camera-mode-not-manual");
    assert!(fake.balanced());

    let fake = fake_without_bulb();
    let camera = connect(&fake).await;
    let mut request = driver(&fake_without_bulb()).await;
    let error = request.start_exposure(&light(45.0)).await.unwrap_err();
    assert_eq!(reason(&error), "camera-needs-bulb");
    fake.set(PROP_AE_MODE, 1);
    let error = expose(&camera, 1.0).await.unwrap_err();
    assert_eq!(reason(&error), "camera-mode-not-manual");
    assert_eq!(fake.log(), [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn mirror_lockup_presses_twice() {
    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    let set = |value: serde_json::Value| {
        let mut map = serde_json::Map::new();
        map.insert("mirrorLockupDelay".into(), value);
        map
    };
    assert!(camera.set_properties(set((-1).into())).await.is_err());
    camera.set_properties(set(0.1.into())).await.unwrap();
    // Only the second press exposes.
    fake.edit(|s| s.files.clear());
    camera.start_exposure(&light(1.0)).await.unwrap();
    assert_eq!(fake.log(), ["press", "release"]);
    fake.edit(|s| s.files.push("IMG_0002.CR2"));
    ready(&mut camera).await.unwrap();
    assert_eq!(fake.log(), ["press", "release"]);
    // An abort while the mirror is up does not open the shutter.
    fake.edit(|s| s.files.clear());
    camera.start_exposure(&light(1.0)).await.unwrap();
    camera.abort_exposure().await.unwrap();
    fake.log();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fake.log(), [""; 0]);
    // The EOS 450D refuses this.
    camera.set_properties(set(0.into())).await.unwrap();
    fake.fail("press", 0x8d03, 1);
    let error = camera.start_exposure(&light(1.0)).await.unwrap_err();
    assert!(error.message.contains("mirror lock-up"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_jpeg_beside_a_raw_file_is_dropped() {
    let fake = Fake::new();
    fake.edit(|s| {
        s.choices.insert(PROP_IMAGE_QUALITY, vec![RAW_JPEG]);
        s.numbers.insert(PROP_IMAGE_QUALITY, RAW_JPEG);
        s.files = vec!["IMG_0001.JPG", "IMG_0001.CR3"];
    });
    let camera = connect(&fake).await;
    expose(&camera, 1.0).await.unwrap();
    assert_eq!(fake.edit(|s| s.dismissed), 1);
    disconnect(&camera).await;
    assert!(fake.balanced());
    // A camera that only writes JPEG files is of no use.
    fake.edit(|s| {
        s.choices.insert(PROP_IMAGE_QUALITY, vec![0x0013_ff0f]);
        s.numbers.insert(PROP_IMAGE_QUALITY, 0x0013_ff0f);
    });
    let error = camera.connect(&CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotSupported);
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_taken_by_hand_is_not_used() {
    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    fake.edit(|s| {
        let camera = s.subscribed[0];
        s.offer(camera);
    });
    until("the picture is dismissed", || {
        fake.edit(|s| s.dismissed) == 1
    })
    .await;
    assert!(camera.image_ready().await.is_err());
    camera.disconnect().await.unwrap();
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_or_missing_image_is_an_error_and_the_camera_stays_usable() {
    let fake = Fake::new();
    let broken = Arc::new(AtomicBool::new(true));
    let flag = broken.clone();
    let provider = fake.provider_with(Box::new(move || {
        let flag = flag.clone();
        Ok(Arc::new(move |bytes: &[u8], pool: &FramePool| {
            if flag.load(Ordering::Relaxed) {
                return Err(io::Error::other("damaged"));
            }
            decode(bytes, pool)
        }) as Decode)
    }));
    let camera = try_connect(&provider).await.unwrap();
    let error = expose(&camera, 0.25).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert!(error.message.contains("IMG_0001.CR2"), "{error}");
    broken.store(false, Ordering::Relaxed);
    expose(&camera, 0.25).await.unwrap();
    // No transfer request.
    fake.edit(|s| s.files.clear());
    let error = expose(&camera, 0.25).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    // The camera reports that it could not take the picture.
    let running = {
        let camera = camera.clone();
        tokio::spawn(async move { expose(&camera, 20.0).await })
    };
    until("the shutter opens", || fake.edit(|s| s.shutter.is_some())).await;
    fake.event(Event::CaptureError(0x8d01));
    until("the shutter closes", || fake.edit(|s| s.shutter.is_none())).await;
    camera.abort().await.unwrap();
    assert!(running.await.unwrap().is_err());
    fake.edit(|s| s.files.push("IMG_0003.CR2"));
    expose(&camera, 0.25).await.unwrap();
    disconnect(&camera).await;
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_capture_error_ends_the_exposure() {
    let fake = Fake::new();
    fake.edit(|s| s.files.clear());
    let mut camera = driver(&fake).await;
    camera.start_exposure(&light(1.0)).await.unwrap();
    fake.event(Event::CaptureError(0x8d01));
    let error = ready(&mut camera).await.unwrap_err();
    assert!(error.message.contains("TAKE_PICTURE_AF_NG"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_ends_by_its_time_limit_or_an_abort() {
    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    fake.edit(|s| s.endless = true);
    let pool = FramePool::new(2);
    camera.start_exposure(&light(1.0)).await.unwrap();
    ready(&mut camera).await.unwrap();
    let error = camera.download(&pool).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);

    camera.timing.transfer = LIMIT;
    fake.edit(|s| s.transferring = false);
    camera.start_exposure(&light(1.0)).await.unwrap();
    ready(&mut camera).await.unwrap();
    let cancel = camera.cancel.clone();
    let stop = async {
        until("the transfer runs", || fake.edit(|s| s.transferring)).await;
        cancel.store(true, Ordering::Relaxed);
    };
    let (result, ()) = tokio::join!(camera.download(&pool), stop);
    assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(fake.edit(|s| s.dismissed), 2);
    // An abort of the finished exposure drops its image.
    camera.start_exposure(&light(1.0)).await.unwrap();
    ready(&mut camera).await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert_eq!(fake.edit(|s| s.dismissed), 3);
    let error = camera.download(&pool).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    camera.disconnect().await.unwrap();
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_shutter_that_does_not_close_is_reported_and_closed_later() {
    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    fake.fail("release", 0x81, 2);
    camera.start_exposure(&light(1.0)).await.unwrap();
    camera.abort_exposure().await.unwrap();
    fake.fail("bulb end", 0x81, 5);
    fake.fail("release", 0x81, 5);
    camera.start_exposure(&light(45.0)).await.unwrap();
    let error = camera.abort_exposure().await.unwrap_err();
    assert_eq!(reason(&error), "camera-shutter-stuck");
    camera.disconnect().await.unwrap();
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_removed_while_exposing_disconnects() {
    for by_event in [true, false] {
        let fake = Fake::new();
        let camera = connect(&fake).await;
        let running = {
            let camera = camera.clone();
            tokio::spawn(async move { expose(&camera, 20.0).await })
        };
        until("the shutter opens", || fake.edit(|s| s.shutter.is_some())).await;
        if by_event {
            fake.event(Event::Shutdown);
        } else {
            fake.edit(|s| s.bodies.clear());
            fake.event(Event::CaptureError(0));
        }
        let error = running.await.unwrap().unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected, "{error}");
        assert_eq!(reason(&error), "camera-disconnected");
        until("the actor stops", || !camera.is_connected()).await;
        until("the session is closed", || {
            fake.edit(|s| s.open.is_empty() && s.refs.is_empty())
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_about_to_sleep_is_kept_awake() {
    let fake = Fake::new();
    let camera = connect(&fake).await;
    fake.event(Event::ShutdownSoon);
    until("the camera is kept awake", || {
        fake.edit(|s| s.log.contains(&"stay awake".to_owned()))
    })
    .await;
    assert!(camera.is_connected());
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_driver_closes_the_shutter_and_the_camera() {
    let fake = Fake::new();
    let mut camera = driver(&fake).await;
    camera.start_exposure(&light(45.0)).await.unwrap();
    drop(camera);
    until("everything is closed", || fake.balanced()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_held_by_another_program_is_explained() {
    let fake = Fake::new();
    fake.fail("open", 0xc0, 2);
    let provider = fake.provider();
    let error = provider.discover(DeviceKind::Camera).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::DeviceClaimed);
    assert_eq!(reason(&error), "camera-usb-claimed");
    assert!(error.message.contains("EOS Utility"), "{error}");
    let camera = open(&provider, "0111").await;
    fake.fail("open", 0xc0, 1);
    let error = camera.connect(&CancellationToken::new()).await.unwrap_err();
    assert_eq!(reason(&error), "camera-usb-claimed");
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_raw_decoder_is_a_clear_error_before_the_camera_opens() {
    let fake = Fake::new();
    let provider = fake.provider_with(Box::new(|| Err(io::Error::other("LibRaw not found"))));
    let error = try_connect(&provider).await.err().unwrap();
    assert_eq!(reason(&error), "camera-raw-decoder-missing");
    assert!(fake.balanced());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_library_is_named_and_looked_for_again() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join(LIBRARY);
    let provider = CanonProvider::new(path, None).unwrap();
    let found = provider.discover(DeviceKind::Camera).await;
    if cfg!(windows) {
        let error = found.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert!(error.message.contains(LIBRARY), "{error}");
    } else {
        assert_eq!(found.unwrap().len(), 0);
    }
    assert!(CanonProvider::new(PathBuf::from(LIBRARY), None).is_err());

    let tries = Arc::new(AtomicUsize::new(0));
    let (count, fake) = (tries.clone(), Fake::new());
    let provider = CanonProvider::with_loaders(
        Box::new(move || {
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                return Err(DeviceError::not_supported("the library"));
            }
            Ok(Box::new(fake.clone()) as Box<dyn Api>)
        }),
        Box::new(|| Ok(Arc::new(decode) as Decode)),
        timing(),
    )
    .unwrap();
    assert_eq!(tries.load(Ordering::Relaxed), 0);
    assert!(provider.discover(DeviceKind::Camera).await.is_err());
    assert_eq!(
        provider.discover(DeviceKind::Camera).await.unwrap().len(),
        2
    );
}
