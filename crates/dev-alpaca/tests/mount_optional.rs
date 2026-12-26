// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A telescope that does not implement the optional `AlignmentMode` (`ITelescopeV3` allows it,
//! the Sky Simulator for ALPACA does so) still connects through the Alpaca provider.

use axum::{
    Form, Json, Router,
    extract::{Path, Query, State},
    routing::{MethodRouter, get},
};
use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_dev_alpaca::{AlpacaConfig, AlpacaProvider};
use ferrosky_equipment::claims::ClaimConfig;
use ferrosky_equipment::{AlignmentMode, DeviceManager, ManagerConfig};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const MOUNT_ID: &str = "9b0c1d2e-3f40-4152-8a6b-7c8d9e0f1a2b";

async fn configured() -> Json<Value> {
    Json(json!({
        "ErrorNumber": 0,
        "Value": [
            {"DeviceNumber": 0, "DeviceType": "Telescope", "DeviceName": "Telescope fixture", "UniqueID": MOUNT_ID}
        ]
    }))
}

type Connection = Arc<Mutex<bool>>;

async fn write_connection(
    State(connection): State<Connection>,
    Form(fields): Form<HashMap<String, String>>,
) -> Json<Value> {
    *connection.lock().unwrap() = fields["Connected"] == "true";
    Json(json!({"ErrorNumber": 0}))
}

async fn read_connection(State(connection): State<Connection>) -> Json<Value> {
    Json(json!({"ErrorNumber": 0, "Value": *connection.lock().unwrap()}))
}

fn connection() -> MethodRouter {
    get(read_connection)
        .put(write_connection)
        .with_state(Connection::default())
}

/// Plausible values for every telescope member the driver reads; `alignmentmode` is
/// reported as not implemented (0x400).
async fn member(
    Path(member): Path<String>,
    Query(fields): Query<HashMap<String, String>>,
) -> Json<Value> {
    let value = match member.as_str() {
        "alignmentmode" => {
            return Json(
                json!({"ErrorNumber": 0x400, "ErrorMessage": "Property or method not implemented"}),
            );
        }
        "canmoveaxis" => json!(true),
        "axisrates" if fields["Axis"] == "0" => json!([{"Minimum": 1.5, "Maximum": 1.5}]),
        "axisrates" => json!([{"Minimum": 2.0, "Maximum": 2.0}]),
        "trackingrates" | "supportedactions" => json!([]),
        "sitelatitude" => json!(50.0),
        "sitelongitude" => json!(8.0),
        "siteelevation" => json!(100.0),
        "equatorialsystem" => json!(1),
        "rightascension" => json!(1.0),
        "declination" => json!(10.0),
        "siderealtime" => json!(2.0),
        "altitude" => json!(30.0),
        "azimuth" => json!(120.0),
        "trackingrate" => json!(0),
        "sideofpier" => json!(99),
        "guideraterightascension" | "guideratedeclination" => json!(0.004_178),
        "utcdate" => json!("2026-11-30T12:00:00.000Z"),
        "interfaceversion" => json!(3),
        "name" | "description" | "driverinfo" | "driverversion" => json!("fixture"),
        _ => json!(false),
    };
    Json(json!({"ErrorNumber": 0, "Value": value}))
}

#[tokio::test]
async fn telescope_without_alignment_mode_connects_as_german_polar() {
    let app = Router::new()
        .route("/management/v1/configureddevices", get(configured))
        .route("/api/v1/telescope/0/connected", connection())
        .route("/api/v1/telescope/0/{member}", get(member));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let root = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let provider = Arc::new(
        AlpacaProvider::new(&AlpacaConfig {
            discover: false,
            direct: vec![root],
            ..AlpacaConfig::default()
        })
        .unwrap(),
    );
    let claim_root = tempfile::tempdir().unwrap();
    let manager = DeviceManager::new(ManagerConfig {
        claims: Some(ClaimConfig::new(
            claim_root.path().to_path_buf(),
            "alpaca-mount-fixture",
        )),
        ..ManagerConfig::default()
    });
    manager.register_provider(provider);
    let mounts = manager.rescan(DeviceKind::Mount).await.unwrap();
    assert_eq!(mounts.len(), 1);
    let handle = manager
        .connect(
            DeviceKind::Mount,
            Some(&mounts[0].id),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let state = handle.as_mount().unwrap().state();
    assert_eq!(
        state.status.unwrap().pier_side,
        ferrosky_core::coords::PierSide::Unknown
    );
    let capabilities = state.capabilities.unwrap();
    assert_eq!(capabilities.alignment_mode, AlignmentMode::GermanPolar);
    assert!(capabilities.can_move_primary_axis && capabilities.can_move_secondary_axis);
    assert_eq!(capabilities.axis_rates.len(), 1);
    let primary = &capabilities.axis_rates[0];
    assert!((primary.min_deg_s - 1.5).abs() < f64::EPSILON);
    assert!((primary.max_deg_s - 1.5).abs() < f64::EPSILON);
    server.abort();
}
