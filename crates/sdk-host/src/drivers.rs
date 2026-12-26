// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Drivers of the daemon that pass every call on to a helper.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_equipment::remote::{DriverCall, DriverReply};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceDescriptor, DeviceProperty, ExposureRequest,
    FilterWheelCaps, FilterWheelDriver, FilterWheelStatus, FocuserCaps, FocuserDriver,
    FocuserStatus, GuideDirection, StreamRequest, VideoFrames,
};
use ferrosky_framering::{Reader, unlink};
use jiff::{SignedDuration, Timestamp};
use parking_lot::Mutex;

use crate::host::Limits;
use crate::link::{Lease, mismatch};
use crate::wire::{Answer, Ask, FrameRef};

type Properties = serde_json::Map<String, serde_json::Value>;

/// One device that is open in a helper.
pub(crate) struct RemoteDevice {
    lease: Lease,
    number: u32,
    limits: Limits,
    /// Time of the running or last exposure in milliseconds.
    exposure_ms: AtomicU64,
}

impl RemoteDevice {
    pub(crate) async fn open(
        lease: Lease,
        descriptor: DeviceDescriptor,
        limits: Limits,
    ) -> DeviceResult<Self> {
        let number = lease.add_device();
        // From here on its drop closes the device.
        let device = Self {
            lease,
            number,
            limits,
            exposure_ms: AtomicU64::new(0),
        };
        let open = Ask::Open {
            device: number,
            descriptor: Box::new(descriptor),
        };
        match device.lease.ask(open, "the open", limits.slow).await? {
            Answer::Done => Ok(device),
            _ => Err(mismatch()),
        }
    }

    /// Send a call at once; the future only waits for the answer.
    fn start(
        &self,
        call: DriverCall,
    ) -> impl Future<Output = DeviceResult<Answer>> + Send + 'static + use<> {
        if let DriverCall::StartExposure(ExposureRequest { duration, .. })
        | DriverCall::StartStream(StreamRequest { duration, .. }) = &call
        {
            let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
            self.exposure_ms.store(millis, Ordering::Relaxed);
        }
        let limit = self.limit(&call);
        let name = format!("{call:?}");
        let name = name.split(['(', ' ']).next().unwrap_or_default();
        let ask = Ask::Call {
            device: self.number,
            call,
        };
        self.lease.ask(ask, name, limit)
    }

    /// How long the vendor library may take for a call.
    fn limit(&self, call: &DriverCall) -> Duration {
        use DriverCall as C;
        let Limits { quick, slow, .. } = self.limits;
        let exposure = Duration::from_millis(self.exposure_ms.load(Ordering::Relaxed));
        match call {
            C::Capabilities
            | C::Status
            | C::Properties
            | C::SetProperties(_)
            | C::StreamLost
            | C::SetGain(_)
            | C::SetOffset(_)
            | C::SetBinning(_)
            | C::SetReadoutMode(_)
            | C::SetUsbLimit(_)
            | C::SetDewHeater(_)
            | C::SetCooler(_)
            | C::SetTargetTemperature(_)
            | C::SetTemperatureCompensation(_) => quick,
            C::PulseGuide(_, duration) => quick.saturating_add(*duration),
            C::NextStreamFrame => quick.saturating_add(exposure.saturating_mul(2)),
            // Some cameras take a dark frame of the same length after the exposure.
            C::StartExposure(_) | C::ImageReady | C::Download => {
                slow.saturating_add(exposure.saturating_mul(2))
            }
            C::Connect
            | C::Disconnect
            | C::AbortExposure
            | C::StartStream(_)
            | C::StopStream
            | C::SetSlot(_)
            | C::CancelMove
            | C::MoveTo(_)
            | C::Halt => slow,
        }
    }

    async fn call(&self, call: DriverCall) -> DeviceResult<DriverReply<FrameRef>> {
        match self.start(call).await? {
            Answer::Driver(reply) => Ok(reply),
            _ => Err(mismatch()),
        }
    }

    async fn run(&self, call: DriverCall) -> DeviceResult<()> {
        match self.call(call).await? {
            DriverReply::Done => Ok(()),
            _ => Err(mismatch()),
        }
    }
}

impl Drop for RemoteDevice {
    fn drop(&mut self) {
        self.lease.remove_device(self.number);
    }
}

/// Call the helper and take the value out of the expected reply.
macro_rules! read {
    ($device:expr, $call:ident => $reply:ident) => {
        match $device.call(DriverCall::$call).await? {
            DriverReply::$reply(value) => Ok(value),
            _ => Err(mismatch()),
        }
    };
}

/// The shared memory of one camera.
#[derive(Clone, Default)]
struct FrameIn(Arc<Mutex<Option<(String, Reader)>>>);

impl FrameIn {
    /// Copy the frame into a buffer of `pool`, beside the async workers because it can be large.
    async fn take(
        self,
        frame: FrameRef,
        pool: FramePool,
        clock: Arc<dyn Clock>,
    ) -> DeviceResult<RawFrame> {
        tokio::task::spawn_blocking(move || self.copy(frame, &pool, &*clock))
            .await
            .map_err(|error| DeviceError::new(ErrorKind::Internal, error.to_string()))?
    }

    fn copy(&self, frame: FrameRef, pool: &FramePool, clock: &dyn Clock) -> DeviceResult<RawFrame> {
        let mut open = self.0.lock();
        let reader = match &mut *open {
            Some((name, reader)) if *name == frame.region => reader,
            _ => {
                // Give the old memory back first.
                *open = None;
                let reader = Reader::open(&frame.region)?.from_newest();
                unlink(&frame.region);
                &mut open.insert((frame.region, reader)).1
            }
        };
        let (info, pixels) = reader
            .read_newest_with(|len| Pooled(pool.acquire(len)))
            .filter(|(info, _)| {
                (info.seq, info.width, info.height) == (frame.seq, frame.width, frame.height)
            })
            .ok_or_else(|| {
                DeviceError::new(ErrorKind::Driver, "the frame of the camera was lost")
            })?;
        debug_assert_eq!(info.bit_depth, frame.bit_depth);
        Ok(RawFrame {
            width: frame.width,
            height: frame.height,
            bit_depth: frame.bit_depth,
            pixels: pixels.0.freeze(),
            sensor_type: frame.sensor_type,
            bayer_offset: frame.bayer_offset,
            exposure_start: corrected(frame.exposure_start, clock),
            exposure_duration: frame.exposure_duration,
        })
    }

    fn close(&self) {
        *self.0.lock() = None;
    }
}

struct Pooled(ferrosky_core::frame::PixelsMut);

impl AsMut<[u16]> for Pooled {
    fn as_mut(&mut self) -> &mut [u16] {
        self.0.as_mut_slice()
    }
}

/// The helper uses the clock of the system; the daemon's can be corrected by a time sync.
fn corrected(time: Timestamp, clock: &dyn Clock) -> Timestamp {
    let offset = clock.now().duration_since(Timestamp::now());
    if offset.abs() < SignedDuration::from_millis(1) {
        return time;
    }
    time.checked_add(offset).unwrap_or(time)
}

/// A camera in a helper.
pub(crate) struct RemoteCamera {
    device: RemoteDevice,
    clock: Arc<dyn Clock>,
    frames: FrameIn,
    video: VideoFrames,
}

impl RemoteCamera {
    pub(crate) fn new(device: RemoteDevice, clock: Arc<dyn Clock>) -> Self {
        Self {
            device,
            clock,
            frames: FrameIn::default(),
            video: VideoFrames::default(),
        }
    }
}

impl CameraDriver for RemoteCamera {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.run(DriverCall::Connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.frames.close();
        self.device.run(DriverCall::Disconnect).await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        read!(self.device, Capabilities => CameraCaps).map(|caps| *caps)
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        read!(self.device, Status => CameraStatus).map(|status| *status)
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        self.device.run(DriverCall::StartExposure(*request)).await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        read!(self.device, ImageReady => Ready)
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let frame = read!(self.device, Download => Frame)?;
        let (pool, clock) = (pool.clone(), self.clock.clone());
        self.frames.clone().take(frame, pool, clock).await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.device.run(DriverCall::AbortExposure).await
    }

    async fn start_stream(&mut self, request: &StreamRequest) -> DeviceResult<()> {
        self.device.run(DriverCall::StartStream(*request)).await
    }

    async fn next_stream_frame(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let (device, frames, clock) = (&self.device, &self.frames, &self.clock);
        self.video
            .next(|| {
                let answer = device.start(DriverCall::NextStreamFrame);
                let (frames, pool, clock) = (frames.clone(), pool.clone(), clock.clone());
                async move {
                    match answer.await? {
                        Answer::Driver(DriverReply::Frame(frame)) => {
                            frames.take(frame, pool, clock).await.map(Some)
                        }
                        // Another call came between; ask again.
                        Answer::Superseded => Ok(None),
                        _ => Err(mismatch()),
                    }
                }
            })
            .await
    }

    async fn stream_lost(&mut self) -> DeviceResult<u64> {
        read!(self.device, StreamLost => Lost)
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.device.run(DriverCall::StopStream).await
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.device.run(DriverCall::SetGain(gain)).await
    }

    async fn set_offset(&mut self, offset: i32) -> DeviceResult<()> {
        self.device.run(DriverCall::SetOffset(offset)).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.device.run(DriverCall::SetBinning(bin)).await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.device.run(DriverCall::SetReadoutMode(mode)).await
    }

    async fn set_usb_limit(&mut self, limit: i32) -> DeviceResult<()> {
        self.device.run(DriverCall::SetUsbLimit(limit)).await
    }

    async fn set_dew_heater(&mut self, on: bool) -> DeviceResult<()> {
        self.device.run(DriverCall::SetDewHeater(on)).await
    }

    async fn set_cooler(&mut self, on: bool) -> DeviceResult<()> {
        self.device.run(DriverCall::SetCooler(on)).await
    }

    async fn set_target_temperature(&mut self, celsius: f64) -> DeviceResult<()> {
        self.device
            .run(DriverCall::SetTargetTemperature(celsius))
            .await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        self.device
            .run(DriverCall::PulseGuide(direction, duration))
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        read!(self.device, Properties => Properties)
    }

    async fn set_properties(&mut self, values: Properties) -> DeviceResult<()> {
        self.device.run(DriverCall::SetProperties(values)).await
    }
}

/// A filter wheel in a helper.
pub(crate) struct RemoteFilterWheel(pub RemoteDevice);

impl FilterWheelDriver for RemoteFilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.run(DriverCall::Connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.run(DriverCall::Disconnect).await
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        read!(self.0, Capabilities => FilterWheelCaps)
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        read!(self.0, Status => FilterWheelStatus)
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.0.run(DriverCall::SetSlot(slot)).await
    }

    async fn cancel_move(&mut self) -> DeviceResult<()> {
        self.0.run(DriverCall::CancelMove).await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        read!(self.0, Properties => Properties)
    }

    async fn set_properties(&mut self, values: Properties) -> DeviceResult<()> {
        self.0.run(DriverCall::SetProperties(values)).await
    }
}

/// A focuser in a helper.
pub(crate) struct RemoteFocuser(pub RemoteDevice);

impl FocuserDriver for RemoteFocuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.run(DriverCall::Connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.run(DriverCall::Disconnect).await
    }

    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        read!(self.0, Capabilities => FocuserCaps)
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        read!(self.0, Status => FocuserStatus)
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        self.0.run(DriverCall::MoveTo(position)).await
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        self.0.run(DriverCall::Halt).await
    }

    async fn set_temperature_compensation(&mut self, enabled: bool) -> DeviceResult<()> {
        self.0
            .run(DriverCall::SetTemperatureCompensation(enabled))
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        read!(self.0, Properties => Properties)
    }

    async fn set_properties(&mut self, values: Properties) -> DeviceResult<()> {
        self.0.run(DriverCall::SetProperties(values)).await
    }
}
