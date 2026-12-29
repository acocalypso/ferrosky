// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A mount that knows neither the time, its site nor its position after power-on, behind a server
//! that now and then closes a connection without an answer.

use axum::{
    Form, Json, Router,
    extract::{Path, State},
    http::{HeaderValue, header::CONNECTION},
    response::{IntoResponse, Response},
    routing::get,
};
use ferrosky_core::{
    CancellationToken,
    coords::{Epoch, Equatorial, Site},
    kind::DeviceKind,
    units::Angle,
};
use ferrosky_dev_alpaca::{AlpacaConfig, AlpacaProvider};
use ferrosky_equipment::{DeviceManager, ManagerConfig, claims::ClaimConfig};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
};

type Values = Arc<Mutex<HashMap<String, Value>>>;

/// Every answer ends its connection, as small servers in devices do.
fn answer(body: Value) -> Response {
    let mut response = Json(body).into_response();
    response
        .headers_mut()
        .insert(CONNECTION, HeaderValue::from_static("close"));
    response
}

async fn configured() -> Response {
    answer(json!({"ErrorNumber": 0, "Value": [{
        "DeviceNumber": 0, "DeviceType": "Telescope", "DeviceName": "Unsynced",
        "UniqueID": "5b0c1d2e-3f40-4152-8a6b-7c8d9e0f1a2b"
    }]}))
}

async fn read(State(values): State<Values>, Path(member): Path<String>) -> Response {
    let set = values.lock().unwrap().get(&member).cloned();
    let value = match (set, member.as_str()) {
        (Some(value), _) => value,
        (None, "utcdate" | "sitelatitude" | "sitelongitude" | "siteelevation") => {
            return answer(json!({"ErrorNumber": 0x40b, "ErrorMessage": "not set yet"}));
        }
        // The DWARFLAB Draco has a number of its own for this.
        (None, "rightascension" | "declination") => {
            return answer(json!({"ErrorNumber": 0x501, "ErrorMessage": "no coordinates"}));
        }
        (None, "altitude" | "azimuth" | "siderealtime") => {
            return answer(json!({"ErrorNumber": 0x402, "ErrorMessage": "sync first"}));
        }
        (None, "alignmentmode" | "trackingrate") => json!(0),
        (None, "equatorialsystem") => json!(2),
        (None, "sideofpier") => json!(-1),
        (None, "trackingrates" | "supportedactions" | "axisrates") => json!([]),
        (None, "guideraterightascension" | "guideratedeclination") => json!(0.004),
        (None, "interfaceversion") => json!(3),
        (None, "cansync") => json!(true),
        (None, "name" | "description" | "driverinfo" | "driverversion") => json!("fixture"),
        _ => json!(false),
    };
    answer(json!({"ErrorNumber": 0, "Value": value}))
}

async fn write(
    State(values): State<Values>,
    Path(member): Path<String>,
    Form(fields): Form<HashMap<String, String>>,
) -> Response {
    let mut values = values.lock().unwrap();
    if member == "synctocoordinates" {
        for (name, field) in [
            ("rightascension", "RightAscension"),
            ("declination", "Declination"),
        ] {
            values.insert(name.into(), json!(fields[field].parse::<f64>().unwrap()));
        }
        for name in ["altitude", "azimuth", "siderealtime"] {
            values.insert(name.into(), json!(10.0));
        }
    } else {
        let (_, raw) = fields
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&member))
            .unwrap();
        let value = serde_json::from_str(raw).unwrap_or_else(|_| json!(raw));
        values.insert(member, value);
    }
    answer(json!({"ErrorNumber": 0}))
}

/// Forward each connection to `server`, but close every fifth one after reading the request.
async fn lossy(listener: TcpListener, server: std::net::SocketAddr) {
    let mut count = 0_u32;
    loop {
        let (mut client, _) = listener.accept().await.unwrap();
        count += 1;
        let drop_it = count.is_multiple_of(5);
        tokio::spawn(async move {
            if drop_it {
                let _ = client.read(&mut [0; 4096]).await;
                return;
            }
            let mut upstream = TcpStream::connect(server).await.unwrap();
            let _ = copy_bidirectional(&mut client, &mut upstream).await;
        });
    }
}

#[tokio::test]
async fn a_mount_without_a_position_connects_and_can_be_set_up() {
    let values = Values::default();
    let app = Router::new()
        .route("/management/v1/configureddevices", get(configured))
        .route("/api/v1/telescope/0/{member}", get(read).put(write))
        .with_state(values.clone());
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(server, app).await.unwrap() });
    let front = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", front.local_addr().unwrap());
    tokio::spawn(lossy(front, address));

    let provider = AlpacaProvider::new(&AlpacaConfig {
        discover: false,
        direct: vec![root],
        ..AlpacaConfig::default()
    })
    .unwrap();
    let claims = tempfile::tempdir().unwrap();
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(
            claims.path().to_path_buf(),
            "alpaca-unsynced",
        )),
        ..ManagerConfig::default()
    });
    manager.register_provider(Arc::new(provider));
    let id = manager.rescan(DeviceKind::Mount).await.unwrap()[0]
        .id
        .clone();
    let handle = manager
        .connect(DeviceKind::Mount, Some(&id), &CancellationToken::new())
        .await
        .unwrap();
    let mount = handle.as_mount().unwrap();

    let status = mount.state().status.unwrap();
    assert!(!status.pointing_known);
    assert_eq!(status.pointing(), None);
    assert!(status.alt.deg().is_nan());
    assert!(status.utc.is_none() && status.site.is_none() && status.time_to_meridian_s.is_none());

    mount
        .set_site(Site {
            latitude: Angle::from_deg(49.5),
            longitude: Angle::from_deg(349.0),
            elevation_m: 350.0,
        })
        .await
        .unwrap();
    mount.set_clock().await.unwrap();
    let status = mount.state().status.unwrap();
    assert!(!status.pointing_known);
    let site = status.site.unwrap();
    assert!(
        (site.longitude.deg() + 11.0).abs() < 1e-9,
        "east positive, -180 to 180"
    );
    assert!(status.clock_offset_s.unwrap().abs() < 30.0);
    let sent = values.lock().unwrap()["utcdate"].clone();
    assert!(sent.as_str().unwrap().ends_with('Z'), "{sent}");

    mount
        .sync(Equatorial {
            ra: Angle::from_deg(83.0),
            dec: Angle::from_deg(-5.0),
            epoch: Epoch::J2000,
        })
        .await
        .unwrap();
    let position = mount.state().status.unwrap().pointing().unwrap();
    assert!((position.ra.deg() - 83.0).abs() < 1e-6);
}
