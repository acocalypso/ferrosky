// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Driver calls as values, for drivers that run in another process.
//!
//! The process that runs the driver opens it with [`ActorCtx::keep_driver`] and answers
//! [`DriverCall`]s with [`RemoteDriver::call`]. The daemon's actor owns a driver that turns
//! each method into a [`DriverCall`]. Cameras, filter wheels and focusers are supported.
//!
//! [`ActorCtx::keep_driver`]: crate::ActorCtx::keep_driver

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::frame::{FramePool, RawFrame};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::properties::DeviceProperty;
use crate::state::{
    CameraCaps, CameraStatus, FilterWheelCaps, FilterWheelStatus, FocuserCaps, FocuserStatus,
};
use crate::traits::camera::{CameraDriver, ExposureRequest, StreamRequest};
use crate::traits::filterwheel::FilterWheelDriver;
use crate::traits::focuser::FocuserDriver;
use crate::traits::mount::GuideDirection;

/// One call of a driver method. The variants are named after the methods of the driver traits.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[allow(missing_docs, reason = "the driver traits document the methods")]
pub enum DriverCall {
    Connect,
    Disconnect,
    Capabilities,
    Status,
    Properties,
    SetProperties(serde_json::Map<String, serde_json::Value>),
    // Camera.
    StartExposure(ExposureRequest),
    ImageReady,
    Download,
    AbortExposure,
    StartStream(StreamRequest),
    NextStreamFrame,
    StreamLost,
    StopStream,
    SetGain(i32),
    SetOffset(i32),
    SetBinning(u8),
    SetReadoutMode(u32),
    SetUsbLimit(i32),
    SetDewHeater(bool),
    SetCooler(bool),
    SetTargetTemperature(f64),
    PulseGuide(GuideDirection, Duration),
    // Filter wheel.
    SetSlot(u16),
    CancelMove,
    // Focuser.
    MoveTo(i32),
    Halt,
    SetTemperatureCompensation(bool),
}

/// The result of a [`DriverCall`]. `F` is a frame, or what stands for it between processes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DriverReply<F> {
    /// The method returns nothing.
    Done,
    /// `image_ready`.
    Ready(bool),
    /// `stream_lost`.
    Lost(u64),
    /// `properties`.
    Properties(Vec<DeviceProperty>),
    /// `capabilities` of a camera.
    CameraCaps(Box<CameraCaps>),
    /// `status` of a camera.
    CameraStatus(Box<CameraStatus>),
    /// `capabilities` of a filter wheel.
    FilterWheelCaps(FilterWheelCaps),
    /// `status` of a filter wheel.
    FilterWheelStatus(FilterWheelStatus),
    /// `capabilities` of a focuser.
    FocuserCaps(FocuserCaps),
    /// `status` of a focuser.
    FocuserStatus(FocuserStatus),
    /// `download` and `next_stream_frame`.
    Frame(F),
}

impl<F> DriverReply<F> {
    /// Replace the frame, if this is one.
    pub fn try_map_frame<G>(
        self,
        map: impl FnOnce(F) -> DeviceResult<G>,
    ) -> DeviceResult<DriverReply<G>> {
        Ok(match self {
            Self::Frame(frame) => DriverReply::Frame(map(frame)?),
            Self::Done => DriverReply::Done,
            Self::Ready(ready) => DriverReply::Ready(ready),
            Self::Lost(lost) => DriverReply::Lost(lost),
            Self::Properties(list) => DriverReply::Properties(list),
            Self::CameraCaps(caps) => DriverReply::CameraCaps(caps),
            Self::CameraStatus(status) => DriverReply::CameraStatus(status),
            Self::FilterWheelCaps(caps) => DriverReply::FilterWheelCaps(caps),
            Self::FilterWheelStatus(status) => DriverReply::FilterWheelStatus(status),
            Self::FocuserCaps(caps) => DriverReply::FocuserCaps(caps),
            Self::FocuserStatus(status) => DriverReply::FocuserStatus(status),
        })
    }
}

/// A driver of any kind that is called with values.
pub trait RemoteDriver: Send {
    /// Call the method; frames are allocated from `pool`. As with the driver itself, dropping the
    /// future gives the call up.
    fn call<'a>(
        &'a mut self,
        call: DriverCall,
        pool: &'a FramePool,
    ) -> BoxFuture<'a, DeviceResult<DriverReply<RawFrame>>>;
}

/// Where a provider leaves its driver, see [`ActorCtx::keep_driver`](crate::ActorCtx::keep_driver).
#[derive(Clone, Default)]
pub struct DriverSlot(Arc<Mutex<Option<Box<dyn RemoteDriver>>>>);

impl DriverSlot {
    pub(crate) fn fill(&self, driver: impl RemoteDriver + 'static) {
        *self.0.lock() = Some(Box::new(driver));
    }

    /// The driver, once. `None` when the provider opened a kind that cannot be called remotely.
    #[must_use]
    pub fn take(&self) -> Option<Box<dyn RemoteDriver>> {
        self.0.lock().take()
    }
}

fn unknown<T>() -> DeviceResult<T> {
    Err(DeviceError::not_supported("this call of the device"))
}

pub(crate) struct RemoteCamera<D>(pub D);

impl<D: CameraDriver> RemoteDriver for RemoteCamera<D> {
    fn call<'a>(
        &'a mut self,
        call: DriverCall,
        pool: &'a FramePool,
    ) -> BoxFuture<'a, DeviceResult<DriverReply<RawFrame>>> {
        use DriverCall as C;
        let driver = &mut self.0;
        Box::pin(async move {
            match call {
                C::Connect => driver.connect().await?,
                C::Disconnect => driver.disconnect().await?,
                C::Capabilities => {
                    let caps = driver.capabilities().await?;
                    return Ok(DriverReply::CameraCaps(Box::new(caps)));
                }
                C::Status => {
                    let status = driver.status().await?;
                    return Ok(DriverReply::CameraStatus(Box::new(status)));
                }
                C::Properties => return driver.properties().await.map(DriverReply::Properties),
                C::SetProperties(values) => driver.set_properties(values).await?,
                C::StartExposure(request) => driver.start_exposure(&request).await?,
                C::ImageReady => return driver.image_ready().await.map(DriverReply::Ready),
                C::Download => return driver.download(pool).await.map(DriverReply::Frame),
                C::AbortExposure => driver.abort_exposure().await?,
                C::StartStream(request) => driver.start_stream(&request).await?,
                C::NextStreamFrame => {
                    return driver.next_stream_frame(pool).await.map(DriverReply::Frame);
                }
                C::StreamLost => return driver.stream_lost().await.map(DriverReply::Lost),
                C::StopStream => driver.stop_stream().await?,
                C::SetGain(gain) => driver.set_gain(gain).await?,
                C::SetOffset(offset) => driver.set_offset(offset).await?,
                C::SetBinning(bin) => driver.set_binning(bin).await?,
                C::SetReadoutMode(mode) => driver.set_readout_mode(mode).await?,
                C::SetUsbLimit(limit) => driver.set_usb_limit(limit).await?,
                C::SetDewHeater(on) => driver.set_dew_heater(on).await?,
                C::SetCooler(on) => driver.set_cooler(on).await?,
                C::SetTargetTemperature(celsius) => driver.set_target_temperature(celsius).await?,
                C::PulseGuide(direction, duration) => {
                    driver.pulse_guide(direction, duration).await?;
                }
                _ => return unknown(),
            }
            Ok(DriverReply::Done)
        })
    }
}

pub(crate) struct RemoteFilterWheel<D>(pub D);

impl<D: FilterWheelDriver> RemoteDriver for RemoteFilterWheel<D> {
    fn call<'a>(
        &'a mut self,
        call: DriverCall,
        _pool: &'a FramePool,
    ) -> BoxFuture<'a, DeviceResult<DriverReply<RawFrame>>> {
        use DriverCall as C;
        let driver = &mut self.0;
        Box::pin(async move {
            match call {
                C::Connect => driver.connect().await?,
                C::Disconnect => driver.disconnect().await?,
                C::Capabilities => {
                    return driver
                        .capabilities()
                        .await
                        .map(DriverReply::FilterWheelCaps);
                }
                C::Status => return driver.status().await.map(DriverReply::FilterWheelStatus),
                C::Properties => return driver.properties().await.map(DriverReply::Properties),
                C::SetProperties(values) => driver.set_properties(values).await?,
                C::SetSlot(slot) => driver.set_slot(slot).await?,
                C::CancelMove => driver.cancel_move().await?,
                _ => return unknown(),
            }
            Ok(DriverReply::Done)
        })
    }
}

pub(crate) struct RemoteFocuser<D>(pub D);

impl<D: FocuserDriver> RemoteDriver for RemoteFocuser<D> {
    fn call<'a>(
        &'a mut self,
        call: DriverCall,
        _pool: &'a FramePool,
    ) -> BoxFuture<'a, DeviceResult<DriverReply<RawFrame>>> {
        use DriverCall as C;
        let driver = &mut self.0;
        Box::pin(async move {
            match call {
                C::Connect => driver.connect().await?,
                C::Disconnect => driver.disconnect().await?,
                C::Capabilities => {
                    return driver.capabilities().await.map(DriverReply::FocuserCaps);
                }
                C::Status => return driver.status().await.map(DriverReply::FocuserStatus),
                C::Properties => return driver.properties().await.map(DriverReply::Properties),
                C::SetProperties(values) => driver.set_properties(values).await?,
                C::MoveTo(position) => driver.move_to(position).await?,
                C::Halt => driver.halt().await?,
                C::SetTemperatureCompensation(on) => {
                    driver.set_temperature_compensation(on).await?;
                }
                _ => return unknown(),
            }
            Ok(DriverReply::Done)
        })
    }
}
