// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::dispatch::mock::{Mock, NOT_IMPLEMENTED, boolean, done, int};

async fn device(device_type: DeviceType, mock: &Mock) -> Device {
    let device = Device::new("unused mock".to_owned(), device_type).unwrap();
    mock.install(&device.com).await;
    device
}

#[tokio::test]
async fn platform7_drivers_use_connect_and_wait_for_connecting() {
    let mock = Mock::default();
    mock.on("InterfaceVersion", [int(4)])
        .on("Connect", [done()])
        .on("Disconnect", [done()])
        .on("Connecting", [boolean(true), boolean(true), boolean(false)])
        .on("Connected", [boolean(true)]);
    let mut device = device(DeviceType::Camera, &mock).await;
    device.connect().await.unwrap();
    assert_eq!(mock.writes(), ["Connect()"]);
    mock.clear();
    mock.on("Connecting", [boolean(true), boolean(false)]);
    device.disconnect().await.unwrap();
    assert_eq!(mock.writes(), ["Disconnect()"]);
}

#[tokio::test]
async fn an_endless_connect_times_out_and_is_still_disconnected() {
    let mock = Mock::default();
    mock.on("InterfaceVersion", [int(3)])
        .on("Connect", [done()])
        .on("Disconnect", [done()])
        .on("Connecting", [boolean(true)]);
    let mut device = device(DeviceType::Dome, &mock).await;
    device.connect_timeout = Duration::from_millis(200);
    assert_eq!(device.connect().await.unwrap_err().kind, ErrorKind::Timeout);
    mock.on("Connecting", [boolean(false)]);
    device.disconnect().await.unwrap();
    assert_eq!(mock.writes(), ["Connect()", "Disconnect()"]);
}

#[tokio::test]
async fn a_connect_that_ends_unconnected_is_an_error() {
    let mock = Mock::default();
    mock.on("InterfaceVersion", [int(2)])
        .on("Connect", [done()])
        .on("Connecting", [boolean(false)])
        .on("Connected", [boolean(false)]);
    let mut device = device(DeviceType::CoverCalibrator, &mock).await;
    assert_eq!(device.connect().await.unwrap_err().kind, ErrorKind::Driver);
}

#[tokio::test]
async fn older_drivers_are_connected_by_property() {
    let mock = Mock::default();
    // Version 3 is Platform 7 for a dome, but not yet for a camera.
    mock.on("InterfaceVersion", [int(3)])
        .on("Connect", [done()])
        .on("Connected", [boolean(false)]);
    let mut device = device(DeviceType::Camera, &mock).await;
    device.connect().await.unwrap();
    device.disconnect().await.unwrap();
    assert_eq!(mock.writes(), ["Connected=true", "Connected=false"]);
}

#[tokio::test]
async fn a_version_1_focuser_is_connected_by_link() {
    let mock = Mock::default();
    mock.on("Link", [boolean(false)]);
    let mut focuser = device(DeviceType::Focuser, &mock).await;
    focuser.connect().await.unwrap();
    focuser.disconnect().await.unwrap();
    assert_eq!(mock.writes(), ["Link=true", "Link=false"]);

    // Only focusers have Link.
    let mock = Mock::default();
    mock.on("Link", [boolean(false)])
        .on("Name", [NOT_IMPLEMENTED]);
    let mut rotator = device(DeviceType::Rotator, &mock).await;
    assert_eq!(
        rotator.connect().await.unwrap_err().kind,
        ErrorKind::NotSupported
    );
}
