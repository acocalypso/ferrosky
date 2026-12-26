// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Behaviour the ASCOM contract allows and simple drivers do not show.

use crate::{
    camera::Camera,
    device::Device,
    optics::Focuser,
    panels::Switch,
    positioning::{Dome, Rotator},
    transport::{AlpacaClient, DeviceAddress, Endpoint},
};
use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use ferrosky_ascom_model::DeviceType;
use ferrosky_core::{error::ErrorKind, frame::FramePool};
use ferrosky_equipment::{
    CameraActivity, CameraDriver, DomeDriver, ExposureRequest, FocuserDriver, GuideDirection,
    RotatorDriver, SwitchDriver,
};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

type Fields = HashMap<String, String>;

/// Request deadline of the tests; the images and slow commands of the mock take longer.
const DEADLINE: Duration = Duration::from_millis(400);
const SLOW: Duration = Duration::from_millis(900);

#[derive(Clone)]
enum Answer {
    Value(Value),
    /// One value per read; the last one stays.
    Series(Vec<Value>),
    Error(i32),
    Http(u16),
    Slow(Value),
}

/// A device whose members answer as a test sets them. An accepted write of a member sets it.
#[derive(Default)]
struct Mock {
    reads: Mutex<HashMap<String, Answer>>,
    commands: Mutex<HashMap<String, Answer>>,
    writes: Mutex<Vec<(String, Fields)>>,
}

impl Mock {
    fn set(&self, member: &str, answer: Answer) {
        self.reads.lock().insert(member.into(), answer);
    }

    fn command(&self, member: &str, answer: Answer) {
        self.commands.lock().insert(member.into(), answer);
    }

    /// The written members in order, with the value for properties.
    fn written(&self) -> Vec<String> {
        let writes = self.writes.lock();
        let describe = |(member, fields): &(String, Fields)| {
            let value = fields
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(member));
            value.map_or_else(|| member.clone(), |(_, value)| format!("{member}={value}"))
        };
        writes.iter().map(describe).collect()
    }
}

async fn reply(answer: Answer) -> Response {
    let value = match answer {
        Answer::Value(value) => value,
        Answer::Series(values) => values[0].clone(),
        Answer::Slow(value) => {
            tokio::time::sleep(SLOW).await;
            value
        }
        Answer::Error(number) => {
            return Json(json!({"ErrorNumber": number, "ErrorMessage": "refused"})).into_response();
        }
        Answer::Http(status) => {
            let status = StatusCode::from_u16(status).unwrap();
            return (status, "no such member").into_response();
        }
    };
    Json(json!({"ErrorNumber": 0, "Value": value})).into_response()
}

async fn read(
    State(mock): State<Arc<Mock>>,
    Path((_, member)): Path<(String, String)>,
    Query(params): Query<Fields>,
) -> Response {
    let key = params
        .get("Id")
        .map_or_else(|| member.clone(), |id| format!("{member}/{id}"));
    let answer = {
        let mut reads = mock.reads.lock();
        if let Some(Answer::Series(values)) = reads.get_mut(&key)
            && values.len() > 1
        {
            Answer::Value(values.remove(0))
        } else {
            reads.get(&key).cloned().unwrap_or(Answer::Error(0x400))
        }
    };
    reply(answer).await
}

async fn write(
    State(mock): State<Arc<Mock>>,
    Path((_, member)): Path<(String, String)>,
    Form(fields): Form<Fields>,
) -> Response {
    mock.writes.lock().push((member.clone(), fields.clone()));
    let answer = mock.commands.lock().get(&member).cloned();
    if !matches!(answer, Some(Answer::Error(_) | Answer::Http(_)))
        && let Some((_, value)) = fields
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&member))
    {
        let value = value.to_ascii_lowercase();
        let value = serde_json::from_str(&value).unwrap_or(Value::String(value));
        mock.set(&member, Answer::Value(value));
    }
    reply(answer.unwrap_or(Answer::Value(Value::Null))).await
}

async fn mock(device_type: DeviceType, values: Value) -> (Device, Arc<Mock>) {
    let mock = Arc::new(Mock::default());
    for (member, value) in values.as_object().unwrap() {
        mock.set(member, Answer::Value(value.clone()));
    }
    let router = Router::new()
        .route("/api/v1/{class}/0/{member}", get(read).put(write))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::from_socket(listener.local_addr().unwrap()).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let address = DeviceAddress {
        endpoint,
        device_type,
        number: 0,
    };
    let client = AlpacaClient::new(1, Duration::from_secs(1), DEADLINE).unwrap();
    (Device::new(client, address, CancellationToken::new()), mock)
}

async fn camera() -> (Camera, Arc<Mock>) {
    let values = json!({
        "cameraxsize": 2, "cameraysize": 1, "pixelsizex": 3.76, "maxadu": 65535,
        "maxbinx": 1, "maxbiny": 1, "binx": 1, "biny": 1, "sensortype": 0,
        "hasshutter": false, "cansetccdtemperature": true, "canpulseguide": true,
        "canabortexposure": true, "canstopexposure": true,
        "exposuremin": 0.01, "exposuremax": 600.0, "camerastate": 0, "imageready": true,
        "imagearray": [[10], [20]],
    });
    let (device, mock) = mock(DeviceType::Camera, values).await;
    (Camera::new(device), mock)
}

async fn connected_camera() -> (Camera, Arc<Mock>) {
    let (mut camera, mock) = camera().await;
    camera.connect().await.unwrap();
    camera.capabilities().await.unwrap();
    (camera, mock)
}

fn exposure(millis: u64, light: bool) -> ExposureRequest {
    ExposureRequest {
        duration: Duration::from_millis(millis),
        light,
        subframe: None,
    }
}

#[tokio::test]
async fn an_image_may_take_longer_than_the_request_deadline() {
    let (mut camera, mock) = connected_camera().await;
    mock.set("imagearray", Answer::Slow(json!([[10], [20]])));
    camera.start_exposure(&exposure(10, true)).await.unwrap();
    let frame = camera.download(&FramePool::new(1)).await.unwrap();
    assert_eq!(&*frame.pixels, &[10, 20]);
}

#[tokio::test]
async fn platform_7_devices_connect_asynchronously() {
    let (mut camera, mock) = camera().await;
    mock.set("interfaceversion", Answer::Value(json!(4)));
    mock.set(
        "connecting",
        Answer::Series(vec![json!(true), json!(true), json!(false)]),
    );
    mock.set("connected", Answer::Value(json!(true)));
    camera.connect().await.unwrap();
    assert_eq!(mock.written(), ["connect"]);
    mock.set("connected", Answer::Value(json!(false)));
    camera.disconnect().await.unwrap();
    assert_eq!(mock.written(), ["connect", "disconnect"]);

    // A failed connection is told by `Connecting`.
    mock.set("connecting", Answer::Error(0x500));
    assert_eq!(camera.connect().await.unwrap_err().kind, ErrorKind::Driver);
}

#[tokio::test]
async fn connecting_falls_back_to_the_connected_property() {
    // An old interface whose driver connects before it answers.
    let (mut old, mock) = camera().await;
    mock.set("interfaceversion", Answer::Value(json!(3)));
    mock.command("connected", Answer::Slow(Value::Null));
    old.connect().await.unwrap();
    assert_eq!(mock.written(), ["connected=true"]);

    // A server that claims Platform 7 without its members.
    let (mut incomplete, mock) = camera().await;
    mock.set("interfaceversion", Answer::Value(json!(4)));
    mock.command("connect", Answer::Http(400));
    incomplete.connect().await.unwrap();
    incomplete.disconnect().await.unwrap();
    assert_eq!(
        mock.written(),
        ["connect", "connected=true", "connected=false"]
    );
}

#[tokio::test]
async fn a_failed_exposure_is_an_error_and_a_late_answer_is_not() {
    let (mut camera, mock) = connected_camera().await;
    camera.start_exposure(&exposure(10, true)).await.unwrap();
    mock.set("imageready", Answer::Slow(json!(true)));
    assert!(!camera.image_ready().await.unwrap());
    mock.set("imageready", Answer::Value(json!(false)));
    mock.set("camerastate", Answer::Value(json!(2)));
    assert!(!camera.image_ready().await.unwrap());
    mock.set("camerastate", Answer::Value(json!(5)));
    let error = camera.image_ready().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    assert_eq!(mock.written().last().unwrap(), "abortexposure");
    // The camera is free for the next try.
    camera.start_exposure(&exposure(10, true)).await.unwrap();
}

#[tokio::test]
async fn cooling_values_may_be_unavailable() {
    let (mut camera, mock) = connected_camera().await;
    for member in [
        "ccdtemperature",
        "cooleron",
        "coolerpower",
        "setccdtemperature",
    ] {
        mock.set(member, Answer::Error(0x40b));
    }
    let status = camera.status().await.unwrap();
    assert_eq!(status.state, CameraActivity::Idle);
    assert_eq!(status.temperature_c, None);
    assert_eq!(status.target_temperature_c, None);
    assert!(!status.cooler_on);
}

#[tokio::test]
async fn members_of_newer_interfaces_may_answer_http_400() {
    let (mut camera, mock) = camera().await;
    mock.set("offset", Answer::Http(400));
    camera.connect().await.unwrap();
    assert!(!camera.capabilities().await.unwrap().offset.can_set);

    let values = json!({
        "interfaceversion": 2, "position": 10.0, "ismoving": false, "canreverse": false,
    });
    let (device, mock) = self::mock(DeviceType::Rotator, values).await;
    mock.set("mechanicalposition", Answer::Http(400));
    let mut rotator = Rotator::new(device);
    rotator.connect().await.unwrap();
    assert!(!rotator.capabilities().await.unwrap().can_sync);
    let status = rotator.status().await.unwrap();
    assert_eq!(status.mechanical_position_deg, None);
    // Any other HTTP error is still one.
    mock.set("mechanicalposition", Answer::Http(500));
    assert!(rotator.status().await.is_err());
}

#[tokio::test]
async fn missing_exposure_metadata_does_not_lose_the_frame() {
    let (mut camera, mock) = connected_camera().await;
    for (start, duration) in [
        (Answer::Error(0x40b), Answer::Error(0x40b)),
        (
            Answer::Value(json!("yesterday")),
            Answer::Value(json!(-1.0)),
        ),
    ] {
        mock.set("lastexposurestarttime", start);
        mock.set("lastexposureduration", duration);
        camera.start_exposure(&exposure(20, true)).await.unwrap();
        let frame = camera.download(&FramePool::new(1)).await.unwrap();
        assert_eq!(frame.exposure_duration, Duration::from_millis(20));
        let age = jiff::Timestamp::now().duration_since(frame.exposure_start);
        assert!(age.abs() < jiff::SignedDuration::from_secs(60), "{age}");
    }
}

#[tokio::test]
async fn only_light_frames_have_a_shortest_exposure() {
    let (mut camera, mock) = connected_camera().await;
    let error = camera.start_exposure(&exposure(1, true)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::InvalidArgument);
    camera.start_exposure(&exposure(1, false)).await.unwrap();
    let writes = mock.writes.lock();
    assert_eq!(writes.last().unwrap().1["Duration"], "0.001");
}

#[tokio::test]
async fn a_camera_with_colour_planes_is_refused_when_connecting() {
    let (mut camera, mock) = camera().await;
    mock.set("sensortype", Answer::Value(json!(1)));
    camera.connect().await.unwrap();
    let error = camera.capabilities().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotSupported);
}

#[tokio::test]
async fn an_invalid_setting_range_drops_only_that_setting() {
    let (mut camera, mock) = camera().await;
    for (member, value) in [
        ("gain", 500),
        ("gainmin", 0),
        ("gainmax", 100),
        ("offset", 5),
        ("offsetmin", 0),
        ("offsetmax", 10),
    ] {
        mock.set(member, Answer::Value(json!(value)));
    }
    camera.connect().await.unwrap();
    let caps = camera.capabilities().await.unwrap();
    assert!(!caps.gain.can_set);
    assert!(caps.offset.can_set);
}

#[tokio::test]
async fn a_guide_pulse_that_never_ends_times_out_and_is_sent_once() {
    let (mut camera, mock) = connected_camera().await;
    mock.set("ispulseguiding", Answer::Value(json!(true)));
    let error = camera
        .pulse_guide(GuideDirection::North, Duration::from_millis(10))
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    let sent = mock.written();
    assert_eq!(sent.iter().filter(|m| *m == "pulseguide").count(), 1);
}

#[tokio::test]
async fn switches_may_be_unset_slow_or_broken() {
    let mut values = json!({"maxswitch": 3});
    for id in 0..3 {
        for (member, value) in [
            ("getswitchname", json!("Port")),
            ("getswitchdescription", json!("")),
            ("minswitchvalue", json!(0.0)),
            ("maxswitchvalue", json!(1.0)),
            ("switchstep", json!(1.0)),
            ("canwrite", json!(true)),
            ("getswitchvalue", json!(1.0)),
        ] {
            values[format!("{member}/{id}")] = value;
        }
    }
    let (device, mock) = mock(DeviceType::Switch, values).await;
    mock.set("getswitchvalue/0", Answer::Error(0x40b));
    mock.set("switchstep/0", Answer::Value(json!(0.0)));
    mock.set("minswitchvalue/1", Answer::Value(json!(2.0)));
    mock.command("setswitchvalue", Answer::Slow(Value::Null));
    let mut switch = Switch::new(device);
    switch.connect().await.unwrap();
    switch.capabilities().await.unwrap();
    let channels = switch.status().await.unwrap().channels;
    let ids: Vec<_> = channels.iter().map(|channel| &*channel.id).collect();
    assert_eq!(ids, ["0", "2"], "channel 1 has no valid range");
    assert!(channels[0].value.abs() < f64::EPSILON);
    assert_eq!(channels[0].step, None);
    switch.set_channel("0", 1.0).await.unwrap();
    mock.set("getswitchvalue/0", Answer::Value(json!(1.0)));
    let channels = switch.status().await.unwrap().channels;
    assert!((channels[0].value - 1.0).abs() < f64::EPSILON);
}

fn focuser_values(version: u16, absolute: bool) -> Value {
    json!({
        "interfaceversion": version, "absolute": absolute, "maxstep": 1000,
        "maxincrement": 1000, "tempcompavailable": true, "tempcomp": absolute,
        "ismoving": false, "position": 500,
    })
}

#[tokio::test]
async fn an_old_focuser_pauses_temperature_compensation_for_a_move() {
    let (device, mock) = mock(DeviceType::Focuser, focuser_values(2, true)).await;
    let mut focuser = Focuser::new(device);
    focuser.connect().await.unwrap();
    focuser.capabilities().await.unwrap();
    focuser.move_to(600).await.unwrap();
    mock.set("ismoving", Answer::Value(json!(true)));
    let status = focuser.status().await.unwrap();
    assert!(status.moving && status.temperature_compensation);
    assert_eq!(
        mock.written(),
        ["connected=true", "tempcomp=false", "move"],
        "it stays off while the focuser moves"
    );
    mock.set("ismoving", Answer::Value(json!(false)));
    assert!(focuser.status().await.unwrap().temperature_compensation);
    assert_eq!(mock.written().last().unwrap(), "tempcomp=true");
    // A refused move switches it on again at once.
    mock.command("move", Answer::Error(0x401));
    focuser.move_to(700).await.unwrap_err();
    assert_eq!(mock.written().last().unwrap(), "tempcomp=true");

    let (device, mock) = self::mock(DeviceType::Focuser, focuser_values(3, true)).await;
    let mut focuser = Focuser::new(device);
    focuser.connect().await.unwrap();
    focuser.capabilities().await.unwrap();
    focuser.move_to(600).await.unwrap();
    assert_eq!(mock.written(), ["connected=true", "move"]);
}

#[tokio::test]
async fn a_focuser_without_travel_limits_still_moves() {
    for absolute in [true, false] {
        let mut values = focuser_values(3, absolute);
        values["maxstep"] = json!(0);
        values["maxincrement"] = json!(0);
        let (device, mock) = mock(DeviceType::Focuser, values).await;
        let mut focuser = Focuser::new(device);
        focuser.connect().await.unwrap();
        let caps = focuser.capabilities().await.unwrap();
        assert_eq!(caps.max_step == 0, absolute);
        let position = focuser.status().await.unwrap().position;
        focuser.move_to(position - 100).await.unwrap();
        let expected = if absolute { "400" } else { "-100" };
        let writes = mock.writes.lock();
        assert_eq!(writes.last().unwrap().1["Position"], expected);
    }
}

#[tokio::test]
async fn a_slaved_dome_is_released_before_it_moves() {
    let values = json!({
        "canslave": true, "slaved": true, "cansetshutter": true, "cansetazimuth": true,
        "cansyncazimuth": false, "canpark": true, "canfindhome": true,
    });
    let (device, mock) = mock(DeviceType::Dome, values).await;
    let mut dome = Dome::new(device);
    dome.connect().await.unwrap();
    dome.capabilities().await.unwrap();
    // Opening the shutter does not need it.
    dome.open_shutter().await.unwrap();
    dome.slew_to(90.0).await.unwrap();
    dome.slew_to(91.0).await.unwrap();
    // Another client slaves it again.
    mock.set("slaved", Answer::Value(json!(true)));
    dome.park().await.unwrap();
    assert_eq!(
        mock.written(),
        [
            "connected=true",
            "openshutter",
            "slaved=false",
            "slewtoazimuth",
            "slewtoazimuth",
            "slaved=false",
            "park"
        ]
    );
}

#[tokio::test]
async fn a_rotator_claims_halt_only_when_it_has_it() {
    for (answer, moving, can_halt, tries) in [
        (Answer::Value(Value::Null), false, true, 1),
        (Answer::Error(0x400), false, false, 1),
        (Answer::Error(0x40b), false, true, 1),
        // Connecting does not stop a rotator that another client turns.
        (Answer::Error(0x400), true, true, 0),
    ] {
        let values = json!({
            "interfaceversion": 3, "position": 0.0, "ismoving": moving, "canreverse": true,
        });
        let (device, mock) = mock(DeviceType::Rotator, values).await;
        mock.command("halt", answer);
        let mut rotator = Rotator::new(device);
        rotator.connect().await.unwrap();
        assert_eq!(rotator.capabilities().await.unwrap().can_halt, can_halt);
        assert_eq!(
            mock.written().iter().filter(|m| *m == "halt").count(),
            tries
        );
    }
}
