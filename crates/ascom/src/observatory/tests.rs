// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_ascom_model::DeviceType;

use super::*;
use crate::dispatch::mock::{
    INVALID_OPERATION, Mock, NOT_IMPLEMENTED, Reply, boolean, done, float, int,
};

fn simple_dome() -> Mock {
    let mock = Mock::default();
    for member in [
        "CanSetShutter",
        "CanSetAzimuth",
        "CanSyncAzimuth",
        "CanPark",
        "CanFindHome",
        "CanSlave",
        "Slaved",
    ] {
        mock.on(member, [boolean(true)]);
    }
    mock.on("Slewing", [boolean(false)])
        .on("ShutterStatus", [int(1)])
        .on("AbortSlew", [done()])
        .on("SlewToAzimuth", [done()])
        .on("Park", [done()])
        .on("FindHome", [done()])
        .on("OpenShutter", [done()]);
    mock
}

async fn device(device_type: DeviceType, mock: &Mock) -> Device {
    let device = Device::new("unused mock".to_owned(), device_type).unwrap();
    mock.install(&device.com).await;
    device
}

#[tokio::test]
async fn slaving_is_switched_off_before_the_first_motion() {
    let mock = simple_dome();
    let mut dome = Dome::new(device(DeviceType::Dome, &mock).await);
    dome.capabilities().await.unwrap();
    mock.clear();
    dome.open_shutter().await.unwrap();
    dome.slew_to(90.0).await.unwrap();
    dome.park().await.unwrap();
    assert_eq!(
        mock.writes(),
        [
            "OpenShutter()",
            "Slaved=false",
            "SlewToAzimuth(90)",
            "Park()"
        ]
    );
}

#[tokio::test]
async fn a_dome_that_cannot_slave_is_left_alone() {
    let mock = simple_dome();
    mock.on("CanSlave", [boolean(false)]);
    let mut dome = Dome::new(device(DeviceType::Dome, &mock).await);
    dome.capabilities().await.unwrap();
    mock.clear();
    dome.find_home().await.unwrap();
    assert_eq!(mock.writes(), ["FindHome()"]);
}

#[tokio::test]
async fn dome_halt_is_probed_only_at_rest() {
    let mock = simple_dome();
    mock.on("AbortSlew", [NOT_IMPLEMENTED]);
    let mut dome = Dome::new(device(DeviceType::Dome, &mock).await);
    assert!(!dome.capabilities().await.unwrap().can_halt);

    // A closing roof must not be stopped by connecting.
    let mock = simple_dome();
    mock.on("ShutterStatus", [int(3)]);
    let mut dome = Dome::new(device(DeviceType::Dome, &mock).await);
    assert!(dome.capabilities().await.unwrap().can_halt);
    assert_eq!(mock.writes(), [] as [String; 0]);
}

#[tokio::test]
async fn an_unset_switch_channel_does_not_block_the_hub() {
    let mock = Mock::default();
    mock.on("MaxSwitch", [int(2)])
        .on(
            "GetSwitchName",
            [Reply::Value(ComValue::Text("port".to_owned()))],
        )
        .on("CanWrite", [boolean(true)])
        .on("GetSwitchValue(0)", [INVALID_OPERATION])
        .on("GetSwitchValue(1)", [float(7.0)])
        .on("MinSwitchValue", [float(2.0)])
        .on("MaxSwitchValue", [float(10.0)])
        .on("SetSwitchValue", [done()]);
    let mut switch = Switch(device(DeviceType::Switch, &mock).await);
    let channels = switch.status().await.unwrap().channels;
    assert!((channels[0].value - 2.0).abs() < f64::EPSILON);
    assert!((channels[1].value - 7.0).abs() < f64::EPSILON);
    switch.set_channel("0", 5.0).await.unwrap();
    assert_eq!(mock.writes().last().unwrap(), "SetSwitchValue(0,5)");
}

#[tokio::test]
async fn an_unset_boolean_switch_does_not_block_the_hub() {
    let mock = Mock::default();
    mock.on("MaxSwitch", [int(1)])
        .on(
            "GetSwitchName",
            [Reply::Value(ComValue::Text("relay".to_owned()))],
        )
        .on("CanWrite", [boolean(true)])
        .on("GetSwitch", [INVALID_OPERATION]);
    let mut switch = Switch(device(DeviceType::Switch, &mock).await);
    let channels = switch.status().await.unwrap().channels;
    assert!(channels[0].value.abs() < f64::EPSILON);
}
