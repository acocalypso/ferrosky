// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! How the camera actor treats cameras that fail during an exposure.

#![allow(clippy::unused_async_trait_impl)]

use ferrosky_core::{
    CancellationToken,
    error::{DeviceError, DeviceResult, ErrorKind},
    frame::{FramePool, RawFrame, SensorType},
    kind::DeviceKind,
};
use ferrosky_equipment::{
    ActorCtx, CameraCaps, CameraConfig, CameraDriver, CameraHandle, CameraStatus, DeviceDescriptor,
    ExposureRequest, spawn_camera,
};
use parking_lot::Mutex;
use std::{sync::Arc, time::Duration};

#[derive(Default)]
struct Shared {
    exposing: bool,
    /// Kind of the error that every status gives while the camera exposes.
    status_error: Option<ErrorKind>,
    never_ready: bool,
    aborted: u32,
}

struct Camera(Arc<Mutex<Shared>>);

impl CameraDriver for Camera {
    async fn connect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<CameraCaps> {
        Ok(CameraCaps {
            width: 1,
            height: 1,
            exposure_min_s: 0.1,
            exposure_max_s: 600.0,
            ..CameraCaps::default()
        })
    }
    async fn status(&mut self) -> DeviceResult<CameraStatus> {
        let shared = self.0.lock();
        match shared.status_error {
            Some(kind) if shared.exposing => Err(DeviceError::new(kind, "status failed")),
            _ => Ok(CameraStatus::default()),
        }
    }
    async fn start_exposure(&mut self, _req: &ExposureRequest) -> DeviceResult<()> {
        self.0.lock().exposing = true;
        Ok(())
    }
    async fn image_ready(&mut self) -> DeviceResult<bool> {
        Ok(!self.0.lock().never_ready)
    }
    async fn download(&mut self, pool: &FramePool) -> DeviceResult<RawFrame> {
        self.0.lock().exposing = false;
        Ok(RawFrame {
            width: 1,
            height: 1,
            bit_depth: 16,
            pixels: pool.acquire(1).freeze(),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: jiff::Timestamp::UNIX_EPOCH,
            exposure_duration: Duration::ZERO,
        })
    }
    async fn abort_exposure(&mut self) -> DeviceResult<()> {
        let mut shared = self.0.lock();
        shared.exposing = false;
        shared.aborted += 1;
        Ok(())
    }
}

async fn camera(shared: Shared) -> (CameraHandle, Arc<Mutex<Shared>>) {
    let shared = Arc::new(Mutex::new(shared));
    let descriptor = DeviceDescriptor::new("mock:cam", "Mock", "mock", DeviceKind::Camera);
    let handle = spawn_camera(
        Camera(shared.clone()),
        ActorCtx::new(DeviceKind::Camera, descriptor),
    );
    handle.connect(&CancellationToken::new()).await.unwrap();
    (handle, shared)
}

async fn expose(camera: &CameraHandle, millis: u64, light: bool) -> DeviceResult<RawFrame> {
    let request = ExposureRequest {
        duration: Duration::from_millis(millis),
        light,
        subframe: None,
    };
    camera.expose(request, &CancellationToken::new()).await
}

#[tokio::test(start_paused = true)]
async fn an_image_that_never_comes_ends_the_exposure() {
    let (camera, shared) = camera(Shared {
        never_ready: true,
        ..Shared::default()
    })
    .await;
    let started = tokio::time::Instant::now();
    let error = expose(&camera, 30_000, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    let waited = started.elapsed().as_secs();
    assert!((180..185).contains(&waited), "{waited}");
    assert_eq!(shared.lock().aborted, 1);
    // The camera can be used again.
    shared.lock().never_ready = false;
    expose(&camera, 1000, true).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_failing_status_does_not_abort_the_exposure() {
    let (camera, shared) = camera(Shared {
        status_error: Some(ErrorKind::Timeout),
        ..Shared::default()
    })
    .await;
    expose(&camera, 2000, true).await.unwrap();
    assert_eq!(shared.lock().aborted, 0);

    shared.lock().status_error = Some(ErrorKind::NotConnected);
    let error = expose(&camera, 2000, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotConnected);
    assert_eq!(shared.lock().aborted, 1);
}

#[tokio::test(start_paused = true)]
async fn the_shortest_exposure_counts_for_light_frames_only() {
    let (camera, _shared) = camera(Shared::default()).await;
    let error = expose(&camera, 10, true).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
    expose(&camera, 10, false).await.unwrap();
    expose(&camera, 0, false).await.unwrap();
    let error = expose(&camera, 700_000, false).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}

#[tokio::test]
async fn a_camera_without_binning_accepts_binning_one() {
    let (camera, _shared) = camera(Shared::default()).await;
    let binning = |bin| CameraConfig {
        binning: Some(bin),
        ..CameraConfig::default()
    };
    camera.configure(binning(1)).await.unwrap();
    let error = camera.configure(binning(2)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}
