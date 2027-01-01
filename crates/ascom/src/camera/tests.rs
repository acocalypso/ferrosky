// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_ascom_model::DeviceType;
use ferrosky_core::clock::SystemClock;

use super::*;
use crate::dispatch::mock::{
    INVALID_OPERATION, Mock, NOT_IMPLEMENTED, Reply, boolean, done, float, int,
};

fn simple_camera() -> Mock {
    let mock = Mock::default();
    mock.on("CameraXSize", [int(100)])
        .on("CameraYSize", [int(80)])
        .on("MaxADU", [int(65_535)])
        .on("MaxBinX", [int(4)])
        .on("MaxBinY", [int(4)])
        .on("PixelSizeX", [float(3.8)])
        .on("HasShutter", [boolean(false)])
        .on("CanSetCCDTemperature", [boolean(true)])
        .on("CanPulseGuide", [boolean(false)])
        .on("CanAbortExposure", [boolean(true)])
        .on("CanStopExposure", [boolean(true)])
        .on("AbortExposure", [done()])
        .on("StopExposure", [done()])
        .on("StartExposure", [done()])
        .on("BinX", [int(1)])
        .on("BinY", [int(1)])
        .on("StartX", [int(0)])
        .on("StartY", [int(0)])
        .on("NumX", [int(0)])
        .on("NumY", [int(0)])
        .on("CameraState", [int(0)])
        .on("ImageReady", [boolean(false)]);
    mock
}

async fn camera(mock: &Mock) -> Camera {
    let device = Device::new("unused mock".to_owned(), DeviceType::Camera).unwrap();
    mock.install(&device.com).await;
    let mut camera = Camera::new(device, Arc::new(SystemClock));
    camera.capabilities().await.unwrap();
    camera
}

fn request() -> ExposureRequest {
    ExposureRequest {
        duration: Duration::from_secs(1),
        light: true,
        subframe: None,
    }
}

#[tokio::test]
async fn a_failed_exposure_is_an_error_instead_of_never_ready() {
    let mock = simple_camera();
    let mut camera = camera(&mock).await;
    camera.start_exposure(&request()).await.unwrap();
    mock.on("CameraState", [int(2), int(5)]);
    assert!(!camera.image_ready().await.unwrap());
    mock.clear();
    assert_eq!(
        camera.image_ready().await.unwrap_err().kind,
        ErrorKind::Driver
    );
    assert_eq!(mock.writes(), ["AbortExposure()"]);
}

#[tokio::test]
async fn unavailable_cooling_values_are_unknown() {
    let mock = simple_camera();
    mock.on("CCDTemperature", [INVALID_OPERATION])
        .on("SetCCDTemperature", [Reply::Fail(0x8004_0402)])
        .on("CoolerOn", [INVALID_OPERATION])
        .on("CoolerPower", [INVALID_OPERATION]);
    let mut camera = camera(&mock).await;
    let status = camera.status().await.unwrap();
    assert_eq!(status.temperature_c, None);
    assert_eq!(status.target_temperature_c, None);
    assert_eq!(status.cooler_power_pct, None);
    assert!(!status.cooler_on);
    // Without an answer of the driver the last order counts.
    for on in [true, false] {
        mock.on("CoolerOn", [done(), INVALID_OPERATION]);
        camera.set_cooler(on).await.unwrap();
        assert_eq!(camera.status().await.unwrap().cooler_on, on);
    }
}

#[tokio::test]
async fn a_camera_that_cannot_abort_is_stopped() {
    let mock = simple_camera();
    mock.on("CanAbortExposure", [boolean(false)])
        .on("AbortExposure", [NOT_IMPLEMENTED]);
    let mut camera = camera(&mock).await;
    camera.start_exposure(&request()).await.unwrap();
    mock.clear();
    camera.abort_exposure().await.unwrap();
    assert_eq!(mock.writes(), ["StopExposure()"]);

    camera.start_exposure(&request()).await.unwrap();
    mock.clear();
    mock.on("Connected", [boolean(true)]);
    camera.disconnect().await.unwrap();
    assert_eq!(mock.writes(), ["StopExposure()"]);
}

#[tokio::test]
async fn version_1_cameras_without_exposure_limits_get_defaults() {
    let mock = simple_camera();
    let caps = camera(&mock).await.capabilities().await.unwrap();
    assert!(caps.exposure_min_s.abs() < f64::EPSILON);
    assert!((caps.exposure_max_s - MAX_EXPOSURE_S).abs() < f64::EPSILON);
    mock.on("ExposureMin", [float(0.5)])
        .on("ExposureMax", [float(30.0)]);
    let caps = camera(&mock).await.capabilities().await.unwrap();
    assert!((caps.exposure_min_s - 0.5).abs() < f64::EPSILON);
    assert!((caps.exposure_max_s - 30.0).abs() < f64::EPSILON);
}

#[test]
fn even_binning_turns_a_mosaic_frame_monochrome() {
    let caps = CameraCaps {
        sensor_type: SensorType::Rggb,
        bayer_offset: (0, 1),
        ..CameraCaps::default()
    };
    let frame = SubFrame {
        x: 1,
        y: 2,
        width: 4,
        height: 4,
    };
    for bin in [2, 4] {
        assert_eq!(
            frame_sensor(&caps, bin, frame),
            (SensorType::Monochrome, (0, 0))
        );
    }
    for bin in [1, 3] {
        assert_eq!(frame_sensor(&caps, bin, frame), (SensorType::Rggb, (1, 1)));
    }
}

#[tokio::test]
async fn unequal_binning_axes_are_refused() {
    let mock = simple_camera();
    mock.on("BinX", [int(2)]);
    let mut camera = camera(&mock).await;
    mock.clear();
    assert_eq!(
        camera.start_exposure(&request()).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    assert_eq!(mock.writes(), [] as [String; 0]);
}
