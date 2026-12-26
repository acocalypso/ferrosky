// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image routes (API.md sections 8 and 10.7).
//!
//! Files, generated FITS and raw pixels are streamed through a small bounded channel fed by a
//! blocking task, so a frame is never copied into one response buffer.

use crate::extract::{Json, Query};
use crate::map::images::{
    RawPreviewQuery, file_content_type, image, preview_params, problem_of, sensor_type_name,
    stars_dto, statistics_dto, summary, tilt_dto,
};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::RouteTable;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ferrosky_app::CoreHandle;
use ferrosky_core::frame::RawFrame;
use ferrosky_imaging::history::parse_cursor;
use ferrosky_imaging::prepare::compute_stats;
use ferrosky_imaging::{ImageFilter, Rendered};
use ferrosky_proto::{
    Image, ImageListQuery, ImageStarsDto, ImageStatisticsDto, ImageSummary, ImageTiltDto, Page,
    Problem, ProblemCode, Scope,
};
use serde::Deserialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use tokio::sync::mpsc;
use utoipa::openapi::schema::{KnownFormat, ObjectBuilder, SchemaFormat, Type};
use utoipa::openapi::{RefOr, Schema};
use utoipa::{PartialSchema, ToSchema};
use uuid::Uuid;

/// Size of one streamed chunk.
const CHUNK: usize = 256 * 1024;
/// Pixels per streamed chunk of `/pixels`.
const PIXEL_CHUNK: usize = 64 * 1024;
/// Default and largest histogram bin counts of `/stats`.
const DEFAULT_BINS: u32 = 256;
const MAX_BINS: u32 = 65_536;
/// Default and largest number of stars of `/stars` (the detector keeps no more).
const DEFAULT_STARS: u32 = 500;
const MAX_STARS: u32 = 4096;

/// Media type of `GET /images/{id}/pixels`.
pub const PIXELS_CONTENT_TYPE: &str = "application/vnd.ferrosky.pixels";

/// Binary response body (schema only).
pub struct BinaryBody;

impl PartialSchema for BinaryBody {
    fn schema() -> RefOr<Schema> {
        ObjectBuilder::new()
            .schema_type(Type::String)
            .format(Some(SchemaFormat::KnownFormat(KnownFormat::Binary)))
            .description(Some("Binary data"))
            .into()
    }
}
impl ToSchema for BinaryBody {}

type ChunkTx = mpsc::Sender<std::io::Result<Bytes>>;
type ChunkRx = mpsc::Receiver<std::io::Result<Bytes>>;

pub(crate) fn channel_body(rx: ChunkRx) -> Body {
    // `fuse`: the response compression layer polls the body once more after its end, and an
    // unfused `unfold` stream panics then (seen on gzip downloads of text guide logs).
    Body::from_stream(futures::StreamExt::fuse(futures::stream::unfold(
        rx,
        |mut rx| async move { rx.recv().await.map(|item| (item, rx)) },
    )))
}

/// `io::Write` that forwards `CHUNK`-sized pieces into a bounded channel (blocking when the
/// client is slow; failing with `BrokenPipe` when it has gone).
struct ChannelWriter {
    tx: ChunkTx,
    buf: Vec<u8>,
}

impl ChannelWriter {
    fn new(tx: ChunkTx) -> Self {
        Self {
            tx,
            buf: Vec::with_capacity(CHUNK),
        }
    }

    fn send_buf(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let b = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK));
        self.tx
            .blocking_send(Ok(Bytes::from(b)))
            .map_err(|_| std::io::ErrorKind::BrokenPipe.into())
    }
}

impl Write for ChannelWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        let written = data.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..written]);
        if self.buf.len() == CHUNK {
            self.send_buf()?;
        }
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.send_buf()
    }
}

fn parse_id(s: &str) -> ApiResult<Uuid> {
    Uuid::parse_str(s).map_err(|_| {
        ApiProblem::new(ProblemCode::ImageNotFound, format!("image {s} not found"))
            .with_reason("image-not-found", &[("id", s.to_owned())])
    })
}

/// Path extractor for `{id}`: a malformed id is an unknown image (404), not a 400.
#[derive(Debug, Clone, Copy)]
struct ImageId(Uuid);

impl<S: Send + Sync> axum::extract::FromRequestParts<S> for ImageId {
    type Rejection = ApiProblem;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        s: &S,
    ) -> Result<Self, Self::Rejection> {
        let axum::extract::Path(raw) = axum::extract::Path::<String>::from_request_parts(parts, s)
            .await
            .map_err(|e| {
                ApiProblem::new(ProblemCode::BadRequest, e.body_text())
                    .with_reason("request-path-invalid", &[])
            })?;
        parse_id(&raw).map(Self)
    }
}

fn header_value(s: &str) -> HeaderValue {
    HeaderValue::from_str(s).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// `Content-Disposition: attachment` with an ASCII-safe file name.
pub(crate) fn disposition(name: &str) -> HeaderValue {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect();
    header_value(&format!("attachment; filename=\"{safe}\""))
}

/// Result of evaluating a `Range` header against a representation of `len` bytes.
#[derive(Debug, PartialEq, Eq)]
enum RangeSpec {
    /// Serve everything (no header, other unit, several ranges or malformed).
    Full,
    /// Serve `start..=end`.
    Partial(u64, u64),
    /// Not satisfiable (416).
    Unsatisfiable,
}

fn parse_range(h: Option<&str>, len: u64) -> RangeSpec {
    let Some(spec) = h.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return RangeSpec::Full;
    };
    if spec.contains(',') {
        return RangeSpec::Full;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return RangeSpec::Full;
    };
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() {
        // suffix: the last n bytes
        let Ok(n) = b.parse::<u64>() else {
            return RangeSpec::Full;
        };
        if n == 0 || len == 0 {
            return RangeSpec::Unsatisfiable;
        }
        return RangeSpec::Partial(len.saturating_sub(n), len - 1);
    }
    let Ok(start) = a.parse::<u64>() else {
        return RangeSpec::Full;
    };
    let end = if b.is_empty() {
        u64::MAX
    } else if let Ok(e) = b.parse::<u64>() {
        e
    } else {
        return RangeSpec::Full;
    };
    if end < start {
        return RangeSpec::Full;
    }
    if start >= len {
        return RangeSpec::Unsatisfiable;
    }
    RangeSpec::Partial(start, end.min(len - 1))
}

/// Stream `start..=end` of a file through a channel.
pub(crate) fn stream_file(mut file: File, start: u64, end: u64) -> ChunkRx {
    let (tx, rx) = mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        let mut run = || -> std::io::Result<()> {
            if start > 0 {
                file.seek(SeekFrom::Start(start))?;
            }
            let mut left = end - start + 1;
            while left > 0 {
                let want = usize::try_from(left).unwrap_or(usize::MAX).min(CHUNK);
                let mut buf = vec![0u8; want];
                let n = file.read(&mut buf)?;
                if n == 0 {
                    return Err(std::io::ErrorKind::UnexpectedEof.into());
                }
                buf.truncate(n);
                left -= n as u64;
                if tx.blocking_send(Ok(Bytes::from(buf))).is_err() {
                    return Ok(()); // client went away
                }
            }
            Ok(())
        };
        if let Err(e) = run() {
            let _ = tx.blocking_send(Err(e));
        }
    });
    rx
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .map(|t| t.trim().trim_start_matches("W/"))
                .any(|t| t == "*" || t == etag)
        })
}

pub(crate) fn rendered_response(r: &Rendered, headers: &HeaderMap) -> Response {
    let etag = header_value(&r.etag);
    let mut resp = if etag_matches(headers, &r.etag) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let mut resp = Response::new(Body::from(r.bytes.clone()));
        resp.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(r.content_type),
        );
        resp
    };
    let h = resp.headers_mut();
    h.insert(header::ETAG, etag);
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    resp
}

// ---------------------------------------------------------------- handlers

/// List images, newest first.
#[utoipa::path(get, path = "/images", operation_id = "listImages", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("type" = Option<String>, Query, description = "light | dark | flat | bias | snapshot"),
        ("target" = Option<String>, Query, description = "Target name (case-insensitive)"),
        ("filter" = Option<String>, Query, description = "Filter name (case-insensitive)"),
        ("savedOnly" = Option<bool>, Query, description = "Only images stored on disk"),
        ("cursor" = Option<String>, Query, description = "Cursor from a previous page"),
        ("limit" = Option<u32>, Query, description = "Page size, default 50, max 500")
    ),
    responses(
        (status = 200, description = "A page of images", body = Page<ImageSummary>),
        (status = 400, description = "Malformed query or cursor", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json")
    ))]
async fn list_images(
    State(core): State<CoreHandle>,
    Query(q): Query<ImageListQuery>,
) -> ApiResult<Json<Page<ImageSummary>>> {
    if let Some(c) = &q.cursor
        && parse_cursor(c).is_none()
    {
        return Err(ApiProblem::new(ProblemCode::BadRequest, "malformed cursor")
            .with_reason("cursor-invalid", &[]));
    }
    let filter = ImageFilter {
        image_type: q.type_.map(crate::map::images::image_type),
        target: q.target.clone().filter(|s| !s.is_empty()),
        filter: q.filter.clone().filter(|s| !s.is_empty()),
        saved_only: q.saved_only.unwrap_or(false),
    };
    let limit = q.limit.unwrap_or(50).clamp(1, 500) as usize;
    let (items, next) = core
        .imaging()
        .catalog()
        .list(&filter, q.cursor.as_deref(), limit);
    Ok(Json(Page {
        items: items.iter().map(|r| summary(r)).collect(),
        next_cursor: next,
    }))
}

fn record(core: &CoreHandle, id: Uuid) -> ApiResult<std::sync::Arc<ferrosky_imaging::ImageRecord>> {
    core.imaging().record(id).ok_or_else(|| {
        ApiProblem::new(ProblemCode::ImageNotFound, format!("image {id} not found"))
            .with_reason("image-not-found", &[("id", id.to_string())])
    })
}

/// One image with metadata, statistics and file info.
#[utoipa::path(get, path = "/images/{id}", operation_id = "getImage", tag = "images",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Image id")),
    responses(
        (status = 200, description = "The image", body = Image),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image(State(core): State<CoreHandle>, ImageId(id): ImageId) -> ApiResult<Json<Image>> {
    Ok(Json(image(record(&core, id)?.as_ref())))
}

/// The image file (stored file with `Range` support; FITS generated on the fly when unsaved).
#[utoipa::path(get, path = "/images/{id}/file", operation_id = "getImageFile", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("Range" = Option<String>, Header, description = "Single byte range, e.g. `bytes=0-1023` (stored files only)")
    ),
    responses(
        (status = 200, description = "The whole file", content((BinaryBody = "application/fits"), (BinaryBody = "image/tiff"), (BinaryBody = "application/octet-stream"))),
        (status = 206, description = "The requested byte range", content((BinaryBody = "application/fits"), (BinaryBody = "image/tiff"), (BinaryBody = "application/octet-stream"))),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image, or its file is gone", body = Problem, content_type = "application/problem+json"),
        (status = 416, description = "Range not satisfiable", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_file(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let stored = core.imaging().open_file(id).map_err(|e| problem_of(&e))?;
    if let Some(f) = stored {
        let file = tokio::fs::File::open(&f.path).await.map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                ApiProblem::new(
                    ProblemCode::ImageNotFound,
                    format!("the file of image {id} no longer exists"),
                )
                .with_reason("image-file-missing", &[("id", id.to_string())])
            } else {
                crate::problem::from_kind(ferrosky_core::error::ErrorKind::Io, &e.to_string())
            }
        })?;
        let len = file
            .metadata()
            .await
            .map_err(|e| {
                crate::problem::from_kind(ferrosky_core::error::ErrorKind::Io, &e.to_string())
            })?
            .len();
        let name = f.relative.rsplit('/').next().unwrap_or(&f.relative);
        let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
        let (status, start, end) = match parse_range(range, len) {
            RangeSpec::Full => (StatusCode::OK, 0, len.saturating_sub(1)),
            RangeSpec::Partial(s, e) => (StatusCode::PARTIAL_CONTENT, s, e),
            RangeSpec::Unsatisfiable => {
                let mut problem = ApiProblem::new(
                    ProblemCode::BadRequest,
                    format!("range not satisfiable for a file of {len} bytes"),
                )
                .with_reason("range-not-satisfiable", &[("length", len.to_string())]);
                problem.0.status = StatusCode::RANGE_NOT_SATISFIABLE.as_u16();
                let mut r = problem.into_response();
                r.headers_mut().insert(
                    header::CONTENT_RANGE,
                    header_value(&format!("bytes */{len}")),
                );
                return Ok(r);
            }
        };
        let body = if len == 0 {
            Body::empty()
        } else {
            channel_body(stream_file(file.into_std().await, start, end))
        };
        let mut resp = Response::new(body);
        *resp.status_mut() = status;
        let h = resp.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(file_content_type(f.format)),
        );
        h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        h.insert(header::CONTENT_DISPOSITION, disposition(name));
        let sent = if len == 0 { 0 } else { end - start + 1 };
        h.insert(header::CONTENT_LENGTH, header_value(&sent.to_string()));
        if status == StatusCode::PARTIAL_CONTENT {
            h.insert(
                header::CONTENT_RANGE,
                header_value(&format!("bytes {start}-{end}/{len}")),
            );
        }
        return Ok(resp);
    }

    // Unsaved: generate the FITS on the fly (no temp file, no whole-file buffer).
    let img = core.imaging().frame(id).await.map_err(|e| problem_of(&e))?;
    let (tx, rx) = mpsc::channel(2);
    tokio::task::spawn_blocking(move || {
        let mut w = ChannelWriter::new(tx);
        let r =
            ferrosky_imageio::write_fits_to(&mut w, &img.frame, &img.meta).and_then(|_| w.flush());
        if let Err(e) = r
            && e.kind() != std::io::ErrorKind::BrokenPipe
        {
            let _ = w.tx.blocking_send(Err(e));
        }
    });
    let mut resp = Response::new(channel_body(rx));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/fits"),
    );
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    h.insert(
        header::CONTENT_DISPOSITION,
        disposition(&format!("{id}.fits")),
    );
    Ok(resp)
}

/// Stretched JPEG or PNG preview.
#[utoipa::path(get, path = "/images/{id}/preview", operation_id = "getImagePreview", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("width" = Option<u32>, Query, description = "Output width, clamped to [64, native]; aspect kept (default 1280)"),
        ("format" = Option<String>, Query, description = "jpeg (default) or png"),
        ("quality" = Option<u8>, Query, description = "JPEG quality 1..=100 (default 85)"),
        ("stretch" = Option<String>, Query, description = "auto (default) or none"),
        ("targetMedian" = Option<f64>, Query, description = "Stretch target median in (0, 1)"),
        ("shadowClipMad" = Option<f64>, Query, description = "Shadow clip in MADs from the median"),
        ("linked" = Option<bool>, Query, description = "Use one stretch for all colour channels"),
        ("debayer" = Option<String>, Query, description = "auto (default), none or a Bayer pattern (rggb, bggr, ...)"),
        ("If-None-Match" = Option<String>, Header, description = "ETag of a cached copy")
    ),
    responses(
        (status = 200, description = "Encoded preview; ETag = hash of id and parameters", body = BinaryBody, content_type = "image/jpeg"),
        (status = 304, description = "Not modified"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid parameter", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_preview(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    Query(q): Query<RawPreviewQuery>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let params = preview_params(&q, core.imaging().default_preview_params())?;
    let r = core
        .imaging()
        .render(id, params)
        .await
        .map_err(|e| problem_of(&e))?;
    Ok(rendered_response(&r, &headers))
}

/// 256 px JPEG thumbnail.
#[utoipa::path(get, path = "/images/{id}/thumbnail", operation_id = "getImageThumbnail", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("If-None-Match" = Option<String>, Header, description = "ETag of a cached copy")
    ),
    responses(
        (status = 200, description = "256 px wide JPEG", body = BinaryBody, content_type = "image/jpeg"),
        (status = 304, description = "Not modified"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_thumbnail(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let r = core
        .imaging()
        .thumbnail(id)
        .await
        .map_err(|e| problem_of(&e))?;
    Ok(rendered_response(&r, &headers))
}

/// Raw little-endian `u16` pixels.
#[utoipa::path(get, path = "/images/{id}/pixels", operation_id = "getImagePixels", tag = "images",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Image id")),
    responses(
        (status = 200,
            description = "Row-major little-endian u16 samples (width x height x 2 bytes). `X-Bayer-Offset` is `x,y` (two comma-separated integers, e.g. `0,1`); `X-Sensor-Type` is the lowercase sensor type (`monochrome`, `rggb`, ...).",
            body = BinaryBody, content_type = "application/vnd.ferrosky.pixels",
            headers(
                ("X-Width" = u32, description = "Width in pixels"),
                ("X-Height" = u32, description = "Height in pixels"),
                ("X-Bit-Depth" = u8, description = "Significant bits per sample"),
                ("X-Sensor-Type" = String, description = "Lowercase sensor type"),
                ("X-Bayer-Offset" = String, description = "`x,y`, e.g. `0,1`")
            )),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_pixels(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    headers: HeaderMap,
) -> ApiResult<Response> {
    record(&core, id)?;
    let etag = format!("\"{id}-pixels\"");
    if etag_matches(&headers, &etag) {
        let mut r = StatusCode::NOT_MODIFIED.into_response();
        r.headers_mut().insert(header::ETAG, header_value(&etag));
        return Ok(r);
    }
    let img = core.imaging().frame(id).await.map_err(|e| problem_of(&e))?;
    Ok(pixels_response(&img.frame, Some(&etag)))
}

pub(crate) fn pixels_response(f: &RawFrame, etag: Option<&str>) -> Response {
    let (tx, rx) = mpsc::channel(2);
    let len = f.pixels.len() as u64 * 2;
    let pixels = f.pixels.clone();
    tokio::task::spawn_blocking(move || {
        for chunk in pixels.chunks(PIXEL_CHUNK) {
            let mut v = Vec::with_capacity(chunk.len() * 2);
            for p in chunk {
                v.extend_from_slice(&p.to_le_bytes());
            }
            if tx.blocking_send(Ok(Bytes::from(v))).is_err() {
                return;
            }
        }
    });
    let mut resp = Response::new(channel_body(rx));
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(PIXELS_CONTENT_TYPE),
    );
    h.insert(header::CONTENT_LENGTH, header_value(&len.to_string()));
    if let Some(etag) = etag {
        h.insert(header::ETAG, header_value(etag));
    }
    let mut put = |name: &'static str, v: String| {
        h.insert(HeaderName::from_static(name), header_value(&v));
    };
    put("x-width", f.width.to_string());
    put("x-height", f.height.to_string());
    put("x-bit-depth", f.bit_depth.to_string());
    put("x-sensor-type", sensor_type_name(f.sensor_type));
    put(
        "x-bayer-offset",
        format!("{},{}", f.bayer_offset.0, f.bayer_offset.1),
    );
    resp
}

/// Query of `GET /images/{id}/stats`.
#[derive(Debug, Default, Deserialize)]
struct StatsQuery {
    bins: Option<u32>,
}

/// Statistics and the exact histogram.
#[utoipa::path(get, path = "/images/{id}/stats", operation_id = "getImageStats", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("bins" = Option<u32>, Query, description = "Histogram bins, default 256, max 65536")
    ),
    responses(
        (status = 200, description = "Statistics with an exact histogram re-binned over [0, 2^bitDepth - 1]", body = ImageStatisticsDto),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid bins", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_stats(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    Query(q): Query<StatsQuery>,
) -> ApiResult<Json<ImageStatisticsDto>> {
    let bins = q.bins.unwrap_or(DEFAULT_BINS);
    if bins == 0 || bins > MAX_BINS {
        return Err(ApiProblem::validation_one(
            "/bins",
            format!("bins must be in 1..={MAX_BINS}"),
        ));
    }
    let rec = record(&core, id)?;
    let stats = if let Some(stats) = rec.stats.clone() {
        tokio::task::spawn_blocking(move || statistics_dto(&stats, bins))
    } else {
        // Background statistics are not ready yet: compute from the frame.
        let img = core.imaging().frame(id).await.map_err(|e| problem_of(&e))?;
        tokio::task::spawn_blocking(move || statistics_dto(&compute_stats(&img.frame), bins))
    };
    stats.await.map(Json).map_err(|e| {
        crate::problem::from_kind(ferrosky_core::error::ErrorKind::Internal, &e.to_string())
    })
}

/// Query of `GET /images/{id}/stars`.
#[derive(Debug, Default, Deserialize)]
struct StarsQuery {
    limit: Option<u32>,
}

/// The stars of an image, measured on request.
#[utoipa::path(get, path = "/images/{id}/stars", operation_id = "getImageStars", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("limit" = Option<u32>, Query, description = "Stars to return, brightest first; default 500, max 4096")
    ),
    responses(
        (status = 200, description = "Positions and sizes of the stars", body = ImageStarsDto),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image, or it was not saved and has left memory", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid limit", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_stars(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    Query(q): Query<StarsQuery>,
) -> ApiResult<Json<ImageStarsDto>> {
    let limit = q.limit.unwrap_or(DEFAULT_STARS);
    if limit == 0 || limit > MAX_STARS {
        return Err(ApiProblem::validation_one(
            "/limit",
            format!("limit must be in 1..={MAX_STARS}"),
        ));
    }
    let rec = record(&core, id)?;
    let stars = core.imaging().stars(id).await.map_err(|e| problem_of(&e))?;
    Ok(Json(stars_dto(&rec, &stars, limit as usize)))
}

/// Star size in nine zones and the tilt they show.
#[utoipa::path(get, path = "/images/{id}/tilt", operation_id = "getImageTilt", tag = "images",
    security(("bearer" = ["read"])),
    params(("id" = Uuid, Path, description = "Image id")),
    responses(
        (status = 200, description = "Zones of the frame as the camera delivers it, and the tilt", body = ImageTiltDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image, or it was not saved and has left memory", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_tilt(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
) -> ApiResult<Json<ImageTiltDto>> {
    let rec = record(&core, id)?;
    let stars = core.imaging().stars(id).await.map_err(|e| problem_of(&e))?;
    Ok(Json(tilt_dto(&rec, &stars)))
}

/// Aberration inspector: nine crops of the corners, the sides and the centre.
#[utoipa::path(get, path = "/images/{id}/aberration", operation_id = "getImageAberration", tag = "images",
    security(("bearer" = ["read"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("If-None-Match" = Option<String>, Header, description = "ETag of a cached copy")
    ),
    responses(
        (status = 200, description = "Square JPEG: 3 x 3 crops at full resolution (256 px each, smaller for a small sensor) with 4 black pixels between them, stretched like the preview, as the camera delivers the frame", body = BinaryBody, content_type = "image/jpeg"),
        (status = 304, description = "Not modified"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image, or it was not saved and has left memory", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_image_aberration(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let r = core
        .imaging()
        .aberration(id)
        .await
        .map_err(|e| problem_of(&e))?;
    Ok(rendered_response(&r, &headers))
}

/// Query of `DELETE /images/{id}`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteQuery {
    delete_file: Option<bool>,
}

/// Remove an image from the catalog, optionally deleting its file.
#[utoipa::path(delete, path = "/images/{id}", operation_id = "deleteImage", tag = "images",
    security(("bearer" = ["control"])),
    params(
        ("id" = Uuid, Path, description = "Image id"),
        ("deleteFile" = Option<bool>, Query, description = "Also delete the stored file (default false)")
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 400, description = "Malformed query", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown image", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The current guide image is managed by the guider", body = Problem, content_type = "application/problem+json")
    ))]
async fn delete_image(
    State(core): State<CoreHandle>,
    ImageId(id): ImageId,
    Query(q): Query<DeleteQuery>,
) -> ApiResult<StatusCode> {
    core.imaging()
        .delete(id, q.delete_file.unwrap_or(false))
        .await
        .map_err(|e| problem_of(&e))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Image routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let t = RouteTable::new();
    let t = route!(t, GET "/images" => list_images, Scope::Read);
    let t = route!(t, GET "/images/{id}" => get_image, Scope::Read);
    let t = route!(t, DELETE "/images/{id}" => delete_image, Scope::Control);
    let t = route!(t, GET "/images/{id}/file" => get_image_file, Scope::Read);
    let t = route!(t, GET "/images/{id}/preview" => get_image_preview, Scope::Read);
    let t = route!(t, GET "/images/{id}/thumbnail" => get_image_thumbnail, Scope::Read);
    let t = route!(t, GET "/images/{id}/pixels" => get_image_pixels, Scope::Read);
    let t = route!(t, GET "/images/{id}/stats" => get_image_stats, Scope::Read);
    let t = route!(t, GET "/images/{id}/stars" => get_image_stars, Scope::Read);
    let t = route!(t, GET "/images/{id}/tilt" => get_image_tilt, Scope::Read);
    route!(t, GET "/images/{id}/aberration" => get_image_aberration, Scope::Read)
}

/// OpenAPI paths of this module.
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(
        list_images,
        get_image,
        delete_image,
        get_image_file,
        get_image_preview,
        get_image_thumbnail,
        get_image_pixels,
        get_image_stats,
        get_image_stars,
        get_image_tilt,
        get_image_aberration
    ),
    components(schemas(BinaryBody))
)]
pub struct Doc;

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn channel_body_can_be_polled_after_its_end() {
        use http_body_util::BodyExt as _;
        let (tx, rx) = mpsc::channel(2);
        tx.send(Ok(Bytes::from_static(b"log"))).await.unwrap();
        drop(tx);
        let mut body = channel_body(rx);
        let first = body.frame().await.unwrap().unwrap();
        assert_eq!(first.into_data().unwrap(), Bytes::from_static(b"log"));
        assert!(body.frame().await.is_none());
        // A compression encoder polls again after the end; this must not panic.
        assert!(body.frame().await.is_none());
    }

    #[test]
    fn range_parsing() {
        let r = |h: &str| parse_range(Some(h), 1000);
        assert_eq!(parse_range(None, 1000), RangeSpec::Full);
        assert_eq!(r("bytes=0-99"), RangeSpec::Partial(0, 99));
        assert_eq!(r("bytes=900-"), RangeSpec::Partial(900, 999));
        assert_eq!(r("bytes=990-5000"), RangeSpec::Partial(990, 999));
        assert_eq!(r("bytes=-100"), RangeSpec::Partial(900, 999));
        assert_eq!(r("bytes=-5000"), RangeSpec::Partial(0, 999));
        assert_eq!(r("bytes=1000-"), RangeSpec::Unsatisfiable);
        assert_eq!(r("bytes=-0"), RangeSpec::Unsatisfiable);
        assert_eq!(r("bytes=0-1,5-6"), RangeSpec::Full);
        assert_eq!(r("items=0-1"), RangeSpec::Full);
        assert_eq!(r("bytes=9-3"), RangeSpec::Full);
        assert_eq!(r("bytes=abc"), RangeSpec::Full);
    }

    #[test]
    fn disposition_is_sanitised() {
        let v = disposition("a\"b\\c é.fits");
        assert_eq!(v.to_str().unwrap(), "attachment; filename=\"a_b_c _.fits\"");
    }
}
