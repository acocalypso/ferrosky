// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use crate::{
    camera::Camera,
    device::Device,
    optics::{FilterWheel, Focuser},
    transport::{AlpacaClient, DeviceAddress, Endpoint},
};
use axum::{
    Form, Json, Router,
    extract::{Path, State},
    routing::get,
};
use ferrosky_ascom_model::DeviceType;
use ferrosky_core::{
    error::ErrorKind,
    frame::{FramePool, SensorType},
};
use ferrosky_equipment::{
    CameraDriver, ExposureRequest, FilterWheelDriver, FocuserDriver, SubFrame,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

type Fields = HashMap<String, String>;
type Writes = Arc<Mutex<Vec<(String, Fields)>>>;

#[allow(clippy::unused_async)]
async fn capture(
    State(writes): State<Writes>,
    Path(member): Path<String>,
    Form(fields): Form<Fields>,
) -> Json<Value> {
    let response = if member == "action" {
        json!("done")
    } else {
        Value::Null
    };
    writes.lock().unwrap().push((member, fields));
    Json(json!({"ErrorNumber": 0, "Value": response}))
}

fn response(value: Option<Value>) -> Json<Value> {
    Json(value.map_or_else(
        || json!({"ErrorNumber": 1024, "ErrorMessage": "Not implemented"}),
        |value| json!({"ErrorNumber": 0, "Value": value}),
    ))
}

#[allow(clippy::unused_async)]
async fn camera_read(State(writes): State<Writes>, Path(member): Path<String>) -> Json<Value> {
    response(Some(match member.as_str() {
        "connected" => connection_state(&writes),
        "cameraxsize" => json!(8),
        "cameraysize" => json!(6),
        "pixelsizex" => json!(3.76),
        "maxadu" => json!(4095),
        "binx" | "biny" => json!(1),
        "maxbinx" | "maxbiny" | "sensortype" => json!(2),
        "bayeroffsetx" | "bayeroffsety" | "camerastate" => json!(0),
        "hasshutter" | "cansetccdtemperature" | "canpulseguide" | "canstopexposure" => json!(false),
        "canabortexposure" | "imageready" => json!(true),
        "exposuremin" => json!(0.001),
        "exposuremax" => json!(600.0),
        // The clock of this camera is right for the first exposure and years off after that.
        "lastexposurestarttime" => {
            let exposures = writes
                .lock()
                .unwrap()
                .iter()
                .filter(|(member, _)| member == "startexposure")
                .count();
            json!(if exposures > 1 {
                "2037-12-31T00:00:00"
            } else {
                STARTED.as_str()
            })
        }
        "lastexposureduration" => json!(0.245),
        "supportedactions" => json!(["SelectWheel", "SELECTWHEEL"]),
        "imagearray" => {
            return Json(json!({
                "ErrorNumber": 0, "Type": 2, "Rank": 2, "Value": [[10, 20], [11, 21], [12, 22]],
            }));
        }
        _ => return response(None),
    }))
}

#[allow(clippy::unused_async)]
async fn focuser_read(State(writes): State<Writes>, Path(member): Path<String>) -> Json<Value> {
    response(Some(match member.as_str() {
        "connected" => connection_state(&writes),
        "maxstep" => json!(1_000),
        "maxincrement" => json!(200),
        "stepsize" => json!(1.5),
        "tempcompavailable" => json!(true),
        "absolute" | "tempcomp" | "ismoving" => json!(false),
        "position" => panic!("relative focuser cannot be queried for physical position"),
        "temperature" => json!(10.0),
        _ => return response(None),
    }))
}

/// A start time the camera could report for an exposure of this test, without a zone as `FITS`
/// writes it.
static STARTED: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    jiff::Timestamp::now()
        .strftime("%Y-%m-%dT%H:%M:%S")
        .to_string()
});

#[allow(clippy::unused_async)]
async fn wheel_read(State(writes): State<Writes>, Path(member): Path<String>) -> Json<Value> {
    response(Some(match member.as_str() {
        "connected" => connection_state(&writes),
        "names" => json!(["L", "Ha"]),
        "focusoffsets" => json!([0, -10]),
        "position"
            if writes
                .lock()
                .unwrap()
                .iter()
                .any(|(member, _)| member == "position") =>
        {
            json!(1)
        }
        "position" => json!(-1),
        _ => return response(None),
    }))
}

async fn device(device_type: DeviceType, cancel: CancellationToken) -> (Device, Writes) {
    let writes = Writes::default();
    let router = Router::new()
        .route("/api/v1/camera/0/{member}", get(camera_read).put(capture))
        .route("/api/v1/focuser/0/{member}", get(focuser_read).put(capture))
        .route(
            "/api/v1/filterwheel/0/{member}",
            get(wheel_read).put(capture),
        )
        .with_state(writes.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::from_socket(listener.local_addr().unwrap()).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = AlpacaClient::new(42, Duration::from_secs(1), Duration::from_secs(3)).unwrap();
    (
        Device::new(
            client,
            DeviceAddress {
                endpoint,
                device_type,
                number: 0,
            },
            cancel,
        ),
        writes,
    )
}

fn connection_state(writes: &Writes) -> Value {
    let writes = writes.lock().unwrap();
    let connected = writes
        .iter()
        .rev()
        .find(|(member, _)| member == "connected")
        .is_some_and(|(_, fields)| fields["Connected"] == "true");
    json!(connected)
}

#[tokio::test]
async fn camera_download_uses_actual_metadata_and_can_abort_during_shutdown() {
    let shutdown = CancellationToken::new();
    let (device, writes) = device(DeviceType::Camera, shutdown.clone()).await;
    let mut camera = Camera::new(device);
    camera.connect().await.unwrap();
    let caps = camera.capabilities().await.unwrap();
    assert_eq!(caps.bit_depth, 12);
    assert_eq!(camera.status().await.unwrap().binning, 1);
    let req = ExposureRequest {
        duration: Duration::from_millis(250),
        light: false,
        subframe: Some(SubFrame {
            x: 1,
            y: 1,
            width: 3,
            height: 2,
        }),
    };
    camera.start_exposure(&req).await.unwrap();
    assert!(camera.image_ready().await.unwrap());
    let frame = camera.download(&FramePool::new(1)).await.unwrap();
    assert_eq!((frame.width, frame.height, frame.bit_depth), (3, 2, 12));
    assert_eq!(&*frame.pixels, &[10, 11, 12, 20, 21, 22]);
    assert_eq!(
        (frame.sensor_type, frame.bayer_offset),
        (SensorType::Rggb, (1, 1))
    );
    assert_eq!(
        frame.exposure_start,
        format!("{}Z", *STARTED).parse::<jiff::Timestamp>().unwrap()
    );
    assert_eq!(frame.exposure_duration, Duration::from_millis(245));

    let props = camera.properties().await.unwrap();
    assert_eq!(props.len(), 1);
    assert_eq!(props[0].name, "action.selectwheel");
    let invalid = [
        ("action.selectwheel".to_string(), json!("2")),
        ("unknown".to_string(), json!("2")),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        camera.set_properties(invalid).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    camera
        .set_properties(
            [("action.selectwheel".into(), json!("2"))]
                .into_iter()
                .collect(),
        )
        .await
        .unwrap();
    assert_eq!(camera.properties().await.unwrap()[0].value, json!("done"));
    camera.start_exposure(&req).await.unwrap();
    let frame = camera.download(&FramePool::new(1)).await.unwrap();
    let age = jiff::Timestamp::now().duration_since(frame.exposure_start);
    assert!(age.abs() < jiff::SignedDuration::from_secs(60), "{age}");
    camera.start_exposure(&req).await.unwrap();
    shutdown.cancel();
    camera.abort_exposure().await.unwrap();
    assert_eq!(
        camera.download(&FramePool::new(1)).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    camera.disconnect().await.unwrap();

    let writes = writes.lock().unwrap();
    let commands: Vec<_> = writes.iter().map(|(member, _)| member.as_str()).collect();
    assert_eq!(
        &commands[..6],
        [
            "connected",
            "startx",
            "numx",
            "starty",
            "numy",
            "startexposure"
        ]
    );
    assert_eq!(writes[1].1["StartX"], "1");
    assert_eq!(writes[2].1["NumX"], "3");
    assert_eq!(writes[5].1["Duration"], "0.25");
    assert_eq!(writes[5].1["Light"], "false");
    assert_eq!(writes[6].1["Action"], "SelectWheel");
    assert_eq!(writes[6].1["Parameters"], "2");
    assert!(commands.ends_with(&["abortexposure", "connected"]));
    assert_eq!(writes.last().unwrap().1["Connected"], "false");
}

#[tokio::test]
async fn relative_focuser_translates_targets_and_invalidates_partial_moves() {
    let (device, writes) = device(DeviceType::Focuser, CancellationToken::new()).await;
    let mut focuser = Focuser::new(device);
    focuser.connect().await.unwrap();
    let caps = focuser.capabilities().await.unwrap();
    assert!(!caps.absolute);
    // Half of the travel, so that the first move can go inward.
    assert_eq!(focuser.status().await.unwrap().position, 500);
    assert_eq!(
        focuser.move_to(701).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    focuser.move_to(400).await.unwrap();
    assert_eq!(focuser.status().await.unwrap().position, 400);
    focuser.move_to(430).await.unwrap();
    focuser.halt().await.unwrap();
    assert_eq!(
        focuser.move_to(450).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(focuser.status().await.unwrap().position, 400);
    let writes = writes.lock().unwrap();
    assert_eq!(writes[1].1["Position"], "-100");
    assert_eq!(writes[2].1["Position"], "30");
    assert_eq!(writes[3].0, "halt");
}

#[tokio::test]
async fn filter_wheel_maps_moving_sentinel_and_validates_slots() {
    let (device, writes) = device(DeviceType::FilterWheel, CancellationToken::new()).await;
    let mut wheel = FilterWheel::new(device);
    wheel.connect().await.unwrap();
    assert_eq!(wheel.capabilities().await.unwrap().focus_offsets, [0, -10]);
    let moving = wheel.status().await.unwrap();
    assert!(moving.moving);
    assert!(moving.slot.is_none());
    assert_eq!(
        wheel.set_slot(2).await.unwrap_err().kind,
        ErrorKind::InvalidArgument
    );
    wheel.set_slot(1).await.unwrap();
    let current = wheel.status().await.unwrap();
    assert_eq!(current.slot, Some(1));
    assert_eq!(current.filter_name.as_deref(), Some("Ha"));
    let writes = writes.lock().unwrap();
    assert_eq!(writes[1].1["Position"], "1");
}
