// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile and settings operations.

use axum::{extract::State, http::StatusCode, response::Response};
use ferrosky_app::{CoreHandle, events::ProfileEvent};
use ferrosky_profile::{PLUGINS_KEY, Profile, ProfileError, ProfileStore};
use ferrosky_proto::{
    ActivateRequest, AnyJson, Job, Page, Problem, ProblemCode, ProfileCreateRequest, ProfileDto,
    ProfilePatch, ProfileSummary, Scope,
};
use serde_json::Value;
use utoipa::OpenApi;
use uuid::Uuid;

use crate::extract::{IfMatch, Json, MergePatch, Path, PreferWait};
use crate::map::profile::{problem, profile, settings_json, summary};
use crate::server::{BASE_PATH, RouteTable, created, job_response, with_etag};
use crate::{ApiProblem, ApiResult, route};

/// Profile and settings operations.
#[derive(OpenApi)]
#[openapi(paths(
    list_profiles,
    create_profile,
    get_profile,
    patch_profile,
    delete_profile,
    get_active,
    activate,
    connect_equipment,
    disconnect_equipment,
    get_settings,
    patch_settings,
    settings_schema
))]
pub struct Doc;

/// Register the profile and settings routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/profiles" => list_profiles, Scope::Read);
    let table = route!(table, POST "/profiles" => create_profile, Scope::Admin);
    let table = route!(table, GET "/profiles/{id}" => get_profile, Scope::Read);
    let table = route!(table, PATCH "/profiles/{id}" => patch_profile, Scope::Admin);
    let table = route!(table, DELETE "/profiles/{id}" => delete_profile, Scope::Admin);
    let table = route!(table, GET "/profiles/active" => get_active, Scope::Read);
    let table = route!(table, PUT "/profiles/active" => activate, Scope::Admin);
    let table = route!(table, POST "/profiles/active/equipment/connect" => connect_equipment, Scope::Control);
    let table = route!(table, POST "/profiles/active/equipment/disconnect" => disconnect_equipment, Scope::Control);
    let table = route!(table, GET "/profiles/{id}/settings" => get_settings, Scope::Read);
    let table = route!(table, PATCH "/profiles/{id}/settings" => patch_settings, Scope::Admin);
    route!(table, GET "/settings/schema" => settings_schema, Scope::Read)
}

fn find(core: &CoreHandle, id: Uuid) -> ApiResult<std::sync::Arc<Profile>> {
    core.profiles()
        .get(id)
        .ok_or_else(|| problem(&ProfileError::NotFound))
}

fn settings_response(core: &CoreHandle, p: &Profile) -> Response {
    with_etag(p.settings_etag().trim_matches('"'), &settings_json(core, p))
}

/// Connect all equipment of the active profile.
#[utoipa::path(post, path = "/profiles/active/equipment/connect", operation_id = "connectProfileEquipment",
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    responses((status = 200, body = Job), (status = 202, body = Job, headers(("Location" = String))),
              (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn connect_equipment(
    State(core): State<CoreHandle>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let job = core.equipment_profile_job(core.profiles().active(), true)?;
    Ok(job_response(&core, job, wait).await)
}

/// Disconnect all equipment of the active profile.
#[utoipa::path(post, path = "/profiles/active/equipment/disconnect", operation_id = "disconnectProfileEquipment",
    params(("Prefer" = Option<String>, Header, description = "wait=N (up to 60 seconds) for job completion")),
    responses((status = 200, body = Job), (status = 202, body = Job, headers(("Location" = String))),
              (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["control"]))
)]
async fn disconnect_equipment(
    State(core): State<CoreHandle>,
    wait: PreferWait,
) -> ApiResult<Response> {
    let job = core.equipment_profile_job(core.profiles().active(), false)?;
    Ok(job_response(&core, job, wait).await)
}

fn profile_response(core: &CoreHandle, p: &Profile) -> Response {
    let active_id = core.profiles().active().id;
    with_etag(
        p.profile_etag(p.id == active_id).trim_matches('"'),
        &profile(core, p, active_id),
    )
}

/// List the equipment profiles.
#[utoipa::path(get, path = "/profiles", responses((status = 200, body = Page<ProfileSummary>)),
    security(("bearer" = ["read"]))
)]
async fn list_profiles(State(core): State<CoreHandle>) -> Json<Page<ProfileSummary>> {
    Json(Page::all(
        core.profiles().list().iter().map(summary).collect(),
    ))
}

/// Create an equipment profile, optionally as a copy of another one.
#[utoipa::path(post, path = "/profiles", request_body = ProfileCreateRequest,
    responses((status = 201, body = ProfileDto, headers(("Location" = String))),
              (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn create_profile(
    State(core): State<CoreHandle>,
    Json(req): Json<ProfileCreateRequest>,
) -> ApiResult<Response> {
    let p = core
        .profiles()
        .create(&req.name, req.clone_from)
        .map_err(|e| match e {
            ProfileError::NotFound => ApiProblem::validation_one("/cloneFrom", "no such profile"),
            _ => problem(&e),
        })?;
    core.emit_profile(ProfileEvent::Created(p.id));
    Ok(created(
        &format!("{BASE_PATH}/profiles/{}", p.id),
        &profile(&core, &p, core.profiles().active().id),
    ))
}

/// One equipment profile.
#[utoipa::path(get, path = "/profiles/{id}", params(("id" = Uuid, Path)),
    responses((status = 200, body = ProfileDto, headers(("ETag" = String))),
              (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn get_profile(State(core): State<CoreHandle>, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let p = find(&core, id)?;
    Ok(profile_response(&core, &p))
}

/// Rename an equipment profile or change its description.
#[utoipa::path(patch, path = "/profiles/{id}",
    params(("id" = Uuid, Path), ("If-Match" = Option<String>, Header)), request_body = ProfilePatch,
    responses((status = 200, body = ProfileDto), (status = 404, body = Problem, content_type = "application/problem+json"),
              (status = 412, body = Problem, content_type = "application/problem+json"),
              (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn patch_profile(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    IfMatch(tag): IfMatch,
    Json(req): Json<ProfilePatch>,
) -> ApiResult<Response> {
    let p = core
        .profiles()
        .rename_if_match(
            id,
            req.name.as_deref(),
            req.description.as_deref(),
            tag.as_deref(),
        )
        .map_err(|e| problem(&e))?;
    Ok(profile_response(&core, &p))
}

/// Delete an equipment profile.
#[utoipa::path(delete, path = "/profiles/{id}", params(("id" = Uuid, Path)),
    responses((status = 204), (status = 404, body = Problem, content_type = "application/problem+json"),
              (status = 409, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn delete_profile(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    tokio::task::spawn_blocking(move || {
        core.profiles().delete(id).map_err(|e| problem(&e))?;
        core.emit_profile(ProfileEvent::Deleted(id));
        Ok(StatusCode::NO_CONTENT)
    })
    .await
    .map_err(|err| {
        tracing::error!(error = %err, "profile deletion task failed");
        ApiProblem::new(ProblemCode::Internal, "internal error")
    })?
}

/// The active equipment profile.
#[utoipa::path(get, path = "/profiles/active",
    responses((status = 200, body = ProfileDto, headers(("ETag" = String))),
              (status = 401, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn get_active(State(core): State<CoreHandle>) -> Response {
    profile_response(&core, &core.profiles().active())
}

/// Switch the active equipment profile.
///
/// Switching to another profile is refused while a sequence is running.
#[utoipa::path(put, path = "/profiles/active", request_body = ActivateRequest,
    params(("If-Match" = Option<String>, Header)),
    responses((status = 200, body = ProfileDto),
              (status = 404, body = Problem, content_type = "application/problem+json"),
              (status = 409, description = "A sequence is running (`sequence-running`)", body = Problem, content_type = "application/problem+json"),
              (status = 412, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn activate(
    State(core): State<CoreHandle>,
    IfMatch(tag): IfMatch,
    Json(req): Json<ActivateRequest>,
) -> ApiResult<Response> {
    // The run reads site, equipment and folders of the active profile. A sequence that changes
    // the profile itself does so with its own instruction.
    if req.id != core.profiles().active().id {
        super::sequence::ensure_idle(&core)?;
    }
    let p = core
        .profiles()
        .activate_if_match(req.id, tag.as_deref())
        .map_err(|e| problem(&e))?;
    core.emit_profile(ProfileEvent::Activated(p.id));
    Ok(profile_response(&core, &p))
}

/// All settings of an equipment profile.
#[utoipa::path(get, path = "/profiles/{id}/settings", params(("id" = Uuid, Path)),
    responses((status = 200, body = AnyJson, headers(("ETag" = String))),
              (status = 404, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn get_settings(State(core): State<CoreHandle>, Path(id): Path<Uuid>) -> ApiResult<Response> {
    let p = find(&core, id)?;
    Ok(settings_response(&core, &p))
}

/// Change settings of an equipment profile, such as camera, mount or site options.
#[utoipa::path(patch, path = "/profiles/{id}/settings",
    params(("id" = Uuid, Path), ("If-Match" = Option<String>, Header)),
    request_body(content = AnyJson, content_type = "application/merge-patch+json"),
    responses((status = 200, body = AnyJson, headers(("ETag" = String))),
              (status = 412, body = Problem, content_type = "application/problem+json"),
              (status = 422, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["admin"]))
)]
async fn patch_settings(
    State(core): State<CoreHandle>,
    Path(id): Path<Uuid>,
    IfMatch(tag): IfMatch,
    MergePatch(patch): MergePatch,
) -> ApiResult<Response> {
    let (p, pointers) = core
        .plugins()
        .patch_settings(core.profiles(), id, &patch, tag.as_deref())
        .map_err(|e| {
            let err = problem(&e);
            if matches!(e, ProfileError::PreconditionFailed)
                && let Some(current) = core.profiles().etag(id)
            {
                return err.with("currentEtag", current);
            }
            err
        })?;
    if !pointers.is_empty() {
        core.emit_profile(ProfileEvent::SettingsChanged { id, pointers });
    }
    Ok(settings_response(&core, &p))
}

/// JSON schema that describes all profile settings.
#[utoipa::path(get, path = "/settings/schema",
    responses((status = 200, body = AnyJson), (status = 401, body = Problem, content_type = "application/problem+json")),
    security(("bearer" = ["read"]))
)]
async fn settings_schema(State(core): State<CoreHandle>) -> Json<Value> {
    static SCHEMA: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
    let mut schema = SCHEMA.get_or_init(ProfileStore::json_schema).clone();
    if let Some(plugins) = core.plugins().settings_schema()
        && let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut)
    {
        properties.insert(PLUGINS_KEY.to_owned(), plugins);
    }
    Json(schema)
}
