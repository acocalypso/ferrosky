// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::future::ready;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    CalibratorState, CoverState, DomeCaps, DomeDriver, DomeStatus, FlatDeviceCaps,
    FlatDeviceDriver, FlatDeviceStatus, ShutterState, SwitchCaps, SwitchChannel, SwitchDriver,
    SwitchStatus,
};

use ferrosky_equipment::DeviceProperty;
use serde_json::{Map, Value};

use crate::ComValue;
use crate::driver::{Device, known, supported, wrong_type};

pub(super) struct Dome {
    device: Device,
    /// The driver can slave the dome, and that has not yet been ruled out for this connection.
    check_slaved: bool,
}

impl Dome {
    pub(super) fn new(device: Device) -> Self {
        Self {
            device,
            check_slaved: false,
        }
    }

    /// A slaved dome refuses slews, and would be a second follower of the mount.
    async fn release_slaving(&mut self) -> DeviceResult<()> {
        if self.check_slaved {
            if known(self.device.read_bool("Slaved").await)?.unwrap_or(false) {
                self.device.com.set("Slaved", ComValue::Bool(false)).await?;
            }
            self.check_slaved = false;
        }
        Ok(())
    }

    /// Whether `AbortSlew` exists. It is only tried on a dome at rest, so that connecting
    /// never stops a moving roof.
    async fn probe_halt(&self) -> DeviceResult<bool> {
        let slewing = self.device.read_bool("Slewing").await?;
        let shutter = known(self.device.read_int("ShutterStatus").await)?;
        if slewing || matches!(shutter, Some(2 | 3)) {
            return Ok(true);
        }
        let result = self.device.command("AbortSlew", Vec::new()).await;
        Ok(!matches!(result, Err(error) if error.kind == ErrorKind::NotSupported))
    }
}

impl DomeDriver for Dome {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<DomeCaps> {
        self.check_slaved = supported(self.device.read_bool("CanSlave").await)?.unwrap_or(false);
        let mut caps = DomeCaps {
            can_set_shutter: self.device.read_bool("CanSetShutter").await?,
            can_slew: self.device.read_bool("CanSetAzimuth").await?,
            can_sync: self.device.read_bool("CanSyncAzimuth").await?,
            can_park: self.device.read_bool("CanPark").await?,
            can_find_home: self.device.read_bool("CanFindHome").await?,
            can_halt: self.probe_halt().await?,
            park_closes_shutter: false,
        };
        caps.park_closes_shutter = caps.parks_only_the_shutter();
        Ok(caps)
    }

    async fn status(&mut self) -> DeviceResult<DomeStatus> {
        let shutter = supported(self.device.read_int("ShutterStatus").await)?
            .map(|value| match value {
                0 => Ok(ShutterState::Open),
                1 => Ok(ShutterState::Closed),
                2 => Ok(ShutterState::Opening),
                3 => Ok(ShutterState::Closing),
                4 => Ok(ShutterState::Error),
                _ => Err(wrong_type("ShutterStatus", "known shutter state")),
            })
            .transpose()?;
        Ok(DomeStatus {
            azimuth_deg: supported(self.device.read_float("Azimuth").await)?,
            shutter,
            slewing: self.device.read_bool("Slewing").await?,
            at_park: supported(self.device.read_bool("AtPark").await)?,
            at_home: supported(self.device.read_bool("AtHome").await)?,
        })
    }

    async fn open_shutter(&mut self) -> DeviceResult<()> {
        self.device.command("OpenShutter", Vec::new()).await
    }

    async fn close_shutter(&mut self) -> DeviceResult<()> {
        self.device.command("CloseShutter", Vec::new()).await
    }

    async fn slew_to(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.release_slaving().await?;
        self.device
            .command("SlewToAzimuth", vec![ComValue::Float(azimuth_deg)])
            .await
    }

    async fn sync(&mut self, azimuth_deg: f64) -> DeviceResult<()> {
        self.device
            .command("SyncToAzimuth", vec![ComValue::Float(azimuth_deg)])
            .await
    }

    async fn park(&mut self) -> DeviceResult<()> {
        self.release_slaving().await?;
        self.device.command("Park", Vec::new()).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.release_slaving().await?;
        self.device.command("FindHome", Vec::new()).await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.device.command("AbortSlew", Vec::new()).await
    }
}

pub(super) struct FlatDevice {
    device: Device,
    brightness: u32,
    on: bool,
}

impl FlatDevice {
    pub(super) fn new(device: Device) -> Self {
        Self {
            device,
            brightness: 0,
            on: false,
        }
    }

    async fn cover(&self) -> DeviceResult<Option<CoverState>> {
        match self.device.read_int("CoverState").await? {
            0 => Ok(None),
            1 => Ok(Some(CoverState::Closed)),
            2 => Ok(Some(CoverState::Moving)),
            3 => Ok(Some(CoverState::Open)),
            4 => Ok(Some(CoverState::Unknown)),
            5 => Ok(Some(CoverState::Error)),
            _ => Err(wrong_type("CoverState", "known cover state")),
        }
    }

    async fn calibrator(&self) -> DeviceResult<Option<CalibratorState>> {
        match self.device.read_int("CalibratorState").await? {
            0 => Ok(None),
            1 => Ok(Some(CalibratorState::Off)),
            2 => Ok(Some(CalibratorState::NotReady)),
            3 => Ok(Some(CalibratorState::Ready)),
            4 => Ok(Some(CalibratorState::Unknown)),
            5 => Ok(Some(CalibratorState::Error)),
            _ => Err(wrong_type("CalibratorState", "known calibrator state")),
        }
    }

    async fn calibrator_on(&self, brightness: u32) -> DeviceResult<()> {
        let value = i32::try_from(brightness)
            .map_err(|_| DeviceError::invalid("ASCOM brightness exceeds i32"))?;
        self.device
            .command("CalibratorOn", vec![ComValue::Int(value)])
            .await
    }
}

impl FlatDeviceDriver for FlatDevice {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<FlatDeviceCaps> {
        let can_set_cover = self.cover().await?.is_some();
        let can_set_light = self.calibrator().await?.is_some();
        let max_brightness = if can_set_light {
            let max = self.device.read_uint("MaxBrightness").await?;
            self.brightness = (max / 2).max(u32::from(max > 0));
            Some(max).filter(|max| *max > 0)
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
        let calibrator = self.calibrator().await?;
        let brightness = if calibrator.is_some() {
            supported(self.device.read_uint("Brightness").await)?
        } else {
            None
        };
        self.on = match calibrator {
            Some(CalibratorState::Ready) => true,
            Some(CalibratorState::Off) | None => false,
            _ => self.on,
        };
        if self.on
            && let Some(value) = brightness
        {
            self.brightness = value;
        }
        Ok(FlatDeviceStatus {
            cover: self.cover().await?,
            calibrator,
            brightness: if self.on {
                brightness
            } else {
                brightness.map(|_| self.brightness)
            },
        })
    }

    async fn open_cover(&mut self) -> DeviceResult<()> {
        self.device.command("OpenCover", Vec::new()).await
    }

    async fn close_cover(&mut self) -> DeviceResult<()> {
        self.device.command("CloseCover", Vec::new()).await
    }

    async fn halt_cover(&mut self) -> DeviceResult<()> {
        self.device.command("HaltCover", Vec::new()).await
    }

    async fn set_light(&mut self, on: bool) -> DeviceResult<()> {
        if on {
            self.calibrator_on(self.brightness).await?;
        } else {
            self.device.command("CalibratorOff", Vec::new()).await?;
        }
        self.on = on;
        Ok(())
    }

    async fn set_brightness(&mut self, brightness: u32) -> DeviceResult<()> {
        // COM only changes illumination via CalibratorOn. Remember the independent
        // brightness setting until the caller requests light.
        if self.on {
            self.calibrator_on(brightness).await?;
        }
        self.brightness = brightness;
        Ok(())
    }
}

pub(super) struct Switch(pub(super) Device);

impl Switch {
    async fn channel(&self, channel: i16) -> DeviceResult<SwitchChannel> {
        let arg = || vec![ComValue::Short(channel)];
        let name = self.0.call_text("GetSwitchName", arg()).await?;
        let description =
            supported(self.0.call_text("GetSwitchDescription", arg()).await)?.unwrap_or_default();
        let writable = self.0.call_bool("CanWrite", arg()).await?;
        // Version 1 switches expose only boolean state. `InvalidOperation` is legal until a
        // value has been set after power-up: the channel stays usable.
        let analog = match supported(self.0.call_float("GetSwitchValue", arg()).await) {
            Ok(value) => value.map(Some),
            Err(error) if error.kind == ErrorKind::Conflict => Some(None),
            Err(error) => return Err(error),
        };
        let (value, min, max, step) = if let Some(value) = analog {
            (
                value,
                self.0.call_float("MinSwitchValue", arg()).await?,
                self.0.call_float("MaxSwitchValue", arg()).await?,
                supported(self.0.call_float("SwitchStep", arg()).await)?,
            )
        } else {
            let state = known(self.0.call_bool("GetSwitch", arg()).await)?;
            (state.map(|on| f64::from(u8::from(on))), 0.0, 1.0, Some(1.0))
        };
        // The status has no "unknown": an unset channel shows its lower limit.
        let value = value.unwrap_or(min);
        Ok(SwitchChannel {
            id: channel.to_string(),
            name,
            description,
            value,
            min,
            max,
            step,
            unit: None,
            writable,
        })
    }
}

impl SwitchDriver for Switch {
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

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SwitchCaps>> + Send {
        ready(Ok(SwitchCaps))
    }

    async fn status(&mut self) -> DeviceResult<SwitchStatus> {
        let count = i16::try_from(self.0.read_int("MaxSwitch").await?)
            .map_err(|_| wrong_type("MaxSwitch", "valid channel count"))?;
        if count < 0 {
            return Err(wrong_type("MaxSwitch", "non-negative channel count"));
        }
        let mut channels = Vec::with_capacity(count.cast_unsigned().into());
        for channel in 0..count {
            channels.push(self.channel(channel).await?);
        }
        Ok(SwitchStatus { channels })
    }

    async fn set_channel(&mut self, id: &str, value: f64) -> DeviceResult<()> {
        let channel = id
            .parse::<i16>()
            .map_err(|_| DeviceError::invalid(format!("invalid ASCOM switch channel {id:?}")))?;
        let analog = supported(
            self.0
                .command(
                    "SetSwitchValue",
                    vec![ComValue::Short(channel), ComValue::Float(value)],
                )
                .await,
        )?;
        if analog.is_none() {
            self.0
                .command(
                    "SetSwitch",
                    vec![ComValue::Short(channel), ComValue::Bool(value != 0.0)],
                )
                .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
