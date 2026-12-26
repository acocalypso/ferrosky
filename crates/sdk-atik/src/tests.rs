// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver behaviour against a scripted fake library.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferrosky_core::clock::SystemClock;
use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    CameraDriver, DeviceDescriptor, DeviceProvider, ExposureRequest, FilterWheelDriver, SubFrame,
};
use serde_json::{Map, json};

use crate::camera::Camera;
use crate::ffi::{self, Api, Cooling, Handle, InternalWheel, Properties, check};
use crate::hub::{Timing, WheelRef};
use crate::wheel::Wheel;
use crate::{AtikProvider, LIBRARY};

struct State {
    /// `(index, serial, camera flags)`.
    cameras: Vec<(i32, String, i32)>,
    open: Vec<Handle>,
    calls: Vec<String>,
    /// Return code for the next call with this name.
    fail: Vec<(&'static str, i32)>,
    connected: bool,
    activity: i32,
    ready: bool,
    image: (i32, i32),
    cooling: Cooling,
    options: BTreeMap<u16, Vec<u8>>,
    colour: (i32, i32, i32),
    wheel: InternalWheel,
    efw: (i32, bool),
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn log(&self, call: String) {
        self.state().calls.push(call);
    }

    fn call(&self, name: &'static str, argument: &str) -> DeviceResult<()> {
        let mut state = self.state();
        state.calls.push(format!("{name} {argument}"));
        if let Some(index) = state.fail.iter().position(|(n, _)| *n == name) {
            let (_, code) = state.fail.remove(index);
            check(name, code)?;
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

    fn camera(&self, index: i32) -> Option<(i32, String, i32)> {
        self.state().cameras.iter().find(|c| c.0 == index).cloned()
    }

    fn of(&self, handle: Handle) -> (i32, String, i32) {
        assert!(
            self.state().open.contains(&handle),
            "call on a closed camera"
        );
        self.camera(i32::try_from(handle.0).unwrap() - 100)
            .unwrap_or_default()
    }
}

impl Api for Fake {
    fn refresh(&self) {}
    fn present(&self, index: i32) -> bool {
        self.camera(index).is_some()
    }
    fn is_camera(&self, _: i32) -> bool {
        true
    }
    fn in_use(&self, _: i32) -> bool {
        false
    }
    fn name(&self, _: i32) -> String {
        "Atik 16200".into()
    }
    fn serial(&self, index: i32) -> String {
        self.camera(index).map_or_else(String::new, |c| c.1)
    }
    fn connect(&self, index: i32) -> DeviceResult<Handle> {
        self.call("connect", &index.to_string())?;
        let handle = Handle(usize::try_from(index).unwrap() + 100);
        let mut state = self.state();
        assert!(!state.open.contains(&handle), "double connect");
        state.open.push(handle);
        Ok(handle)
    }
    fn disconnect(&self, camera: Handle) {
        self.log(format!("disconnect {}", camera.0));
        self.state().open.retain(|h| *h != camera);
    }
    fn is_connected(&self, _: Handle) -> bool {
        self.state().connected
    }
    fn properties(&self, camera: Handle) -> DeviceResult<Properties> {
        let (.., camera_flags) = self.of(camera);
        Ok(Properties {
            width: 8,
            height: 6,
            pixel_x_um: 6.0,
            camera_flags,
            ..Properties::default()
        })
    }
    fn colour(&self, _: Handle) -> DeviceResult<(i32, i32, i32)> {
        Ok(self.state().colour)
    }
    fn max_bin(&self, _: Handle) -> DeviceResult<(i32, i32)> {
        Ok((4, 2))
    }
    fn set_bin(&self, _: Handle, bin: i32) -> DeviceResult<()> {
        self.call("bin", &bin.to_string())
    }
    fn set_subframe(&self, _: Handle, x: i32, y: i32, w: i32, h: i32) -> DeviceResult<()> {
        self.call("subframe", &format!("{x} {y} {w} {h}"))
    }
    fn set_dark(&self, _: Handle, dark: bool) -> DeviceResult<()> {
        self.call("dark", &dark.to_string())
    }
    fn set_amplifier(&self, _: Handle, on: bool) -> DeviceResult<()> {
        self.call("amplifier", &on.to_string())
    }
    fn set_preview(&self, _: Handle, on: bool) -> DeviceResult<()> {
        self.call("preview", &on.to_string())
    }
    fn start(&self, _: Handle, seconds: f32) -> DeviceResult<()> {
        self.call("start", &seconds.to_string())
    }
    fn abort(&self, _: Handle) -> DeviceResult<()> {
        self.call("abort", "")
    }
    fn state(&self, _: Handle) -> i32 {
        self.state().activity
    }
    fn image_ready(&self, _: Handle) -> bool {
        self.state().ready
    }
    fn image_size(&self, _: Handle) -> DeviceResult<(i32, i32)> {
        Ok(self.state().image)
    }
    fn read_image(&self, _: Handle, out: &mut [u16]) -> DeviceResult<()> {
        self.call("read", &out.len().to_string())?;
        for (value, pixel) in (1000..).zip(out.iter_mut()) {
            *pixel = value;
        }
        Ok(())
    }
    fn cooling(&self, _: Handle) -> DeviceResult<Cooling> {
        Ok(self.state().cooling)
    }
    fn temperature(&self, _: Handle, sensor: i32) -> DeviceResult<i32> {
        Ok(if sensor == 0 { 1 } else { -1000 })
    }
    fn set_cooling(&self, _: Handle, set_point: i32) -> DeviceResult<()> {
        self.call("cool", &set_point.to_string())
    }
    fn warm_up(&self, _: Handle) -> DeviceResult<()> {
        self.call("warm", "")
    }
    fn set_window_heater(&self, _: Handle, power: i32) -> DeviceResult<()> {
        self.call("heater", &power.to_string())
    }
    fn has_option(&self, _: Handle, option: u16) -> bool {
        self.state().options.contains_key(&option)
    }
    fn get_option(&self, _: Handle, option: u16, data: &mut [u8]) -> DeviceResult<()> {
        let state = self.state();
        let stored = &state.options[&option];
        data.copy_from_slice(&stored[..data.len()]);
        Ok(())
    }
    fn set_option(&self, _: Handle, option: u16, data: &[u8]) -> DeviceResult<()> {
        self.call("option", &format!("{option} {data:?}"))?;
        let mut state = self.state();
        let stored = state.options.entry(option).or_default();
        if stored.len() == 6 {
            stored[4..6].copy_from_slice(data);
        } else {
            *stored = data.to_vec();
        }
        Ok(())
    }
    fn internal_wheel(&self, camera: Handle) -> DeviceResult<InternalWheel> {
        self.of(camera);
        Ok(self.state().wheel)
    }
    fn move_internal_wheel(&self, _: Handle, position: i32) -> DeviceResult<()> {
        self.call("internal_move", &position.to_string())?;
        self.state().wheel.moving = true;
        Ok(())
    }
    fn efw_present(&self, index: i32) -> bool {
        index == 2
    }
    fn efw_device(&self, _: i32) -> DeviceResult<(i32, String)> {
        Ok((2, "A".into()))
    }
    fn efw_details(&self, _: Handle) -> DeviceResult<(i32, String)> {
        self.call("efw_details", "")?;
        Ok((2, "A".into()))
    }
    fn efw_connect(&self, index: i32) -> DeviceResult<Handle> {
        self.call("efw_connect", &index.to_string())?;
        Ok(Handle(9))
    }
    fn efw_disconnect(&self, _: Handle) {
        self.log("efw_disconnect".into());
    }
    fn efw_is_connected(&self, _: Handle) -> bool {
        self.state().connected
    }
    fn efw_slots(&self, _: Handle) -> DeviceResult<i32> {
        self.call("efw_slots", "")?;
        Ok(5)
    }
    fn efw_position(&self, _: Handle) -> DeviceResult<(i32, bool)> {
        Ok(self.state().efw)
    }
    fn efw_move(&self, _: Handle, position: i32) -> DeviceResult<()> {
        self.call("efw_move", &position.to_string())
    }
}

fn fake() -> Fake {
    let options = HashMap::from([
        (ffi::OPT_PRESET_MODE, vec![3, 0]),
        (ffi::OPT_PRESET_LOW, vec![0, 10, 0, 20, 0]),
        (ffi::OPT_PRESET_MEDIUM, vec![0, 30, 0, 40, 0]),
        // min 0, max 600, current 100
        (ffi::OPT_CUSTOM_GAIN, vec![0, 0, 88, 2, 100, 0]),
        (ffi::OPT_CUSTOM_OFFSET, vec![0, 0, 255, 0, 50, 0]),
        (ffi::OPT_BIT_SEND_MODE, vec![1, 0]),
    ]);
    Fake(Arc::new(Mutex::new(State {
        cameras: vec![(
            0,
            "SN 7".into(),
            ffi::FLAG_SHUTTER | ffi::FLAG_HEATER | ffi::FLAG_PREVIEW | ffi::FLAG_WHEEL,
        )],
        open: Vec::new(),
        calls: Vec::new(),
        fail: Vec::new(),
        connected: true,
        activity: ffi::STATE_IDLE,
        ready: true,
        image: (8, 6),
        cooling: Cooling {
            flags: ffi::COOL_HAS | ffi::COOL_SETPOINT,
            level: 255,
            set_point: 0,
        },
        options: options.into_iter().collect(),
        colour: (ffi::COLOUR_RGGB, 1, 0),
        wheel: InternalWheel {
            slots: 7,
            moving: false,
            position: 0,
        },
        efw: (0, false),
    })))
}

fn timing() -> Timing {
    Timing {
        idle_wait: Duration::from_millis(30),
        poll: Duration::from_millis(1),
        idle_grace: Duration::from_millis(30),
        image: Duration::from_millis(100),
        move_grace: Duration::from_millis(30),
        motion: Duration::from_millis(100),
    }
}

fn provider(fake: &Fake) -> AtikProvider {
    let fake = fake.clone();
    AtikProvider::with_loader(
        Box::new(move || Ok(Box::new(fake.clone()) as Box<dyn Api>)),
        timing(),
    )
    .unwrap()
}

fn camera(provider: &AtikProvider, token: u64, identity: &str) -> Camera {
    Camera {
        thread: provider.thread.clone(),
        token,
        identity: identity.into(),
        clock: Arc::new(SystemClock),
    }
}

fn wheel(provider: &AtikProvider, token: u64, wheel: WheelRef) -> Wheel {
    Wheel {
        thread: provider.thread.clone(),
        token,
        target: wheel,
    }
}

async fn connected(fake: &Fake) -> (AtikProvider, Camera) {
    let provider = provider(fake);
    let mut camera = camera(&provider, 1, "SN_7");
    camera.connect().await.unwrap();
    (provider, camera)
}

fn light(seconds: f64) -> ExposureRequest {
    ExposureRequest::light(Duration::from_secs_f64(seconds))
}

async fn until_error(camera: &mut Camera) -> ErrorKind {
    let started = Instant::now();
    loop {
        match camera.image_ready().await {
            Err(error) => return error.kind,
            Ok(ready) => assert!(!ready),
        }
        assert!(started.elapsed() < Duration::from_secs(5), "waits forever");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn missing_library_names_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let provider = AtikProvider::new(directory.path().join(LIBRARY)).unwrap();
    for kind in [DeviceKind::Camera, DeviceKind::FilterWheel] {
        let error = provider.discover(kind).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert!(error.message.contains(LIBRARY), "{}", error.message);
    }
    let focusers = provider.discover(DeviceKind::Focuser).await.unwrap();
    assert_eq!(focusers, []);
    assert!(AtikProvider::new("relative".into()).is_err());
}

#[tokio::test]
async fn enumerates_cameras_and_wheels_with_stable_ids() {
    let fake = fake();
    let provider = provider(&fake);
    let cameras = provider.discover(DeviceKind::GuideCamera).await.unwrap();
    assert_eq!(cameras[0].id, "atik:camera:SN_7");
    assert_eq!(cameras[0].name, "Atik 16200");
    let wheels = provider.discover(DeviceKind::FilterWheel).await.unwrap();
    let ids: Vec<_> = wheels.iter().map(|w| w.id.as_str()).collect();
    assert_eq!(ids, ["atik:efw:EFW2-A", "atik:ifw:SN_7"]);
    provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(fake.calls("connect").len(), 1, "the probe is cached");
    assert_eq!(fake.state().open, []);
    assert_eq!(
        provider.claim_key(&wheels[0]).as_deref(),
        Some("atik:efw:EFW2-A")
    );
    let wrong = DeviceDescriptor::new("atik:camera:", "x", "atik", DeviceKind::Camera);
    assert_eq!(provider.claim_key(&wrong), None);
}

#[tokio::test]
async fn absent_replaced_or_ambiguous_camera_is_not_opened() {
    let fake = fake();
    let provider = provider(&fake);
    let error = camera(&provider, 1, "OTHER").connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    fake.state().cameras.push((1, "SN 7".into(), 0));
    let error = camera(&provider, 2, "SN_7").connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(fake.state().open, []);
}

#[tokio::test]
async fn connect_reads_capabilities_and_a_second_owner_is_refused() {
    let fake = fake();
    let (provider, mut first) = connected(&fake).await;
    let caps = first.capabilities().await.unwrap();
    assert_eq!((caps.width, caps.height, caps.bit_depth), (8, 6, 16));
    assert_eq!(caps.binning_modes, [1, 2]);
    assert_eq!(caps.sensor_type, SensorType::Rggb);
    assert_eq!(caps.bayer_offset, (1, 0));
    assert!(caps.has_shutter && caps.has_dew_heater && caps.can_set_temperature);
    assert_eq!((caps.gain.min, caps.gain.max), (0, 600));
    assert_eq!(caps.readout_modes, ["Normal", "Fast"]);
    let error = camera(&provider, 2, "SN_7").connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    first.disconnect().await.unwrap();
    assert_eq!(fake.state().open, []);
}

#[tokio::test]
async fn failed_setup_closes_the_camera() {
    let fake = fake();
    fake.state().fail.push(("option", 7));
    let provider = provider(&fake);
    assert!(camera(&provider, 1, "SN_7").connect().await.is_err());
    assert_eq!(fake.state().open, []);
}

#[tokio::test]
async fn subframe_and_binning_become_an_ordered_frame() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.set_binning(2).await.unwrap();
    assert!(camera.set_binning(3).await.is_err());
    fake.state().image = (2, 2);
    let mut request = light(1.0);
    request.subframe = Some(SubFrame {
        x: 1,
        y: 1,
        width: 2,
        height: 2,
    });
    camera.start_exposure(&request).await.unwrap();
    assert_eq!(fake.calls("subframe"), ["subframe 2 2 4 4"]);
    assert_eq!(fake.calls("dark"), ["dark false"]);
    assert!(camera.image_ready().await.unwrap());
    let frame = camera.download(&FramePool::new(1)).await.unwrap();
    assert_eq!((frame.width, frame.height, frame.bit_depth), (2, 2, 16));
    assert_eq!(&*frame.pixels, &[1000, 1001, 1002, 1003]);
    assert_eq!(frame.sensor_type, SensorType::Monochrome);

    camera.set_binning(1).await.unwrap();
    fake.state().image = (2, 2);
    request.light = false;
    camera.start_exposure(&request).await.unwrap();
    let frame = camera.download(&FramePool::new(1)).await.unwrap();
    assert_eq!(frame.sensor_type, SensorType::Rggb);
    assert_eq!(frame.bayer_offset, (0, 1), "offset follows the sub-frame");
    assert_eq!(fake.calls("dark")[1], "dark true");

    request.subframe = Some(SubFrame {
        x: 7,
        y: 0,
        width: 2,
        height: 2,
    });
    let error = camera.start_exposure(&request).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn wrong_image_size_is_an_error() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.start_exposure(&light(1.0)).await.unwrap();
    fake.state().image = (4, 4);
    let error = camera.download(&FramePool::new(1)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
}

#[tokio::test]
async fn abort_is_quick_and_a_new_exposure_waits_for_idle() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    fake.state().ready = false;
    camera.start_exposure(&light(100.0)).await.unwrap();
    let error = camera.start_exposure(&light(1.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    let started = Instant::now();
    camera.abort_exposure().await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(fake.calls("abort").len(), 1);
    fake.state().activity = 4;
    let error = camera.start_exposure(&light(1.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    assert_eq!(fake.calls("start").len(), 1, "no blind repeat");
}

#[tokio::test]
async fn failed_exposures_end_with_an_error() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    fake.state().fail.push(("start", 7));
    assert!(camera.start_exposure(&light(0.2)).await.is_err());
    assert_eq!(fake.calls("start").len(), 1);

    fake.state().ready = false;
    camera.start_exposure(&light(0.2)).await.unwrap();
    assert_eq!(until_error(&mut camera).await, ErrorKind::Driver, "idle");

    camera.start_exposure(&light(0.2)).await.unwrap();
    fake.state().activity = ffi::STATE_ERROR;
    assert_eq!(until_error(&mut camera).await, ErrorKind::Driver);

    fake.state().activity = ffi::STATE_IDLE;
    camera.start_exposure(&light(0.2)).await.unwrap();
    fake.state().activity = 2;
    assert_eq!(until_error(&mut camera).await, ErrorKind::Timeout);

    fake.state().activity = ffi::STATE_IDLE;
    camera.start_exposure(&light(10.0)).await.unwrap();
    fake.state().connected = false;
    assert_eq!(until_error(&mut camera).await, ErrorKind::Disconnected);
    let error = camera.status().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
}

#[tokio::test]
async fn cooling_follows_commands_and_disconnect_warms_up() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.set_target_temperature(-10.0).await.unwrap();
    assert_eq!(fake.calls("cool").len(), 0, "cooler is off");
    camera.set_cooler(true).await.unwrap();
    camera.set_target_temperature(-10.5).await.unwrap();
    assert_eq!(fake.calls("cool"), ["cool -1000", "cool -1050"]);
    let status = camera.status().await.unwrap();
    assert!(status.cooler_on);
    assert_eq!(status.temperature_c, Some(-10.0));
    assert_eq!(status.cooler_power_pct, Some(100.0));
    assert!(status.at_target_temperature);
    camera.disconnect().await.unwrap();
    assert_eq!(fake.calls("warm").len(), 1);
}

#[tokio::test]
async fn gain_offset_presets_and_heater() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.set_gain(200).await.unwrap();
    camera.set_offset(60).await.unwrap();
    let status = camera.status().await.unwrap();
    assert_eq!((status.gain, status.offset), (Some(200), Some(60)));
    let mut values = Map::new();
    values.insert("gain_preset".into(), json!("Medium"));
    camera.set_properties(values).await.unwrap();
    let status = camera.status().await.unwrap();
    assert_eq!((status.gain, status.offset), (Some(30), Some(40)));
    let properties = camera.properties().await.unwrap();
    assert_eq!(properties[0].value, json!("Medium"));
    camera.set_dew_heater(true).await.unwrap();
    camera.set_dew_heater(false).await.unwrap();
    assert_eq!(fake.calls("heater"), ["heater 128", "heater 0"]);
    camera.set_readout_mode(1).await.unwrap();
    assert!(camera.set_readout_mode(2).await.is_err());
}

#[tokio::test]
async fn camera_and_internal_wheel_share_one_handle() {
    let fake = fake();
    let (provider, mut camera) = connected(&fake).await;
    let mut internal = wheel(&provider, 2, WheelRef::Internal("SN_7".into()));
    internal.connect().await.unwrap();
    assert_eq!(fake.calls("connect").len(), 1);
    assert_eq!(internal.capabilities().await.unwrap().names.len(), 7);
    camera.disconnect().await.unwrap();
    assert_eq!(fake.state().open.len(), 1, "the wheel still uses it");
    internal.set_slot(3).await.unwrap();
    assert!(internal.status().await.unwrap().moving);
    {
        let mut state = fake.state();
        state.wheel.moving = false;
        state.wheel.position = 3;
    }
    assert_eq!(internal.status().await.unwrap().slot, Some(3));
    internal.disconnect().await.unwrap();
    assert_eq!(fake.state().open, []);
}

#[tokio::test]
async fn efw_moves_fail_when_it_stops_short_stalls_or_is_removed() {
    let fake = fake();
    let provider = provider(&fake);
    let mut efw = wheel(&provider, 1, WheelRef::Efw("EFW2-A".into()));
    efw.connect().await.unwrap();
    let error = wheel(&provider, 2, WheelRef::Efw("EFW2-A".into()))
        .connect()
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    assert!(efw.set_slot(5).await.is_err());

    efw.set_slot(2).await.unwrap();
    assert!(efw.status().await.unwrap().moving, "old slot within grace");
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(efw.status().await.unwrap_err().kind, ErrorKind::Driver);

    efw.set_slot(2).await.unwrap();
    fake.state().efw = (0, true);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(efw.status().await.unwrap_err().kind, ErrorKind::Timeout);

    fake.state().connected = false;
    assert_eq!(
        efw.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    efw.disconnect().await.unwrap();
    assert_eq!(fake.calls("efw_disconnect").len(), 1);
}

#[tokio::test]
async fn efw_setup_errors_close_the_wheel_and_drop_releases() {
    let fake = fake();
    let provider = provider(&fake);
    fake.state().fail.push(("efw_slots", 7));
    let mut efw = wheel(&provider, 1, WheelRef::Efw("EFW2-A".into()));
    assert!(efw.connect().await.is_err());
    assert_eq!(fake.calls("efw_disconnect").len(), 1);
    efw.connect().await.unwrap();
    drop(efw);
    // Any later call runs after the release on the same thread.
    provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(fake.calls("efw_disconnect").len(), 2);
}
