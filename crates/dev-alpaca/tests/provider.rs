// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Safety and weather actors opened through the Alpaca provider on loopback.

use axum::{
    Form, Json, Router,
    extract::{Path, State},
    routing::{MethodRouter, get},
};
use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_dev_alpaca::{AlpacaConfig, AlpacaProvider};
use ferrosky_equipment::claims::ClaimConfig;
use ferrosky_equipment::{DeviceManager, DeviceProvider, ManagerConfig, WeatherSensor};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const SAFETY_ID: &str = "e415156b-79d7-4c11-a5c7-68fd177c95f4";
const WEATHER_ID: &str = "3620ca3f-1385-41ad-be56-6beee1abc1c2";

async fn configured() -> Json<Value> {
    Json(json!({
        "ErrorNumber": 0,
        "Value": [
            {"DeviceNumber": 0, "DeviceType": "SafetyMonitor", "DeviceName": "Safety fixture", "UniqueID": SAFETY_ID},
            {"DeviceNumber": 1, "DeviceType": "ObservingConditions", "DeviceName": "Weather fixture", "UniqueID": WEATHER_ID}
        ]
    }))
}

type Connection = Arc<Mutex<(bool, Option<bool>)>>;

async fn write_connection(
    State(connection): State<Connection>,
    Form(fields): Form<HashMap<String, String>>,
) -> Json<Value> {
    connection.lock().unwrap().1 = Some(fields["Connected"] == "true");
    Json(json!({"ErrorNumber": 0}))
}

async fn read_connection(State(connection): State<Connection>) -> Json<Value> {
    let mut connection = connection.lock().unwrap();
    let previous = connection.0;
    if let Some(pending) = connection.1.take() {
        connection.0 = pending;
    }
    Json(json!({"ErrorNumber": 0, "Value": previous}))
}

fn connection() -> MethodRouter {
    get(read_connection)
        .put(write_connection)
        .with_state(Connection::default())
}

async fn weather_reading(Path(member): Path<String>) -> Json<Value> {
    if member == "temperature" {
        return Json(json!({"ErrorNumber": 0, "Value": 12.5}));
    }
    if member == "humidity" {
        return Json(json!({"ErrorNumber": 0x402, "ErrorMessage": "Sensor warming"}));
    }
    Json(json!({"ErrorNumber": 0x400, "ErrorMessage": "Sensor unsupported"}))
}

#[tokio::test]
async fn sensors_are_discovered_claimable_and_report_typed_watch_state() {
    let app = Router::new()
        .route("/management/v1/configureddevices", get(configured))
        .route("/api/v1/safetymonitor/0/connected", connection())
        .route(
            "/api/v1/safetymonitor/0/issafe",
            get(|| async { Json(json!({"ErrorNumber": 0, "Value": false})) }),
        )
        .route("/api/v1/observingconditions/1/connected", connection())
        .route(
            "/api/v1/observingconditions/1/{member}",
            get(weather_reading),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let provider = Arc::new(
        AlpacaProvider::new(&AlpacaConfig {
            discover: false,
            direct: vec![root.clone(), root],
            ..AlpacaConfig::default()
        })
        .unwrap(),
    );
    let claim_root = tempfile::tempdir().unwrap();
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(
            claim_root.path().to_path_buf(),
            "alpaca-fixture",
        )),
        ..ManagerConfig::default()
    });
    manager.register_provider(provider.clone());
    let safety_devices = manager.rescan(DeviceKind::SafetyMonitor).await.unwrap();
    assert_eq!(safety_devices.len(), 1);
    let safety = &safety_devices[0];
    assert_eq!(safety.id, format!("alpaca:{SAFETY_ID}"));
    assert_eq!(
        provider.claim_key(safety).as_deref(),
        Some(safety.id.as_str())
    );
    let cancel = CancellationToken::new();

    let safety = manager
        .connect(DeviceKind::SafetyMonitor, Some(&safety.id), &cancel)
        .await
        .unwrap();
    assert_eq!(
        safety
            .as_safety_monitor()
            .unwrap()
            .state()
            .status
            .unwrap()
            .safe,
        Some(false)
    );

    let weather_id = format!("alpaca:{WEATHER_ID}");
    let weather = manager
        .connect(DeviceKind::Weather, Some(&weather_id), &cancel)
        .await
        .unwrap();
    let snapshot = weather.as_weather().unwrap().state();
    assert_eq!(
        snapshot.capabilities.unwrap().sensors,
        [WeatherSensor::Humidity, WeatherSensor::Temperature]
    );
    let readings = snapshot.status.unwrap().readings;
    assert_eq!(readings[0].value, None);
    assert_eq!(readings[1].value, Some(12.5));

    manager.shutdown().await;
    server.abort();
}

#[tokio::test]
async fn a_server_that_hangs_does_not_hide_the_devices_of_another() {
    let mut roots = Vec::new();
    for router in [
        Router::new().route("/management/v1/configureddevices", get(configured)),
        Router::new().route(
            "/management/v1/configureddevices",
            get(|| async { std::future::pending::<Json<Value>>().await }),
        ),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        roots.push(format!("http://{}", listener.local_addr().unwrap()));
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    }
    let claims = tempfile::tempdir().unwrap();
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(
            claims.path().to_path_buf(),
            "alpaca-fixture",
        )),
        ..ManagerConfig::default()
    });
    manager.register_provider(Arc::new(
        AlpacaProvider::new(&AlpacaConfig {
            discover: false,
            direct: roots,
            ..AlpacaConfig::default()
        })
        .unwrap(),
    ));
    let found = manager.rescan(DeviceKind::SafetyMonitor).await.unwrap();
    assert_eq!(found.len(), 1);
    manager.shutdown().await;
}
