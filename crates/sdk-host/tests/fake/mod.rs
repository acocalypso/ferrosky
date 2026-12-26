// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A vendor library that delivers known frames, crashes and hangs on demand.

#![allow(dead_code, reason = "the tests and the benchmark use different parts")]
#![allow(
    clippy::unused_async_trait_impl,
    reason = "a library without hardware rarely has to wait"
)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{FramePool, RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, CameraCaps, CameraDriver, CameraStatus, DeviceDescriptor, DeviceProperty,
    DeviceProvider, DeviceThread, ExposureRequest, FilterWheelCaps, FilterWheelDriver,
    FilterWheelStatus, FocuserCaps, FocuserDriver, FocuserStatus, PropertyType, RangeCaps,
    StreamRequest, SubFrame, VideoFrames, spawn_camera, spawn_filter_wheel, spawn_focuser,
};
use ferrosky_sdk_host::{IsolatedProvider, Isolation, VendorLibrary};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

pub const KINDS: &[DeviceKind] = &[
    DeviceKind::Camera,
    DeviceKind::GuideCamera,
    DeviceKind::FilterWheel,
    DeviceKind::Focuser,
];
/// Gains with a special effect.
pub const CRASH: i32 = 1001;
pub const HANG: i32 = 1002;
pub const SLOW_DOWNLOAD: i32 = 1003;
pub const REFUSED: i32 = 1004;
/// How long a download takes after [`SLOW_DOWNLOAD`].
pub const SLOW: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Fake {
    pub backend: String,
    pub width: u32,
    pub height: u32,
    /// Crash as soon as somebody searches for devices.
    pub crash_on_search: bool,
    /// Give frames the time at which they were made instead of a fixed one.
    pub stamped: bool,
}

impl Fake {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            backend: "fake".to_owned(),
            width,
            height,
            crash_on_search: false,
            stamped: false,
        }
    }

    /// The same library in a helper.
    pub fn isolated(&self, isolation: Isolation) -> IsolatedProvider {
        self.isolated_at(std::env::current_exe().unwrap(), isolation)
    }

    pub fn isolated_at(&self, path: PathBuf, isolation: Isolation) -> IsolatedProvider {
        let library = VendorLibrary {
            path,
            kinds: KINDS,
            config: serde_json::to_value(self).unwrap(),
        };
        IsolatedProvider::new(Arc::new(self.clone()), library, isolation)
    }

    pub fn id(&self, kind: DeviceKind) -> String {
        format!("{}:{}", self.backend, kind.api_path())
    }
}

/// What [`ferrosky_sdk_host::serve`] runs.
#[allow(clippy::unnecessary_wraps, reason = "the signature is given")]
pub fn open(fake: Fake) -> DeviceResult<Arc<dyn DeviceProvider>> {
    Ok(Arc::new(fake))
}

impl DeviceProvider for Fake {
    fn backend(&self) -> &str {
        &self.backend
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if self.crash_on_search {
                std::process::abort();
            }
            if !KINDS.contains(&kind) {
                return Ok(Vec::new());
            }
            tracing::warn!("the fake library searches");
            println!("output of the library");
            let id = self.id(kind);
            Ok(vec![DeviceDescriptor::new(id, "Fake", &self.backend, kind)])
        })
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let (width, height, stamped) = (self.width, self.height, self.stamped);
            Ok(match ctx.kind {
                DeviceKind::FilterWheel => {
                    AnyHandle::FilterWheel(spawn_filter_wheel(Wheel::default(), ctx))
                }
                DeviceKind::Focuser => AnyHandle::Focuser(spawn_focuser(Focuser::default(), ctx)),
                _ => {
                    let camera = Camera {
                        thread: DeviceThread::spawn("fake", move || {
                            Ok(Worker {
                                width,
                                height,
                                stamped,
                                pattern: (0..width * height).map(|n| (n * 7) as u16).collect(),
                                frames: 0,
                                gain: 0,
                                ready_at: None,
                                stream: None,
                            })
                        })?,
                        video: VideoFrames::default(),
                        pool: ctx.frame_pool.clone(),
                    };
                    AnyHandle::Camera(spawn_camera(camera, ctx))
                }
            })
        })
    }
}

struct Worker {
    width: u32,
    height: u32,
    stamped: bool,
    pattern: Vec<u16>,
    /// Frames made so far. Each one has its number at both ends.
    frames: u16,
    gain: i32,
    ready_at: Option<(Instant, ExposureRequest)>,
    stream: Option<(Instant, StreamRequest)>,
}

impl Worker {
    fn frame(&mut self, area: Option<SubFrame>, duration: Duration, pool: &FramePool) -> RawFrame {
        self.frames = self.frames.wrapping_add(1);
        let (width, height) = area.map_or((self.width, self.height), |a| (a.width, a.height));
        let mut pixels = pool.acquire((width * height) as usize);
        let sensor = pixels.as_mut_slice();
        sensor.copy_from_slice(&self.pattern[..sensor.len()]);
        if let [first, .., last] = sensor {
            (*first, *last) = (self.frames, self.frames);
        }
        let exposure_start = if self.stamped {
            jiff::Timestamp::now()
        } else {
            jiff::Timestamp::from_nanosecond(1_798_000_000_123_456_789).unwrap()
        };
        RawFrame {
            width,
            height,
            bit_depth: 16,
            pixels: pixels.freeze(),
            sensor_type: SensorType::Grbg,
            bayer_offset: (1, 0),
            exposure_start,
            exposure_duration: duration,
        }
    }
}

struct Camera {
    thread: DeviceThread<Worker>,
    video: VideoFrames,
    pool: FramePool,
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.video.clear();
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.thread
            .call(|worker| {
                Ok(CameraCaps {
                    width: worker.width,
                    height: worker.height,
                    can_subframe: true,
                    gain: RangeCaps {
                        can_set: true,
                        max: 2000,
                        ..RangeCaps::default()
                    },
                    ..CameraCaps::default()
                })
            })
            .await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.thread
            .call(|worker| {
                Ok(CameraStatus {
                    gain: Some(worker.gain),
                    temperature_c: Some(-10.1),
                    binning: 1,
                    ..CameraStatus::default()
                })
            })
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        Ok(vec![DeviceProperty {
            name: "pid".to_owned(),
            label: "Process".to_owned(),
            ty: PropertyType::Integer,
            value: std::process::id().into(),
            writable: false,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: None,
        }])
    }

    async fn set_gain(&mut self, gain: i32) -> DeviceResult<()> {
        self.thread
            .call(move |worker| {
                match gain {
                    CRASH => std::process::abort(),
                    HANG => loop {
                        std::thread::park();
                    },
                    REFUSED => {
                        return Err(DeviceError::new(ErrorKind::Conflict, "gain refused")
                            .with_reason("fake-refused")
                            .with_arg("gain", "1004"));
                    }
                    _ => worker.gain = gain,
                }
                Ok(())
            })
            .await
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        let request = *request;
        self.thread
            .call(move |worker| {
                worker.ready_at = Some((Instant::now() + request.duration, request));
                Ok(())
            })
            .await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.thread
            .call(|worker| Ok(worker.ready_at.is_some_and(|(at, _)| Instant::now() >= at)))
            .await
    }

    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        let pool = pool.clone();
        self.thread
            .call(move |worker| {
                if worker.gain == SLOW_DOWNLOAD {
                    std::thread::sleep(SLOW);
                }
                let (_, request) = worker
                    .ready_at
                    .take()
                    .ok_or_else(|| DeviceError::busy("no exposure"))?;
                Ok(worker.frame(request.subframe, request.duration, &pool))
            })
            .await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.thread
            .call(|worker| {
                worker.ready_at = None;
                Ok(())
            })
            .await
    }

    async fn start_stream(&mut self, request: &StreamRequest) -> DeviceResult<()> {
        let request = *request;
        self.thread
            .call(move |worker| {
                worker.stream = Some((Instant::now(), request));
                Ok(())
            })
            .await
    }

    async fn next_stream_frame(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        let (thread, pool) = (&self.thread, &self.pool);
        self.video
            .next(|| {
                let pool = pool.clone();
                thread.start(move |worker| {
                    let Some((last, request)) = worker.stream else {
                        return Err(DeviceError::busy("no stream"));
                    };
                    let next = last + request.duration;
                    let left = next.saturating_duration_since(Instant::now());
                    if !left.is_zero() {
                        std::thread::sleep(left.min(Duration::from_millis(20)));
                        if Instant::now() < next {
                            return Ok(None);
                        }
                    }
                    worker.stream = Some((Instant::now(), request));
                    Ok(Some(worker.frame(
                        request.subframe,
                        request.duration,
                        &pool,
                    )))
                })
            })
            .await
    }

    async fn stream_lost(&mut self) -> DeviceResult<u64> {
        Ok(3)
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.thread
            .call(|worker| {
                worker.stream = None;
                Ok(())
            })
            .await
    }
}

#[derive(Default)]
struct Wheel {
    slot: u16,
}

impl FilterWheelDriver for Wheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        Ok(FilterWheelCaps {
            names: vec!["L".to_owned(), "Hα".to_owned()],
            focus_offsets: vec![0, -12],
        })
    }

    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        Ok(FilterWheelStatus {
            slot: Some(self.slot),
            filter_name: None,
            moving: false,
        })
    }

    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.slot = slot;
        Ok(())
    }
}

#[derive(Default)]
struct Focuser {
    position: i32,
}

impl FocuserDriver for Focuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        Ok(FocuserCaps {
            absolute: true,
            max_step: 1000,
            max_increment: 1000,
            ..FocuserCaps::default()
        })
    }

    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        Ok(FocuserStatus {
            position: self.position,
            ..FocuserStatus::default()
        })
    }

    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        self.position = position;
        Ok(())
    }

    async fn halt(&mut self) -> DeviceResult<()> {
        Ok(())
    }
}
