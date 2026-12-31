// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The whole driver behind its actor, with a scripted camera.

mod mock;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::frame::{RawFrame, SensorType};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, CameraConfig, CameraHandle, DeviceProvider, DisconnectReason,
    ExposureRequest,
};

use crate::GphotoProvider;
use crate::io::{CameraEvent, CameraFile, GpError};
use mock::Mock;

const TIMEOUT: Duration = Duration::from_secs(10);

async fn handle(provider: &GphotoProvider) -> CameraHandle {
    let found = provider.discover(DeviceKind::Camera).await.unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    let mut ctx = ActorCtx::new(DeviceKind::Camera, found[0].clone());
    ctx.poll_interval = Duration::from_millis(10);
    let AnyHandle::Camera(camera) = provider.open(ctx).await.unwrap() else {
        panic!("not a camera");
    };
    camera
}

async fn try_connect(mock: &Mock) -> DeviceResult<CameraHandle> {
    let camera = handle(&GphotoProvider::with_env(mock.env())).await;
    camera.connect(&CancellationToken::new()).await?;
    Ok(camera)
}

async fn connect(mock: &Mock) -> CameraHandle {
    try_connect(mock).await.unwrap()
}

async fn expose(camera: &CameraHandle, request: ExposureRequest) -> DeviceResult<RawFrame> {
    let ct = CancellationToken::new();
    tokio::time::timeout(TIMEOUT, camera.expose(request, &ct))
        .await
        .expect("the exposure ends")
}

fn light(seconds: f64) -> ExposureRequest {
    ExposureRequest::light(Duration::from_secs_f64(seconds))
}

fn dark(seconds: f64) -> ExposureRequest {
    ExposureRequest {
        light: false,
        ..light(seconds)
    }
}

async fn disconnect(camera: &CameraHandle) {
    camera.disconnect(DisconnectReason::User).await.unwrap();
}

/// Wait until the device thread has done what the condition describes.
async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < TIMEOUT, "{what}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// Start an exposure, abort it once the shutter is open, and return the time the abort took.
async fn abort_bulb(mock: &Mock, camera: &CameraHandle, seconds: f64) -> Duration {
    let running = {
        let camera = camera.clone();
        tokio::spawn(async move { expose(&camera, light(seconds)).await })
    };
    until("the shutter opens", || {
        mock.0.lock().shutter_opened.is_some()
    })
    .await;
    let start = Instant::now();
    camera.abort().await.unwrap();
    let took = start.elapsed();
    let error: DeviceError = running.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    took
}

#[tokio::test(flavor = "multi_thread")]
async fn the_550d_reports_its_real_abilities() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let state = camera.state();
    let caps = state.capabilities.unwrap();
    assert_eq!((caps.width, caps.height), (5184, 3456));
    assert!((caps.pixel_size_um - 4.3).abs() < 1e-9);
    assert_eq!(
        caps.gain.presets,
        ["100", "200", "400", "800", "1600", "3200", "6400"]
    );
    assert_eq!((caps.gain.min, caps.gain.max), (100, 6400));
    assert!((caps.exposure_min_s - 1.0 / 4000.0).abs() < 1e-9);
    assert!(caps.exposure_max_s > 3600.0);
    assert_eq!(caps.binning_modes, [1]);
    assert!(!caps.can_subframe && !caps.can_set_temperature);
    let status = state.status.unwrap();
    assert_eq!((status.gain, status.battery_pct), (Some(1600), Some(50.0)));
    assert_eq!(status.temperature_c, None);
    let properties = camera.properties().await.unwrap();
    let battery = properties.iter().find(|p| p.name == "batteryLevel");
    assert_eq!(battery.unwrap().value, 50.0);
    // RAW was selected already, so nothing was written.
    assert_eq!(mock.0.lock().written, []);
    disconnect(&camera).await;
    assert_eq!(mock.0.lock().closed, 1);
    assert_eq!(mock.0.lock().written, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_short_exposure_uses_the_nearest_shutter_speed() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let frame = expose(&camera, light(0.27)).await.unwrap();
    assert_eq!((frame.width, frame.height, frame.bit_depth), (6, 4, 14));
    assert_eq!(frame.sensor_type, SensorType::Gbrg);
    assert_eq!(frame.exposure_duration, Duration::from_millis(250));
    assert!(frame.exposure_start > jiff::Timestamp::UNIX_EPOCH);
    let state = mock.0.lock();
    assert_eq!(state.writes("shutterspeed"), ["1/4"]);
    // Never the plain capture, which fails when the lens finds no focus.
    assert_eq!(
        state.writes("eosremoterelease"),
        ["Immediate", "Release Full"]
    );
    assert_eq!(state.deleted, ["IMG_0001.CR2"]);
    assert_eq!(state.files, [""; 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_canon_without_the_immediate_release_uses_the_plain_capture() {
    let mock = Mock::canon_550d();
    let values = ["None", "Press Full", "Release Full"];
    mock.edit(|state| state.put("eosremoterelease", "None", &values));
    let camera = connect(&mock).await;
    expose(&camera, light(0.25)).await.unwrap();
    let state = mock.0.lock();
    assert_eq!(state.writes("eosremoterelease"), [""; 0]);
    assert_eq!(state.deleted, ["IMG_0001.CR2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bias_frame_takes_the_shortest_speed_and_a_light_frame_is_refused() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let frame = expose(&camera, dark(0.0)).await.unwrap();
    assert_eq!(frame.exposure_duration, Duration::from_micros(250));
    assert_eq!(mock.0.lock().writes("shutterspeed"), ["1/4000"]);
    let error = expose(&camera, light(0.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
}

#[tokio::test(flavor = "multi_thread")]
async fn bulb_keeps_the_shutter_open_for_the_requested_time() {
    let mock = Mock::canon_550d();
    mock.edit(|state| state.put("shutterspeed", "bulb", &["bulb", "30", "1/4000"]));
    let camera = connect(&mock).await;
    let frame = expose(&camera, light(1.2)).await.unwrap();
    assert_eq!(frame.exposure_duration, Duration::from_secs_f64(1.2));
    {
        let state = mock.0.lock();
        let open = state.bulb_times[0].as_secs_f64();
        assert!((1.2..1.5).contains(&open), "open for {open} s");
        assert_eq!(
            state.writes("eosremoterelease"),
            ["Immediate", "Release Full"]
        );
        assert_eq!(state.deleted, ["IMG_0001.CR2"]);
    }
    // Below one second the camera has to time the exposure itself.
    expose(&camera, light(0.001)).await.unwrap();
    assert_eq!(mock.0.lock().value("shutterspeed"), "1/4000");
}

#[tokio::test(flavor = "multi_thread")]
async fn aborting_a_long_exposure_closes_the_shutter_at_once() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let took = abort_bulb(&mock, &camera, 600.0).await;
    assert!(took < Duration::from_secs(1), "abort took {took:?}");
    assert_eq!(mock.0.lock().writes("shutterspeed"), ["bulb"]);
    assert!(mock.0.lock().shutter_opened.is_none());
    until("the aborted image is deleted", || {
        mock.0.lock().deleted == ["IMG_0001.CR2"]
    })
    .await;
    // The camera works on.
    expose(&camera, light(0.1)).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnecting_during_bulb_closes_the_shutter() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let running = {
        let camera = camera.clone();
        tokio::spawn(async move { expose(&camera, light(600.0)).await })
    };
    until("the shutter opens", || {
        mock.0.lock().shutter_opened.is_some()
    })
    .await;
    disconnect(&camera).await;
    assert!(running.await.unwrap().is_err());
    let state = mock.0.lock();
    assert!(state.shutter_opened.is_none());
    assert_eq!((state.opened, state.closed), (1, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_camera_does_not_keep_the_shutter_open() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let running = {
        let camera = camera.clone();
        tokio::spawn(async move { expose(&camera, light(600.0)).await })
    };
    until("the shutter opens", || {
        mock.0.lock().shutter_opened.is_some()
    })
    .await;
    mock.edit(|state| {
        let errors = [GpError::BUSY, GpError(-7), GpError::BUSY, GpError(-7)];
        state
            .refuse
            .insert("eosremoterelease".into(), errors.into());
    });
    camera.abort().await.unwrap();
    assert!(running.await.unwrap().is_err());
    assert!(mock.0.lock().refuse["eosremoterelease"].is_empty());
    assert!(mock.0.lock().shutter_opened.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn raw_with_jpeg_gives_two_files_and_deletes_both() {
    let mock = Mock::canon_550d();
    mock.edit(|state| {
        state.put(
            "imageformat",
            "Large Fine JPEG",
            &["Large Fine JPEG", "RAW + Large Fine JPEG"],
        );
    });
    let camera = connect(&mock).await;
    expose(&camera, light(0.1)).await.unwrap();
    assert_eq!(mock.0.lock().deleted, ["IMG_0001.CR2", "IMG_0001.JPG"]);
    disconnect(&camera).await;
    assert_eq!(
        mock.0.lock().writes("imageformat"),
        ["RAW + Large Fine JPEG", "Large Fine JPEG"]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_picture_the_user_took_is_neither_used_nor_deleted() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    mock.edit(|state| {
        state.put("shutterspeed", "bulb", &["bulb", "30", "1/4000"]);
        state.files.push("USER.CR2".into());
        state
            .events
            .push_back(Ok(CameraEvent::FileAdded(CameraFile {
                folder: "/".into(),
                name: "USER.CR2".into(),
            })));
    });
    expose(&camera, light(1.0)).await.unwrap();
    let state = mock.0.lock();
    assert_eq!(state.files, ["USER.CR2"]);
    assert_eq!(state.deleted, ["IMG_0001.CR2"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn iso_is_the_gain_and_other_values_are_refused() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    let gain = |gain| CameraConfig {
        gain: Some(gain),
        ..CameraConfig::default()
    };
    camera.configure(gain(800)).await.unwrap();
    assert_eq!(mock.0.lock().value("iso"), "800");
    assert_eq!(camera.state().status.unwrap().gain, Some(800));
    let error = camera.configure(gain(500)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
    assert!(error.message.contains("100, 200, 400"));
}

#[tokio::test(flavor = "multi_thread")]
async fn nikon_uses_its_memory_and_the_bulb_toggle_and_gets_its_settings_back() {
    let mock = Mock::nikon();
    let camera = connect(&mock).await;
    assert_eq!(mock.0.lock().value("imagequality"), "NEF (Raw)");
    assert_eq!(mock.0.lock().value("capturetarget"), "Internal RAM");
    let took = abort_bulb(&mock, &camera, 60.0).await;
    assert!(took < Duration::from_secs(1));
    assert_eq!(mock.0.lock().writes("shutterspeed"), ["Bulb"]);
    assert_eq!(mock.0.lock().writes("bulb"), ["1", "0"]);
    disconnect(&camera).await;
    let state = mock.0.lock();
    assert_eq!(state.value("imagequality"), "JPEG Fine");
    assert_eq!(state.value("capturetarget"), "Memory card");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_canon_with_bulb_on_the_dial_must_be_switched_by_hand() {
    let mock = Mock::canon_550d();
    mock.edit(|state| state.model = "Canon EOS 6D".into());
    let camera = connect(&mock).await;
    let error = expose(&camera, light(60.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(error.message.contains("to B"));
    assert_eq!(mock.0.lock().written, []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_without_bulb_offers_its_longest_speed() {
    let mock = Mock::nikon();
    mock.edit(|state| {
        state.remove("bulb");
        state.put("shutterspeed", "1.0000s", &["0.0100s", "1.0000s", "15s"]);
    });
    let camera = connect(&mock).await;
    let caps = camera.state().capabilities.unwrap();
    assert!((caps.exposure_max_s - 15.0).abs() < 1e-9);
    assert!(expose(&camera, light(60.0)).await.is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_mode_or_missing_raw_format_stops_the_connection() {
    let mock = Mock::canon_550d();
    mock.edit(|state| state.put("autoexposuremode", "AV", &[]));
    let error = try_connect(&mock).await.err().unwrap();
    assert!(error.message.contains("manual (M)"), "{error}");
    assert_eq!(mock.0.lock().closed, 1);

    let mock = Mock::canon_550d();
    mock.edit(|state| state.put("imageformat", "Large Fine JPEG", &["Large Fine JPEG"]));
    let error = try_connect(&mock).await.err().unwrap();
    assert!(error.message.contains("RAW"), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_raw_decoder_is_a_clear_error_before_the_camera_opens() {
    let mock = Mock::canon_550d();
    let mut env = mock.env();
    env.load_decoder = Arc::new(|| Err(std::io::Error::other("LibRaw not found")));
    let camera = handle(&GphotoProvider::with_env(env)).await;
    let error = camera.connect(&CancellationToken::new()).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotSupported);
    assert!(error.message.contains("LibRaw not found"));
    assert_eq!(mock.0.lock().opened, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_held_by_the_desktop_is_explained() {
    let mock = Mock::canon_550d();
    mock.edit(|state| state.open_error = Some(GpError::USB_CLAIM));
    let error = try_connect(&mock).await.err().unwrap();
    assert_eq!(error.kind, ErrorKind::DeviceClaimed);
    assert!(error.message.contains("another program holds the camera"));
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_of_an_exposure_reach_the_caller_and_leave_the_camera_usable() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    mock.edit(|state| state.capture_error = Some(GpError(-7)));
    let error = expose(&camera, light(0.1)).await.unwrap_err();
    // The device layer makes it a driver error, whose text a client may see.
    assert_eq!(error.kind, ErrorKind::Driver);
    assert!(error.message.contains("GP_ERROR_IO"), "{error}");

    mock.edit(|state| {
        state.put("shutterspeed", "bulb", &["bulb", "30", "1/10"]);
        state.lose_images = true;
    });
    let error = expose(&camera, light(1.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);

    // A file LibRaw cannot read stays on the camera.
    mock.edit(|state| {
        state.lose_images = false;
        state.damage_files = true;
    });
    let error = expose(&camera, light(0.1)).await.unwrap_err();
    assert!(error.message.contains("stays on the camera"), "{error}");
    let kept = mock.0.lock().files.clone();
    assert_eq!(kept.len(), 1);
    mock.edit(|state| state.damage_files = false);
    expose(&camera, light(0.1)).await.unwrap();
    assert_eq!(mock.0.lock().files, kept);
}

#[tokio::test(flavor = "multi_thread")]
async fn aborting_a_timed_exposure_returns_at_once_and_deletes_its_image() {
    let mock = Mock::canon_550d();
    mock.edit(|state| state.capture_time = Duration::from_millis(400));
    let camera = connect(&mock).await;
    let running = {
        let camera = camera.clone();
        tokio::spawn(async move { expose(&camera, light(0.4)).await })
    };
    until("the speed is set", || {
        !mock.0.lock().writes("shutterspeed").is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let start = Instant::now();
    camera.abort().await.unwrap();
    assert!(start.elapsed() < Duration::from_millis(200));
    assert!(running.await.unwrap().is_err());
    until("the image is deleted", || {
        mock.0.lock().deleted == ["IMG_0001.CR2"]
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_library_means_no_cameras() {
    let mock = Mock::canon_550d();
    mock.edit(|state| state.library_missing = true);
    let provider = GphotoProvider::with_env(mock.env());
    assert_eq!(provider.discover(DeviceKind::Camera).await.unwrap(), []);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_camera_on_another_port_is_found_again() {
    let mock = Mock::canon_550d();
    let provider = GphotoProvider::with_env(mock.env());
    let kind = DeviceKind::Camera;
    let old = provider.discover(kind).await.unwrap().remove(0);
    assert_eq!(old.driver_version, "2.5.31");
    assert_eq!(provider.claim_key(&old).as_ref(), Some(&old.id));
    mock.edit(|state| state.port = "usb:003,004".into());
    let new = provider.discover(kind).await.unwrap().remove(0);
    assert_eq!(provider.resolve(kind, &old.id).unwrap().id, new.id);
    assert_eq!(provider.resolve(DeviceKind::Mount, &old.id), None);
    assert_eq!(provider.discover(DeviceKind::Mount).await.unwrap(), []);
    // The driver finds it, too, when the port changes between the search and the connection.
    let AnyHandle::Camera(camera) = provider.open(ActorCtx::new(kind, old)).await.unwrap() else {
        panic!("not a camera");
    };
    camera.connect(&CancellationToken::new()).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_image_teaches_the_sensor_data_for_the_next_connection() {
    let mock = Mock::canon_550d();
    let env = mock.env();
    for expected in [(5184, 3456), (6, 4)] {
        let camera = handle(&GphotoProvider::with_env(env.clone())).await;
        camera.connect(&CancellationToken::new()).await.unwrap();
        let caps = camera.state().capabilities.unwrap();
        assert_eq!((caps.width, caps.height), expected);
        expose(&camera, light(0.1)).await.unwrap();
        disconnect(&camera).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unplugged_camera_disconnects() {
    let mock = Mock::canon_550d();
    let camera = connect(&mock).await;
    mock.edit(|state| state.unplugged = true);
    until("the camera is lost", || !camera.is_connected()).await;
    until("the camera is closed", || mock.0.lock().closed == 1).await;
}
