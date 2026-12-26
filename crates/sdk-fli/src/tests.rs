// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver behaviour against a scripted fake library.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use ferrosky_core::clock::SystemClock;
use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    CameraDriver, DeviceDescriptor, DeviceProvider, ExposureRequest, FilterWheelDriver, SubFrame,
};

use crate::camera::Camera;
use crate::ffi::{Api, Area, DOMAIN_CAMERA, Handle, STATUS_DATA_READY, check};
use crate::hub::{Loader, Timing};
use crate::wheel::Wheel;
use crate::{FliProvider, LIBRARY};

struct State {
    /// `(file, serial)` of the cameras.
    cameras: Vec<(&'static str, &'static str)>,
    open: Vec<(Handle, String)>,
    next: i64,
    calls: Vec<String>,
    /// Return code for the next call with this name.
    fail: Vec<(&'static str, i64)>,
    removed: bool,
    status: u32,
    left: i64,
    rows: u16,
    /// Position, and whether a move arrives at once.
    filter: i64,
    arrives: bool,
    /// Sets this flag while the first row is read.
    abort_during_read: Option<Arc<AtomicBool>>,
}

#[derive(Clone)]
struct Fake(Arc<Mutex<State>>);

impl Fake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn call(&self, name: &'static str, argument: &str) -> DeviceResult<()> {
        let mut state = self.state();
        state.calls.push(format!("{name} {argument}"));
        if state.removed {
            check(name, -19)?;
        }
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

    fn open_count(&self) -> usize {
        self.state().open.len()
    }
}

impl Api for Fake {
    fn list(&self, domain: i32) -> DeviceResult<Vec<String>> {
        self.call("list", "")?;
        Ok(if domain == DOMAIN_CAMERA {
            self.state()
                .cameras
                .iter()
                .map(|(file, _)| format!("{file};ProLine PL16803"))
                .collect()
        } else {
            vec!["fw0;CenterLine CL-1-10".into()]
        })
    }
    fn open(&self, file: &str, _: i32) -> DeviceResult<Handle> {
        self.call("open", file)?;
        let mut state = self.state();
        state.next += 1;
        let handle = Handle(state.next);
        state.open.push((handle, file.into()));
        Ok(handle)
    }
    fn close(&self, device: Handle) -> DeviceResult<()> {
        self.state().open.retain(|(h, _)| *h != device);
        self.call("close", "")
    }
    fn serial(&self, device: Handle) -> DeviceResult<String> {
        let state = self.state();
        let file = &state.open.iter().find(|(h, _)| *h == device).unwrap().1;
        Ok(state
            .cameras
            .iter()
            .find(|(f, _)| f == file)
            .map_or("W1", |(_, serial)| serial)
            .into())
    }
    fn pixel_size(&self, _: Handle) -> DeviceResult<(f64, f64)> {
        Ok((9e-6, 9e-6))
    }
    fn visible_area(&self, _: Handle) -> DeviceResult<Area> {
        self.call("visible", "")?;
        Ok(Area {
            ul_x: 10,
            ul_y: 2,
            lr_x: 18,
            lr_y: 8,
        })
    }
    fn set_exposure_ms(&self, _: Handle, milliseconds: i64) -> DeviceResult<()> {
        self.call("time", &milliseconds.to_string())
    }
    fn set_image_area(&self, _: Handle, a: Area) -> DeviceResult<()> {
        self.call(
            "area",
            &format!("{} {} {} {}", a.ul_x, a.ul_y, a.lr_x, a.lr_y),
        )
    }
    fn set_bin(&self, _: Handle, bin: i32) -> DeviceResult<()> {
        self.call("bin", &bin.to_string())
    }
    fn set_dark(&self, _: Handle, dark: bool) -> DeviceResult<()> {
        self.call("dark", &dark.to_string())
    }
    fn disable_tdi(&self, _: Handle) -> DeviceResult<()> {
        self.call("tdi", "")
    }
    fn set_flushes(&self, _: Handle, count: i32) -> DeviceResult<()> {
        self.call("flushes", &count.to_string())
    }
    fn close_shutter(&self, _: Handle) -> DeviceResult<()> {
        self.call("shutter", "")
    }
    fn expose(&self, _: Handle) -> DeviceResult<()> {
        self.state().rows = 0;
        self.call("expose", "")
    }
    fn cancel(&self, _: Handle) -> DeviceResult<()> {
        self.call("cancel", "")
    }
    fn time_left_ms(&self, _: Handle) -> DeviceResult<i64> {
        self.call("left", "")?;
        Ok(self.state().left)
    }
    fn device_status(&self, _: Handle) -> DeviceResult<u32> {
        self.call("status", "")?;
        Ok(self.state().status)
    }
    fn grab_row(&self, _: Handle, row: &mut [u16]) -> DeviceResult<()> {
        self.call("row", &row.len().to_string())?;
        let mut state = self.state();
        row.fill(state.rows);
        state.rows += 1;
        if let Some(flag) = &state.abort_during_read {
            flag.store(true, Ordering::Release);
        }
        Ok(())
    }
    fn set_temperature(&self, _: Handle, celsius: f64) -> DeviceResult<()> {
        self.call("cool", &celsius.to_string())
    }
    fn temperature(&self, _: Handle) -> DeviceResult<f64> {
        self.call("temperature", "")?;
        Ok(-20.0)
    }
    fn cooler_power(&self, _: Handle) -> DeviceResult<f64> {
        Ok(55.0)
    }
    fn mode_name(&self, _: Handle, index: i32) -> Option<String> {
        ["8 MHz", "1 MHz"]
            .get(usize::try_from(index).ok()?)
            .map(|name| (*name).into())
    }
    fn set_mode(&self, _: Handle, index: i32) -> DeviceResult<()> {
        self.call("mode", &index.to_string())
    }
    fn filter_count(&self, _: Handle) -> DeviceResult<i64> {
        self.call("count", "")?;
        Ok(3)
    }
    fn filter_position(&self, _: Handle) -> DeviceResult<i64> {
        self.call("position", "")?;
        Ok(self.state().filter)
    }
    fn set_filter_position(&self, _: Handle, position: i32) -> DeviceResult<()> {
        self.call("move", &position.to_string())?;
        let mut state = self.state();
        if state.arrives {
            state.filter = position.into();
        }
        Ok(())
    }
    fn filter_name(&self, _: Handle, position: i32) -> DeviceResult<String> {
        Ok(["Red/Empty", "Empty/Empty", ""][usize::try_from(position).unwrap()].into())
    }
}

fn fake() -> Fake {
    Fake(Arc::new(Mutex::new(State {
        cameras: vec![("flipro0", "PL 1")],
        open: Vec::new(),
        next: 0,
        calls: Vec::new(),
        fail: Vec::new(),
        removed: false,
        status: 0,
        left: 0,
        rows: 0,
        filter: 0,
        arrives: true,
        abort_during_read: None,
    })))
}

fn loader(fake: &Fake) -> Loader {
    let fake = fake.clone();
    Box::new(move || Ok(Box::new(fake.clone()) as Box<dyn Api>))
}

fn provider(fake: &Fake) -> FliProvider {
    let timing = Timing {
        image: Duration::from_millis(60),
        poll: Duration::from_millis(1),
        move_grace: Duration::from_millis(30),
        motion: Duration::from_millis(100),
    };
    FliProvider::with_loaders(loader(fake), loader(fake), timing).unwrap()
}

fn camera(provider: &FliProvider, token: u64, identity: &str) -> Camera {
    Camera {
        thread: provider.cameras.clone(),
        token,
        identity: identity.into(),
        clock: Arc::new(SystemClock),
        abort: Arc::new(AtomicBool::new(false)),
    }
}

fn wheel(provider: &FliProvider, token: u64) -> Wheel {
    Wheel {
        thread: provider.wheels.clone(),
        token,
        identity: "W1".into(),
    }
}

async fn connected(fake: &Fake) -> (FliProvider, Camera) {
    let provider = provider(fake);
    let mut camera = camera(&provider, 1, "PL_1");
    camera.connect().await.unwrap();
    (provider, camera)
}

fn light(seconds: f64) -> ExposureRequest {
    ExposureRequest::light(Duration::from_secs_f64(seconds))
}

#[tokio::test]
async fn missing_library_names_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let provider = FliProvider::new(directory.path().join(LIBRARY)).unwrap();
    for kind in [DeviceKind::Camera, DeviceKind::FilterWheel] {
        let error = provider.discover(kind).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert!(error.message.contains(LIBRARY), "{}", error.message);
    }
    let focusers = provider.discover(DeviceKind::Focuser).await.unwrap();
    assert_eq!(focusers, []);
    assert!(FliProvider::new("relative".into()).is_err());
}

#[tokio::test]
async fn enumerates_by_serial_number_and_closes_again() {
    let fake = fake();
    let provider = provider(&fake);
    let cameras = provider.discover(DeviceKind::Camera).await.unwrap();
    assert_eq!(cameras[0].id, "fli:camera:PL_1");
    assert_eq!(cameras[0].name, "ProLine PL16803");
    let wheels = provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(wheels[0].id, "fli:wheel:W1");
    assert_eq!(fake.open_count(), 0);
    assert_eq!(
        provider.claim_key(&cameras[0]).as_deref(),
        Some("fli:camera:PL_1")
    );
    let wrong = DeviceDescriptor::new("fli:wheel:W1", "x", "fli", DeviceKind::Camera);
    assert_eq!(provider.claim_key(&wrong), None);
}

#[tokio::test]
async fn absent_ambiguous_or_broken_camera_is_not_opened() {
    let fake = fake();
    let provider = provider(&fake);
    let error = camera(&provider, 1, "OTHER").connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotFound);
    fake.state().fail.push(("visible", -1));
    assert!(camera(&provider, 2, "PL_1").connect().await.is_err());
    assert_eq!(fake.open_count(), 0);
    fake.state().cameras.push(("flipro1", "PL 1"));
    let error = camera(&provider, 3, "PL_1").connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(fake.open_count(), 0);
}

#[tokio::test]
async fn subframe_and_binning_become_a_frame_in_row_order() {
    let fake = fake();
    let (provider, mut camera_driver) = connected(&fake).await;
    let caps = camera_driver.capabilities().await.unwrap();
    assert_eq!((caps.width, caps.height, caps.bit_depth), (8, 6, 16));
    assert!((caps.pixel_size_um - 9.0).abs() < 1e-9);
    assert_eq!(caps.readout_modes, ["8 MHz", "1 MHz"]);
    assert_eq!(fake.calls("flushes"), ["flushes 0"]);
    let error = camera(&provider, 2, "PL_1").connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);

    camera_driver.set_binning(2).await.unwrap();
    assert!(camera_driver.set_binning(17).await.is_err());
    let mut request = light(1.5);
    request.subframe = Some(SubFrame {
        x: 1,
        y: 1,
        width: 3,
        height: 2,
    });
    camera_driver.start_exposure(&request).await.unwrap();
    assert_eq!(fake.calls("area"), ["area 12 4 15 6"]);
    assert_eq!(fake.calls("time"), ["time 1500"]);
    assert_eq!(fake.calls("dark"), ["dark false"]);
    assert!(camera_driver.image_ready().await.unwrap());
    let frame = camera_driver.download(&FramePool::new(1)).await.unwrap();
    assert_eq!((frame.width, frame.height), (3, 2));
    assert_eq!(&*frame.pixels, &[0, 0, 0, 1, 1, 1]);
    assert_eq!(frame.sensor_type, SensorType::Monochrome);

    request.light = false;
    camera_driver.start_exposure(&request).await.unwrap();
    assert_eq!(fake.calls("dark")[1], "dark true");
    camera_driver.abort_exposure().await.unwrap();
    request.subframe = Some(SubFrame {
        x: 3,
        y: 0,
        width: 2,
        height: 1,
    });
    let error = camera_driver.start_exposure(&request).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn completion_abort_and_no_repeat() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    {
        let mut state = fake.state();
        state.status = 2;
        state.left = 500;
    }
    camera.start_exposure(&light(1.0)).await.unwrap();
    assert!(!camera.image_ready().await.unwrap());
    let error = camera.download(&FramePool::new(1)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    fake.state().status = STATUS_DATA_READY | 2;
    assert!(camera.image_ready().await.unwrap());
    let started = Instant::now();
    camera.abort_exposure().await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(fake.calls("cancel").len(), 1);

    fake.state().fail.push(("expose", -1));
    assert!(camera.start_exposure(&light(1.0)).await.is_err());
    assert_eq!(fake.calls("expose").len(), 2, "no blind repeat");
    // A camera that cannot tell its state is done when no time is left.
    {
        let mut state = fake.state();
        state.status = u32::MAX;
        state.left = 0;
    }
    camera.start_exposure(&light(1.0)).await.unwrap();
    assert!(camera.image_ready().await.unwrap());
}

#[tokio::test]
async fn failed_exposures_end_with_an_error() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    fake.state().status = 2;
    camera.start_exposure(&light(0.01)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(90)).await;
    let error = camera.image_ready().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    assert_eq!(fake.calls("cancel").len(), 1);

    fake.state().status = 0;
    camera.start_exposure(&light(1.0)).await.unwrap();
    fake.state().fail.push(("row", -1));
    let error = camera.download(&FramePool::new(1)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert_eq!(fake.calls("cancel").len(), 2);

    camera.start_exposure(&light(10.0)).await.unwrap();
    fake.state().removed = true;
    let error = camera.image_ready().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    let error = camera.status().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    camera.disconnect().await.unwrap();
    assert_eq!(fake.open_count(), 0);
}

#[tokio::test]
async fn abort_stops_a_running_readout() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.start_exposure(&light(1.0)).await.unwrap();
    // The fake frame is shorter than the check interval, so the flag is set beforehand.
    camera.abort.store(true, Ordering::Release);
    let error = camera.download(&FramePool::new(1)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(fake.calls("row").len(), 0);
    assert_eq!(fake.calls("cancel").len(), 1);
    camera.start_exposure(&light(1.0)).await.unwrap();
    fake.state().abort_during_read = Some(camera.abort.clone());
    camera.download(&FramePool::new(1)).await.unwrap();
    assert_eq!(fake.calls("row").len(), 6);
}

#[tokio::test]
async fn readout_mode_change_flushes_once() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.set_readout_mode(0).await.unwrap();
    assert_eq!(fake.calls("expose").len(), 0);
    camera.set_readout_mode(1).await.unwrap();
    assert_eq!(fake.calls("mode"), ["mode 1"]);
    assert_eq!(fake.calls("time"), ["time 0"]);
    assert_eq!(fake.calls("row").len(), 6);
    assert!(camera.set_readout_mode(2).await.is_err());
}

#[tokio::test]
async fn cooling_and_disconnect() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.set_target_temperature(-20.0).await.unwrap();
    assert_eq!(fake.calls("cool").len(), 0, "cooler is off");
    camera.set_cooler(true).await.unwrap();
    camera.set_target_temperature(-19.8).await.unwrap();
    assert!(camera.set_target_temperature(50.0).await.is_err());
    let status = camera.status().await.unwrap();
    assert!(status.cooler_on && status.at_target_temperature);
    assert_eq!(status.cooler_power_pct, Some(55.0));
    camera.disconnect().await.unwrap();
    assert_eq!(fake.calls("cool"), ["cool -20", "cool -19.8", "cool 40"]);
    assert_eq!(fake.calls("shutter").len(), 1);
    assert_eq!(fake.open_count(), 0);
}

#[tokio::test]
async fn wheel_names_moves_and_errors() {
    let fake = fake();
    let provider = provider(&fake);
    let mut driver = wheel(&provider, 1);
    driver.connect().await.unwrap();
    let error = wheel(&provider, 2).connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Busy);
    let caps = driver.capabilities().await.unwrap();
    assert_eq!(caps.names, ["Red", "Empty", "Filter 3"]);
    assert!(driver.set_slot(3).await.is_err());
    driver.set_slot(2).await.unwrap();
    assert_eq!(driver.status().await.unwrap().slot, Some(2));

    fake.state().arrives = false;
    driver.set_slot(1).await.unwrap();
    assert!(
        driver.status().await.unwrap().moving,
        "old slot within grace"
    );
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert_eq!(driver.status().await.unwrap_err().kind, ErrorKind::Driver);

    driver.set_slot(1).await.unwrap();
    fake.state().filter = 0xff;
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(driver.status().await.unwrap_err().kind, ErrorKind::Timeout);

    fake.state().removed = true;
    let error = driver.status().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    driver.disconnect().await.unwrap();
    assert_eq!(fake.open_count(), 0);
}

#[tokio::test]
async fn drop_releases_the_wheel() {
    let fake = fake();
    let provider = provider(&fake);
    let mut driver = wheel(&provider, 1);
    driver.connect().await.unwrap();
    drop(driver);
    // Any later call runs after the release on the same thread.
    provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(fake.open_count(), 0);
}
