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

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    root
}

fn provider(direct: Vec<String>) -> AlpacaProvider {
    AlpacaProvider::new(&AlpacaConfig {
        discover: false,
        direct,
        ..AlpacaConfig::default()
    })
    .unwrap()
}

/// IDs and shown names.
async fn found(provider: &AlpacaProvider, kind: DeviceKind) -> Vec<(String, String)> {
    provider
        .discover(kind)
        .await
        .unwrap()
        .into_iter()
        .map(|device| (device.id, device.display_name))
        .collect()
}

#[tokio::test]
async fn a_device_number_finds_a_device_of_a_server_without_a_list() {
    // No management API. Number 1 tells its name, number 2 only when connected, 3 is not there.
    let root = serve(
        Router::new()
            .route(
                "/api/v1/focuser/1/name",
                get(|| async { Json(json!({"ErrorNumber": 0, "Value": "Bare focuser"})) }),
            )
            .route(
                "/api/v1/focuser/2/name",
                get(|| async { Json(json!({"ErrorNumber": 0x407, "ErrorMessage": "offline"})) }),
            ),
    )
    .await;
    assert!(
        provider(vec![root.clone()])
            .discover(DeviceKind::Focuser)
            .await
            .is_err()
    );
    let provider = provider(
        (1..=3)
            .map(|number| format!("{root}/api/v1/focuser/{number}"))
            .collect(),
    );
    assert_eq!(
        found(&provider, DeviceKind::Focuser).await,
        [
            (format!("alpaca:{root}/focuser/1"), "Bare focuser".into()),
            (format!("alpaca:{root}/focuser/2"), "Focuser 2".into()),
        ]
    );
    // The address names a focuser and nothing else.
    assert_eq!(found(&provider, DeviceKind::Switch).await, Vec::new());
}

#[tokio::test]
async fn a_device_number_adds_nothing_to_a_server_that_lists_the_device() {
    let root = serve(
        Router::new()
            .route("/management/v1/configureddevices", get(configured))
            .route(
                "/api/v1/safetymonitor/0/name",
                get(|| async { Json(json!({"ErrorNumber": 0, "Value": "Other name"})) }),
            ),
    )
    .await;
    let provider = provider(vec![format!("{root}/api/v1/safetymonitor/0"), root]);
    assert_eq!(
        found(&provider, DeviceKind::SafetyMonitor).await,
        [(format!("alpaca:{SAFETY_ID}"), "Safety fixture".into())]
    );
}

#[tokio::test]
async fn devices_of_the_same_name_are_shown_with_their_number() {
    let root = serve(Router::new().route(
        "/management/v1/configureddevices",
        get(|| async {
            Json(json!({"ErrorNumber": 0, "Value": [
                {"DeviceNumber": 0, "DeviceType": "Focuser", "DeviceName": "Focuser"},
                {"DeviceNumber": 1, "DeviceType": "Focuser", "DeviceName": "Focuser"},
                {"DeviceNumber": 2, "DeviceType": "Focuser", "DeviceName": "Guide focuser"},
                {"DeviceNumber": 0, "DeviceType": "Switch", "DeviceName": "Focuser"},
            ]}))
        }),
    ))
    .await;
    let host = root.trim_start_matches("http://").to_owned();
    let provider = provider(vec![root]);
    let names =
        |found: Vec<(String, String)>| found.into_iter().map(|(_, name)| name).collect::<Vec<_>>();
    assert_eq!(
        names(found(&provider, DeviceKind::Focuser).await),
        [
            format!("Focuser ({host} #0)"),
            format!("Focuser ({host} #1)"),
            "Guide focuser".to_owned(),
        ]
    );
    assert_eq!(
        names(found(&provider, DeviceKind::Switch).await),
        ["Focuser"]
    );
}

#[test]
fn only_a_full_device_address_names_a_single_device() {
    use ferrosky_dev_alpaca::transport::{DeviceAddress, Endpoint};
    let parse = |url: &str| DeviceAddress::from_endpoint(&Endpoint::parse(url).unwrap());
    for (url, server, number) in [
        ("http://a:11111/api/v1/telescope/1", "http://a:11111/", 1),
        ("http://a:11111/api/v1/Telescope/0/", "http://a:11111/", 0),
        (
            "https://a/my%20mount/api/v1/telescope/7",
            "https://a/my%20mount/",
            7,
        ),
    ] {
        let device = parse(url).unwrap();
        assert_eq!(device.endpoint.url().as_str(), server);
        assert_eq!(device.device_type.name(), "Telescope");
        assert_eq!(device.number, number);
    }
    for url in [
        "http://a:11111",
        "http://a:11111/alpaca",
        "http://a:11111/api/v1/telescope",
        "http://a:11111/api/v1/telescope/x",
        "http://a:11111/api/v1/toaster/0",
        "http://a:11111/telescope/0",
    ] {
        assert!(parse(url).is_none(), "{url}");
    }
}
