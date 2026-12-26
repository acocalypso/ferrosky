// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFilterWheel/ToupTekAlikeFilterWheel.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyFocuser/ToupTekAlikeFocuser.cs

//! `ToupTek`-family filter wheels and focusers.

use std::future::ready;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    DeviceThread, FilterWheelCaps, FilterWheelDriver, FilterWheelStatus, FocuserCaps,
    FocuserDriver, FocuserStatus,
};

use crate::native::{Class, OPTION_FILTERWHEEL_POSITION, OPTION_FILTERWHEEL_SLOT, Sdk};

/// The move takes the short way round (bit of the position value).
const EITHER_DIRECTION: i32 = 0x100;
/// How long the wheel may take to find its home after connecting.
const CALIBRATION_LIMIT: Duration = Duration::from_secs(60);
const CALIBRATION_POLL: Duration = Duration::from_millis(500);
/// More positions than any wheel of the family has.
const MAX_SLOTS: i32 = 32;

const AAF_SETPOSITION: i32 = 0x01;
const AAF_GETPOSITION: i32 = 0x02;
const AAF_GETTEMP: i32 = 0x14;
const AAF_ISMOVING: i32 = 0x16;
const AAF_HALT: i32 = 0x17;
const AAF_GETMAXSTEP: i32 = 0x1c;

/// A filter wheel on its own SDK handle.
pub(crate) struct Wheel {
    thread: DeviceThread<Sdk>,
    identity: String,
    slots: u16,
}

impl Wheel {
    pub(crate) fn new(thread: DeviceThread<Sdk>, identity: String) -> Self {
        Self {
            thread,
            identity,
            slots: 0,
        }
    }

    async fn position(&self) -> DeviceResult<i32> {
        self.thread
            .call(|sdk| sdk.option_value(OPTION_FILTERWHEEL_POSITION))
            .await
    }
}

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        let identity = self.identity.clone();
        let slots = self
            .thread
            .call(move |sdk| {
                sdk.connect_accessory(&identity, Class::FilterWheel)?;
                let slots = sdk.option_value(OPTION_FILTERWHEEL_SLOT)?;
                if !(1..=MAX_SLOTS).contains(&slots) {
                    return Err(DeviceError::new(
                        ErrorKind::Driver,
                        "ToupTek filter wheel reports no positions",
                    ));
                }
                // The wheel is set up with its own slot count, then finds its home.
                sdk.option(OPTION_FILTERWHEEL_SLOT, slots)?;
                sdk.option(OPTION_FILTERWHEEL_POSITION, -1)?;
                Ok(slots)
            })
            .await?;
        self.slots = u16::try_from(slots).unwrap_or_default();
        let deadline = tokio::time::Instant::now() + CALIBRATION_LIMIT;
        while self.position().await? < 0 {
            if tokio::time::Instant::now() >= deadline {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "ToupTek filter wheel did not finish its calibration",
                ));
            }
            tokio::time::sleep(CALIBRATION_POLL).await;
        }
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.thread
            .call(|sdk| {
                sdk.disconnect();
                Ok(())
            })
            .await
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FilterWheelCaps>> + Send {
        ready(Ok(FilterWheelCaps {
            names: (1..=self.slots).map(|n| format!("Filter {n}")).collect(),
            focus_offsets: Vec::new(),
        }))
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        let slot = u16::try_from(self.position().await?).ok();
        Ok(FilterWheelStatus {
            slot,
            filter_name: slot.map(|slot| format!("Filter {}", u32::from(slot) + 1)),
            moving: slot.is_none(),
        })
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        if slot >= self.slots {
            return Err(DeviceError::invalid("no such filter wheel position"));
        }
        self.thread
            .call(move |sdk| {
                sdk.option(
                    OPTION_FILTERWHEEL_POSITION,
                    EITHER_DIRECTION | i32::from(slot),
                )
            })
            .await
    }
}

/// A focuser on its own SDK handle.
pub(crate) struct Focuser {
    thread: DeviceThread<Sdk>,
    identity: String,
    max_step: i32,
}

impl Focuser {
    pub(crate) fn new(thread: DeviceThread<Sdk>, identity: String) -> Self {
        Self {
            thread,
            identity,
            max_step: 0,
        }
    }
}

impl FocuserDriver for Focuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        let identity = self.identity.clone();
        self.max_step = self
            .thread
            .call(move |sdk| {
                sdk.connect_accessory(&identity, Class::Focuser)?;
                let max = sdk.aaf(AAF_GETMAXSTEP, 0)?;
                if max <= 0 {
                    return Err(DeviceError::new(
                        ErrorKind::Driver,
                        "ToupTek focuser reports no travel",
                    ));
                }
                Ok(max)
            })
            .await?;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.thread
            .call(|sdk| {
                sdk.disconnect();
                Ok(())
            })
            .await
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FocuserCaps>> + Send {
        ready(Ok(FocuserCaps {
            absolute: true,
            max_step: self.max_step,
            max_increment: self.max_step,
            step_size_um: None,
            has_temperature: true,
            can_temperature_compensate: false,
        }))
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        self.thread
            .call(|sdk| {
                Ok(FocuserStatus {
                    position: sdk.aaf(AAF_GETPOSITION, 0)?,
                    moving: sdk.aaf(AAF_ISMOVING, 0)? != 0,
                    // Tenths of a degree; a focuser without a sensor refuses.
                    temperature_c: sdk.aaf(AAF_GETTEMP, 0).ok().map(|t| f64::from(t) / 10.0),
                    temperature_compensation: false,
                })
            })
            .await
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        if !(0..=self.max_step).contains(&position) {
            return Err(DeviceError::invalid("focuser position out of range"));
        }
        self.thread
            .call(move |sdk| sdk.aaf(AAF_SETPOSITION, position).map(drop))
            .await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.thread.call(|sdk| sdk.aaf(AAF_HALT, 0).map(drop)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::fake;

    fn thread() -> DeviceThread<Sdk> {
        DeviceThread::spawn("touptek-fake", || Ok(fake::sdk())).unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn the_wheel_calibrates_on_connect_and_moves() {
        let mut wheel = Wheel::new(thread(), "00".into());
        wheel.connect().await.unwrap();
        assert_eq!(wheel.capabilities().await.unwrap().names.len(), 5);
        wheel.set_slot(3).await.unwrap();
        assert!(wheel.status().await.unwrap().moving);
        assert!(wheel.status().await.unwrap().moving);
        let done = wheel.status().await.unwrap();
        assert_eq!((done.slot, done.moving), (Some(3), false));
        assert_eq!(done.filter_name.as_deref(), Some("Filter 4"));
        assert!(wheel.set_slot(5).await.is_err());
    }

    #[tokio::test]
    async fn the_focuser_moves_halts_and_reads_its_temperature() {
        let mut focuser = Focuser::new(thread(), "00".into());
        focuser.connect().await.unwrap();
        assert_eq!(focuser.capabilities().await.unwrap().max_step, 30_000);
        focuser.move_to(350).await.unwrap();
        let status = focuser.status().await.unwrap();
        assert!(status.moving);
        assert_eq!(status.temperature_c, Some(21.5));
        focuser.halt().await.unwrap();
        assert!(!focuser.status().await.unwrap().moving);
        assert!(focuser.move_to(-1).await.is_err());
    }
}
