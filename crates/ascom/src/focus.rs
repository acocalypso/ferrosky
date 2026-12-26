// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    FilterWheelCaps, FilterWheelDriver, FilterWheelStatus, FocuserCaps, FocuserDriver,
    FocuserStatus,
};

use ferrosky_equipment::DeviceProperty;
use serde_json::{Map, Value};

use crate::driver::{Device, supported, wrong_type};
use crate::{ArrayData, ComValue};

pub(super) struct FilterWheel {
    device: Device,
    names: Vec<String>,
}

impl FilterWheel {
    pub(super) fn new(device: Device) -> Self {
        Self {
            device,
            names: Vec::new(),
        }
    }
}

impl FilterWheelDriver for FilterWheel {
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

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        let ArrayData::Strings(names) = self.device.read_list("Names").await? else {
            return Err(wrong_type("Names", "string array"));
        };
        let focus_offsets = match supported(self.device.read_list("FocusOffsets").await)? {
            None => Vec::new(),
            Some(ArrayData::I32(values)) => values,
            Some(ArrayData::I16(values)) => values.into_iter().map(i32::from).collect(),
            Some(_) => return Err(wrong_type("FocusOffsets", "integer array")),
        };
        self.names.clone_from(&names);
        Ok(FilterWheelCaps {
            names,
            focus_offsets,
        })
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let position = self.device.read_int("Position").await?;
        let slot = if position == -1 {
            None
        } else {
            Some(
                u16::try_from(position)
                    .map_err(|_| wrong_type("Position", "valid filter index"))?,
            )
        };
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.and_then(|slot| self.names.get(usize::from(slot)).cloned()),
            moving: position == -1,
        })
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        let slot = i16::try_from(slot)
            .map_err(|_| DeviceError::invalid("ASCOM filter index exceeds i16"))?;
        self.device.com.set("Position", ComValue::Short(slot)).await
    }
}

pub(super) struct Focuser {
    device: Device,
    caps: FocuserCaps,
    relative_position: i32,
    relative_target: Option<i32>,
    /// A halted relative move leaves the position unknown until the next connection.
    lost: bool,
    interface_version: i32,
    /// Temperature compensation was switched off for a move and has to come back.
    restore_temp_comp: bool,
}

impl Focuser {
    pub(super) fn new(device: Device) -> Self {
        Self {
            device,
            caps: FocuserCaps::default(),
            relative_position: 0,
            relative_target: None,
            lost: false,
            interface_version: 1,
            restore_temp_comp: false,
        }
    }

    /// `IFocuserV2` and earlier refuse `Move` while temperature compensation is on. Returns
    /// whether it was switched off now.
    async fn pause_temp_comp(&mut self) -> DeviceResult<bool> {
        if self.interface_version >= 3
            || !self.caps.can_temperature_compensate
            || !self.device.read_bool("TempComp").await?
        {
            return Ok(false);
        }
        self.device
            .com
            .set("TempComp", ComValue::Bool(false))
            .await?;
        self.restore_temp_comp = true;
        Ok(true)
    }

    /// Switch compensation on again after a move; a refusal is retried with the next status.
    async fn resume_temp_comp(&mut self) {
        if self.restore_temp_comp
            && self
                .device
                .com
                .set("TempComp", ComValue::Bool(true))
                .await
                .is_ok()
        {
            self.restore_temp_comp = false;
        }
    }
}

impl FocuserDriver for Focuser {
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
        self.resume_temp_comp().await;
        self.restore_temp_comp = false;
        self.device.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        self.interface_version =
            supported(self.device.read_int("InterfaceVersion").await)?.unwrap_or(1);
        let absolute = self.device.read_bool("Absolute").await?;
        let max_step = self.device.read_int("MaxStep").await?;
        let max_increment = self.device.read_int("MaxIncrement").await?;
        let step_size_um = supported(self.device.read_float("StepSize").await)?;
        let has_temperature = supported(self.device.read_float("Temperature").await)?.is_some();
        let can_temperature_compensate = self.device.read_bool("TempCompAvailable").await?;
        self.caps = FocuserCaps {
            absolute,
            max_step,
            max_increment,
            step_size_um,
            has_temperature,
            can_temperature_compensate,
        };
        if !absolute {
            // Relative devices expose no physical origin. Give movement in both directions a
            // logical origin and use the driver's limits for every requested increment.
            self.relative_position = max_step / 2;
            self.relative_target = None;
            self.lost = false;
        }
        Ok(self.caps.clone())
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        let moving = self.device.read_bool("IsMoving").await?;
        let position = if self.caps.absolute {
            self.device.read_int("Position").await?
        } else {
            if !moving && let Some(target) = self.relative_target.take() {
                self.relative_position = target;
            }
            self.relative_position
        };
        if !moving {
            self.resume_temp_comp().await;
        }
        Ok(FocuserStatus {
            position,
            moving,
            temperature_c: if self.caps.has_temperature {
                Some(self.device.read_float("Temperature").await?)
            } else {
                None
            },
            // Off only for the length of a move: the setting stays on.
            temperature_compensation: self.restore_temp_comp
                || (self.caps.can_temperature_compensate
                    && self.device.read_bool("TempComp").await?),
        })
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        let target = if self.caps.absolute {
            position
        } else {
            if self.lost {
                return Err(DeviceError::new(
                    ErrorKind::Conflict,
                    "relative focuser position is unknown, reconnect to reset its origin",
                ));
            }
            if self.relative_target.is_some() {
                return Err(DeviceError::busy("relative focus move already in progress"));
            }
            let delta = position
                .checked_sub(self.relative_position)
                .ok_or_else(|| DeviceError::invalid("relative focus move overflows"))?;
            if delta.unsigned_abs() > self.caps.max_increment.unsigned_abs() {
                return Err(DeviceError::new(
                    ErrorKind::InvalidArgument,
                    "relative focus move exceeds the maximum increment",
                ));
            }
            delta
        };
        let paused = self.pause_temp_comp().await?;
        let moved = self
            .device
            .command("Move", vec![ComValue::Int(target)])
            .await;
        if moved.is_err() && paused {
            self.resume_temp_comp().await;
        }
        moved?;
        if !self.caps.absolute {
            self.relative_target = Some(position);
        }
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.device.command("Halt", Vec::new()).await?;
        if self.relative_target.take().is_some() {
            self.lost = true;
        }
        Ok(())
    }

    async fn set_temperature_compensation(&mut self, enabled: bool) -> DeviceResult<()> {
        // The caller's choice replaces a pending restore.
        self.restore_temp_comp = false;
        self.device
            .com
            .set("TempComp", ComValue::Bool(enabled))
            .await
    }
}

#[cfg(test)]
mod tests;
