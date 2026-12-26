// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugin routes (P1, T168): installed plugins, the cached catalogue, install, update, rollback
//! and remove jobs, enable, disable, start and stop, logs, declarative panels and the proxy to a
//! plugin's own routes.
//!
//! Install and update ask for the requested permissions with a prompt (`POST /prompts/{id}/answer`,
//! option 0 installs), unless `?acceptPermissions=true` grants them at once. An upload is
//! `multipart/form-data` with the parts `archive`, `signature` (the `.minisig` text) and optional
//! `publicKey` and `enable`; it is written to `<data>/plugins/.uploads/<uuid>/` and removed when the
//! job ends.

use std::collections::BTreeMap;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{FromRequest, Multipart, Request, State};
use axum::http::header;
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use ferrosky_app::CoreHandle;
use ferrosky_app::jobs::JobSnapshot;
use ferrosky_app::plugins::{
    Approval, GrantedPermissions, InstallRequest, InstallSource, PermissionRequest, PluginError,
    PluginInfo, ProxyCall, TrustLevel,
};
use ferrosky_app::prompt::{PromptKind, PromptResolution};
use ferrosky_core::CancellationToken;
use ferrosky_plugin_meta::{MAX_ARCHIVE_SIZE, Permissions, PluginScope};
use ferrosky_proto::plugin::MAX_BODY_LEN;
use ferrosky_proto::{
    Job, PluginApprovalDto, PluginCatalogDto, PluginCatalogEntryDto, PluginCatalogReleaseDto,
    PluginDto, PluginExtensionItemDto, PluginExtensionsDto, PluginGrantedPermissionsDto,
    PluginHealthDto, PluginInstallRequest, PluginListDto, PluginLogsDto, PluginPermissionsDto,
    PluginRegisteredDto, PluginRoutePermissionDto, PluginStateDto, PluginTrustDto, PluginUiDto,
    PluginUpdateRequest, Problem, ProblemCode, Scope,
};
use serde::Deserialize;
use tokio::io::AsyncWriteExt as _;
use utoipa::{IntoParams, OpenApi};

use crate::auth::{Principal, require};
use crate::extract::{Json, OptJson, Path, PreferWait, Query};
use crate::routes::images::BinaryBody;
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Longest accepted `signature` part.
const MAX_SIGNATURE_LEN: usize = 64 * 1024;
/// Longest accepted small text part (`publicKey`, `enable`).
const MAX_TEXT_PART_LEN: usize = 4 * 1024;
/// How long the permission prompt waits before it declines.
const PROMPT_TIMEOUT: Duration = Duration::from_secs(600);
/// How long an upload directory may wait for its job before it is removed anyway.
const UPLOAD_KEEP: Duration = Duration::from_hours(24);
/// Default and largest `tail` of the logs route.
const DEFAULT_TAIL: usize = 200;
/// Job failure reasons that `Prefer: wait` turns into a `422` problem.
const VERIFY_REASONS: [&str; 4] = [
    "plugin-signature-invalid",
    "plugin-hash-mismatch",
    "plugin-incompatible",
    "plugin-invalid",
];

/// Plugin operations.
#[derive(OpenApi)]
#[openapi(
    paths(
        list_plugins,
        get_plugin,
        plugin_catalog,
        install_plugin,
        update_plugin,
        rollback_plugin,
        remove_plugin,
        enable_plugin,
        disable_plugin,
        start_plugin,
        stop_plugin,
        plugin_logs,
        plugin_ui,
        plugin_api_get,
        plugin_api_post,
        plugin_api_put,
        plugin_api_patch,
        plugin_api_delete
    ),
    components(schemas(
        PluginDto,
        PluginListDto,
        PluginCatalogDto,
        PluginInstallRequest,
        PluginUpdateRequest,
        PluginLogsDto,
        PluginUiDto
    ))
)]
pub struct Doc;

/// Register the plugin routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    // Uploads: an archive of up to 256 MiB plus the signature and the multipart framing.
    let uploads =
        route!(RouteTable::new(), POST "/plugins/install" => install_plugin, Scope::Admin);
    let uploads = route!(uploads, POST "/plugins/{id}/update" => update_plugin, Scope::Admin)
        .with_body_limit(usize::try_from(MAX_ARCHIVE_SIZE).unwrap_or(usize::MAX) + 1024 * 1024);
    // Proxied requests: the plugin channel carries at most MAX_BODY_LEN bytes of body.
    let proxy = "/plugins/{id}/api/{*path}";
    let api = route!(RouteTable::new(), GET proxy => plugin_api_get, Scope::Read);
    let api = route!(api, POST proxy => plugin_api_post, Scope::Read);
    let api = route!(api, PUT proxy => plugin_api_put, Scope::Read);
    let api = route!(api, PATCH proxy => plugin_api_patch, Scope::Read);
    let api =
        route!(api, DELETE proxy => plugin_api_delete, Scope::Read).with_body_limit(MAX_BODY_LEN);
    let t = route!(RouteTable::new(), GET "/plugins" => list_plugins, Scope::Read);
    let t = route!(t, GET "/plugins/catalog" => plugin_catalog, Scope::Read);
    let t = route!(t, GET "/plugins/{id}" => get_plugin, Scope::Read);
    let t = route!(t, DELETE "/plugins/{id}" => remove_plugin, Scope::Admin);
    let t = route!(t, POST "/plugins/{id}/rollback" => rollback_plugin, Scope::Admin);
    let t = route!(t, POST "/plugins/{id}/enable" => enable_plugin, Scope::Admin);
    let t = route!(t, POST "/plugins/{id}/disable" => disable_plugin, Scope::Admin);
    let t = route!(t, POST "/plugins/{id}/start" => start_plugin, Scope::Control);
    let t = route!(t, POST "/plugins/{id}/stop" => stop_plugin, Scope::Control);
    let t = route!(t, GET "/plugins/{id}/logs" => plugin_logs, Scope::Read);
    let t = route!(t, GET "/plugins/{id}/ui" => plugin_ui, Scope::Read);
    t.merge(uploads).merge(api)
}

// ----- mapping -----

fn trust_dto(t: TrustLevel) -> PluginTrustDto {
    match t {
        TrustLevel::Official => PluginTrustDto::Official,
        TrustLevel::Catalog => PluginTrustDto::Catalog,
        TrustLevel::Unlisted => PluginTrustDto::Unlisted,
    }
}

fn scope_of(s: PluginScope) -> Scope {
    match s {
        PluginScope::Read => Scope::Read,
        PluginScope::Control => Scope::Control,
        PluginScope::Admin => Scope::Admin,
    }
}

fn permissions_dto(p: &Permissions) -> PluginPermissionsDto {
    PluginPermissionsDto {
        network: p.network,
        frame_stream: p.frame_stream,
        devices: p.devices.clone(),
        routes: p
            .routes
            .iter()
            .map(|r| PluginRoutePermissionDto {
                path: r.path.clone(),
                scope: scope_of(r.scope),
            })
            .collect(),
    }
}

/// What the user is asked to approve.
pub(crate) fn approval_dto(r: &PermissionRequest) -> PluginApprovalDto {
    PluginApprovalDto {
        id: r.id.clone(),
        name: r.name.clone(),
        version: r.version.clone(),
        update_from: r.update_from.clone(),
        trust: trust_dto(r.trust),
        scope: scope_of(r.scope),
        permissions: permissions_dto(&r.permissions),
    }
}

/// The DTO of an installed plugin.
#[must_use]
pub fn plugin_dto(p: &PluginInfo) -> PluginDto {
    let ext = &p.extensions;
    let item = |kind: &str, name: &str, description: &str| PluginExtensionItemDto {
        kind: kind.to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
    };
    PluginDto {
        id: p.id.clone(),
        name: p.name.clone(),
        version: p.version.clone(),
        previous_version: p.previous_version.clone(),
        license: p.license.clone(),
        repository: p.repository.clone(),
        trust: trust_dto(p.trust),
        enabled: p.enabled,
        state: PluginStateDto {
            state: p.state.state,
            pid: p.state.pid,
            crashes: p.state.crashes,
            restart_in_ms: p.state.restart_in_ms,
            error: p.state.error.clone(),
        },
        scope: scope_of(p.scope),
        permissions: permissions_dto(&p.permissions),
        granted: PluginGrantedPermissionsDto {
            network: p.granted.network,
            frame_stream: p.granted.frame_stream,
            devices: p.granted.devices.clone(),
        },
        extensions: PluginExtensionsDto {
            instructions: ext
                .instructions
                .iter()
                .map(|d| item(&d.kind, &d.name, &d.description))
                .collect(),
            triggers: ext
                .triggers
                .iter()
                .map(|d| item(&d.kind, &d.name, &d.description))
                .collect(),
            settings: ext.settings.is_some(),
            panels: u32::try_from(ext.panels.len()).unwrap_or(u32::MAX),
        },
        registered: p.registered.as_ref().map(|r| PluginRegisteredDto {
            instructions: r.instructions.clone(),
            triggers: r.triggers.clone(),
            settings: r.settings,
            panels: r.panels.clone(),
            routes: r.routes.clone(),
        }),
        health: p.health.as_ref().map(|h| PluginHealthDto {
            ok: h.ok,
            message: h.message.clone(),
        }),
        in_use: p.in_use,
    }
}

/// The problem for a plugin error. Reasons: `plugin-unknown` (404), `plugin-in-use`,
/// `plugin-busy`, `plugin-already-installed`, `plugin-no-previous-version`,
/// `plugin-catalog-unavailable` (409), `plugin-unavailable` (502), `plugin-permission-denied`
/// (403), `plugin-incompatible`, `plugin-signature-invalid`, `plugin-hash-mismatch`,
/// `plugin-invalid` and `plugin-catalog-invalid` (422), `plugin-download-failed`.
#[must_use]
pub fn plugin_problem(e: &PluginError, id: &str) -> ApiProblem {
    let args = [("plugin", id.to_owned())];
    let detail = e.to_string();
    match e {
        PluginError::Unknown(_) => {
            ApiProblem::new(ProblemCode::NotFound, detail).with_reason("plugin-unknown", &args)
        }
        PluginError::AlreadyInstalled { id, .. } => {
            ApiProblem::new(ProblemCode::InvalidState, detail)
                .with_reason("plugin-already-installed", &[("plugin", id.clone())])
        }
        PluginError::Incompatible(_) => ApiProblem::new(ProblemCode::ValidationFailed, detail)
            .with_reason("plugin-incompatible", &args),
        PluginError::SignatureInvalid(_) => ApiProblem::new(ProblemCode::ValidationFailed, detail)
            .with_reason("plugin-signature-invalid", &args),
        PluginError::HashMismatch(_) => ApiProblem::new(ProblemCode::ValidationFailed, detail)
            .with_reason("plugin-hash-mismatch", &args),
        PluginError::InUse(_) => {
            ApiProblem::new(ProblemCode::InvalidState, detail).with_reason("plugin-in-use", &args)
        }
        PluginError::Busy(_) => {
            ApiProblem::new(ProblemCode::ResourceBusy, detail).with_reason("plugin-busy", &args)
        }
        PluginError::Unavailable(_) => ApiProblem::new(ProblemCode::DriverError, detail)
            .with_reason("plugin-unavailable", &args),
        PluginError::PermissionDenied(_) => ApiProblem::new(ProblemCode::Forbidden, detail)
            .with_reason("plugin-permission-denied", &args),
        PluginError::Invalid(_) => ApiProblem::new(ProblemCode::ValidationFailed, detail)
            .with_reason("plugin-invalid", &args),
        PluginError::NoPreviousVersion(_) => ApiProblem::new(ProblemCode::InvalidState, detail)
            .with_reason("plugin-no-previous-version", &args),
        PluginError::NoCatalog => ApiProblem::new(ProblemCode::InvalidState, detail)
            .with_reason("plugin-catalog-unavailable", &[]),
        PluginError::CatalogInvalid(_) => ApiProblem::new(ProblemCode::ValidationFailed, detail)
            .with_reason("plugin-catalog-invalid", &[]),
        PluginError::Download(_) => {
            crate::problem::from_kind(e.kind(), &detail).with_reason("plugin-download-failed", &[])
        }
        PluginError::Cancelled => ApiProblem::new(ProblemCode::InvalidState, detail)
            .with_reason("operation-cancelled", &[]),
        PluginError::Io(_) | PluginError::Job(_) => crate::problem::from_kind(e.kind(), &detail),
    }
}

fn get_info(core: &CoreHandle, id: &str) -> ApiResult<PluginInfo> {
    core.plugins().get(id).ok_or_else(|| {
        plugin_problem(
            &PluginError::Unknown(format!("plugin {id} is not installed")),
            id,
        )
    })
}

/// Reply for a started job; with `Prefer: wait`, a verification failure becomes a `422` problem.
async fn job_reply(core: &CoreHandle, snap: JobSnapshot, wait: &PreferWait) -> Response {
    let snap = match wait.0 {
        Some(d) if !snap.state.is_finished() => core.jobs().wait(snap.id, d).await.unwrap_or(snap),
        _ => snap,
    };
    let job: Job = crate::map::job_dto(&snap);
    if wait.0.is_some()
        && let Some(error) = &job.error
        && let Some(reason) = error.reason.as_deref()
        && VERIFY_REASONS.contains(&reason)
    {
        let mut p = Problem::new(
            ProblemCode::ValidationFailed,
            error.detail.clone().unwrap_or_default(),
        );
        p.reason = Some(reason.to_owned());
        p.reason_args.clone_from(&error.reason_args);
        return ApiProblem(p).with("jobId", job.id).into_response();
    }
    crate::server::job_reply(&job, wait)
}

// ----- permission prompt -----

fn describe_request(req: &PermissionRequest) -> (String, String) {
    let title = match &req.update_from {
        Some(from) => format!("Update plugin {} from {from} to {}?", req.name, req.version),
        None => format!("Install plugin {} {}?", req.name, req.version),
    };
    let trust = match req.trust {
        TrustLevel::Official => "official",
        TrustLevel::Catalog => "listed in the catalogue",
        TrustLevel::Unlisted => "unlisted (not reviewed by the catalogue)",
    };
    let devices = if req.permissions.devices.is_empty() {
        "none".to_owned()
    } else {
        req.permissions.devices.join(", ")
    };
    let yes_no = |b: bool| if b { "yes" } else { "no" };
    let message = format!(
        "{} ({}) is {trust}. It asks for the API scope {}, devices: {devices}, network access: \
         {}, camera frame streams: {}.",
        req.name,
        req.id,
        scope_of(req.scope).as_str(),
        yes_no(req.permissions.network),
        yes_no(req.permissions.frame_stream),
    );
    (title, message)
}

async fn ask_permissions(core: CoreHandle, req: PermissionRequest) -> Option<GrantedPermissions> {
    let (title, message) = describe_request(&req);
    let granted = GrantedPermissions {
        network: req.permissions.network,
        frame_stream: req.permissions.frame_stream,
        devices: req.permissions.devices.clone(),
    };
    let ct = CancellationToken::new();
    // When the job is cancelled, this future is dropped: the guard cancels the prompt, so it
    // closes instead of waiting for its timeout.
    let guard = ct.clone().drop_guard();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let answer = core
            .prompts()
            .ask_detailed(
                PromptKind::PluginPermissions(Box::new(req)),
                &title,
                &message,
                vec!["Install".to_owned(), "Cancel".to_owned()],
                1,
                PROMPT_TIMEOUT,
                &ct,
                |_| {},
            )
            .await;
        let _ = tx.send(answer);
    });
    let answer = rx.await.ok();
    drop(guard);
    (answer == Some(PromptResolution::Answered(0))).then_some(granted)
}

fn approval(core: &CoreHandle, accept: bool) -> Approval {
    if accept {
        return Approval::AcceptAll;
    }
    let core = core.clone();
    Approval::Ask(Arc::new(move |req| {
        Box::pin(ask_permissions(core.clone(), req))
    }))
}

// ----- uploads -----

/// An uploaded archive with its signature next to it (`<archive>.minisig`).
struct Upload {
    dir: PathBuf,
    archive: PathBuf,
    public_key: Option<String>,
    enable: bool,
}

fn upload_invalid(detail: impl Into<String>) -> ApiProblem {
    ApiProblem::new(ProblemCode::BadRequest, detail).with_reason("upload-invalid", &[])
}

fn upload_too_large() -> ApiProblem {
    ApiProblem::new(
        ProblemCode::BadRequest,
        format!("the plugin archive exceeds {MAX_ARCHIVE_SIZE} bytes"),
    )
    .with_reason("upload-too-large", &[])
}

fn io_problem(e: &std::io::Error) -> ApiProblem {
    tracing::error!(error = %e, "plugin upload i/o failed");
    ApiProblem::new(ProblemCode::Internal, "internal error")
}

fn multipart_problem(e: &axum::extract::multipart::MultipartError) -> ApiProblem {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        upload_too_large()
    } else {
        upload_invalid(format!("invalid multipart body: {}", e.body_text()))
    }
}

async fn small_text(
    mut field: axum::extract::multipart::Field<'_>,
    max: usize,
) -> ApiResult<String> {
    let mut out = Vec::new();
    while let Some(chunk) = field.chunk().await.map_err(|e| multipart_problem(&e))? {
        if out.len() + chunk.len() > max {
            return Err(upload_invalid(format!(
                "the part {} exceeds {max} bytes",
                field.name().unwrap_or("?")
            )));
        }
        out.extend_from_slice(&chunk);
    }
    String::from_utf8(out).map_err(|_| upload_invalid("a text part is not UTF-8"))
}

async fn read_parts(mut mp: Multipart, dir: &FsPath) -> ApiResult<Upload> {
    let archive = dir.join("package");
    let mut have_archive = false;
    let mut signature = None;
    let mut public_key = None;
    let mut enable = true;
    while let Some(mut field) = mp.next_field().await.map_err(|e| multipart_problem(&e))? {
        match field.name() {
            Some("archive") => {
                let mut file = tokio::fs::File::create(&archive)
                    .await
                    .map_err(|e| io_problem(&e))?;
                let mut size = 0_u64;
                while let Some(chunk) = field.chunk().await.map_err(|e| multipart_problem(&e))? {
                    size = size.saturating_add(chunk.len() as u64);
                    if size > MAX_ARCHIVE_SIZE {
                        return Err(upload_too_large());
                    }
                    file.write_all(&chunk).await.map_err(|e| io_problem(&e))?;
                }
                file.flush().await.map_err(|e| io_problem(&e))?;
                have_archive = true;
            }
            Some("signature") => signature = Some(small_text(field, MAX_SIGNATURE_LEN).await?),
            Some("publicKey") => {
                let key = small_text(field, MAX_TEXT_PART_LEN).await?;
                let key = key.trim();
                public_key = (!key.is_empty()).then(|| key.to_owned());
            }
            Some("enable") => {
                enable = match small_text(field, MAX_TEXT_PART_LEN).await?.trim() {
                    "true" | "1" => true,
                    "false" | "0" => false,
                    _ => return Err(upload_invalid("the part enable must be true or false")),
                };
            }
            _ => {
                // Unknown parts are read and ignored (bounded).
                small_text(field, MAX_TEXT_PART_LEN).await?;
            }
        }
    }
    if !have_archive {
        return Err(upload_invalid("the multipart body has no archive part"));
    }
    let Some(signature) = signature.filter(|s| !s.trim().is_empty()) else {
        return Err(ApiProblem::new(
            ProblemCode::ValidationFailed,
            "the multipart body has no signature part (the archive's .minisig file)",
        )
        .with_reason("plugin-signature-invalid", &[]));
    };
    let mut sig_path = archive.clone().into_os_string();
    sig_path.push(".minisig");
    tokio::fs::write(PathBuf::from(sig_path), signature.as_bytes())
        .await
        .map_err(|e| io_problem(&e))?;
    Ok(Upload {
        dir: dir.to_owned(),
        archive,
        public_key,
        enable,
    })
}

async fn receive_upload(core: &CoreHandle, req: Request) -> ApiResult<Upload> {
    let mp = Multipart::from_request(req, &())
        .await
        .map_err(|e| upload_invalid(e.body_text()))?;
    let dir = core
        .plugins()
        .store()
        .uploads_dir()
        .join(uuid::Uuid::now_v7().simple().to_string());
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| io_problem(&e))?;
    match read_parts(mp, &dir).await {
        Ok(upload) => Ok(upload),
        Err(e) => {
            remove_upload(dir).await;
            Err(e)
        }
    }
}

async fn remove_upload(dir: PathBuf) {
    if let Err(error) = tokio::fs::remove_dir_all(&dir).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(dir = %dir.display(), %error, "cannot remove a plugin upload");
    }
}

/// Remove the upload once its job ends (or at once when the job did not start).
fn release_upload(
    core: &CoreHandle,
    dir: PathBuf,
    started: Result<JobSnapshot, PluginError>,
    id: &str,
) -> ApiResult<JobSnapshot> {
    match started {
        Ok(snap) => {
            let jobs = core.jobs().clone();
            let job = snap.id;
            tokio::spawn(async move {
                let _ = jobs.wait(job, UPLOAD_KEEP).await;
                remove_upload(dir).await;
            });
            Ok(snap)
        }
        Err(e) => {
            tokio::spawn(remove_upload(dir));
            Err(plugin_problem(&e, id))
        }
    }
}

fn is_multipart(headers: &HeaderMap) -> bool {
    crate::extract::media_type(headers).is_some_and(|m| m == "multipart/form-data")
}

// ----- handlers -----

/// List the installed plugins.
#[utoipa::path(get, path = "/plugins", operation_id = "listPlugins", tag = "plugins",
    responses((status = 200, body = PluginListDto)),
    security(("bearer" = ["read"]))
)]
async fn list_plugins(State(core): State<CoreHandle>) -> Json<PluginListDto> {
    Json(PluginListDto {
        items: core.plugins().list().iter().map(plugin_dto).collect(),
    })
}

/// Details, state and permissions of one plugin.
#[utoipa::path(get, path = "/plugins/{id}", operation_id = "getPlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 200, body = PluginDto),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn get_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<PluginDto>> {
    Ok(Json(plugin_dto(&get_info(&core, &id)?)))
}

/// Query of `GET /plugins/catalog`.
#[derive(Deserialize, IntoParams, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
struct CatalogQuery {
    /// Download the index and check its signature first (control scope).
    #[serde(default)]
    refresh: bool,
}

/// Plugins available in the online catalog.
#[utoipa::path(get, path = "/plugins/catalog", operation_id = "getPluginCatalog", tag = "plugins",
    params(CatalogQuery),
    responses((status = 200, body = PluginCatalogDto),
        (status = 403, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json"),
        (status = 501, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn plugin_catalog(
    State(core): State<CoreHandle>,
    principal: Principal,
    Query(q): Query<CatalogQuery>,
) -> ApiResult<Json<PluginCatalogDto>> {
    if q.refresh {
        require(Scope::Control)(&principal)?;
        core.plugins()
            .refresh_catalog()
            .await
            .map_err(|error| plugin_problem(&error, "catalog"))?;
    }
    let host = core.plugins();
    let url = host.catalog_url().map(str::to_owned);
    let Some(cached) = host.catalog() else {
        return Ok(Json(PluginCatalogDto {
            url,
            ..PluginCatalogDto::default()
        }));
    };
    let installed: BTreeMap<String, String> =
        host.list().into_iter().map(|p| (p.id, p.version)).collect();
    let entries = cached
        .index
        .entries
        .iter()
        .map(|e| PluginCatalogEntryDto {
            id: e.id.clone(),
            repository: e.repository.clone(),
            owner: e.owner.clone(),
            description: e.description.clone(),
            categories: e.categories.clone(),
            license: e.license.clone(),
            trust: if e.official {
                PluginTrustDto::Official
            } else {
                PluginTrustDto::Catalog
            },
            releases: e
                .releases
                .iter()
                .map(|r| PluginCatalogReleaseDto {
                    version: r.version.clone(),
                    ferrosky: r.ferrosky.clone(),
                    protocol: r.protocol,
                    targets: r.assets.iter().map(|a| a.target.clone()).collect(),
                    compatible: ferrosky_app::plugins::release_installable(r),
                })
                .collect(),
            installed: installed.get(&e.id).cloned(),
        })
        .collect();
    Ok(Json(PluginCatalogDto {
        cached: true,
        verified: cached.verified,
        generated_at: Some(cached.index.generated_at.clone()),
        url,
        entries,
    }))
}

/// `?acceptPermissions=true` of install and update.
#[derive(Deserialize, IntoParams, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
struct AcceptQuery {
    /// Grant every requested permission at once instead of asking with a prompt.
    #[serde(default)]
    accept_permissions: bool,
}

/// Install a plugin from the catalog or from an uploaded file.
#[utoipa::path(post, path = "/plugins/install", operation_id = "installPlugin", tag = "plugins",
    params(AcceptQuery),
    request_body(content(
        (PluginInstallRequest = "application/json"),
        (BinaryBody = "multipart/form-data")
    ), description = "A catalogue install as JSON, or an upload as multipart/form-data with the \
        parts `archive` (file), `signature` (the archive's `.minisig` text, required), `publicKey` \
        (the author's minisign key, needed for an id that is not in the catalogue) and `enable`"),
    responses((status = 202, body = Job, description = "Job `plugin.install` started"),
        (status = 200, body = Job, description = "Finished job (`Prefer: wait`)"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn install_plugin(
    State(core): State<CoreHandle>,
    Query(q): Query<AcceptQuery>,
    wait: PreferWait,
    req: Request,
) -> ApiResult<Response> {
    let approval = approval(&core, q.accept_permissions);
    if is_multipart(req.headers()) {
        let upload = receive_upload(&core, req).await?;
        let started = core
            .plugins()
            .install(InstallRequest {
                source: InstallSource::Archive {
                    path: upload.archive.clone(),
                    public_key: upload.public_key.clone(),
                },
                approval,
                enable: upload.enable,
            })
            .await;
        let snap = release_upload(&core, upload.dir, started, "")?;
        return Ok(job_reply(&core, snap, &wait).await);
    }
    let Json(body) = Json::<PluginInstallRequest>::from_request(req, &()).await?;
    let snap = core
        .plugins()
        .install(InstallRequest {
            source: InstallSource::Catalog {
                id: body.id.clone(),
                version: body.version,
            },
            approval,
            enable: body.enable.unwrap_or(true),
        })
        .await
        .map_err(|e| plugin_problem(&e, &body.id))?;
    Ok(job_reply(&core, snap, &wait).await)
}

/// Update a plugin to a newer version.
#[utoipa::path(post, path = "/plugins/{id}/update", operation_id = "updatePlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id"), AcceptQuery),
    request_body(content(
        (PluginUpdateRequest = "application/json"),
        (BinaryBody = "multipart/form-data")
    ), description = "A catalogue update as JSON (an empty body takes the newest compatible \
        release), or an upload as multipart/form-data with the parts of `installPlugin`"),
    responses((status = 202, body = Job, description = "Job `plugin.update` started"),
        (status = 200, body = Job, description = "Finished job (`Prefer: wait`)"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn update_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    Query(q): Query<AcceptQuery>,
    wait: PreferWait,
    req: Request,
) -> ApiResult<Response> {
    let approval = approval(&core, q.accept_permissions);
    if is_multipart(req.headers()) {
        get_info(&core, &id)?;
        let upload = receive_upload(&core, req).await?;
        let started = core
            .plugins()
            .update(
                &id,
                InstallSource::Archive {
                    path: upload.archive.clone(),
                    public_key: upload.public_key.clone(),
                },
                approval,
            )
            .await;
        let snap = release_upload(&core, upload.dir, started, &id)?;
        return Ok(job_reply(&core, snap, &wait).await);
    }
    let OptJson(body) = OptJson::<PluginUpdateRequest>::from_request(req, &()).await?;
    let snap = core
        .plugins()
        .update(
            &id,
            InstallSource::Catalog {
                id: id.clone(),
                version: body.and_then(|b| b.version),
            },
            approval,
        )
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(job_reply(&core, snap, &wait).await)
}

/// Go back to the previous version of a plugin.
#[utoipa::path(post, path = "/plugins/{id}/rollback", operation_id = "rollbackPlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 202, body = Job, description = "Job `plugin.rollback` started"),
        (status = 200, body = Job, description = "Finished job (`Prefer: wait`)"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn rollback_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let snap = core
        .plugins()
        .rollback(&id)
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(job_reply(&core, snap, &wait).await)
}

/// Uninstall a plugin; its data and logs are kept.
#[utoipa::path(delete, path = "/plugins/{id}", operation_id = "removePlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 202, body = Job, description = "Job `plugin.remove` started"),
        (status = 200, body = Job, description = "Finished job (`Prefer: wait`)"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn remove_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let snap = core
        .plugins()
        .remove(&id)
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(job_reply(&core, snap, &wait).await)
}

/// Enable a plugin and start it.
#[utoipa::path(post, path = "/plugins/{id}/enable", operation_id = "enablePlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 200, body = PluginDto, description = "Enabled and starting"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn enable_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<PluginDto>> {
    let info = core
        .plugins()
        .enable(&id)
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(Json(plugin_dto(&info)))
}

/// Disable a plugin and stop it.
#[utoipa::path(post, path = "/plugins/{id}/disable", operation_id = "disablePlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 200, body = PluginDto, description = "Disabled and stopped"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn disable_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<PluginDto>> {
    let info = core
        .plugins()
        .disable(&id)
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(Json(plugin_dto(&info)))
}

/// Start a plugin without changing whether it is enabled.
#[utoipa::path(post, path = "/plugins/{id}/start", operation_id = "startPlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 200, body = PluginDto, description = "Starting; follow `plugin.state`"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json"),
        (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn start_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<PluginDto>> {
    let info = core
        .plugins()
        .start(&id)
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(Json(plugin_dto(&info)))
}

/// Stop a running plugin without disabling it.
#[utoipa::path(post, path = "/plugins/{id}/stop", operation_id = "stopPlugin", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 200, body = PluginDto, description = "Stopped; its token is revoked"),
        (status = 404, body = Problem, content_type = "application/problem+json"),
        (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn stop_plugin(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<PluginDto>> {
    let info = core
        .plugins()
        .stop(&id)
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(Json(plugin_dto(&info)))
}

/// Query of `GET /plugins/{id}/logs`.
#[derive(Deserialize, IntoParams, Default)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
struct TailQuery {
    /// Number of lines (default 200, at most 5000).
    #[serde(default)]
    tail: Option<usize>,
}

/// Recent log lines of a plugin.
#[utoipa::path(get, path = "/plugins/{id}/logs", operation_id = "getPluginLogs", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id"), TailQuery),
    responses((status = 200, body = PluginLogsDto),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn plugin_logs(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
    Query(q): Query<TailQuery>,
) -> ApiResult<Json<PluginLogsDto>> {
    let tail = q
        .tail
        .unwrap_or(DEFAULT_TAIL)
        .min(ferrosky_app::plugins::logs::MAX_TAIL);
    let lines = core
        .plugins()
        .logs(&id, tail)
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    Ok(Json(PluginLogsDto { id, lines }))
}

/// User interface panels that a running plugin offers.
#[utoipa::path(get, path = "/plugins/{id}/ui", operation_id = "getPluginUi", tag = "plugins",
    params(("id" = String, Path, description = "Plugin id")),
    responses((status = 200, body = PluginUiDto),
        (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn plugin_ui(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<Json<PluginUiDto>> {
    let info = get_info(&core, &id)?;
    let registered = info
        .registered
        .as_ref()
        .map_or_default(|r| r.panels.clone());
    let panels = info
        .extensions
        .panels
        .iter()
        .filter(|p| {
            p.get("id")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|pid| registered.iter().any(|r| r == pid))
        })
        .cloned()
        .collect();
    Ok(Json(PluginUiDto { id, panels }))
}

// ----- proxy -----

/// Request headers forwarded to a plugin (besides the caller headers the daemon adds).
const FORWARDED: [&str; 6] = [
    "accept",
    "accept-language",
    "content-type",
    "if-match",
    "if-none-match",
    "x-request-id",
];

/// The scope a call of a plugin route needs: the longest matching `permissions.routes` entry
/// (a path below `/plugins/{id}/api`, or the full `/plugins/{id}/api/...` path), otherwise
/// `read` for GET and `control` for every other method.
#[must_use]
pub fn route_scope(info: &PluginInfo, method: &Method, path: &str) -> Scope {
    let full = format!("/plugins/{}/api", info.id);
    let matches = |prefix: &str| {
        let prefix = prefix.strip_prefix(full.as_str()).unwrap_or(prefix);
        let prefix = prefix.trim_end_matches('/');
        path == prefix
            || prefix.is_empty()
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    let default = if matches!(*method, Method::GET | Method::HEAD) {
        Scope::Read
    } else {
        Scope::Control
    };
    info.permissions
        .routes
        .iter()
        .filter(|r| matches(&r.path))
        .max_by_key(|r| r.path.len())
        .map_or(default, |r| scope_of(r.scope))
}

async fn proxy(
    core: CoreHandle,
    principal: Principal,
    id: String,
    rest: String,
    req: Request,
) -> ApiResult<Response> {
    let (parts, body) = req.into_parts();
    let (method, uri, headers) = (parts.method, parts.uri, parts.headers);
    let info = get_info(&core, &id)?;
    // A plugin may resolve dot segments and collapse empty ones, which would dodge the scope of
    // the route it declared. Only a trailing slash may leave an empty segment.
    if rest
        .strip_suffix('/')
        .unwrap_or(&rest)
        .split(['/', '\\'])
        .any(|part| matches!(part, "" | "." | ".."))
    {
        return Err(ApiProblem::new(
            ProblemCode::BadRequest,
            "the plugin route must not contain dot or empty segments",
        )
        .with_reason("request-path-invalid", &[]));
    }
    let path = format!("/{rest}");
    require(route_scope(&info, &method, &path))(&principal)?;
    let body = axum::body::to_bytes(body, MAX_BODY_LEN)
        .await
        .map_err(|_| {
            ApiProblem::new(
                ProblemCode::BadRequest,
                format!("the request body exceeds {MAX_BODY_LEN} bytes"),
            )
            .with_reason("upload-too-large", &[])
        })?;
    let mut forwarded = BTreeMap::new();
    for name in FORWARDED {
        if let Some(v) = headers.get(name).and_then(|v| v.to_str().ok()) {
            forwarded.insert(name.to_owned(), v.to_owned());
        }
    }
    forwarded.insert("x-ferrosky-principal".to_owned(), principal.name.clone());
    forwarded.insert(
        "x-ferrosky-scope".to_owned(),
        principal.scope.as_str().to_owned(),
    );
    let reply = core
        .plugins()
        .proxy_request(
            &id,
            ProxyCall {
                method: method.as_str().to_owned(),
                path,
                query: uri.query().map(str::to_owned),
                headers: forwarded,
                body: body.to_vec(),
            },
        )
        .await
        .map_err(|e| plugin_problem(&e, &id))?;
    let status = StatusCode::from_u16(reply.status).map_err(|_| {
        plugin_problem(
            &PluginError::Unavailable(format!("plugin {id} answered an invalid status")),
            &id,
        )
    })?;
    let mut resp = Response::new(Body::from(reply.body));
    *resp.status_mut() = status;
    resp.extensions_mut().insert(crate::problem::Relayed);
    for (name, value) in &reply.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "connection"
                | "content-length"
                | "transfer-encoding"
                | "keep-alive"
                | "upgrade"
                | "set-cookie"
        ) {
            continue;
        }
        if let (Ok(n), Ok(v)) = (
            HeaderName::from_bytes(lower.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            resp.headers_mut().insert(n, v);
        }
    }
    // The answer shares the daemon's origin: never let a browser run it as a page of the web UI.
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    if !resp.headers().contains_key(header::CACHE_CONTROL) {
        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Ok(resp)
}

macro_rules! proxy_handler {
    ($name:ident, $method:ident, $op:literal, $summary:literal) => {
        #[utoipa::path($method, path = "/plugins/{id}/api/{path}", operation_id = $op,
            tag = "plugins", summary = $summary,
            params(("id" = String, Path, description = "Plugin id"),
                ("path" = String, Path, description = "Route of the plugin (any depth)")),
            responses((status = 200, description = "The plugin's answer (any status and media type)"),
                (status = 403, body = Problem, content_type = "application/problem+json"),
                (status = 404, body = Problem, content_type = "application/problem+json"),
                (status = 502, body = Problem, content_type = "application/problem+json")),
            security(("bearer" = ["read"]))
        )]
        async fn $name(
            State(core): State<CoreHandle>,
            principal: Principal,
            Path((id, rest)): Path<(String, String)>,
            req: Request,
        ) -> ApiResult<Response> {
            proxy(core, principal, id, rest, req).await
        }
    };
}

proxy_handler!(
    plugin_api_get,
    get,
    "pluginApiGet",
    "Read from a route that a plugin provides."
);
proxy_handler!(
    plugin_api_post,
    post,
    "pluginApiPost",
    "Send a command to a route that a plugin provides."
);
proxy_handler!(
    plugin_api_put,
    put,
    "pluginApiPut",
    "Replace data through a route that a plugin provides."
);
proxy_handler!(
    plugin_api_patch,
    patch,
    "pluginApiPatch",
    "Change data through a route that a plugin provides."
);
proxy_handler!(
    plugin_api_delete,
    delete,
    "pluginApiDelete",
    "Delete through a route that a plugin provides."
);
