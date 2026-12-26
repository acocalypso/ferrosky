// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Diagnostics bundle (T80): `POST /system/diagnostics` streams a zip with the daemon's state,
//! configuration, logs and crash reports (secrets redacted); `GET /system/diagnostics/preview`
//! lists what it would contain. Both need the `admin` scope: the bundle holds the configuration
//! and the logs. One bundle is created at a time; a second download meanwhile gets
//! `409 resource-busy`.

use std::io::Write;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::diagnostics::{self, BundleOptions};
use ferrosky_proto::{DiagnosticsOptions, DiagnosticsPreviewDto, Problem, ProblemCode, Scope};
use tokio::sync::mpsc;
use utoipa::OpenApi;

use crate::extract::{Json, OptJson, Query};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::images::{BinaryBody, channel_body, disposition};
use crate::server::RouteTable;

/// Bytes per chunk sent to the client.
const CHUNK: usize = 64 * 1024;

/// Diagnostics operations.
#[derive(OpenApi)]
#[openapi(paths(create_diagnostics, preview_diagnostics))]
pub struct Doc;

/// Register the diagnostics routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table =
        route!(RouteTable::new(), POST "/system/diagnostics" => create_diagnostics, Scope::Admin);
    route!(table, GET "/system/diagnostics/preview" => preview_diagnostics, Scope::Admin)
}

fn internal(error: &anyhow::Error) -> ApiProblem {
    if error.is::<diagnostics::Busy>() {
        return ApiProblem::new(ProblemCode::ResourceBusy, error.to_string())
            .with_reason("diagnostics-busy", &[]);
    }
    tracing::error!(error = %error, "diagnostics bundle failed");
    ApiProblem::new(
        ProblemCode::Internal,
        "the diagnostics bundle could not be prepared",
    )
}

/// Preview what a diagnostics bundle would contain.
#[utoipa::path(get, path = "/system/diagnostics/preview", operation_id = "previewDiagnostics", tag = "system",
    security(("bearer" = ["admin"])),
    params(DiagnosticsOptions),
    responses(
        (status = 200, description = "Files a bundle with these options would contain", body = DiagnosticsPreviewDto),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Bundle preparation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn preview_diagnostics(
    State(core): State<CoreHandle>,
    Query(options): Query<DiagnosticsOptions>,
) -> ApiResult<(
    [(axum::http::HeaderName, HeaderValue); 1],
    Json<DiagnosticsPreviewDto>,
)> {
    let bundle = diagnostics::prepare_preview(&core, BundleOptions::from_dto(&options))
        .await
        .map_err(|e| internal(&e))?;
    Ok((
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(bundle.preview()),
    ))
}

/// `io::Write` into the bounded body channel (blocking; the zip is written on a blocking
/// thread). Sends the rest on drop.
struct ChunkWriter {
    tx: mpsc::Sender<std::io::Result<Bytes>>,
    buf: Vec<u8>,
}

impl ChunkWriter {
    fn send_buf(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let chunk = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK));
        self.tx
            .blocking_send(Ok(Bytes::from(chunk)))
            .map_err(|_| std::io::ErrorKind::BrokenPipe.into())
    }
}

impl Write for ChunkWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let n = data.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        if self.buf.len() == CHUNK {
            self.send_buf()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send_buf()
    }
}

impl Drop for ChunkWriter {
    fn drop(&mut self) {
        let _ = self.send_buf();
    }
}

/// Download a diagnostics bundle (zip of logs and settings) for troubleshooting.
#[utoipa::path(post, path = "/system/diagnostics", operation_id = "createDiagnostics", tag = "system",
    security(("bearer" = ["admin"])),
    request_body(content = DiagnosticsOptions, description = "Bundle options; an empty body uses the defaults", content_type = "application/json"),
    responses(
        (status = 200, description = "Zip archive (`summary.json`, `config.toml`, `profiles/`, `equipment.json`, `state.json`, `logs/`, `guide-logs/`, `incidents/`, `crash/`, `README.txt`), streamed as an attachment named `ferrosky-diagnostics-<instance>-<yyyyMMdd-HHmmss>.zip`", body = BinaryBody, content_type = "application/zip"),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Another diagnostics bundle is being created (`resource-busy`)", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 500, description = "Bundle preparation failed", body = Problem, content_type = "application/problem+json")
    )
)]
async fn create_diagnostics(
    State(core): State<CoreHandle>,
    OptJson(options): OptJson<DiagnosticsOptions>,
) -> ApiResult<Response> {
    let options = BundleOptions::from_dto(&options.unwrap_or_default());
    let bundle = diagnostics::prepare(&core, options)
        .await
        .map_err(|e| internal(&e))?;
    let name = bundle.file_name().to_owned();
    let (tx, rx) = mpsc::channel(2);
    let writer = ChunkWriter {
        tx: tx.clone(),
        buf: Vec::with_capacity(CHUNK),
    };
    tokio::spawn(async move {
        if let Err(error) = bundle.write(&core, Box::new(writer)).await {
            tracing::warn!(error = %error, "diagnostics bundle download failed");
            // ends the body with an error instead of a truncated zip
            let _ = tx.send(Err(std::io::Error::other(error.to_string()))).await;
        }
    });
    let mut response = Response::new(channel_body(rx));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    headers.insert(header::CONTENT_DISPOSITION, disposition(&name));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}
