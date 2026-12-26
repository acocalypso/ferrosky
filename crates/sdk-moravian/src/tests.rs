// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver behaviour against a scripted fake library.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferrosky_core::clock::SystemClock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    CameraDriver, DeviceDescriptor, DeviceProvider, ExposureRequest, FilterWheelDriver, SubFrame,
};

use crate::camera::{COOLER_OFF_C, Camera};
use crate::ffi::{self, Api, Area, Handle, text};
use crate::hub::Timing;
use crate::wheel::Wheel;
use crate::{MoravianConfig, MoravianProvider, Variant};

struct State {
    /// `(camera id, serial)`.
    cameras: Vec<(u32, String)>,
    open: Vec<Handle>,
    calls: Vec<String>,
    fail: HashSet<&'static str>,
    flags: HashSet<u32>,
    connected: bool,
    ready: bool,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn call(&self, name: &'static str, argument: &str) -> DeviceResult<()> {
        let mut state = self.state();
        state
            .calls
            .push(format!("{name} {argument}").trim_end().to_owned());
        if state.fail.contains(name) {
            return Err(DeviceError::new(ErrorKind::Driver, format!("fake {name}")));
        }
        Ok(())
    }

    fn calls(&self, name: &str) -> Vec<String> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.split(' ').next() == Some(name))
            .cloned()
            .collect()
    }

    fn serial(&self, camera: Handle) -> String {
        let state = self.state();
        assert!(state.open.contains(&camera), "call on a released camera");
        let id = u32::try_from(camera.0).unwrap() - 100;
        state
            .cameras
            .iter()
            .find(|c| c.0 == id)
            .map_or_else(String::new, |c| c.1.clone())
    }

    fn fill(out: &mut [u16]) {
        for (value, pixel) in (1000..).zip(out.iter_mut()) {
            *pixel = value;
        }
    }
}

impl Api for Fake {
    fn enumerate(&self) -> Vec<u32> {
        self.state().cameras.iter().map(|c| c.0).collect()
    }
    fn initialize(&self, id: u32) -> Option<Handle> {
        let handle = Handle(id as usize + 100);
        let mut state = self.state();
        assert!(!state.open.contains(&handle), "double initialize");
        state.open.push(handle);
        Some(handle)
    }
    fn release(&self, camera: Handle) {
        let mut state = self.state();
        assert!(state.open.contains(&camera), "double release");
        state.open.retain(|h| *h != camera);
    }
    fn boolean(&self, _: Handle, index: u32) -> Option<bool> {
        let state = self.state();
        Some(if index == ffi::BOOL_CONNECTED {
            state.connected
        } else {
            state.flags.contains(&index)
        })
    }
    fn integer(&self, _: Handle, index: u32) -> Option<i32> {
        Some(match index {
            ffi::INT_CHIP_W => 8,
            ffi::INT_CHIP_D => 6,
            ffi::INT_PIXEL_W => 5400,
            ffi::INT_MAX_BINNING_X => 4,
            ffi::INT_MAX_BINNING_Y => 2,
            ffi::INT_FILTERS => 3,
            ffi::INT_MIN_EXPOSURE => 1000,
            ffi::INT_MAX_EXPOSURE => 3_600_000,
            ffi::INT_MAX_GAIN => 100,
            ffi::INT_MAX_PIXEL_VALUE => 4095,
            _ => return None,
        })
    }
    fn string(&self, camera: Handle, index: u32) -> Option<String> {
        Some(match index {
            ffi::STR_SERIAL => self.serial(camera),
            _ => "Moravian G2-8300".into(),
        })
    }
    fn value(&self, _: Handle, index: u32) -> Option<f32> {
        match index {
            ffi::VALUE_CHIP_TEMPERATURE => Some(-10.0),
            ffi::VALUE_POWER => Some(0.5),
            _ => None,
        }
    }
    fn read_mode(&self, _: Handle, index: i32) -> Option<String> {
        ["High gain", ""]
            .get(usize::try_from(index).unwrap())
            .map(|s| (*s).to_owned())
    }
    fn filter(&self, _: Handle, index: u32) -> Option<String> {
        ["L", "R"].get(index as usize).map(|s| (*s).to_owned())
    }
    fn set_read_mode(&self, _: Handle, mode: i32) -> DeviceResult<()> {
        self.call("mode", &mode.to_string())
    }
    fn set_binning(&self, _: Handle, bin: u32) -> DeviceResult<()> {
        self.call("bin", &bin.to_string())
    }
    fn set_gain(&self, _: Handle, gain: u32) {
        let _ = self.call("gain", &gain.to_string());
    }
    fn set_filter(&self, _: Handle, index: u32) -> DeviceResult<()> {
        self.call("filter", &index.to_string())
    }
    fn reinit_filter_wheel(&self, _: Handle) -> DeviceResult<()> {
        self.call("reinit", "")
    }
    fn set_temperature(&self, _: Handle, celsius: f32) {
        let _ = self.call("temperature", &celsius.to_string());
    }
    fn set_window_heating(&self, _: Handle, on: bool) -> DeviceResult<()> {
        self.call("heating", &on.to_string())
    }
    fn start_exposure(&self, _: Handle, seconds: f64, shutter: bool, a: Area) -> DeviceResult<()> {
        self.call(
            "start",
            &format!(
                "{seconds} {shutter} {} {} {} {}",
                a.x, a.y, a.width, a.height
            ),
        )
    }
    fn image_ready(&self, _: Handle) -> Option<bool> {
        let state = self.state();
        (!state.fail.contains("ready")).then_some(state.ready)
    }
    fn read_image(&self, _: Handle, out: &mut [u16]) -> DeviceResult<()> {
        self.call("read", &out.len().to_string())?;
        Fake::fill(out);
        Ok(())
    }
    fn abort_exposure(&self, _: Handle) -> DeviceResult<()> {
        self.call("abort", "")
    }
    fn begin_exposure(&self, _: Handle, shutter: bool) -> DeviceResult<()> {
        self.call("begin", &shutter.to_string())
    }
    fn end_exposure(&self, _: Handle, shutter: bool, discard: bool) -> DeviceResult<()> {
        self.call("end", &format!("{shutter} {discard}"))
    }
    fn get_image(&self, _: Handle, a: Area, out: &mut [u16]) -> DeviceResult<()> {
        self.call(
            "image",
            &format!("{} {} {} {} {}", a.x, a.y, a.width, a.height, out.len()),
        )?;
        Fake::fill(out);
        Ok(())
    }
}

fn fake() -> Fake {
    Fake(Arc::new(Mutex::new(State {
        cameras: vec![(1, "1234".into())],
        open: Vec::new(),
        calls: Vec::new(),
        fail: HashSet::new(),
        flags: [
            ffi::BOOL_SUBFRAME,
            ffi::BOOL_READ_MODES,
            ffi::BOOL_SHUTTER,
            ffi::BOOL_COOLER,
            ffi::BOOL_FILTERS,
            ffi::BOOL_WINDOW_HEATING,
            ffi::BOOL_GAIN,
            ffi::BOOL_RGB,
        ]
        .into(),
        connected: true,
        ready: true,
    })))
}

fn timing() -> Timing {
    Timing {
        image: Duration::from_millis(100),
        inline: Duration::from_millis(20),
    }
}

/// Only `variant` has a library; it is the fake.
fn provider(fake: &Fake, variant: Variant) -> MoravianProvider {
    let address = (variant == Variant::GxEth).then(|| "192.0.2.7".to_owned());
    MoravianProvider::with_loaders(
        address,
        |wanted| {
            let fake = fake.clone();
            Box::new(move || {
                if wanted == variant {
                    Ok(Box::new(fake.clone()) as Box<dyn Api>)
                } else {
                    Err(DeviceError::not_supported(wanted.library()))
                }
            })
        },
        timing(),
    )
    .unwrap()
}

fn camera(provider: &MoravianProvider, variant: Variant, token: u64, identity: &str) -> Camera {
    Camera {
        thread: thread(provider, variant),
        token,
        identity: identity.into(),
        clock: Arc::new(SystemClock),
    }
}

fn thread(
    provider: &MoravianProvider,
    variant: Variant,
) -> Arc<ferrosky_equipment::DeviceThread<crate::hub::Hub>> {
    provider
        .libraries
        .iter()
        .find(|l| l.variant == variant)
        .unwrap()
        .thread
        .clone()
}

fn wheel(provider: &MoravianProvider, variant: Variant, token: u64) -> Wheel {
    Wheel {
        thread: thread(provider, variant),
        token,
        identity: "1234".into(),
    }
}

async fn connected(fake: &Fake, variant: Variant) -> (MoravianProvider, Camera) {
    let provider = provider(fake, variant);
    let mut camera = camera(&provider, variant, 1, "1234");
    camera.connect().await.unwrap();
    (provider, camera)
}

fn light(seconds: f64) -> ExposureRequest {
    ExposureRequest::light(Duration::from_secs_f64(seconds))
}

#[tokio::test]
async fn missing_libraries_name_the_files() {
    let empty = tempfile::tempdir().unwrap();
    let provider = MoravianProvider::new(MoravianConfig {
        sdk_dir: empty.path().to_owned(),
        ethernet_address: None,
    })
    .unwrap();
    for kind in [DeviceKind::Camera, DeviceKind::FilterWheel] {
        let error = provider.discover(kind).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert!(error.message.contains("cxusb.dll"), "{error}");
        assert!(error.message.contains("gxusb.dll"), "{error}");
        assert!(!error.message.contains("gxeth.dll"), "{error}");
    }
    assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap().len(), 0);
    assert!(
        MoravianProvider::new(MoravianConfig {
            sdk_dir: "relative".into(),
            ethernet_address: None,
        })
        .is_err()
    );
}

#[tokio::test]
async fn enumerates_with_stable_ids_and_releases_what_it_probed() {
    let fake = fake();
    for (variant, tag) in [
        (Variant::CxUsb, "cx"),
        (Variant::GxUsb, "gx"),
        (Variant::GxEth, "eth"),
    ] {
        let provider = provider(&fake, variant);
        let cameras = provider.discover(DeviceKind::GuideCamera).await.unwrap();
        assert_eq!(cameras.len(), 1);
        assert_eq!(cameras[0].id, format!("moravian:camera:{tag}:1234"));
        assert_eq!(cameras[0].name, "Moravian G2-8300");
        assert_eq!(provider.claim_key(&cameras[0]), Some(cameras[0].id.clone()));
        let wheels = provider.discover(DeviceKind::FilterWheel).await.unwrap();
        assert_eq!(wheels[0].id, format!("moravian:filter-wheel:{tag}:1234"));
        assert_eq!(
            cameras[0].driver_info.contains("192.0.2.7"),
            variant == Variant::GxEth
        );
        assert_eq!(fake.state().open.len(), 0);
    }
    fake.state().flags.remove(&ffi::BOOL_FILTERS);
    let provider = provider(&fake, Variant::CxUsb);
    let wheels = provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(wheels.len(), 0);
    let foreign = DeviceDescriptor::new("other:1", "x", "other", DeviceKind::Camera);
    assert!(provider.claim_key(&foreign).is_none());
}

#[tokio::test]
async fn absent_replaced_or_ambiguous_camera_is_not_opened() {
    let fake = fake();
    let provider = provider(&fake, Variant::CxUsb);
    let mut absent = camera(&provider, Variant::CxUsb, 1, "9999");
    assert_eq!(
        absent.connect().await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    fake.state().cameras.push((2, "1234".into()));
    let mut twice = camera(&provider, Variant::CxUsb, 2, "1234");
    assert_eq!(twice.connect().await.unwrap_err().kind, ErrorKind::Conflict);
    assert_eq!(fake.state().open.len(), 0);
}

#[tokio::test]
async fn connect_reads_capabilities_and_shares_the_instance_with_the_wheel() {
    let fake = fake();
    let (provider, mut camera) = connected(&fake, Variant::CxUsb).await;
    let caps = camera.capabilities().await.unwrap();
    assert_eq!((caps.width, caps.height, caps.bit_depth), (8, 6, 12));
    assert_eq!(caps.sensor_type, SensorType::Rggb);
    assert_eq!(caps.binning_modes, [1, 2]);
    assert!((caps.pixel_size_um - 5.4).abs() < 1e-9);
    assert_eq!(caps.readout_modes, ["High gain", "Mode 1"]);
    assert!((caps.exposure_min_s - 0.001).abs() < 1e-9);
    assert!((caps.exposure_max_s - 3600.0).abs() < 1e-9);
    let mut second = self::camera(&provider, Variant::CxUsb, 2, "1234");
    assert_eq!(second.connect().await.unwrap_err().kind, ErrorKind::Busy);
    let mut wheel = wheel(&provider, Variant::CxUsb, 3);
    wheel.connect().await.unwrap();
    assert_eq!(fake.state().open.len(), 1);
    // A listing while open does not initialize the camera again.
    assert_eq!(
        provider.discover(DeviceKind::Camera).await.unwrap().len(),
        1
    );
    camera.disconnect().await.unwrap();
    assert_eq!(fake.state().open.len(), 1, "the wheel still uses it");
    wheel.disconnect().await.unwrap();
    assert_eq!(fake.state().open.len(), 0);
}

#[tokio::test]
async fn camera_timed_subframe_and_binning_become_a_frame() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake, Variant::CxUsb).await;
    let pool = FramePool::new(2);
    let mut request = light(2.0);
    request.subframe = Some(SubFrame {
        x: 1,
        y: 2,
        width: 4,
        height: 3,
    });
    camera.start_exposure(&request).await.unwrap();
    assert_eq!(fake.calls("start"), ["start 2 true 1 2 4 3"]);
    assert_eq!(
        camera.start_exposure(&request).await.unwrap_err().kind,
        ErrorKind::Busy
    );
    assert!(camera.image_ready().await.unwrap());
    let frame = camera.download(&pool).await.unwrap();
    assert_eq!((frame.width, frame.height, frame.bit_depth), (4, 3, 12));
    assert_eq!(&frame.pixels[..5], [1000, 1001, 1002, 1003, 1004]);
    assert_eq!(frame.sensor_type, SensorType::Rggb);
    assert_eq!(frame.bayer_offset, (1, 0));
    camera.set_binning(2).await.unwrap();
    let mut dark = light(1.0);
    dark.light = false;
    camera.start_exposure(&dark).await.unwrap();
    assert_eq!(fake.calls("start")[1], "start 1 false 0 0 4 3");
    assert_eq!(fake.calls("bin")[1], "bin 2");
    let frame = camera.download(&pool).await.unwrap();
    assert_eq!(frame.sensor_type, SensorType::Monochrome);
    assert!(camera.set_binning(3).await.is_err());
    request.subframe = Some(SubFrame {
        x: 3,
        y: 0,
        width: 2,
        height: 1,
    });
    assert!(camera.start_exposure(&request).await.is_err());
    assert!(camera.start_exposure(&light(7200.0)).await.is_err());
}

#[tokio::test]
async fn host_timed_exposures_are_ended_by_the_driver() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake, Variant::GxUsb).await;
    let pool = FramePool::new(2);
    // Short: timed inside the start call.
    camera.start_exposure(&light(0.01)).await.unwrap();
    assert_eq!(fake.calls("end"), ["end true false"]);
    assert!(camera.image_ready().await.unwrap());
    let frame = camera.download(&pool).await.unwrap();
    assert!(frame.exposure_duration >= Duration::from_millis(10));
    assert_eq!(fake.calls("image"), ["image 0 0 8 6 48"]);
    // Long: ended at the first poll after the duration.
    camera.start_exposure(&light(0.1)).await.unwrap();
    assert!(!camera.image_ready().await.unwrap());
    assert!(camera.download(&pool).await.is_err());
    assert_eq!(fake.calls("end").len(), 1);
    std::thread::sleep(Duration::from_millis(110));
    assert!(camera.image_ready().await.unwrap());
    assert!(camera.image_ready().await.unwrap());
    assert_eq!(fake.calls("end").len(), 2);
    camera.download(&pool).await.unwrap();
    assert_eq!(fake.calls("start").len(), 0);
}

#[tokio::test]
async fn abort_discards_at_once() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake, Variant::CxUsb).await;
    camera.start_exposure(&light(600.0)).await.unwrap();
    let began = Instant::now();
    camera.abort_exposure().await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(1));
    assert_eq!(fake.calls("abort").len(), 1);
    assert!(camera.image_ready().await.is_err());

    let fake = self::fake();
    let (_provider, mut camera) = connected(&fake, Variant::GxUsb).await;
    camera.start_exposure(&light(600.0)).await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert_eq!(fake.calls("end"), ["end true true"]);
    // Disconnecting while exposing discards too.
    camera.start_exposure(&light(600.0)).await.unwrap();
    camera.disconnect().await.unwrap();
    assert_eq!(fake.calls("end").len(), 2);
    assert_eq!(fake.state().open.len(), 0);
}

#[tokio::test]
async fn failed_exposures_end_with_an_error_and_are_not_repeated() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake, Variant::CxUsb).await;
    fake.state().fail.insert("start");
    assert!(camera.start_exposure(&light(1.0)).await.is_err());
    assert_eq!(fake.calls("start").len(), 1);
    fake.state().fail.clear();

    fake.state().fail.insert("ready");
    camera.start_exposure(&light(0.01)).await.unwrap();
    assert!(!camera.image_ready().await.unwrap());
    std::thread::sleep(Duration::from_millis(130));
    assert_eq!(
        camera.image_ready().await.unwrap_err().kind,
        ErrorKind::Timeout
    );
    assert_eq!(fake.calls("abort").len(), 1);
    fake.state().fail.clear();

    fake.state().fail.insert("read");
    camera.start_exposure(&light(0.01)).await.unwrap();
    assert!(camera.download(&FramePool::new(1)).await.is_err());
    assert!(camera.image_ready().await.is_err(), "nothing pending");
    fake.state().fail.clear();

    camera.start_exposure(&light(5.0)).await.unwrap();
    fake.state().connected = false;
    fake.state().ready = false;
    assert_eq!(
        camera.image_ready().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    assert_eq!(
        camera.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );

    let fake = self::fake();
    let (_provider, mut camera) = connected(&fake, Variant::GxUsb).await;
    fake.state().fail.insert("end");
    assert!(camera.start_exposure(&light(0.01)).await.is_err());
    assert!(camera.image_ready().await.is_err());
    assert_eq!(fake.calls("end").len(), 1);
}

#[tokio::test]
async fn cooling_gain_modes_and_heater_follow_commands() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake, Variant::CxUsb).await;
    camera.set_target_temperature(-20.0).await.unwrap();
    assert_eq!(fake.calls("temperature").len(), 0, "cooler still off");
    camera.set_cooler(true).await.unwrap();
    camera.set_target_temperature(-15.0).await.unwrap();
    let status = camera.status().await.unwrap();
    assert!(status.cooler_on);
    assert_eq!(status.temperature_c, Some(-10.0));
    assert_eq!(status.cooler_power_pct, Some(50.0));
    assert_eq!(status.target_temperature_c, Some(-15.0));
    camera.set_cooler(false).await.unwrap();
    assert_eq!(
        fake.calls("temperature"),
        [
            "temperature -20".to_owned(),
            "temperature -15".to_owned(),
            format!("temperature {COOLER_OFF_C}")
        ]
    );
    camera.set_gain(7).await.unwrap();
    assert!(camera.set_gain(101).await.is_err());
    assert!(camera.set_gain(-1).await.is_err());
    camera.set_readout_mode(1).await.unwrap();
    assert!(camera.set_readout_mode(2).await.is_err());
    camera.set_dew_heater(true).await.unwrap();
    let status = camera.status().await.unwrap();
    assert_eq!((status.gain, status.readout_mode), (Some(7), Some(1)));
    assert!(status.dew_heater_on);
    assert_eq!(fake.calls("gain"), ["gain 0", "gain 7"]);
    assert_eq!(fake.calls("mode"), ["mode 0", "mode 1"]);
}

#[tokio::test]
async fn wheel_moves_and_reports_errors() {
    let fake = fake();
    let provider = provider(&fake, Variant::GxUsb);
    let mut wheel = wheel(&provider, Variant::GxUsb, 1);
    assert_eq!(
        wheel.status().await.unwrap_err().kind,
        ErrorKind::NotConnected
    );
    wheel.connect().await.unwrap();
    assert_eq!(
        wheel.capabilities().await.unwrap().names,
        ["L", "R", "Slot 3"]
    );
    wheel.set_slot(2).await.unwrap();
    let status = wheel.status().await.unwrap();
    assert_eq!((status.slot, status.moving), (Some(2), false));
    assert!(wheel.set_slot(3).await.is_err());
    assert_eq!(fake.calls("reinit").len(), 1);
    assert_eq!(fake.calls("filter"), ["filter 0", "filter 2"]);
    fake.state().fail.insert("filter");
    assert!(wheel.set_slot(1).await.is_err());
    assert!(wheel.status().await.is_err(), "position unknown");
    fake.state().fail.clear();
    wheel.set_slot(1).await.unwrap();
    assert_eq!(wheel.status().await.unwrap().slot, Some(1));
    fake.state().connected = false;
    assert_eq!(
        wheel.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    drop(wheel);
    let _ = provider.discover(DeviceKind::Camera).await;
    assert_eq!(fake.state().open.len(), 0);
}

#[test]
fn library_names_and_text_buffers() {
    assert_eq!(Variant::CxUsb.library(), "cxusb.dll");
    assert_eq!(Variant::GxUsb.library(), "gxusb.dll");
    assert_eq!(Variant::GxEth.library(), "gxeth.dll");
    assert_eq!(text(b"G2  8300 \0junk"), "G2 8300");
}
