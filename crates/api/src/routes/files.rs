// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! File browsing through directory capabilities.

use crate::extract::{Json, Path, Query};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::images::{BinaryBody, pixels_response};
use crate::server::RouteTable;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use ferrosky_app::CoreHandle;
use ferrosky_files::{Entry, FileBrowser};
use ferrosky_imageio::CardValue;
use ferrosky_imaging::prepare::{compute_stats, render_frame};
use ferrosky_proto::{
    AnyJson, FileEntry, FileHeaderCard, FileList, FilePathRequest, FileRenameRequest, FileRoots,
    ProblemCode, Scope, Timestamp,
};
use futures::{StreamExt, stream};
use serde::Deserialize;
use serde_json::json;
use std::io::{self, Write};
use tokio::io::AsyncReadExt;
use tokio::sync::mpsc;

const CHUNK: usize = 64 * 1024;

#[derive(Deserialize)]
struct RelativePath {
    path: String,
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    path: String,
    after: Option<String>,
    limit: Option<usize>,
}

pub(super) fn problem(error: &io::Error) -> ApiProblem {
    match error.kind() {
        io::ErrorKind::NotFound => ApiProblem::new(ProblemCode::NotFound, "file or root not found")
            .with_reason("file-not-found", &[]),
        io::ErrorKind::InvalidInput | io::ErrorKind::PermissionDenied => ApiProblem::new(
            ProblemCode::InvalidArgument,
            "invalid or inaccessible file path",
        )
        .with_reason("file-path-invalid", &[]),
        io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::Unsupported => {
            ApiProblem::new(
                ProblemCode::NotSupported,
                "unsupported or incomplete image file",
            )
            .with_reason("file-image-unsupported", &[])
        }
        _ => {
            tracing::debug!(%error, "file operation failed");
            ApiProblem::new(ProblemCode::Internal, "file operation failed")
        }
    }
}

async fn file_io<T: Send + 'static>(
    core: CoreHandle,
    function: impl FnOnce(&FileBrowser) -> io::Result<T> + Send + 'static,
) -> ApiResult<T> {
    blocking_io(move || function(core.files())).await
}

async fn blocking_io<T: Send + 'static>(
    function: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(function)
        .await
        .map_err(|_| ApiProblem::new(ProblemCode::Internal, "file operation task failed"))?
        .map_err(|error| problem(&error))
}

fn dto(entry: Entry) -> FileEntry {
    FileEntry {
        name: entry.name,
        directory: entry.directory,
        size_bytes: entry.size_bytes,
        modified_at: entry
            .modified_at
            .and_then(|time| jiff::Timestamp::try_from(time).ok())
            .map(Timestamp),
    }
}

/// Folders that can be browsed through the file manager.
#[utoipa::path(get, path = "/files", operation_id = "listFileRoots", tag = "files",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Configured aliases", body = FileRoots)))]
async fn roots(State(core): State<CoreHandle>) -> Json<FileRoots> {
    Json(FileRoots {
        roots: core.files().roots().map(str::to_owned).collect(),
    })
}

/// List the files and subfolders of a folder.
#[utoipa::path(get, path = "/files/{root}/list", operation_id = "listFiles", tag = "files",
    security(("bearer" = ["read"])),
    params(("root" = String, Path), ("path" = Option<String>, Query), ("after" = Option<String>, Query), ("limit" = Option<u32>, Query)),
    responses((status = 200, description = "Directory listing", body = FileList)))]
async fn list(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<ListQuery>,
) -> ApiResult<Json<FileList>> {
    let (entries, more) = file_io(core, move |files| {
        files.list(
            &root,
            &query.path,
            query.after.as_deref(),
            query.limit.unwrap_or(100),
        )
    })
    .await?;
    let next_after = if more {
        entries.last().map(|entry| entry.name.clone())
    } else {
        None
    };
    Ok(Json(FileList {
        entries: entries.into_iter().map(dto).collect(),
        next_after,
    }))
}

/// Size, type and modification time of one file or folder.
#[utoipa::path(get, path = "/files/{root}/stat", operation_id = "statFile", tag = "files",
    security(("bearer" = ["read"])),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 200, description = "File metadata", body = FileEntry)))]
async fn stat(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
) -> ApiResult<Json<FileEntry>> {
    Ok(Json(dto(file_io(core, move |files| {
        files.stat(&root, &query.path)
    })
    .await?)))
}

/// Download a file, for example a saved FITS image.
#[utoipa::path(get, path = "/files/{root}/download", operation_id = "downloadFile", tag = "files",
    security(("bearer" = ["read"])),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 200, description = "Streamed file", body = BinaryBody, content_type = "application/octet-stream")))]
async fn download(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
) -> ApiResult<Response> {
    let path = query.path;
    let (file, size) = file_io(core, move |files| {
        let file = files.read(&root, &path)?;
        let size = file.metadata()?.len();
        Ok((file, size))
    })
    .await?;
    let data = stream::try_unfold(
        (tokio::fs::File::from_std(file), size),
        |(mut file, remaining)| async move {
            if remaining == 0 {
                return Ok(None);
            }
            let mut bytes = vec![0; remaining.min(CHUNK as u64) as usize];
            file.read_exact(&mut bytes).await?;
            let pending = remaining - bytes.len() as u64;
            Ok::<_, io::Error>(Some((Bytes::from(bytes), (file, pending))))
        },
    );
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/octet-stream"),
            ),
            (header::CONTENT_LENGTH, HeaderValue::from(size)),
        ],
        Body::from_stream(data),
    )
        .into_response())
}

/// Create a new folder.
#[utoipa::path(post, path = "/files/{root}/mkdir", operation_id = "createDirectory", tag = "files",
    security(("bearer" = ["admin"])), request_body = FilePathRequest,
    params(("root" = String, Path)),
    responses((status = 204, description = "Directory created")))]
async fn mkdir(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Json(request): Json<FilePathRequest>,
) -> ApiResult<StatusCode> {
    file_io(core, move |files| files.mkdir(&root, &request.path)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Rename or move a file or folder within one root; an existing target file is replaced.
#[utoipa::path(post, path = "/files/{root}/rename", operation_id = "renameFile", tag = "files",
    security(("bearer" = ["admin"])), request_body = FileRenameRequest,
    params(("root" = String, Path)),
    responses((status = 204, description = "Entry renamed")))]
async fn rename(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Json(request): Json<FileRenameRequest>,
) -> ApiResult<StatusCode> {
    file_io(core, move |files| {
        files.rename(&root, &request.from, &request.to)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Delete a file or an empty folder.
#[utoipa::path(delete, path = "/files/{root}/entry", operation_id = "deleteFile", tag = "files",
    security(("bearer" = ["admin"])),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 204, description = "File or empty directory removed")))]
async fn delete(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
) -> ApiResult<StatusCode> {
    file_io(core, move |files| files.delete(&root, &query.path)).await?;
    Ok(StatusCode::NO_CONTENT)
}

enum Part {
    Data(Bytes),
    Complete,
}

/// Upload a file into a folder, replacing a file of the same name.
#[utoipa::path(put, path = "/files/{root}/upload", operation_id = "uploadFile", tag = "files",
    security(("bearer" = ["admin"])),
    request_body(content = BinaryBody, content_type = "application/octet-stream"),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 204, description = "File uploaded")))]
async fn upload(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
    body: Body,
) -> ApiResult<StatusCode> {
    let max = core.config().files.max_upload_bytes;
    let (send, mut receive) = mpsc::channel(2);
    let task = tokio::task::spawn_blocking(move || {
        let (file, upload) = core.files().begin_upload(&root, &query.path)?;
        let mut file = file;
        while let Some(part) = receive.blocking_recv() {
            match part {
                Part::Data(bytes) => file.write_all(&bytes)?,
                Part::Complete => return upload.commit(file),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "upload interrupted",
        ))
    });
    let mut body = body.into_data_stream();
    let mut size = 0_u64;
    let mut accepted = true;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| {
            ApiProblem::new(ProblemCode::BadRequest, "invalid upload body")
                .with_reason("upload-invalid", &[])
        })?;
        size = size.saturating_add(chunk.len() as u64);
        if size > max {
            return Err(ApiProblem::new(
                ProblemCode::BadRequest,
                "upload exceeds configured size limit",
            )
            .with_reason("upload-too-large", &[]));
        }
        if send.send(Part::Data(chunk)).await.is_err() {
            accepted = false;
            break;
        }
    }
    if accepted {
        let _ = send.send(Part::Complete).await;
    }
    drop(send);
    task.await
        .map_err(|_| ApiProblem::new(ProblemCode::Internal, "upload task failed"))?
        .map_err(|error| problem(&error))?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stretched preview picture of an image file on disk.
#[utoipa::path(get, path = "/files/{root}/preview", operation_id = "previewFile", tag = "files",
    security(("bearer" = ["read"])),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 200, description = "Image preview", body = BinaryBody, content_type = "image/jpeg")))]
async fn preview(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
) -> ApiResult<Response> {
    let mut params = core.imaging().default_preview_params();
    params.width = Some(params.width.unwrap_or(1280).min(1280));
    let debayer = core.profiles().active().settings.preview.debayer;
    let output = blocking_io(move || {
        let (frame, _) = core.read_root_image(&root, &query.path)?;
        render_frame(&frame, &compute_stats(&frame), &params, debayer).map_err(io::Error::other)
    })
    .await?;
    Ok((
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static(output.content_type),
        )],
        output.bytes,
    )
        .into_response())
}

/// Raw pixel data of an image file on disk.
#[utoipa::path(get, path = "/files/{root}/pixels", operation_id = "getFilePixels", tag = "files",
    security(("bearer" = ["read"])),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 200, description = "Raw little-endian u16 pixels", body = BinaryBody, content_type = "application/vnd.ferrosky.pixels")))]
async fn pixels(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
) -> ApiResult<Response> {
    let (frame, _) = blocking_io(move || core.read_root_image(&root, &query.path)).await?;
    Ok(pixels_response(&frame, None))
}

/// FITS header keywords and metadata of an image file.
#[utoipa::path(get, path = "/files/{root}/header", operation_id = "getFileHeader", tag = "files",
    security(("bearer" = ["read"])),
    params(("root" = String, Path), ("path" = String, Query)),
    responses((status = 200, description = "FITS-compatible metadata", body = Vec<FileHeaderCard>)))]
async fn file_header(
    State(core): State<CoreHandle>,
    Path(root): Path<String>,
    Query(query): Query<RelativePath>,
) -> ApiResult<Json<Vec<FileHeaderCard>>> {
    let (_, cards) = blocking_io(move || core.read_root_image(&root, &query.path)).await?;
    Ok(Json(
        cards
            .into_iter()
            .map(|card| FileHeaderCard {
                key: card.key,
                value: AnyJson(match card.value {
                    CardValue::Str(value) => json!(value),
                    CardValue::Int(value) => json!(value),
                    CardValue::Float(value) => json!(value),
                    CardValue::Bool(value) => json!(value),
                }),
                comment: card.comment,
            })
            .collect(),
    ))
}

pub(crate) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/files" => roots, Scope::Read);
    let table = route!(table, GET "/files/{root}/list" => list, Scope::Read);
    let table = route!(table, GET "/files/{root}/stat" => stat, Scope::Read);
    let table = route!(table, GET "/files/{root}/download" => download, Scope::Read);
    let table = route!(table, POST "/files/{root}/mkdir" => mkdir, Scope::Admin);
    let table = route!(table, POST "/files/{root}/rename" => rename, Scope::Admin);
    let table = route!(table, DELETE "/files/{root}/entry" => delete, Scope::Admin);
    let table = route!(table, PUT "/files/{root}/upload" => upload, Scope::Admin);
    let table = route!(table, GET "/files/{root}/preview" => preview, Scope::Read);
    let table = route!(table, GET "/files/{root}/pixels" => pixels, Scope::Read);
    route!(table, GET "/files/{root}/header" => file_header, Scope::Read)
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(
    roots,
    list,
    stat,
    download,
    mkdir,
    rename,
    delete,
    upload,
    preview,
    pixels,
    file_header
))]
pub(crate) struct Doc;
