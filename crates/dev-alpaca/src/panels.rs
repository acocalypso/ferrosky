// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca flat-field cover/calibrator and observatory switch bank.

use crate::device::Device;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    CalibratorState, CoverState, FlatDeviceCaps, FlatDeviceDriver, FlatDeviceStatus, SwitchCaps,
    SwitchChannel, SwitchDriver, SwitchStatus, properties::DeviceProperty,
};
use serde_json::{Map, Value};

pub(crate) struct FlatDevice {
    device: Device,
    brightness: u32,
}

impl FlatDevice {
    pub(crate) fn new(device: Device) -> Self {
        Self {
            device,
            brightness: 1,
        }
    }

    async fn illuminate(&self, brightness: u32) -> DeviceResult<()> {
        self.device
            .write_slow("calibratoron", &[("Brightness", &brightness.to_string())])
            .await
    }

    async fn calibrator_state(&self) -> DeviceResult<Option<CalibratorState>> {
        match self.device.read("calibratorstate").await? {
            0_u8 => Ok(None),
            1 => Ok(Some(CalibratorState::Off)),
            2 => Ok(Some(CalibratorState::NotReady)),
            3 => Ok(Some(CalibratorState::Ready)),
            4 => Ok(Some(CalibratorState::Unknown)),
            5 => Ok(Some(CalibratorState::Error)),
            _ => Err(DeviceError::new(
                ErrorKind::Io,
                "Alpaca returned an invalid calibrator state",
            )),
        }
    }

    async fn cover_state(&self) -> DeviceResult<Option<CoverState>> {
        match self.device.read("coverstate").await? {
            0_u8 => Ok(None),
            1 => Ok(Some(CoverState::Closed)),
            2 => Ok(Some(CoverState::Moving)),
            3 => Ok(Some(CoverState::Open)),
            4 => Ok(Some(CoverState::Unknown)),
            5 => Ok(Some(CoverState::Error)),
            _ => Err(DeviceError::new(
                ErrorKind::Io,
                "Alpaca returned an invalid cover state",
            )),
        }
    }
}

impl FlatDeviceDriver for FlatDevice {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<FlatDeviceCaps> {
        let can_set_cover = self.cover_state().await?.is_some();
        let can_set_light = self.calibrator_state().await?.is_some();
        let max_brightness = if can_set_light {
            let max: u32 = self.device.read("maxbrightness").await?;
            if max == 0 {
                return Err(DeviceError::new(
                    ErrorKind::Io,
                    "Alpaca calibrator maximum brightness is zero",
                ));
            }
            self.brightness = self.brightness.min(max);
            (max > 1).then_some(max)
        } else {
            None
        };
        Ok(FlatDeviceCaps {
            can_set_cover,
            can_halt_cover: can_set_cover,
            can_set_light,
            max_brightness,
        })
    }

    async fn status(&mut self) -> DeviceResult<FlatDeviceStatus> {
        let calibrator = self.calibrator_state().await?;
        let brightness = if calibrator.is_some() {
            self.device.read("brightness").await.map(Some)?
        } else {
            None
        };
        Ok(FlatDeviceStatus {
            cover: self.cover_state().await?,
            calibrator,
            brightness,
        })
    }

    async fn open_cover(&mut self) -> DeviceResult<()> {
        self.device.write_slow("opencover", &[]).await
    }

    async fn close_cover(&mut self) -> DeviceResult<()> {
        self.device.write_slow("closecover", &[]).await
    }

    async fn halt_cover(&mut self) -> DeviceResult<()> {
        self.device.finish("haltcover", &[]).await
    }

    async fn set_light(&mut self, on: bool) -> DeviceResult<()> {
        if on {
            self.illuminate(self.brightness).await
        } else {
            self.device.write_slow("calibratoroff", &[]).await
        }
    }

    async fn set_brightness(&mut self, brightness: u32) -> DeviceResult<()> {
        if matches!(
            self.calibrator_state().await?,
            Some(CalibratorState::Ready | CalibratorState::NotReady)
        ) {
            self.illuminate(brightness).await?;
        }
        self.brightness = brightness;
        Ok(())
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}

pub(crate) struct Switch {
    device: Device,
    channels: Vec<SwitchChannel>,
}

impl Switch {
    pub(crate) fn new(device: Device) -> Self {
        Self {
            device,
            channels: Vec::new(),
        }
    }
}

impl SwitchDriver for Switch {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<SwitchCaps> {
        let count: u16 = self.device.read("maxswitch").await?;
        let mut channels = Vec::with_capacity(usize::from(count));
        for index in 0..count {
            let id = index.to_string();
            let params = [("Id", id.as_str())];
            let name = self.device.read_with("getswitchname", &params).await?;
            let description = self
                .device
                .read_with("getswitchdescription", &params)
                .await?;
            let min: f64 = self.device.read_with("minswitchvalue", &params).await?;
            let max: f64 = self.device.read_with("maxswitchvalue", &params).await?;
            let step: f64 = self.device.read_with("switchstep", &params).await?;
            let writable = self.device.read_with("canwrite", &params).await?;
            if !min.is_finite() || !max.is_finite() || min > max {
                tracing::warn!(
                    id,
                    min,
                    max,
                    "leaving out an Alpaca switch without a valid range"
                );
                continue;
            }
            channels.push(SwitchChannel {
                id,
                name,
                description,
                value: min,
                min,
                max,
                step: (step > 0.0).then_some(step),
                unit: None,
                writable,
            });
        }
        self.channels = channels;
        Ok(SwitchCaps)
    }

    async fn status(&mut self) -> DeviceResult<SwitchStatus> {
        let mut channels = self.channels.clone();
        for channel in &mut channels {
            let value = self
                .device
                .read_with("getswitchvalue", &[("Id", &channel.id)])
                .await;
            channel.value = match value {
                // Legal until the switch is set for the first time. The status knows no
                // "unknown", so the channel keeps its lower limit and can be set.
                Err(error) if error.kind == ErrorKind::Conflict => channel.min,
                value => value?,
            };
        }
        Ok(SwitchStatus { channels })
    }

    async fn set_channel(&mut self, id: &str, value: f64) -> DeviceResult<()> {
        self.device
            .write_slow(
                "setswitchvalue",
                &[("Id", id), ("Value", &value.to_string())],
            )
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}
