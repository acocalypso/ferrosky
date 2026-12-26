// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca focusers and filter wheels.

use crate::device::Device;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    FilterWheelCaps, FilterWheelDriver, FilterWheelStatus, FocuserCaps, FocuserDriver,
    FocuserStatus, properties::DeviceProperty,
};
use serde_json::{Map, Value};

#[derive(Default)]
struct RelativePosition {
    confirmed: i32,
    moving_to: Option<i32>,
    lost: bool,
}

/// Travel of a relative focuser that does not report a usable `MaxStep`.
const VIRTUAL_TRAVEL: i32 = 100_000;

pub(crate) struct Focuser {
    device: Device,
    caps: Option<FocuserCaps>,
    relative: RelativePosition,
    /// Temperature compensation was switched off for a move and comes back after it.
    resume_compensation: bool,
}

impl Focuser {
    pub(crate) fn new(device: Device) -> Self {
        Self {
            device,
            caps: None,
            relative: RelativePosition::default(),
            resume_compensation: false,
        }
    }

    /// Up to `IFocuserV2`, a focuser refuses to move while it compensates the temperature.
    async fn pause_compensation(&mut self) -> DeviceResult<()> {
        let available = self
            .caps
            .as_ref()
            .is_some_and(|caps| caps.can_temperature_compensate);
        if available && self.device.version() < 3 && self.device.read("tempcomp").await? {
            self.write_compensation(false).await?;
            self.resume_compensation = true;
        }
        Ok(())
    }

    /// Switch paused compensation on again. A refusal is retried with the next status.
    async fn restore_compensation(&mut self) {
        if self.resume_compensation {
            match self.write_compensation(true).await {
                Ok(()) => self.resume_compensation = false,
                Err(error) => {
                    tracing::warn!(%error, "cannot switch temperature compensation on again");
                }
            }
        }
    }

    async fn write_compensation(&self, enabled: bool) -> DeviceResult<()> {
        self.device
            .write(
                "tempcomp",
                &[("TempComp", if enabled { "true" } else { "false" })],
            )
            .await
    }
}

/// The driver refused the command, so nothing moved. After any other failure, such as a
/// timeout, the move can still have started.
fn refused(error: &DeviceError) -> bool {
    error.source.as_ref().is_some_and(|source| {
        source
            .downcast_ref::<ferrosky_ascom_model::AscomError>()
            .is_some()
    })
}

impl FocuserDriver for Focuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await?;
        self.relative = RelativePosition::default();
        self.resume_compensation = false;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        if self.resume_compensation {
            let _ = self
                .device
                .finish("tempcomp", &[("TempComp", "true")])
                .await;
            self.resume_compensation = false;
        }
        self.caps = None;
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        let (absolute, max_step, max_increment, step_size_um, temperature, temp_comp) = tokio::try_join!(
            self.device.read::<bool>("absolute"),
            self.device.read::<i32>("maxstep"),
            self.device.read::<i32>("maxincrement"),
            self.device.optional::<f64>("stepsize"),
            self.device.optional::<f64>("temperature"),
            self.device.read("tempcompavailable"),
        )?;
        if max_step <= 0 || max_increment <= 0 {
            tracing::warn!(
                max_step,
                max_increment,
                "Alpaca focuser without a travel limit"
            );
        }
        // Zero stands for an unknown limit.
        let max_step = match max_step.max(0) {
            0 if !absolute => VIRTUAL_TRAVEL,
            limit => limit,
        };
        if !absolute {
            // There is no physical origin. Start in the middle, to move both ways.
            self.relative.confirmed = max_step / 2;
        }
        let caps = FocuserCaps {
            absolute,
            max_step,
            max_increment: max_increment.max(0),
            step_size_um,
            has_temperature: temperature.is_some(),
            can_temperature_compensate: temp_comp,
        };
        self.caps = Some(caps.clone());
        Ok(caps)
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        let caps = self.caps.as_ref().ok_or_else(DeviceError::not_connected)?;
        let resuming = self.resume_compensation;
        let (moving, temperature_c, temperature_compensation) = tokio::try_join!(
            self.device.read::<bool>("ismoving"),
            async {
                if caps.has_temperature {
                    self.device.optional("temperature").await
                } else {
                    Ok(None)
                }
            },
            async {
                if caps.can_temperature_compensate {
                    self.device.read("tempcomp").await
                } else {
                    Ok(false)
                }
            },
        )?;
        let absolute = caps.absolute;
        if !moving {
            self.restore_compensation().await;
        }
        let position = if absolute {
            self.device.read("position").await?
        } else {
            if temperature_compensation {
                // The focuser can move under temperature compensation without reporting position.
                self.relative.moving_to = None;
                self.relative.lost = true;
            }
            if !moving && let Some(target) = self.relative.moving_to.take() {
                self.relative.confirmed = target;
            }
            self.relative.confirmed
        };
        Ok(FocuserStatus {
            position,
            moving,
            temperature_c,
            // It is off only for the length of a move.
            temperature_compensation: temperature_compensation || resuming,
        })
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        let caps = self.caps.as_ref().ok_or_else(DeviceError::not_connected)?;
        let max_increment = match caps.max_increment {
            0 => i32::MAX,
            limit => limit,
        };
        if position < 0 || (caps.max_step > 0 && position > caps.max_step) {
            return Err(DeviceError::invalid("position is outside focuser travel"));
        }
        if caps.absolute {
            let current: i32 = self.device.read("position").await?;
            if current.abs_diff(position) > max_increment.unsigned_abs() {
                return Err(DeviceError::invalid(
                    "requested move exceeds the focuser increment limit",
                ));
            }
            self.pause_compensation().await?;
            let result = self
                .device
                .write_slow("move", &[("Position", &position.to_string())])
                .await;
            if result.as_ref().is_err_and(refused) {
                self.restore_compensation().await;
            }
            return result;
        }
        if self.relative.lost || self.relative.moving_to.is_some() {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                if self.relative.lost {
                    "relative focuser position is unknown, reconnect to reset its origin"
                } else {
                    "relative focuser is already moving"
                },
            ));
        }
        let delta = position - self.relative.confirmed;
        if delta.abs() > max_increment {
            return Err(DeviceError::invalid(
                "requested move exceeds the focuser increment limit",
            ));
        }
        if delta != 0 {
            let result = self
                .device
                .write_once_slow("move", &[("Position", &delta.to_string())])
                .await;
            if let Err(error) = result {
                self.relative.lost = !refused(&error);
                return Err(error);
            }
            self.relative.moving_to = Some(position);
        }
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        let pending = self.relative.moving_to.is_some();
        self.device.finish("halt", &[]).await?;
        if pending {
            self.relative.moving_to = None;
            self.relative.lost = true;
        }
        Ok(())
    }

    async fn set_temperature_compensation(&mut self, enabled: bool) -> DeviceResult<()> {
        let caps = self.caps.as_ref().ok_or_else(DeviceError::not_connected)?;
        if !caps.can_temperature_compensate {
            return Err(DeviceError::not_supported("temperature compensation"));
        }
        // This choice replaces a pending restore.
        self.resume_compensation = false;
        self.write_compensation(enabled).await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}

pub(crate) struct FilterWheel {
    device: Device,
    names: Vec<String>,
}

impl FilterWheel {
    pub(crate) fn new(device: Device) -> Self {
        Self {
            device,
            names: Vec::new(),
        }
    }
}

impl FilterWheelDriver for FilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.names.clear();
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        let (names, focus_offsets) = tokio::try_join!(
            self.device.read::<Vec<String>>("names"),
            self.device.read::<Vec<i32>>("focusoffsets"),
        )?;
        if names.is_empty()
            || names.len() > usize::from(u16::MAX) + 1
            || names.len() != focus_offsets.len()
        {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                "invalid Alpaca filter wheel slots",
            ));
        }
        self.names.clone_from(&names);
        Ok(FilterWheelCaps {
            names,
            focus_offsets,
        })
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let position: i32 = self.device.read("position").await?;
        if position == -1 {
            return Ok(FilterWheelStatus {
                moving: true,
                ..FilterWheelStatus::default()
            });
        }
        let slot = u16::try_from(position)
            .ok()
            .filter(|slot| usize::from(*slot) < self.names.len())
            .ok_or_else(|| {
                DeviceError::new(ErrorKind::Driver, "invalid Alpaca filter wheel position")
            })?;
        Ok(FilterWheelStatus {
            slot: Some(slot),
            filter_name: Some(self.names[usize::from(slot)].clone()),
            moving: false,
        })
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        if usize::from(slot) >= self.names.len() {
            return Err(DeviceError::invalid("filter slot is outside the wheel"));
        }
        self.device
            .write_slow("position", &[("Position", &slot.to_string())])
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}
