// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca instrument rotator and observatory dome.

use crate::device::Device;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DomeCaps, DomeDriver, DomeStatus, RotatorCaps, RotatorDriver, RotatorStatus, ShutterState,
    properties::DeviceProperty,
};
use serde_json::{Map, Value};

pub(crate) struct Rotator(Device);

impl Rotator {
    pub(crate) fn new(device: Device) -> Self {
        Self(device)
    }

    async fn can_halt(&self) -> DeviceResult<bool> {
        // Connecting must not stop a rotator that turns.
        Ok(self.0.read("ismoving").await? || self.0.has_halt("halt").await)
    }
}

impl RotatorDriver for Rotator {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<RotatorCaps> {
        let version = self.0.version();
        Ok(RotatorCaps {
            can_move: true,
            can_move_mechanical: version >= 3,
            can_sync: version >= 3,
            can_halt: self.can_halt().await?,
            can_reverse: self.0.read("canreverse").await?,
        })
    }

    async fn status(&mut self) -> DeviceResult<RotatorStatus> {
        Ok(RotatorStatus {
            position_deg: self.0.read("position").await?,
            mechanical_position_deg: self.0.optional("mechanicalposition").await?,
            target_position_deg: self.0.optional("targetposition").await?,
            moving: self.0.read("ismoving").await?,
            reversed: self.0.optional("reverse").await?,
        })
    }

    async fn move_to(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .write_slow("moveabsolute", &[("Position", &angle_deg.to_string())])
            .await
    }

    async fn move_mechanical(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .write_slow("movemechanical", &[("Position", &angle_deg.to_string())])
            .await
    }

    async fn sync(&mut self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .write("sync", &[("Position", &angle_deg.to_string())])
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.0.finish("halt", &[]).await
    }

    async fn set_reverse(&mut self, reversed: bool) -> DeviceResult<()> {
        self.0
            .write(
                "reverse",
                &[("Reverse", if reversed { "true" } else { "false" })],
            )
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.0.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.0.set_properties(values).await
    }
}

pub(crate) struct Dome {
    device: Device,
    can_slave: bool,
}

impl Dome {
    pub(crate) fn new(device: Device) -> Self {
        Self {
            device,
            can_slave: false,
        }
    }

    /// A dome that its driver slaves to a mount refuses to be moved, and Ferrosky follows the
    /// mount itself. Another client can slave the dome at any time, so ask before each move.
    async fn release(&self) -> DeviceResult<()> {
        if self.can_slave && self.device.known("slaved").await? == Some(true) {
            tracing::info!("switching off the slaving of the Alpaca dome driver");
            self.device.write("slaved", &[("Slaved", "false")]).await?;
        }
        Ok(())
    }
}

impl DomeDriver for Dome {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<DomeCaps> {
        self.can_slave = self.device.optional("canslave").await?.unwrap_or(false);
        let mut caps = DomeCaps {
            can_set_shutter: self.device.read("cansetshutter").await?,
            can_slew: self.device.read("cansetazimuth").await?,
            can_sync: self.device.read("cansyncazimuth").await?,
            can_park: self.device.read("canpark").await?,
            can_find_home: self.device.read("canfindhome").await?,
            can_halt: true,
            park_closes_shutter: false,
        };
        caps.park_closes_shutter = caps.parks_only_the_shutter();
        Ok(caps)
    }

    async fn status(&mut self) -> DeviceResult<DomeStatus> {
        let shutter = self
            .device
            .optional("shutterstatus")
            .await?
            .map(shutter_state)
            .transpose()?;
        Ok(DomeStatus {
            azimuth_deg: self.device.optional("azimuth").await?,
            shutter,
            slewing: self.device.read("slewing").await?,
            at_park: self.device.optional("atpark").await?,
            at_home: self.device.optional("athome").await?,
        })
    }

    async fn open_shutter(&mut self) -> DeviceResult<()> {
        self.device.write_slow("openshutter", &[]).await
    }

    async fn close_shutter(&mut self) -> DeviceResult<()> {
        self.device.write_slow("closeshutter", &[]).await
    }

    async fn slew_to(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.release().await?;
        self.device
            .write_slow("slewtoazimuth", &[("Azimuth", &azimuth_deg.to_string())])
            .await
    }

    async fn sync(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.device
            .write("synctoazimuth", &[("Azimuth", &azimuth_deg.to_string())])
            .await
    }

    async fn park(&mut self) -> DeviceResult<()> {
        self.release().await?;
        self.device.write_slow("park", &[]).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.release().await?;
        self.device.write_slow("findhome", &[]).await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.device.finish("abortslew", &[]).await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}

fn shutter_state(raw: u8) -> DeviceResult<ShutterState> {
    match raw {
        0 => Ok(ShutterState::Open),
        1 => Ok(ShutterState::Closed),
        2 => Ok(ShutterState::Opening),
        3 => Ok(ShutterState::Closing),
        4 => Ok(ShutterState::Error),
        _ => Err(DeviceError::new(
            ErrorKind::Io,
            "Alpaca returned an invalid shutter state",
        )),
    }
}
