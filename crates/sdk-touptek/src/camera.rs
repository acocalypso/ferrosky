// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyCamera/ToupTekAlikeCamera.cs

//! Worker-owned software-trigger and pooled frame lifecycle.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::clock::Clock;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, PixelsMut, RawFrame};
use ferrosky_equipment::{
    CameraCaps, CameraDriver, CameraStatus, DeviceThread, ExposureRequest, StreamRequest,
    VideoFrames,
};
use jiff::Timestamp;

use crate::ToupTekFamily;
use crate::native::{Format, Sdk, Setting};

const READOUT_GRACE: Duration = Duration::from_secs(10);
/// The nap between two polls of the video mode while no frame is ready.
const VIDEO_POLL: Duration = Duration::from_millis(1);

pub(crate) struct Driver {
    thread: DeviceThread<Worker>,
    video: VideoFrames,
}

impl Driver {
    async fn change(&self, setting: Setting) -> DeviceResult<()> {
        self.thread
            .call(move |worker| worker.sdk.change(setting))
            .await
    }

    pub(crate) async fn new(
        library: PathBuf,
        family: ToupTekFamily,
        identity: String,
        clock: Arc<dyn Clock>,
        pool: FramePool,
    ) -> DeviceResult<Self> {
        let worker = DeviceThread::spawn(family.backend(), move || {
            Ok(Worker {
                sdk: Sdk::load(&library, family)?,
                identity,
                clock,
                pool,
                pending: None,
                video: None,
                power: None,
            })
        })?;
        worker.call(|_| Ok(())).await?;
        Ok(Self {
            thread: worker,
            video: VideoFrames::default(),
        })
    }
}

struct Worker {
    sdk: Sdk,
    identity: String,
    clock: Arc<dyn Clock>,
    pool: FramePool,
    pending: Option<Exposure>,
    video: Option<Video>,
    power: Option<(Instant, Option<f64>)>,
}

struct Video {
    format: Format,
    /// Kept while the SDK has no frame for it yet.
    pixels: Option<PixelsMut>,
    duration: Duration,
    /// Sequence number of the last frame, and the numbers skipped so far.
    sequence: Option<u32>,
    lost: u64,
}

struct Exposure {
    format: Format,
    pixels: PixelsMut,
    duration: Duration,
    timestamp: Timestamp,
    started: Instant,
    ready: bool,
}

impl Worker {
    fn connect(&mut self) -> DeviceResult<()> {
        self.power = None;
        self.sdk.connect(&self.identity)
    }

    fn capabilities(&self) -> DeviceResult<CameraCaps> {
        let format = self.sdk.format()?;
        Ok(CameraCaps {
            width: format.width,
            height: format.height,
            bit_depth: format.bit_depth,
            sensor_type: format.sensor,
            pixel_size_um: format.pixel_size_um,
            readout_modes: if self.sdk.readout().is_ok() {
                format.readout_modes()
            } else {
                Vec::new()
            },
            exposure_min_s: Duration::from_micros(u64::from(format.min_us)).as_secs_f64(),
            exposure_max_s: Duration::from_micros(u64::from(format.max_us)).as_secs_f64(),
            ..self.sdk.controls()?
        })
    }

    fn begin(&mut self, request: ExposureRequest) -> DeviceResult<()> {
        if self.pending.is_some() || self.video.is_some() {
            return Err(DeviceError::busy(
                "previous ToupTek exposure has not been downloaded",
            ));
        }
        if request.subframe.is_some() {
            return Err(DeviceError::not_supported("ToupTek camera subframes"));
        }
        let format = self.sdk.format()?;
        let shortest = Duration::from_micros(u64::from(format.min_us)).as_secs_f64();
        let duration = request.at_least(shortest).duration;
        let exposure_us = exposure_time(duration, format.min_us, format.max_us)?;
        let pixels = self.pool.acquire(format.pixels);
        if let Err(error) = self.sdk.begin(exposure_us) {
            let _ = self.sdk.cancel();
            return Err(error);
        }
        self.pending = Some(Exposure {
            format,
            pixels,
            duration: Duration::from_micros(u64::from(exposure_us)),
            timestamp: self.clock.now(),
            started: Instant::now(),
            ready: false,
        });
        Ok(())
    }

    fn image_ready(&mut self) -> DeviceResult<bool> {
        let Some(exposure) = &mut self.pending else {
            return Ok(false);
        };
        if exposure.ready {
            return Ok(true);
        }
        match self.sdk.pull(exposure.pixels.as_mut_slice()) {
            Ok(Some(_)) => {
                exposure.ready = true;
                return Ok(true);
            }
            Ok(None) if exposure.started.elapsed() < exposure.duration + READOUT_GRACE => {
                return Ok(false);
            }
            Ok(None) => {}
            Err(error) => {
                let _ = self.abort();
                return Err(error);
            }
        }
        let _ = self.abort();
        Err(DeviceError::new(
            ErrorKind::Timeout,
            "ToupTek camera did not deliver the exposure",
        ))
    }

    fn download(&mut self) -> DeviceResult<RawFrame> {
        let exposure = self
            .pending
            .take_if(|pending| pending.ready)
            .ok_or_else(|| DeviceError::busy("ToupTek camera has no completed frame"))?;
        Ok(RawFrame {
            width: exposure.format.width,
            height: exposure.format.height,
            bit_depth: exposure.format.bit_depth,
            pixels: exposure.pixels.freeze(),
            sensor_type: exposure.format.sensor,
            bayer_offset: (0, 0),
            exposure_start: exposure.timestamp,
            exposure_duration: exposure.duration,
        })
    }

    fn start_video(&mut self, request: StreamRequest) -> DeviceResult<()> {
        if self.pending.is_some() || self.video.is_some() {
            return Err(DeviceError::busy("ToupTek camera is exposing"));
        }
        if request.subframe.is_some() {
            return Err(DeviceError::not_supported("ToupTek camera subframes"));
        }
        let format = self.sdk.format()?;
        let exposure_us = exposure_time(request.duration, format.min_us, format.max_us)?;
        self.sdk.begin_video(exposure_us)?;
        self.video = Some(Video {
            format,
            pixels: None,
            duration: Duration::from_micros(u64::from(exposure_us)),
            sequence: None,
            lost: 0,
        });
        Ok(())
    }

    fn poll_video(&mut self) -> DeviceResult<Option<RawFrame>> {
        let video = self
            .video
            .as_mut()
            .ok_or_else(|| DeviceError::new(ErrorKind::Conflict, "no ToupTek stream is running"))?;
        let mut pixels = video
            .pixels
            .take()
            .unwrap_or_else(|| self.pool.acquire(video.format.pixels));
        let Some(crate::native::Pulled { sequence }) = self.sdk.pull(pixels.as_mut_slice())? else {
            video.pixels = Some(pixels);
            // This is the camera's own thread: a short nap keeps the poll from spinning.
            std::thread::sleep(VIDEO_POLL);
            return Ok(None);
        };
        if let Some((last, next)) = video.sequence.zip(sequence) {
            // A gap in the numbers is a frame nobody got.
            video.lost += u64::from(next.saturating_sub(last).saturating_sub(1));
        }
        video.sequence = sequence;
        let now = self.clock.now();
        Ok(Some(RawFrame {
            width: video.format.width,
            height: video.format.height,
            bit_depth: video.format.bit_depth,
            pixels: pixels.freeze(),
            sensor_type: video.format.sensor,
            bayer_offset: (0, 0),
            exposure_start: now.checked_sub(video.duration).unwrap_or(now),
            exposure_duration: video.duration,
        }))
    }

    fn stop_video(&mut self) -> DeviceResult<()> {
        if self.video.take().is_none() {
            return Ok(());
        }
        self.sdk.end_video()
    }

    fn abort(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.sdk.cancel()
    }
}

fn exposure_time(duration: Duration, min: u32, max: u32) -> DeviceResult<u32> {
    u32::try_from(duration.as_micros())
        .ok()
        .filter(|microseconds| (min..=max).contains(microseconds))
        .ok_or_else(|| {
            DeviceError::invalid(format!(
                "ToupTek exposure outside {min}..={max} microseconds"
            ))
        })
}

impl CameraDriver for Driver {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.thread.call(Worker::connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.thread
            .call(|worker| {
                worker.pending = None;
                let _ = worker.stop_video();
                worker.sdk.disconnect();
                Ok(())
            })
            .await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.thread.call(|worker| worker.capabilities()).await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.thread
            .call(|worker| {
                let status = worker.sdk.readings()?;
                if !status.cooler_on {
                    worker.power = None;
                } else if worker
                    .power
                    .is_none_or(|(time, _)| time.elapsed() >= Duration::from_secs(3))
                {
                    worker.power = Some((Instant::now(), worker.sdk.power()));
                }
                Ok(CameraStatus {
                    cooler_power_pct: worker.power.and_then(|(_, value)| value).or(status
                        .target_temperature_c
                        .filter(|_| !status.cooler_on)
                        .map(|_| 0.0)),
                    binning: 1,
                    readout_mode: worker.sdk.readout().ok().flatten(),
                    ..status
                })
            })
            .await
    }

    async fn set_gain(&mut self, value: i32) -> DeviceResult<()> {
        self.change(Setting::Gain(value)).await
    }

    async fn set_offset(&mut self, value: i32) -> DeviceResult<()> {
        self.change(Setting::Offset(value)).await
    }

    async fn set_usb_limit(&mut self, value: i32) -> DeviceResult<()> {
        self.change(Setting::Usb(value)).await
    }

    async fn set_cooler(&mut self, value: bool) -> DeviceResult<()> {
        self.change(Setting::Cooler(value)).await
    }

    async fn set_target_temperature(&mut self, value: f64) -> DeviceResult<()> {
        self.change(Setting::Target(value)).await
    }

    async fn set_dew_heater(&mut self, value: bool) -> DeviceResult<()> {
        self.change(Setting::Dew(value)).await
    }

    async fn set_readout_mode(&mut self, mode: u32) -> DeviceResult<()> {
        self.thread
            .call(move |worker| {
                if worker.pending.is_some() || worker.video.is_some() {
                    return Err(DeviceError::busy("camera acquisition in progress"));
                }
                worker.sdk.set_readout(mode)
            })
            .await
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        let request = *request;
        self.thread.call(move |worker| worker.begin(request)).await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.thread.call(Worker::image_ready).await
    }

    async fn download(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        self.thread.call(Worker::download).await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.thread.call(Worker::abort).await
    }

    async fn start_stream(&mut self, request: &StreamRequest) -> DeviceResult<()> {
        let request = *request;
        self.thread
            .call(move |worker| worker.start_video(request))
            .await
    }

    async fn next_stream_frame(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        let thread = &self.thread;
        self.video.next(|| thread.start(Worker::poll_video)).await
    }

    async fn stream_lost(&mut self) -> DeviceResult<u64> {
        self.thread
            .call(|worker| Ok(worker.video.as_ref().map_or(0, |video| video.lost)))
            .await
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.thread.call(Worker::stop_video).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::fake;
    use ferrosky_core::clock::SystemClock;

    #[test]
    fn video_counts_skipped_frames_and_returns_to_the_trigger() {
        let mut worker = Worker {
            sdk: fake::sdk(),
            identity: String::new(),
            clock: Arc::new(SystemClock),
            pool: FramePool::new(1),
            pending: None,
            video: None,
            power: None,
        };
        let request = StreamRequest {
            duration: Duration::from_millis(5),
            subframe: None,
            gain: None,
            offset: None,
            usb_limit: None,
            binning: None,
        };
        worker.start_video(request).unwrap();
        assert_eq!(fake::TRIGGER.get(), 0);
        let exposure = ExposureRequest::light(Duration::from_millis(5));
        assert!(worker.begin(exposure).is_err());
        assert!(worker.poll_video().unwrap().is_none());
        assert_eq!(worker.poll_video().unwrap().unwrap().width, 8);
        assert!(worker.poll_video().unwrap().is_some());
        assert_eq!(worker.video.as_ref().unwrap().lost, 3);
        worker.stop_video().unwrap();
        assert_eq!(fake::TRIGGER.get(), 1);
        worker.begin(exposure).unwrap();

        worker.abort().unwrap();
        worker.start_video(request).unwrap();
        fake::REMOVED.set(true);
        assert_eq!(
            worker.poll_video().unwrap_err().kind,
            ErrorKind::Disconnected
        );
    }

    #[test]
    fn duration_must_fit_sdk_units_and_the_camera_range() {
        assert_eq!(
            exposure_time(Duration::from_millis(80), 100, 100_000).unwrap(),
            80_000
        );
        assert!(exposure_time(Duration::from_micros(99), 100, 100_000).is_err());
        assert!(exposure_time(Duration::from_mins(100), 100, u32::MAX).is_err());
    }
}
