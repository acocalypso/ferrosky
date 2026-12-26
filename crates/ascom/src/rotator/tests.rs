// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_ascom_model::DeviceType;

use super::*;
use crate::dispatch::mock::{Mock, NOT_IMPLEMENTED, boolean, done, int};

async fn capabilities(mock: &Mock) -> RotatorCaps {
    let device = Device::new("unused mock".to_owned(), DeviceType::Rotator).unwrap();
    mock.install(&device.com).await;
    Rotator(device).capabilities().await.unwrap()
}

#[tokio::test]
async fn rotator_halt_is_probed_once_at_rest() {
    let mock = Mock::default();
    mock.on("InterfaceVersion", [int(3)])
        .on("CanReverse", [boolean(false)])
        .on("IsMoving", [boolean(false)])
        .on("Halt", [done()]);
    assert!(capabilities(&mock).await.can_halt);
    assert_eq!(mock.writes(), ["Halt()"]);

    mock.on("Halt", [NOT_IMPLEMENTED]);
    assert!(!capabilities(&mock).await.can_halt);

    mock.clear();
    mock.on("IsMoving", [boolean(true)]);
    assert!(capabilities(&mock).await.can_halt);
    assert_eq!(mock.writes(), [] as [String; 0]);
}
