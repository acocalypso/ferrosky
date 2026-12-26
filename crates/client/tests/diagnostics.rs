// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Client tests of the diagnostics bundle methods against an in-test axum server.

use axum::Router;
use axum::extract::Query;
use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use ferrosky_client::{Client, ClientConfig};
use ferrosky_proto::{DiagnosticsOptions, DiagnosticsPreviewDto};
use serde_json::{Value, json};

async fn preview(Query(q): Query<DiagnosticsOptions>) -> axum::Json<Value> {
    axum::Json(json!({
        "fileName": "ferrosky-diagnostics-x-20261202-120000.zip",
        "files": [{"path": "summary.json", "sizeBytes": 10, "estimated": false}],
        "totalBytes": 10,
        "options": q,
        "redactions": ["the home directory is replaced by ~"],
    }))
}

async fn bundle(axum::Json(body): axum::Json<Value>) -> impl IntoResponse {
    assert_eq!(body["days"], 2);
    assert_eq!(body["includeIncidents"], true);
    (
        [
            (header::CONTENT_TYPE, "application/zip"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"ferrosky-diagnostics-x-20261202-120000.zip\"",
            ),
        ],
        b"PK\x05\x06zip".to_vec(),
    )
}

#[tokio::test]
async fn diagnostics_preview_and_bundle() {
    let app = Router::new()
        .route("/api/v1/system/diagnostics/preview", get(preview))
        .route("/api/v1/system/diagnostics", post(bundle));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::new(ClientConfig::new(format!("http://{addr}").parse().unwrap())).unwrap();

    let options = DiagnosticsOptions {
        days: Some(2),
        include_guide_logs: Some(false),
        include_incidents: Some(true),
        include_location: None,
        include_site_names: None,
    };
    let p: DiagnosticsPreviewDto = client.system_diagnostics_preview(&options).await.unwrap();
    assert_eq!(p.files[0].path, "summary.json");
    assert_eq!(p.options.days, Some(2));
    assert_eq!(p.options.include_guide_logs, Some(false));
    assert_eq!(p.options.include_location, None);

    let b = client.system_diagnostics(&options).await.unwrap();
    assert_eq!(
        b.file_name.as_deref(),
        Some("ferrosky-diagnostics-x-20261202-120000.zip")
    );
    assert_eq!(&b.zip[..], b"PK\x05\x06zip");
}
