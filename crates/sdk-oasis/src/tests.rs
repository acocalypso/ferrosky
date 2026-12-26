// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver behaviour against scripted fake libraries.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{DeviceDescriptor, DeviceProvider, FilterWheelDriver, FocuserDriver};
use serde_json::{Map, Value, json};

use crate::ffi::{
    DeviceApi, FocuserApi, FocuserConfig, FocuserStatusRaw, Version, WheelApi, WheelStatusRaw,
    check,
};
use crate::focuser::Focuser;
use crate::hub::Timing;
use crate::wheel::Wheel;
use crate::{OasisProvider, identity};

#[derive(Default)]
struct State {
    /// Scan result: `(vendor id, serial, friendly name)`.
    devices: Vec<(i32, String, String)>,
    open: Vec<i32>,
    calls: Vec<String>,
    /// Return code for the next call with this name.
    fail: Vec<(&'static str, i32)>,
    config: FocuserConfig,
    status: FocuserStatusRaw,
    wheel: WheelStatusRaw,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<State>>, bool);

impl Fake {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    fn call(&self, name: &'static str, argument: i32) -> DeviceResult<MutexGuard<'_, State>> {
        let mut state = self.state();
        state.calls.push(format!("{name} {argument}"));
        if let Some(index) = state.fail.iter().position(|(n, _)| *n == name) {
            let (_, code) = state.fail.remove(index);
            check(name, code)?;
        }
        Ok(state)
    }

    fn count(&self, name: &str) -> usize {
        self.state()
            .calls
            .iter()
            .filter(|call| call.split(' ').next() == Some(name))
            .count()
    }

    fn device(&self, id: i32) -> (i32, String, String) {
        let state = self.state();
        assert!(state.open.contains(&id), "call on a closed device");
        state.devices.iter().find(|d| d.0 == id).unwrap().clone()
    }
}

impl DeviceApi for Fake {
    fn scan(&self) -> DeviceResult<Vec<i32>> {
        Ok(self.call("scan", 0)?.devices.iter().map(|d| d.0).collect())
    }
    fn open(&self, id: i32) -> DeviceResult<()> {
        let mut state = self.call("open", id)?;
        assert!(!state.open.contains(&id), "double open");
        state.open.push(id);
        Ok(())
    }
    fn close(&self, id: i32) -> DeviceResult<()> {
        self.call("close", id)?.open.retain(|open| *open != id);
        Ok(())
    }
    fn sdk_version(&self) -> DeviceResult<String> {
        Ok("1.0".into())
    }
    fn model(&self, id: i32) -> DeviceResult<String> {
        self.device(id);
        Ok(if self.1 { "Wheel" } else { "OasisFocuserRose" }.into())
    }
    fn friendly_name(&self, id: i32) -> DeviceResult<String> {
        Ok(self.device(id).2)
    }
    fn serial(&self, id: i32) -> DeviceResult<Option<String>> {
        Ok((!self.1).then(|| self.device(id).1))
    }
    fn version(&self, _: i32) -> DeviceResult<Version> {
        Ok(Version {
            firmware: 0x0201_0500,
            ..Version::default()
        })
    }
}

impl FocuserApi for Fake {
    fn config(&self, id: i32) -> DeviceResult<FocuserConfig> {
        Ok(self.call("config", id)?.config)
    }
    fn set_config(&self, _: i32, config: FocuserConfig) -> DeviceResult<()> {
        let mask = i32::try_from(config.mask).unwrap();
        self.call("set_config", mask)?.config = FocuserConfig {
            max_step: 1000,
            ..config
        };
        Ok(())
    }
    fn status(&self, id: i32) -> DeviceResult<FocuserStatusRaw> {
        Ok(self.call("status", id)?.status)
    }
    fn move_to(&self, _: i32, position: i32) -> DeviceResult<()> {
        self.call("move", position)?.status.moving = 1;
        Ok(())
    }
    fn stop(&self, id: i32) -> DeviceResult<()> {
        self.call("stop", id)?.status.moving = 0;
        Ok(())
    }
    fn clear_stall(&self, id: i32) -> DeviceResult<()> {
        drop(self.call("clear_stall", id)?);
        Ok(())
    }
}

impl WheelApi for Fake {
    fn status(&self, id: i32) -> DeviceResult<WheelStatusRaw> {
        Ok(self.call("status", id)?.wheel)
    }
    fn slot_count(&self, _: i32) -> DeviceResult<i32> {
        Ok(3)
    }
    fn slot_name(&self, _: i32, slot: i32) -> DeviceResult<String> {
        Ok(if slot == 1 { "L".into() } else { String::new() })
    }
    fn focus_offsets(&self, id: i32, slots: usize) -> DeviceResult<Vec<i32>> {
        drop(self.call("offsets", id)?);
        Ok((0..i32::try_from(slots).unwrap()).collect())
    }
    fn set_position(&self, _: i32, position: i32) -> DeviceResult<()> {
        self.call("set_position", position)?.wheel.filter_status = 1;
        Ok(())
    }
    fn calibrate(&self, id: i32) -> DeviceResult<()> {
        self.call("calibrate", id)?.wheel.filter_status = 2;
        Ok(())
    }
}

struct Rig {
    provider: OasisProvider,
    focuser: Fake,
    wheel: Fake,
}

fn timing(grace: Duration) -> Timing {
    Timing {
        grace,
        poll: Duration::from_millis(1),
        calibration: Duration::from_millis(200),
        ..Timing::default()
    }
}

fn rig_with(timing: Timing) -> Rig {
    let focuser = Fake::default();
    {
        let mut state = focuser.state();
        state.devices = vec![(7, "SN 1".into(), "main".into())];
        state.config.max_step = 1000;
        state.status.position = 100;
    }
    let wheel = Fake(Arc::default(), true);
    {
        let mut state = wheel.state();
        state.devices = vec![(3, String::new(), "cam".into())];
        state.wheel.filter_position = 2;
    }
    let (f, w) = (focuser.clone(), wheel.clone());
    let provider = OasisProvider::with_loaders(
        Box::new(move || Ok(Box::new(f.clone()))),
        Box::new(move || Ok(Box::new(w.clone()))),
        timing,
    )
    .unwrap();
    Rig {
        provider,
        focuser,
        wheel,
    }
}

fn rig() -> Rig {
    rig_with(timing(Duration::ZERO))
}

impl Rig {
    fn driver(&self, token: u64) -> Focuser {
        Focuser {
            thread: self.provider.focusers.clone(),
            token,
            identity: "SN_1".into(),
        }
    }

    fn wheel_driver(&self) -> Wheel {
        Wheel {
            thread: self.provider.wheels.clone(),
            token: 100,
            identity: "Wheel.cam".into(),
            timing: self.provider.timing,
        }
    }

    /// Returns after every job already sent to both library threads has run.
    async fn settle(&self) {
        self.provider.focusers.call(|_| Ok(())).await.unwrap();
        self.provider.wheels.call(|_| Ok(())).await.unwrap();
    }
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        _ => panic!("not an object"),
    }
}

#[tokio::test]
async fn enumerates_with_stable_ids_and_leaves_devices_closed() {
    let rig = rig();
    let focusers = rig.provider.discover(DeviceKind::Focuser).await.unwrap();
    assert_eq!(focusers[0].id, "oasis:focuser:SN_1");
    assert_eq!(focusers[0].name, "OasisFocuserRose (main)");
    assert_eq!(focusers[0].driver_version, "1.0");
    let wheels = rig
        .provider
        .discover(DeviceKind::FilterWheel)
        .await
        .unwrap();
    assert_eq!(wheels[0].id, "oasis:wheel:Wheel.cam");
    assert!(rig.focuser.state().open.is_empty() && rig.wheel.state().open.is_empty());
    assert_eq!(rig.provider.discover(DeviceKind::Camera).await.unwrap(), []);

    rig.focuser.state().devices[0].0 = 9;
    let again = rig.provider.discover(DeviceKind::Focuser).await.unwrap();
    assert_eq!(again[0].id, "oasis:focuser:SN_1");
}

#[tokio::test]
async fn discovery_skips_unreadable_devices_and_keeps_open_ones_open() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    rig.focuser
        .state()
        .devices
        .push((8, "SN2".into(), String::new()));
    rig.focuser.state().fail.push(("open", 7));
    let found = rig.provider.discover(DeviceKind::Focuser).await.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(rig.focuser.state().open, [7]);
    let found = rig.provider.discover(DeviceKind::Focuser).await.unwrap();
    assert_eq!(found[1].name, "OasisFocuserRose");
    assert_eq!(rig.focuser.state().open, [7]);
}

#[tokio::test]
async fn connect_rejects_wrong_removed_and_already_open_devices() {
    let rig = rig();
    let mut first = rig.driver(1);
    first.connect().await.unwrap();
    assert_eq!(rig.focuser.count("clear_stall"), 1);
    let mut second = rig.driver(2);
    assert_eq!(second.connect().await.unwrap_err().kind, ErrorKind::Busy);
    drop(second);
    rig.settle().await;
    assert_eq!(rig.focuser.state().open, [7]);
    first.disconnect().await.unwrap();

    rig.focuser.state().devices[0].1 = "OTHER".into();
    assert_eq!(first.connect().await.unwrap_err().kind, ErrorKind::NotFound);
    rig.focuser.state().devices.clear();
    assert_eq!(first.connect().await.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(rig.focuser.state().open, [] as [i32; 0]);
}

#[tokio::test]
async fn identical_names_are_refused_instead_of_guessed() {
    let rig = rig();
    rig.wheel
        .state()
        .devices
        .push((4, String::new(), "cam".into()));
    let error = rig.wheel_driver().connect().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(rig.wheel.state().open, [] as [i32; 0]);
}

#[tokio::test]
async fn dropping_a_driver_closes_its_device() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    drop(driver);
    rig.settle().await;
    assert_eq!(rig.focuser.state().open, [] as [i32; 0]);
}

#[tokio::test]
async fn focuser_moves_within_limits_and_reports_temperature_only_from_the_probe() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    let caps = driver.capabilities().await.unwrap();
    assert_eq!((caps.max_step, caps.has_temperature), (1000, false));
    assert_eq!(driver.status().await.unwrap().temperature_c, None);
    for position in [-1, 1001] {
        let error = driver.move_to(position).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument);
    }
    assert_eq!(rig.focuser.count("move"), 0);

    driver.move_to(1000).await.unwrap();
    assert!(driver.status().await.unwrap().moving);
    {
        let mut state = rig.focuser.state();
        state.status.position = 1000;
        state.status.moving = 0;
        state.status.temperature_detection = 1;
        state.status.temperature_ext = -250;
    }
    let status = driver.status().await.unwrap();
    assert!(!status.moving);
    assert_eq!((status.position, status.temperature_c), (1000, Some(-2.5)));
    rig.focuser.state().status.temperature_ext = i32::MIN;
    assert_eq!(driver.status().await.unwrap().temperature_c, None);
}

#[tokio::test]
async fn halt_stops_a_running_move_and_disconnect_stops_before_closing() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    driver.move_to(500).await.unwrap();
    driver.halt().await.unwrap();
    assert_eq!(rig.focuser.count("stop"), 1);
    assert!(!driver.status().await.unwrap().moving);
    driver.move_to(500).await.unwrap();
    driver.disconnect().await.unwrap();
    assert_eq!(rig.focuser.count("stop"), 2);
    assert_eq!(rig.focuser.state().open, [] as [i32; 0]);
    assert_eq!(
        driver.status().await.unwrap_err().kind,
        ErrorKind::NotConnected
    );
}

#[tokio::test]
async fn lost_replies_stop_the_motor_and_never_repeat_the_move() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    rig.focuser.state().fail.push(("move", 6));
    assert_eq!(
        driver.move_to(500).await.unwrap_err().kind,
        ErrorKind::Timeout
    );
    assert_eq!(
        (rig.focuser.count("move"), rig.focuser.count("stop")),
        (1, 1)
    );

    driver.move_to(500).await.unwrap();
    rig.focuser.state().fail.push(("status", 5));
    assert_eq!(
        driver.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    assert_eq!(
        (rig.focuser.count("move"), rig.focuser.count("stop")),
        (2, 2)
    );
}

#[tokio::test]
async fn a_move_ending_short_or_making_no_progress_is_an_error() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    driver.move_to(500).await.unwrap();
    {
        let mut state = rig.focuser.state();
        state.status.moving = 0;
        state.status.stall_detection = 1;
    }
    let error = driver.status().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert!(error.message.contains("stalled"));

    let rig = rig_with(Timing {
        stuck: Duration::ZERO,
        ..timing(Duration::ZERO)
    });
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    driver.move_to(500).await.unwrap();
    assert_eq!(driver.status().await.unwrap_err().kind, ErrorKind::Timeout);
    assert_eq!(rig.focuser.count("stop"), 1);
}

#[tokio::test]
async fn an_idle_reading_right_after_the_command_still_counts_as_moving() {
    let rig = rig_with(timing(Duration::from_secs(60)));
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    driver.move_to(500).await.unwrap();
    rig.focuser.state().status.moving = 0;
    assert!(driver.status().await.unwrap().moving);
}

#[tokio::test]
async fn focuser_properties_validate_before_one_write() {
    let rig = rig();
    let mut driver = rig.driver(1);
    driver.connect().await.unwrap();
    let error = driver
        .set_properties(map(json!({"reverse": true, "backlash": -1})))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
    assert!(
        driver
            .set_properties(map(json!({"maxStep": 5})))
            .await
            .is_err()
    );
    assert_eq!(rig.focuser.count("set_config"), 0);
    driver
        .set_properties(map(json!({
            "reverse": true, "backlash": 20, "backlashDirection": "out",
            "beepOnMove": true, "beepOnStartup": false
        })))
        .await
        .unwrap();
    assert_eq!(rig.focuser.count("set_config"), 1);
    assert_eq!(
        rig.focuser.state().config.mask,
        0x02 | 0x04 | 0x08 | 0x20 | 0x40
    );
    let properties = driver.properties().await.unwrap();
    let value = |name: &str| {
        properties
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .value
            .clone()
    };
    assert_eq!(value("backlash"), json!(20));
    assert_eq!(value("backlashDirection"), json!("out"));
    assert_eq!(value("reverse"), json!(true));
    assert_eq!(value("firmware"), json!("2.1.5"));
    assert_eq!(value("serialNumber"), json!("SN 1"));
}

#[tokio::test]
async fn wheel_reads_slots_and_moves_one_based() {
    let rig = rig();
    let mut driver = rig.wheel_driver();
    driver.connect().await.unwrap();
    let caps = driver.capabilities().await.unwrap();
    assert_eq!(caps.names, ["L", "Filter 2", "Filter 3"]);
    assert_eq!(caps.focus_offsets, [0, 1, 2]);
    assert_eq!(rig.wheel.count("set_position"), 0);
    assert_eq!(driver.status().await.unwrap().slot, Some(1));
    assert_eq!(
        driver.set_slot(3).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    driver.set_slot(2).await.unwrap();
    assert!(rig.wheel.state().calls.contains(&"set_position 3".into()));
    assert!(driver.status().await.unwrap().moving);
    assert_eq!(driver.set_slot(0).await.unwrap_err().kind, ErrorKind::Busy);
    rig.wheel.state().wheel = WheelStatusRaw {
        filter_position: 3,
        ..WheelStatusRaw::default()
    };
    let status = driver.status().await.unwrap();
    assert_eq!(status.filter_name.as_deref(), Some("Filter 3"));
    assert!(!status.moving);
}

#[tokio::test]
async fn wheel_homes_an_unknown_position_and_times_out_on_endless_startup() {
    let rig = rig();
    rig.wheel.state().wheel.filter_position = 0;
    let mut driver = rig.wheel_driver();
    driver.connect().await.unwrap();
    assert!(rig.wheel.state().calls.contains(&"set_position 1".into()));
    driver.disconnect().await.unwrap();

    rig.wheel.state().wheel.filter_status = 1;
    assert_eq!(driver.connect().await.unwrap_err().kind, ErrorKind::Timeout);
    assert_eq!(rig.wheel.state().open, [] as [i32; 0]);
}

#[tokio::test]
async fn wheel_move_errors_are_reported_once_without_repeating() {
    let rig = rig();
    let mut driver = rig.wheel_driver();
    driver.connect().await.unwrap();
    rig.wheel.state().fail.push(("set_position", 6));
    assert_eq!(
        driver.set_slot(0).await.unwrap_err().kind,
        ErrorKind::Timeout
    );
    assert_eq!(rig.wheel.count("set_position"), 1);
    assert_eq!(driver.status().await.unwrap().slot, Some(1));

    driver.set_slot(0).await.unwrap();
    rig.wheel.state().wheel.filter_status = 0;
    assert_eq!(driver.status().await.unwrap_err().kind, ErrorKind::Driver);
    rig.wheel.state().fail.push(("status", 5));
    assert_eq!(
        driver.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
}

#[tokio::test]
async fn calibration_reports_motion_then_returns_to_the_previous_slot() {
    let rig = rig();
    let mut driver = rig.wheel_driver();
    driver.connect().await.unwrap();
    assert!(
        driver
            .set_properties(map(json!({"speed": 1})))
            .await
            .is_err()
    );
    driver
        .set_properties(map(json!({"calibrate": true})))
        .await
        .unwrap();
    assert!(driver.status().await.unwrap().moving);
    assert_eq!(driver.set_slot(0).await.unwrap_err().kind, ErrorKind::Busy);
    rig.wheel.state().wheel = WheelStatusRaw {
        filter_position: 1,
        temperature: 1234,
        ..WheelStatusRaw::default()
    };
    assert!(driver.status().await.unwrap().moving);
    assert!(rig.wheel.state().calls.contains(&"set_position 2".into()));
    rig.wheel.state().wheel = WheelStatusRaw {
        filter_position: 2,
        temperature: 1234,
        ..WheelStatusRaw::default()
    };
    assert_eq!(driver.status().await.unwrap().slot, Some(1));
    let properties = driver.properties().await.unwrap();
    assert_eq!(properties[1].value, json!(12.34));
}

#[tokio::test]
async fn missing_libraries_offer_no_devices_and_name_the_file() {
    let directory = tempfile::tempdir().unwrap();
    let provider = OasisProvider::new(directory.path().to_owned()).unwrap();
    for (kind, file) in [
        (DeviceKind::Focuser, crate::FOCUSER_LIBRARY),
        (DeviceKind::FilterWheel, crate::WHEEL_LIBRARY),
    ] {
        for _ in 0..2 {
            let error = provider.discover(kind).await.unwrap_err();
            assert_eq!(error.kind, ErrorKind::NotSupported);
            assert!(error.message.contains(file));
        }
    }
    assert!(matches!(
        OasisProvider::new("relative".into()),
        Err(error) if error.kind == ErrorKind::InvalidArgument
    ));
}

#[test]
fn claims_only_descriptors_of_the_matching_kind() {
    let rig = rig();
    let focuser = DeviceDescriptor::new("oasis:focuser:A", "F", "oasis", DeviceKind::Focuser);
    let wrong = DeviceDescriptor::new("oasis:focuser:A", "F", "oasis", DeviceKind::FilterWheel);
    let empty = DeviceDescriptor::new("oasis:wheel:", "W", "oasis", DeviceKind::FilterWheel);
    assert_eq!(
        rig.provider.claim_key(&focuser).as_deref(),
        Some("oasis:focuser:A")
    );
    assert_eq!(rig.provider.claim_key(&wrong), None);
    assert_eq!(rig.provider.claim_key(&empty), None);
    assert!(identity(DeviceKind::Camera, &focuser).is_none());
}
