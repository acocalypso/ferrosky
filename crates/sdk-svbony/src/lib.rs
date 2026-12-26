// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `SVBony` native cameras using an explicitly configured SDK.

mod ffi;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::frame::{FramePool, RawFrame};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, CameraCaps, CameraDriver, CameraStatus, DeviceDescriptor, DeviceProvider,
    DeviceThread, ExposureRequest, StreamRequest, VideoFrames, spawn_camera,
};
use futures::future::BoxFuture;
use std::path::PathBuf;

const BACKEND: &str = "svbony";

/// Provides cameras exported by a trusted `SVBony` SDK library.
pub struct SvbonyProvider {
    library: PathBuf,
    inventory: DeviceThread<ffi::Sdk>,
}

impl SvbonyProvider {
    /// Creates the SDK inventory worker without loading DLLs on the calling thread.
    pub fn new(library: PathBuf) -> DeviceResult<Self> {
        if !library.is_absolute() {
            return Err(DeviceError::invalid("SVBony SDK path must be absolute"));
        }
        let path = library.clone();
        Ok(Self {
            library,
            inventory: DeviceThread::spawn("svbony-inventory", move || ffi::Sdk::load(&path))?,
        })
    }
}

impl DeviceProvider for SvbonyProvider {
    fn backend(&self) -> &'static str {
        BACKEND
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(async move {
            if !matches!(kind, DeviceKind::Camera | DeviceKind::GuideCamera) {
                return Ok(Vec::new());
            }
            self.inventory
                .call(move |sdk| {
                    Ok(sdk
                        .inventory()?
                        .into_iter()
                        .map(|camera| {
                            DeviceDescriptor::new(
                                format!("{BACKEND}:{}", camera.identity()),
                                camera.name(),
                                BACKEND,
                                kind,
                            )
                        })
                        .collect())
                })
                .await
        })
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        descriptor
            .id
            .starts_with("svbony:")
            .then(|| descriptor.id.clone())
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            if !matches!(ctx.kind, DeviceKind::Camera | DeviceKind::GuideCamera) {
                return Err(DeviceError::not_supported("SVBony equipment slot"));
            }
            let identity = ctx
                .descriptor
                .id
                .strip_prefix("svbony:")
                .filter(|identity| !identity.is_empty())
                .ok_or_else(|| DeviceError::invalid("invalid SVBony device ID"))?
                .to_owned();
            let library = self.library.clone();
            let clock = ctx.clock.clone();
            let pool = ctx.frame_pool.clone();
            let thread = DeviceThread::spawn("svbony-camera", move || {
                ffi::Camera::new(&library, identity, clock, pool)
            })?;
            let camera = Camera {
                thread,
                video: VideoFrames::default(),
            };
            Ok(AnyHandle::Camera(spawn_camera(camera, ctx)))
        })
    }
}

struct Camera {
    thread: DeviceThread<ffi::Camera>,
    video: VideoFrames,
}

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.thread.call(ffi::Camera::connect).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.thread.call(ffi::Camera::disconnect).await
    }

    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        self.thread.call(|camera| camera.capabilities()).await
    }

    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        self.thread.call(|camera| camera.status()).await
    }

    async fn start_exposure(&mut self, request: &ExposureRequest) -> DeviceResult<()> {
        let request = *request;
        self.thread.call(move |camera| camera.start(request)).await
    }

    async fn image_ready(&mut self) -> DeviceResult<bool> {
        self.thread.call(ffi::Camera::ready).await
    }

    async fn download(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        self.thread.call(ffi::Camera::download).await
    }

    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        self.thread.call(ffi::Camera::abort).await
    }

    async fn start_stream(&mut self, request: &StreamRequest) -> DeviceResult<()> {
        let request = *request;
        self.thread
            .call(move |camera| camera.start_video(request))
            .await
    }

    async fn next_stream_frame(&mut self, _pool: &FramePool) -> DeviceResult<RawFrame> {
        let thread = &self.thread;
        self.video
            .next(|| thread.start(ffi::Camera::poll_video))
            .await
    }

    async fn stream_lost(&mut self) -> DeviceResult<u64> {
        self.thread.call(|camera| camera.video_lost()).await
    }

    async fn stop_stream(&mut self) -> DeviceResult<()> {
        self.video.clear();
        self.thread.call(ffi::Camera::stop_video).await
    }

    async fn set_binning(&mut self, bin: u8) -> DeviceResult<()> {
        self.thread
            .call(move |camera| camera.set_binning(bin))
            .await
    }

    async fn set_gain(&mut self, value: i32) -> DeviceResult<()> {
        self.thread.call(move |camera| camera.set_gain(value)).await
    }

    async fn set_offset(&mut self, value: i32) -> DeviceResult<()> {
        self.thread
            .call(move |camera| camera.set_offset(value))
            .await
    }
}
