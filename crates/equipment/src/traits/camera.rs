// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera driver trait (also used for the guide camera slot).

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

use super::mount::GuideDirection;
use crate::properties::DeviceProperty;
use crate::state::{CameraCaps, CameraStatus};

/// Pixel sub-frame in binned pixels.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubFrame {
    /// Left.
    pub x: u32,
    /// Top.
    pub y: u32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// One exposure.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExposureRequest {
    /// Integration time.
    pub duration: Duration,
    /// Open the shutter (`false` = dark/bias).
    pub light: bool,
    /// Sub-frame, `None` = full frame.
    pub subframe: Option<SubFrame>,
}

impl ExposureRequest {
    /// The same exposure, with a dark or bias frame no shorter than the camera can expose.
    ///
    /// The actor lets those frames pass below the minimum; a driver whose camera refuses them
    /// asks for its shortest exposure instead. A light frame keeps its duration.
    #[must_use]
    pub fn at_least(mut self, exposure_min_s: f64) -> Self {
        if !self.light
            && let Ok(shortest) = Duration::try_from_secs_f64(exposure_min_s)
        {
            self.duration = self.duration.max(shortest);
        }
        self
    }

    /// Light frame, full sensor.
    #[must_use]
    pub fn light(duration: Duration) -> Self {
        Self {
            duration,
            light: true,
            subframe: None,
        }
    }
}

/// A stream of frames, one exposure right after the other.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamRequest {
    /// Integration time of a frame.
    pub duration: Duration,
    /// Part of the sensor in binned pixels, `None` = full frame.
    pub subframe: Option<SubFrame>,
    /// Gain; `None` leaves it unchanged.
    pub gain: Option<i32>,
    /// Offset; `None` leaves it unchanged.
    pub offset: Option<i32>,
    /// USB limit; `None` leaves it unchanged.
    pub usb_limit: Option<i32>,
    /// Binning; `None` leaves it unchanged.
    pub binning: Option<u8>,
}

/// Where a stream puts its frames. The camera never waits for the receiver, because it could not be
/// stopped meanwhile: a frame without room is lost and counted.
#[derive(Clone, Debug)]
pub struct FrameSink {
    frames: mpsc::Sender<RawFrame>,
    lost: Arc<AtomicU64>,
    lost_in_sdk: Arc<AtomicU64>,
}

impl From<mpsc::Sender<RawFrame>> for FrameSink {
    fn from(frames: mpsc::Sender<RawFrame>) -> Self {
        Self {
            frames,
            lost: Arc::default(),
            lost_in_sdk: Arc::default(),
        }
    }
}

impl FrameSink {
    /// The number of lost frames, which grows while the stream runs.
    #[must_use]
    pub fn lost(&self) -> Arc<AtomicU64> {
        self.lost.clone()
    }

    /// Add the frames the SDK has lost, given as its total since the start of the stream.
    pub(crate) fn lost_in_sdk(&self, total: u64) {
        let before = self.lost_in_sdk.fetch_max(total, Ordering::Relaxed);
        self.lost
            .fetch_add(total.saturating_sub(before), Ordering::Relaxed);
    }

    /// Pass a frame on; `false` when nobody wants frames any more.
    pub(crate) fn hand_over(&self, frame: RawFrame) -> bool {
        match self.frames.try_send(frame) {
            Ok(()) => true,
            Err(mpsc::error::TrySendError::Full(_)) => {
                let lost = self.lost.fetch_add(1, Ordering::Relaxed) + 1;
                if lost.is_power_of_two() {
                    tracing::warn!(lost, "the receiver of a camera stream is too slow");
                }
                true
            }
            Err(mpsc::error::TrySendError::Closed(_)) => false,
        }
    }
}

/// How the images of a camera are treated, whatever its driver says.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageRules {
    /// How long an image may take after the exposure; `None` is the time of the actor.
    pub patience: Option<Duration>,
    /// Colour pattern of the images; `None` is the one of the driver.
    pub sensor_type: Option<SensorType>,
}

/// Merge-style camera configuration; `None` leaves a value unchanged. Applied in field order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CameraConfig {
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Binning.
    pub binning: Option<u8>,
    /// Readout mode index.
    pub readout_mode: Option<u32>,
    /// USB limit.
    pub usb_limit: Option<i32>,
    /// Dew heater.
    pub dew_heater_on: Option<bool>,
    /// Cooler.
    pub cooler_on: Option<bool>,
    /// Treatment of the images. It replaces the earlier rules as a whole.
    pub image_rules: Option<ImageRules>,
}

/// Driver of a camera. Required: connect/disconnect, capabilities, status and the exposure
/// triple. Everything else defaults to `NotSupported`.
pub trait CameraDriver: Send + 'static {
    /// Open the device.
    fn connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Close the device.
    fn disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Static capabilities (read once after connect).
    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<CameraCaps>> + Send;
    /// Current readings (the actor owns `state` while exposing, `exposure`, `temperature_ramp`).
    fn status(&mut self) -> impl Future<Output = DeviceResult<CameraStatus>> + Send;

    /// Begin integrating.
    fn start_exposure(
        &mut self,
        req: &ExposureRequest,
    ) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Whether the exposure has finished and a frame can be downloaded.
    fn image_ready(&mut self) -> impl Future<Output = DeviceResult<bool>> + Send;
    /// Read the frame out; allocate pixels from `pool`.
    fn download(&mut self, pool: &FramePool)
    -> impl Future<Output = DeviceResult<RawFrame>> + Send;
    /// Abort a running exposure (discarding it).
    fn abort_exposure(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;

    /// Start the video mode. Gain and binning are already set. A driver without video mode keeps
    /// this default; the actor then repeats single exposures.
    fn start_stream(
        &mut self,
        _req: &StreamRequest,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("video mode")) }
    }
    /// Wait for the next frame of the video mode; allocate pixels from `pool`. The future can be
    /// dropped before it is ready, and the next call goes on with the stream.
    fn next_stream_frame(
        &mut self,
        _pool: &FramePool,
    ) -> impl Future<Output = DeviceResult<RawFrame>> + Send {
        async { Err(DeviceError::not_supported("video mode")) }
    }
    /// Frames the SDK has lost since [`start_stream`](Self::start_stream); 0 when it does not
    /// report that.
    fn stream_lost(&mut self) -> impl Future<Output = DeviceResult<u64>> + Send {
        async { Ok(0) }
    }
    /// End the video mode.
    fn stop_stream(&mut self) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Ok(()) }
    }

    /// Set gain.
    fn set_gain(&mut self, _gain: i32) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("gain")) }
    }
    /// Set offset.
    fn set_offset(&mut self, _offset: i32) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("offset")) }
    }
    /// Set binning (square).
    fn set_binning(&mut self, bin: u8) -> impl Future<Output = DeviceResult<()>> + Send {
        async move {
            // A camera without binning always reads out unbinned.
            if bin == 1 {
                return Ok(());
            }
            Err(DeviceError::not_supported("binning"))
        }
    }
    /// Set readout mode.
    fn set_readout_mode(&mut self, _mode: u32) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("readout mode")) }
    }
    /// Set USB limit.
    fn set_usb_limit(&mut self, _limit: i32) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("USB limit")) }
    }
    /// Switch the dew heater.
    fn set_dew_heater(&mut self, _on: bool) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("dew heater")) }
    }
    /// Switch the cooler.
    fn set_cooler(&mut self, _on: bool) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("cooler")) }
    }
    /// Set the cooler set point.
    fn set_target_temperature(
        &mut self,
        _celsius: f64,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("cooling")) }
    }
    /// ST4 pulse guide; returns when the pulse has finished.
    fn pulse_guide(
        &mut self,
        _direction: GuideDirection,
        _duration: Duration,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("pulse guiding")) }
    }

    /// Driver-specific properties.
    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        async { Ok(Vec::new()) }
    }
    /// Write driver-specific properties.
    fn set_properties(
        &mut self,
        _values: serde_json::Map<String, serde_json::Value>,
    ) -> impl Future<Output = DeviceResult<()>> + Send {
        async { Err(DeviceError::not_supported("properties")) }
    }
}

crate::traits::common_driver!(CameraDriver, CameraWrap, CameraCaps, CameraStatus);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn losses_in_the_sdk_are_totals_and_are_counted_once() {
        let (frames, _received) = mpsc::channel(1);
        let sink = FrameSink::from(frames);
        let lost = sink.lost();
        for total in [2, 2, 5] {
            sink.lost_in_sdk(total);
        }
        assert_eq!(lost.load(Ordering::Relaxed), 5);
    }
}
