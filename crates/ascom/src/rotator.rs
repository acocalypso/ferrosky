// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_equipment::{RotatorCaps, RotatorDriver, RotatorStatus};

use ferrosky_equipment::DeviceProperty;
use serde_json::{Map, Value};

use crate::ComValue;
use crate::driver::{Device, supported};

pub(super) struct Rotator(pub(super) Device);

impl Rotator {
    /// Whether `Halt` exists. It is only tried at rest, so that connecting stops nothing.
    async fn probe_halt(&self) -> DeviceResult<bool> {
        if self.0.read_bool("IsMoving").await? {
            return Ok(true);
        }
        let result = self.0.command("Halt", Vec::new()).await;
        Ok(!matches!(result, Err(error) if error.kind == ErrorKind::NotSupported))
    }
}

impl RotatorDriver for Rotator {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.0.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.0.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<RotatorCaps> {
        let v3 = self.0.read_int("InterfaceVersion").await? >= 3;
        Ok(RotatorCaps {
            can_move: true,
            can_move_mechanical: v3,
            can_sync: v3,
            can_halt: self.probe_halt().await?,
            can_reverse: self.0.read_bool("CanReverse").await?,
        })
    }

    async fn status(&mut self) -> DeviceResult<RotatorStatus> {
        Ok(RotatorStatus {
            position_deg: self.0.read_float("Position").await?,
            mechanical_position_deg: supported(self.0.read_float("MechanicalPosition").await)?,
            target_position_deg: supported(self.0.read_float("TargetPosition").await)?,
            moving: self.0.read_bool("IsMoving").await?,
            reversed: supported(self.0.read_bool("Reverse").await)?,
        })
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .command("MoveAbsolute", vec![ComValue::Float(angle_deg)])
            .await
    }

    async fn move_mechanical(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .command("MoveMechanical", vec![ComValue::Float(angle_deg)])
            .await
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .command("Sync", vec![ComValue::Float(angle_deg)])
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.0.command("Halt", Vec::new()).await
    }

    async fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        self.0.com.set("Reverse", ComValue::Bool(reversed)).await
    }
}

#[cfg(test)]
mod tests;
