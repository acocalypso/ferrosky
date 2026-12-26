// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_ascom_model::DeviceType;

use super::*;
use crate::dispatch::mock::{INVALID_OPERATION, Mock, boolean, done, int};

fn simple_focuser(version: i32, absolute: bool) -> Mock {
    let mock = Mock::default();
    mock.on("InterfaceVersion", [int(version)])
        .on("Absolute", [boolean(absolute)])
        .on("MaxStep", [int(1000)])
        .on("MaxIncrement", [int(1000)])
        .on("TempCompAvailable", [boolean(true)])
        .on("TempComp", [boolean(true)])
        .on("IsMoving", [boolean(false)])
        .on("Position", [int(100)])
        .on("Move", [done()])
        .on("Halt", [done()]);
    mock
}

async fn focuser(mock: &Mock) -> Focuser {
    let device = Device::new("unused mock".to_owned(), DeviceType::Focuser).unwrap();
    mock.install(&device.com).await;
    let mut focuser = Focuser::new(device);
    focuser.capabilities().await.unwrap();
    focuser
}

#[tokio::test]
async fn old_focusers_move_with_temperature_compensation_paused() {
    let mock = simple_focuser(2, true);
    let mut focuser = focuser(&mock).await;
    focuser.move_to(200).await.unwrap();
    assert_eq!(mock.writes(), ["TempComp=false", "Move(200)"]);
    mock.on("IsMoving", [boolean(true), boolean(false)]);
    assert!(focuser.status().await.unwrap().temperature_compensation);
    assert_eq!(mock.writes().len(), 2);
    assert!(focuser.status().await.unwrap().temperature_compensation);
    assert_eq!(mock.writes()[2], "TempComp=true");
}

#[tokio::test]
async fn a_refused_move_restores_temperature_compensation_at_once() {
    let mock = simple_focuser(2, true);
    mock.on("Move", [INVALID_OPERATION]);
    let mut focuser = focuser(&mock).await;
    assert!(focuser.move_to(200).await.is_err());
    assert_eq!(
        mock.writes(),
        ["TempComp=false", "Move(200)", "TempComp=true"]
    );
}

#[tokio::test]
async fn new_focusers_keep_temperature_compensation() {
    let mock = simple_focuser(3, true);
    focuser(&mock).await.move_to(200).await.unwrap();
    assert_eq!(mock.writes(), ["Move(200)"]);
}

#[tokio::test]
async fn halting_a_relative_move_loses_the_position() {
    let mock = simple_focuser(3, false);
    let mut focuser = focuser(&mock).await;
    // Nothing is moving yet: a halt loses nothing.
    focuser.halt().await.unwrap();
    focuser.move_to(600).await.unwrap();
    focuser.halt().await.unwrap();
    assert_eq!(
        focuser.move_to(700).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    focuser.capabilities().await.unwrap();
    focuser.move_to(700).await.unwrap();
}
