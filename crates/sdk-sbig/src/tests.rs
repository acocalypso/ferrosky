// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver behaviour against a scripted fake of the universal driver. The fake keeps driver
//! instances like the real one, so a call on the wrong instance fails the test.

use std::collections::{BTreeMap, HashMap};
use std::ffi::c_ulong;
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

use crate::camera::{Camera, bcd};
use crate::ffi::*;
use crate::hub::Timing;
use crate::wheel::Wheel;
use crate::{LIBRARY, SbigProvider};

struct State {
    /// Serial numbers in USB order.
    cameras: Vec<&'static str>,
    current: i16,
    next: i16,
    instances: Vec<i16>,
    /// Instance to serial of the device opened on it.
    devices: HashMap<i16, &'static str>,
    calls: Vec<String>,
    /// Error code of every command with this name.
    fail: BTreeMap<&'static str, u16>,
    /// Exposure state bits.
    exposure: u16,
    cooling: u16,
    colour: c_ulong,
    wheel_slots: c_ulong,
    wheel: (u16, u16),
    /// Set this flag when a line is read, like an abort from another task.
    cancel_on_line: Option<Arc<AtomicBool>>,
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
        check(name, state.fail.get(name).copied().unwrap_or(0))
    }

    /// A command that needs a device on the current instance.
    fn device(&self, name: &'static str, argument: &str) -> DeviceResult<&'static str> {
        self.call(name, argument)?;
        let state = self.state();
        Ok(*state
            .devices
            .get(&state.current)
            .unwrap_or_else(|| panic!("{name} without a device on instance {}", state.current)))
    }

    fn calls(&self, name: &str) -> Vec<String> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.split(' ').next() == Some(name))
            .cloned()
            .collect()
    }

    fn closed(&self) -> bool {
        let state = self.state();
        state.devices.is_empty() && state.instances.is_empty()
    }
}

fn serial_bytes(serial: &str) -> [u8; 10] {
    let mut out = [0; 10];
    out[..serial.len()].copy_from_slice(serial.as_bytes());
    out
}

fn name_bytes() -> [u8; 64] {
    let mut out = [0; 64];
    out[..9].copy_from_slice(b"SBIG 8300");
    out
}

impl Api for Fake {
    fn driver_handle(&self) -> DeviceResult<i16> {
        Ok(self.state().current)
    }
    fn set_driver_handle(&self, handle: i16) -> DeviceResult<()> {
        let mut state = self.state();
        assert!(
            handle == NO_HANDLE || state.instances.contains(&handle),
            "selected a closed instance {handle}"
        );
        state.current = handle;
        Ok(())
    }
    fn open_driver(&self) -> DeviceResult<()> {
        self.call("open_driver", "")?;
        let mut state = self.state();
        let handle = state.next;
        state.next += 1;
        state.instances.push(handle);
        state.current = handle;
        Ok(())
    }
    fn close_driver(&self) -> DeviceResult<()> {
        self.call("close_driver", "")?;
        let mut state = self.state();
        let handle = state.current;
        assert!(!state.devices.contains_key(&handle), "device still open");
        state.instances.retain(|h| *h != handle);
        state.current = NO_HANDLE;
        Ok(())
    }
    fn open_device(&self, device_type: u16) -> DeviceResult<()> {
        self.call("open_device", &(device_type - DEV_USB1).to_string())?;
        let mut state = self.state();
        let Some(serial) = state
            .cameras
            .get(usize::from(device_type - DEV_USB1))
            .copied()
        else {
            return check("open_device", 27);
        };
        let current = state.current;
        state.devices.insert(current, serial);
        Ok(())
    }
    fn close_device(&self) -> DeviceResult<()> {
        self.device("close_device", "")?;
        let mut state = self.state();
        let current = state.current;
        state.devices.remove(&current);
        Ok(())
    }
    fn establish_link(&self) -> DeviceResult<u16> {
        self.device("link", "")?;
        Ok(18)
    }
    fn query_usb(&self) -> DeviceResult<Vec<UsbInfo>> {
        self.call("query", "")?;
        let state = self.state();
        Ok(state
            .cameras
            .iter()
            .filter(|serial| !state.devices.values().any(|open| open == *serial))
            .map(|serial| UsbInfo {
                camera_found: 1,
                camera_type: 18,
                name: name_bytes(),
                serial: serial_bytes(serial),
            })
            .collect())
    }
    fn ccd_info(&self) -> DeviceResult<CcdInfo> {
        self.device("ccd_info", "")?;
        let mut info = CcdInfo::empty();
        info.name = name_bytes();
        info.readout_mode_count = 3;
        for (mode, (width, height)) in [(8, 6), (4, 3), (2, 2)].into_iter().enumerate() {
            info.readout[mode] = ReadoutInfo {
                mode: u16::try_from(mode).unwrap(),
                width,
                height,
                gain: 0x0137,
                pixel_width: 0x0540,
                pixel_height: 0x0540,
            };
        }
        Ok(info)
    }
    fn camera_info(&self) -> DeviceResult<CameraInfo> {
        let serial = self.device("camera_info", "")?;
        Ok(CameraInfo {
            serial: serial_bytes(serial),
            ..CameraInfo::default()
        })
    }
    fn adc_info(&self) -> DeviceResult<AdcInfo> {
        self.device("adc_info", "")?;
        check("adc_info", 6)?;
        Ok(AdcInfo::default())
    }
    fn capabilities(&self) -> DeviceResult<Capabilities> {
        self.device("capabilities", "")?;
        Ok(Capabilities::default())
    }
    fn camera_bits(&self) -> DeviceResult<CameraBits> {
        self.device("camera_bits", "")?;
        Ok(CameraBits {
            camera: 2,
            ccd: self.state().colour,
            extra: 0,
        })
    }
    fn start_exposure(&self, p: StartExposureParams) -> DeviceResult<()> {
        self.device(
            "start",
            &format!(
                "{} {} {} {} {} {} {}",
                p.exposure_time, p.open_shutter, p.readout_mode, p.left, p.top, p.width, p.height
            ),
        )
        .map(|_| ())
    }
    fn end_exposure(&self) -> DeviceResult<()> {
        self.device("end", "").map(|_| ())
    }
    fn exposure_status(&self) -> DeviceResult<u16> {
        self.device("status", "")?;
        Ok(self.state().exposure)
    }
    fn start_readout(&self, _: StartReadoutParams) -> DeviceResult<()> {
        self.device("start_readout", "").map(|_| ())
    }
    fn readout_line(&self, p: ReadoutLineParams, out: &mut [u16]) -> DeviceResult<()> {
        assert_eq!(out.len(), usize::from(p.pixel_length));
        self.device("line", &p.pixel_start.to_string())?;
        let row = u16::try_from(self.calls("line").len() - 1).unwrap();
        for (value, pixel) in (row * 100..).zip(out.iter_mut()) {
            *pixel = value;
        }
        if let Some(cancel) = &self.state().cancel_on_line {
            cancel.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
    fn end_readout(&self, _: StartReadoutParams) -> DeviceResult<()> {
        self.device("end_readout", "").map(|_| ())
    }
    fn temperature(&self) -> DeviceResult<TemperatureStatus> {
        self.device("temperature", "")?;
        Ok(TemperatureStatus {
            cooling_enabled: self.state().cooling,
            ccd_setpoint: -5.0,
            imaging_temperature: -10.0,
            imaging_power: 40.0,
            ..TemperatureStatus::default()
        })
    }
    fn regulate(&self, state: u16, celsius: f64) -> DeviceResult<()> {
        self.device("regulate", &format!("{state} {celsius}"))?;
        if state <= REGULATION_ON {
            self.state().cooling = state;
        }
        Ok(())
    }
    fn filter_wheel(&self, command: u16, param: u16) -> DeviceResult<CfwResult> {
        self.device("cfw", &format!("{command} {param}"))?;
        let state = self.state();
        if state.wheel_slots == 0 {
            check("cfw", 6)?;
        }
        Ok(CfwResult {
            model: 16,
            position: state.wheel.0,
            status: state.wheel.1,
            result2: state.wheel_slots,
            ..CfwResult::default()
        })
    }
}

fn fake() -> Fake {
    Fake(Arc::new(Mutex::new(State {
        cameras: vec!["A100", "B200"],
        current: NO_HANDLE,
        next: 0,
        instances: Vec::new(),
        devices: HashMap::new(),
        calls: Vec::new(),
        fail: BTreeMap::new(),
        exposure: 3,
        cooling: 0,
        colour: 0,
        wheel_slots: 5,
        wheel: (1, CFW_IDLE),
        cancel_on_line: None,
    })))
}

fn timing() -> Timing {
    Timing {
        image: Duration::from_millis(100),
        move_grace: Duration::from_millis(30),
        motion: Duration::from_millis(150),
        calibration: Duration::from_millis(60),
        poll: Duration::from_millis(10),
    }
}

fn provider(fake: &Fake) -> SbigProvider {
    let fake = fake.clone();
    SbigProvider::with_loader(
        Box::new(move || Ok(Box::new(fake.clone()) as Box<dyn Api>)),
        timing(),
    )
    .unwrap()
}

fn camera(provider: &SbigProvider, token: u64, identity: &str) -> Camera {
    Camera {
        thread: provider.thread.clone(),
        token,
        identity: identity.into(),
        clock: Arc::new(SystemClock),
        cancel: Arc::new(AtomicBool::new(false)),
    }
}

fn wheel(provider: &SbigProvider, token: u64, identity: &str) -> Wheel {
    Wheel {
        thread: provider.thread.clone(),
        token,
        identity: identity.into(),
        timing: timing(),
    }
}

async fn connected(fake: &Fake) -> (SbigProvider, Camera) {
    let provider = provider(fake);
    let mut camera = camera(&provider, 1, "A100");
    camera.connect().await.unwrap();
    (provider, camera)
}

fn light(seconds: f64) -> ExposureRequest {
    ExposureRequest::light(Duration::from_secs_f64(seconds))
}

#[tokio::test]
async fn missing_library_names_the_file() {
    let empty = tempfile::tempdir().unwrap();
    let provider = SbigProvider::new(empty.path().join(LIBRARY)).unwrap();
    for kind in [DeviceKind::Camera, DeviceKind::FilterWheel] {
        let error = provider.discover(kind).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotSupported);
        assert!(error.message.contains(LIBRARY), "{error}");
    }
    assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap().len(), 0);
    assert!(SbigProvider::new("relative".into()).is_err());
}

#[tokio::test]
async fn enumerates_with_serial_ids_and_leaves_nothing_open() {
    let fake = fake();
    let provider = provider(&fake);
    let cameras = provider.discover(DeviceKind::Camera).await.unwrap();
    assert_eq!(
        cameras.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(),
        ["sbig:camera:A100", "sbig:camera:B200"]
    );
    assert_eq!(cameras[0].name, "SBIG 8300");
    assert_eq!(fake.calls("open_device").len(), 0, "listing opens nothing");
    assert_eq!(provider.claim_key(&cameras[0]), Some(cameras[0].id.clone()));
    let wheels = provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(wheels[1].id, "sbig:filter-wheel:B200");
    provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(fake.calls("open_device").len(), 2, "probed once");
    assert!(fake.closed());
    let foreign = DeviceDescriptor::new("other:1", "x", "other", DeviceKind::Camera);
    assert!(provider.claim_key(&foreign).is_none());

    let fake = self::fake();
    fake.state().wheel_slots = 0;
    let provider = self::provider(&fake);
    let wheels = provider.discover(DeviceKind::FilterWheel).await.unwrap();
    assert_eq!(wheels.len(), 0);
}

#[tokio::test]
async fn opens_the_camera_with_the_serial_and_switches_instances() {
    let fake = fake();
    let (provider, mut first) = connected(&fake).await;
    let mut second = camera(&provider, 2, "B200");
    second.connect().await.unwrap();
    assert_eq!(fake.state().devices.len(), 2);
    // Open cameras stay listed although the driver leaves them out.
    let listed = provider.discover(DeviceKind::Camera).await.unwrap();
    assert_eq!(listed.len(), 2);
    first.status().await.unwrap();
    second.status().await.unwrap();
    let mut again = camera(&provider, 3, "A100");
    assert_eq!(again.connect().await.unwrap_err().kind, ErrorKind::Busy);
    let mut absent = camera(&provider, 4, "C300");
    assert_eq!(
        absent.connect().await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    first.disconnect().await.unwrap();
    second.status().await.unwrap();
    second.disconnect().await.unwrap();
    assert!(fake.closed());
}

#[tokio::test]
async fn a_replaced_camera_is_not_accepted() {
    let fake = fake();
    let provider = provider(&fake);
    fake.state().fail.insert("camera_info", 8);
    let mut camera = camera(&provider, 1, "A100");
    assert_eq!(
        camera.connect().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    assert!(fake.closed());
    fake.state().fail.clear();
    fake.state().fail.insert("open_device", 22);
    assert_eq!(camera.connect().await.unwrap_err().kind, ErrorKind::Busy);
    assert!(fake.closed());
}

#[tokio::test]
async fn capabilities_and_a_shared_wheel() {
    let fake = fake();
    fake.state().colour = 1;
    let (provider, mut camera) = connected(&fake).await;
    let caps = camera.capabilities().await.unwrap();
    assert_eq!((caps.width, caps.height, caps.bit_depth), (8, 6, 16));
    assert_eq!(caps.binning_modes, [1, 2, 3]);
    assert_eq!(caps.sensor_type, SensorType::Bggr);
    assert!(caps.has_shutter && caps.can_set_temperature);
    assert!((caps.pixel_size_um - 5.4).abs() < 1e-9);
    assert!((caps.electrons_per_adu - 1.37).abs() < 1e-9);
    let mut wheel = wheel(&provider, 2, "A100");
    wheel.connect().await.unwrap();
    assert_eq!(fake.state().devices.len(), 1);
    camera.disconnect().await.unwrap();
    assert_eq!(fake.state().devices.len(), 1, "the wheel still uses it");
    wheel.disconnect().await.unwrap();
    assert!(fake.closed());
}

#[tokio::test]
async fn subframe_and_binning_become_an_ordered_frame() {
    let fake = fake();
    fake.state().colour = 1;
    let (_provider, mut camera) = connected(&fake).await;
    let pool = FramePool::new(2);
    let mut request = light(1.5);
    request.subframe = Some(SubFrame {
        x: 1,
        y: 2,
        width: 4,
        height: 3,
    });
    camera.start_exposure(&request).await.unwrap();
    assert_eq!(fake.calls("start"), ["start 150 1 0 1 2 4 3"]);
    assert_eq!(
        camera.start_exposure(&request).await.unwrap_err().kind,
        ErrorKind::Busy
    );
    assert!(camera.image_ready().await.unwrap());
    let frame = camera.download(&pool).await.unwrap();
    assert_eq!((frame.width, frame.height, frame.bit_depth), (4, 3, 16));
    assert_eq!(
        &*frame.pixels,
        [0, 1, 2, 3, 100, 101, 102, 103, 200, 201, 202, 203]
    );
    assert_eq!(frame.bayer_offset, (1, 0));
    assert_eq!(frame.exposure_duration, Duration::from_millis(1500));
    assert_eq!(fake.calls("line"), ["line 1", "line 1", "line 1"]);
    assert_eq!(fake.calls("end").len(), 1);
    assert_eq!(fake.calls("end_readout").len(), 1);
    assert_eq!(fake.calls("regulate").len(), 0, "cooler off: no freeze");

    camera.set_binning(3).await.unwrap();
    let mut dark = light(0.01);
    dark.light = false;
    camera.start_exposure(&dark).await.unwrap();
    assert_eq!(fake.calls("start")[1], "start 1 2 2 0 0 2 2");
    let frame = camera.download(&pool).await.unwrap();
    assert_eq!(frame.sensor_type, SensorType::Monochrome);
    assert!(camera.set_binning(4).await.is_err());
    request.subframe = Some(SubFrame {
        x: 1,
        y: 0,
        width: 2,
        height: 1,
    });
    assert!(camera.start_exposure(&request).await.is_err());
}

#[tokio::test]
async fn failed_exposures_end_with_an_error_and_are_not_repeated() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    fake.state().fail.insert("start", 7);
    assert_eq!(
        camera.start_exposure(&light(1.0)).await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    assert_eq!(fake.calls("start").len(), 1);
    fake.state().fail.clear();

    // Still integrating long after the end.
    fake.state().exposure = 2;
    camera.start_exposure(&light(0.01)).await.unwrap();
    assert!(!camera.image_ready().await.unwrap());
    assert!(camera.download(&FramePool::new(1)).await.is_err());
    std::thread::sleep(Duration::from_millis(130));
    assert_eq!(
        camera.image_ready().await.unwrap_err().kind,
        ErrorKind::Timeout
    );
    assert_eq!(fake.calls("end").len(), 1);

    // Idle before the time is over.
    fake.state().exposure = 0;
    camera.start_exposure(&light(60.0)).await.unwrap();
    assert!(camera.image_ready().await.is_err());

    // Removed during the exposure.
    fake.state().exposure = 2;
    camera.start_exposure(&light(60.0)).await.unwrap();
    fake.state().fail.insert("status", 1);
    assert_eq!(
        camera.image_ready().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    assert!(camera.image_ready().await.is_err(), "nothing pending");
    fake.state().fail.clear();

    // A failed readout is ended and the cooler unfrozen.
    fake.state().exposure = 3;
    camera.set_cooler(true).await.unwrap();
    camera.start_exposure(&light(0.01)).await.unwrap();
    fake.state().fail.insert("line", 8);
    assert!(camera.download(&FramePool::new(1)).await.is_err());
    assert_eq!(fake.calls("end_readout").len(), 1);
    let regulate = fake.calls("regulate");
    assert_eq!(
        regulate[regulate.len() - 2..],
        ["regulate 3 0", "regulate 4 0"]
    );
}

#[tokio::test]
async fn abort_ends_the_exposure_and_stops_a_readout() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    fake.state().exposure = 2;
    camera.start_exposure(&light(600.0)).await.unwrap();
    let began = Instant::now();
    camera.abort_exposure().await.unwrap();
    camera.abort_exposure().await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(1));
    assert_eq!(fake.calls("end").len(), 1);

    fake.state().exposure = 3;
    camera.start_exposure(&light(0.01)).await.unwrap();
    fake.state().cancel_on_line = Some(camera.cancel.clone());
    let error = camera.download(&FramePool::new(1)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(fake.calls("line").len(), 1);
    assert_eq!(fake.calls("end_readout").len(), 1);
    camera.abort_exposure().await.unwrap();

    // Disconnecting while exposing ends it too.
    camera.start_exposure(&light(600.0)).await.unwrap();
    camera.disconnect().await.unwrap();
    assert_eq!(fake.calls("end").len(), 3);
    assert!(fake.closed());
}

#[tokio::test]
async fn cooling_follows_commands_and_disconnect_switches_it_off() {
    let fake = fake();
    let (_provider, mut camera) = connected(&fake).await;
    camera.set_target_temperature(-20.0).await.unwrap();
    assert_eq!(fake.calls("regulate").len(), 0, "cooler still off");
    camera.set_cooler(true).await.unwrap();
    camera.set_target_temperature(-15.0).await.unwrap();
    assert!(camera.set_target_temperature(f64::NAN).await.is_err());
    let status = camera.status().await.unwrap();
    assert!(status.cooler_on);
    assert_eq!(status.temperature_c, Some(-10.0));
    assert_eq!(status.cooler_power_pct, Some(40.0));
    assert_eq!(status.target_temperature_c, Some(-15.0));
    camera.disconnect().await.unwrap();
    assert_eq!(
        fake.calls("regulate"),
        ["regulate 1 -20", "regulate 1 -15", "regulate 0 0"]
    );

    // A running cooler is picked up.
    fake.state().cooling = 1;
    camera.connect().await.unwrap();
    let status = camera.status().await.unwrap();
    assert_eq!(status.target_temperature_c, Some(-5.0));
}

#[tokio::test]
async fn wheel_moves_and_reports_errors() {
    let fake = fake();
    let provider = provider(&fake);
    let mut wheel = wheel(&provider, 1, "A100");
    assert_eq!(
        wheel.status().await.unwrap_err().kind,
        ErrorKind::NotConnected
    );
    wheel.connect().await.unwrap();
    assert_eq!(wheel.capabilities().await.unwrap().names.len(), 5);
    assert_eq!(wheel.status().await.unwrap().slot, Some(0));
    wheel.set_slot(2).await.unwrap();
    assert_eq!(fake.calls("cfw").last().unwrap(), "cfw 1 3");
    fake.state().wheel = (0, CFW_BUSY);
    assert!(wheel.status().await.unwrap().moving);
    fake.state().wheel = (3, CFW_IDLE);
    assert_eq!(wheel.status().await.unwrap().slot, Some(2));
    // A wheel that cannot report its position gives the commanded one.
    fake.state().wheel = (0, CFW_IDLE);
    assert_eq!(wheel.status().await.unwrap().slot, Some(2));
    assert!(wheel.set_slot(5).await.is_err());

    fake.state().wheel = (3, CFW_IDLE);
    wheel.set_slot(1).await.unwrap();
    std::thread::sleep(Duration::from_millis(40));
    assert_eq!(wheel.status().await.unwrap_err().kind, ErrorKind::Driver);
    fake.state().wheel = (3, CFW_BUSY);
    wheel.set_slot(1).await.unwrap();
    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(wheel.status().await.unwrap_err().kind, ErrorKind::Timeout);
    fake.state().fail.insert("cfw", 28);
    assert_eq!(
        wheel.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    fake.state().fail.clear();
    wheel.disconnect().await.unwrap();
    assert!(fake.closed());
}

#[tokio::test]
async fn wheel_of_unknown_position_is_initialized_or_times_out() {
    let fake = fake();
    fake.state().wheel = (0, CFW_IDLE);
    let provider = provider(&fake);
    let mut wheel = wheel(&provider, 1, "A100");
    wheel.connect().await.unwrap();
    assert_eq!(fake.calls("cfw").last().unwrap(), "cfw 1 1");
    wheel.disconnect().await.unwrap();
    fake.state().wheel = (0, CFW_BUSY);
    assert_eq!(wheel.connect().await.unwrap_err().kind, ErrorKind::Timeout);
    assert!(fake.closed());

    fake.state().wheel_slots = 0;
    assert_eq!(
        wheel.connect().await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
    assert!(fake.closed());
}

#[test]
fn binary_coded_decimals() {
    assert_eq!(bcd(0x1234), 1234);
    assert_eq!(bcd(0x0540), 540);
}
