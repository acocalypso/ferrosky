// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Loopback coverage for management discovery and Alpaca HTTP commands.

use axum::{
    Form, Json, Router,
    extract::Query,
    routing::{get, put},
};
use ferrosky_ascom_model::{AscomError, DeviceType};
use ferrosky_core::error::ErrorKind;
use ferrosky_dev_alpaca::transport::{AlpacaClient, DeviceAddress, Endpoint};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio_util::sync::CancellationToken;

async fn start(router: Router) -> Endpoint {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Endpoint::from_socket(listener.local_addr().unwrap()).unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    endpoint
}

fn client() -> AlpacaClient {
    AlpacaClient::new(42, Duration::from_secs(1), Duration::from_secs(3)).unwrap()
}

fn device(endpoint: Endpoint) -> DeviceAddress {
    DeviceAddress {
        endpoint,
        device_type: DeviceType::Camera,
        number: 7,
    }
}

async fn configured() -> Json<Value> {
    Json(json!({
        "ErrorNumber": 0,
        "Value": [{
            "DeviceNumber": 7,
            "DeviceType": "Camera",
            "DeviceName": "Loopback Camera",
            "UniqueID": "77"
        }]
    }))
}

async fn connected(Query(params): Query<HashMap<String, String>>) -> Json<Value> {
    assert_eq!(params["ClientID"], "42");
    assert_eq!(params["ClientTransactionID"], "1");
    Json(json!({"ErrorNumber": 0, "ClientTransactionID": 1, "Value": true}))
}

async fn set_connection(Form(params): Form<HashMap<String, String>>) -> Json<Value> {
    assert_eq!(params["ClientID"], "42");
    assert_eq!(params["ClientTransactionID"], "2");
    assert_eq!(params["Connected"], "false");
    Json(json!({"ErrorNumber": 0, "ClientTransactionID": 2}))
}

#[tokio::test]
async fn direct_endpoint_reads_management_and_assigns_transaction_ids() {
    let endpoint = start(
        Router::new()
            .route("/management/v1/configureddevices", get(configured))
            .route(
                "/api/v1/camera/7/connected",
                get(connected).put(set_connection),
            ),
    )
    .await;
    let client = client();
    let cancel = CancellationToken::new();
    let configured = client.configured_devices(&endpoint, &cancel).await.unwrap();
    assert_eq!(configured[0].device_type(), Some(DeviceType::Camera));
    assert_eq!(configured[0].number, 7);
    assert_eq!(configured[0].unique_id.as_deref(), Some("77"));

    let address = device(endpoint);
    let connected = client
        .get::<bool>(&address, "connected", &[], &cancel)
        .await
        .unwrap();
    assert!(connected);
    client
        .put::<()>(&address, "connected", &[("Connected", "false")], &cancel)
        .await
        .unwrap();
}

#[tokio::test]
async fn preserves_driver_errors_and_rejects_wrong_transaction() {
    let address = device(start(Router::new()
        .route("/api/v1/camera/7/expose", put(|| async {
            Json(json!({"ErrorNumber": 1031, "ErrorMessage": "Camera is offline", "ClientTransactionID": 1}))
        }))
        .route("/api/v1/camera/7/connected", get(|| async {
            Json(json!({"ErrorNumber": 0, "ClientTransactionID": 5, "Value": true}))
        }))).await);
    let client = client();
    let cancel = CancellationToken::new();
    let error = client
        .put::<()>(&address, "expose", &[], &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotConnected);
    let source = error
        .source
        .as_deref()
        .unwrap()
        .downcast_ref::<AscomError>()
        .unwrap();
    assert_eq!(source.raw(), 1031);
    assert_eq!(
        client
            .get::<bool>(&address, "connected", &[], &cancel)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Driver
    );
}

#[tokio::test]
async fn honours_cancellation_while_waiting_for_response() {
    let address = device(
        start(Router::new().route(
            "/api/v1/camera/7/connected",
            get(|| async { std::future::pending::<Json<Value>>().await }),
        ))
        .await,
    );
    let cancel = CancellationToken::new();
    let cancel_request = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        cancel_request.cancel();
    });
    let error = client()
        .get::<bool>(&address, "connected", &[], &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
}

#[test]
fn validates_manual_endpoint_roots() {
    let endpoint = Endpoint::parse("http://0.0.0.0:32323/observatory").unwrap();
    assert_eq!(endpoint.url().as_str(), "http://0.0.0.0:32323/observatory/");
    assert!(Endpoint::parse("http://user:password@localhost:32323").is_err());
    assert!(Endpoint::parse("ftp://localhost").is_err());
    assert!(Endpoint::parse("http://localhost/?q=unexpected").is_err());
}

/// The Alpaca specification has no error number in the schema of the device list, and the server
/// of the DWARFLAB Draco leaves it out. An answer of a device must have one.
#[tokio::test]
async fn only_the_device_list_may_come_without_an_error_number() {
    let endpoint = start(
        Router::new()
            .route(
                "/management/v1/configureddevices",
                get(|| async {
                    Json(json!({
                        "Value": [
                            {
                                "DeviceName": "Draco TELE Camera", "DeviceType": "Camera",
                                "DeviceNumber": 0,
                                "UniqueID": "00000000-0000-8000-8000-000000000001"
                            },
                            {
                                "DeviceName": "Draco TELE Filter Wheel",
                                "DeviceType": "FilterWheel", "DeviceNumber": 0,
                                "UniqueID": "00000000-0000-8000-8000-000000000002"
                            }
                        ],
                        "ClientTransactionID": 0,
                        "ServerTransactionID": 5
                    }))
                }),
            )
            .route(
                "/api/v1/camera/7/connected",
                get(|| async { Json(json!({"ClientTransactionID": 1, "Value": true})) }),
            ),
    )
    .await;
    let client = client();
    let cancel = CancellationToken::new();
    let devices = client.configured_devices(&endpoint, &cancel).await.unwrap();
    assert_eq!(devices.len(), 2);
    assert_eq!(devices[1].device_type(), Some(DeviceType::FilterWheel));
    let error = client
        .get::<bool>(&device(endpoint), "connected", &[], &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
}
