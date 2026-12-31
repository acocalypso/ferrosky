// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Further instances on the same computer and the setup of their group.

use axum::extract::State;
use axum::http::StatusCode;
use ferrosky_app::CoreHandle;
use ferrosky_app::instances::{Refusal, group};
use ferrosky_proto::instances::{
    AssignDeviceRequest, CreateInstanceRequest, GroupInvitationDto, GroupInviteRequest,
    GroupJoinRequest, GroupRequest, GroupSetupDto, InstanceAccessDto, InstanceAccessRequest,
    InstanceDevicesDto, InstancesDto, InterruptQuery,
};
use ferrosky_proto::{Problem, ProblemCode, Scope};
use utoipa::OpenApi;

use super::pairing::{PrivateJson, private_json};
use super::web_interface::network_addresses;
use crate::extract::{Json, Path, Query};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Instance and group setup operations.
#[derive(OpenApi)]
#[openapi(paths(
    list,
    create,
    start,
    stop,
    remove,
    access,
    instance_devices,
    assign_device,
    group_setup,
    form_group,
    dissolve_group,
    invite,
    join
))]
pub struct Doc;

/// Register the routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/system/instances" => list, Scope::Read);
    let table = route!(table, POST "/system/instances" => create, Scope::Admin);
    let table = route!(table, DELETE "/system/instances/{name}" => remove, Scope::Admin);
    let table = route!(table, POST "/system/instances/{name}/start" => start, Scope::Admin);
    let table = route!(table, POST "/system/instances/{name}/stop" => stop, Scope::Admin);
    let table = route!(table, POST "/system/instances/{name}/access" => access, Scope::Admin);
    let table = route!(table, GET "/system/instance-devices" => instance_devices, Scope::Read);
    let table =
        route!(table, PUT "/system/instances/{name}/devices/{kind}" => assign_device, Scope::Admin);
    let table = route!(table, GET "/system/group" => group_setup, Scope::Read);
    let table = route!(table, PUT "/system/group" => form_group, Scope::Admin);
    let table = route!(table, DELETE "/system/group" => dissolve_group, Scope::Admin);
    let table = route!(table, POST "/system/group/invitations" => invite, Scope::Admin);
    route!(table, POST "/system/group/join" => join, Scope::Admin)
}

/// Which device belongs to which instance on this computer. It comes from the active profile of each
/// instance, so a device shows up whether it is connected or not.
#[utoipa::path(get, path = "/system/instance-devices", operation_id = "listInstanceDevices", tag = "system",
    security(("bearer" = ["read"])),
    responses((status = 200, body = InstanceDevicesDto),
        (status = 503, description = "The main instance does not answer (instance-unreachable)", body = Problem, content_type = "application/problem+json"))
)]
async fn instance_devices(State(core): State<CoreHandle>) -> ApiResult<Json<InstanceDevicesDto>> {
    let devices = core.instances().devices(&core).await;
    devices.map(Json).map_err(problem)
}

/// Choose the device of a slot in the active profile of an instance on this computer. It does not
/// connect the device.
#[utoipa::path(put, path = "/system/instances/{name}/devices/{kind}", operation_id = "assignInstanceDevice", tag = "system",
    params(("name" = String, Path), ("kind" = String, Path, description = "Equipment kind in kebab-case")),
    security(("bearer" = ["admin"])), request_body = AssignDeviceRequest,
    responses((status = 204, description = "Saved"),
        (status = 404, description = "Unknown instance (instance-unknown) or equipment kind", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "The slot is connected there (instance-device-connected), the instance is starting or stopping (instance-not-running) or was not started by Ferrosky (instance-not-managed)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid device", body = Problem, content_type = "application/problem+json"))
)]
async fn assign_device(
    State(core): State<CoreHandle>,
    Path((name, kind)): Path<(String, String)>,
    Json(request): Json<AssignDeviceRequest>,
) -> ApiResult<StatusCode> {
    let kind = super::devices::slot(&kind)?;
    let device = request.device_id;
    let saved = core.instances().assign(&core, name, kind, device).await;
    saved.map(|()| StatusCode::NO_CONTENT).map_err(problem)
}

fn problem(refusal: Refusal) -> ApiProblem {
    if refusal.code == ProblemCode::Internal {
        return ApiProblem::new(ProblemCode::Internal, "internal error");
    }
    let args: Vec<_> = refusal
        .args
        .iter()
        .map(|(name, value)| (name.as_str(), value.clone()))
        .collect();
    if refusal.code == ProblemCode::ValidationFailed {
        return ApiProblem::validation_one("/", refusal.message)
            .with_reason(&refusal.reason, &args);
    }
    ApiProblem::new(refusal.code, refusal.message).with_reason(&refusal.reason, &args)
}

/// The instances on this computer, the main one first.
#[utoipa::path(get, path = "/system/instances", operation_id = "listInstances", tag = "system",
    security(("bearer" = ["read"])),
    responses((status = 200, body = InstancesDto),
        (status = 503, description = "The main instance does not answer (instance-unreachable)", body = Problem, content_type = "application/problem+json"))
)]
async fn list(State(core): State<CoreHandle>) -> ApiResult<Json<InstancesDto>> {
    core.instances()
        .list(&core)
        .await
        .map(Json)
        .map_err(problem)
}

/// Create an instance and start it. It takes over the settings of the main instance except the
/// equipment. An instance of this name that existed before keeps its own settings.
#[utoipa::path(post, path = "/system/instances", operation_id = "createInstance", tag = "system",
    security(("bearer" = ["admin"])), request_body = CreateInstanceRequest,
    responses((status = 202, description = "It starts"),
        (status = 409, description = "The name is taken (instance-exists)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid name (instance-name-invalid)", body = Problem, content_type = "application/problem+json"))
)]
async fn create(
    State(core): State<CoreHandle>,
    Json(request): Json<CreateInstanceRequest>,
) -> ApiResult<StatusCode> {
    let created = core.instances().create(&core, request).await;
    created.map(|()| StatusCode::ACCEPTED).map_err(problem)
}

/// Start an instance, now and with every start of the main instance.
#[utoipa::path(post, path = "/system/instances/{name}/start", operation_id = "startInstance", tag = "system",
    params(("name" = String, Path)), security(("bearer" = ["admin"])),
    responses((status = 202, description = "It starts"),
        (status = 404, description = "Unknown instance (instance-unknown)", body = Problem, content_type = "application/problem+json"))
)]
async fn start(State(core): State<CoreHandle>, Path(name): Path<String>) -> ApiResult<StatusCode> {
    let started = core.instances().launch(&core, name).await;
    started.map(|()| StatusCode::ACCEPTED).map_err(problem)
}

/// Stop an instance until it is started again.
#[utoipa::path(post, path = "/system/instances/{name}/stop", operation_id = "stopInstance", tag = "system",
    params(("name" = String, Path), ("force" = Option<bool>, Query, description = "Also stop an instance that is working")),
    security(("bearer" = ["admin"])),
    responses((status = 202, description = "It stops"),
        (status = 404, description = "Unknown instance (instance-unknown)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is working (instance-busy) or is the main instance (instance-main)", body = Problem, content_type = "application/problem+json"))
)]
async fn stop(
    State(core): State<CoreHandle>,
    Path(name): Path<String>,
    Query(query): Query<InterruptQuery>,
) -> ApiResult<StatusCode> {
    let stopped = core.instances().stop(&core, name, query.force).await;
    stopped.map(|()| StatusCode::ACCEPTED).map_err(problem)
}

/// Stop an instance and take it off the list. Its settings and images stay on the disk.
#[utoipa::path(delete, path = "/system/instances/{name}", operation_id = "removeInstance", tag = "system",
    params(("name" = String, Path), ("force" = Option<bool>, Query, description = "Also stop an instance that is working")),
    security(("bearer" = ["admin"])),
    responses((status = 202, description = "It is taken off the list"),
        (status = 404, description = "Unknown instance (instance-unknown)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It is working (instance-busy), belongs to a group (instance-in-group) or is the main instance (instance-main)", body = Problem, content_type = "application/problem+json"))
)]
async fn remove(
    State(core): State<CoreHandle>,
    Path(name): Path<String>,
    Query(query): Query<InterruptQuery>,
) -> ApiResult<StatusCode> {
    let removed = core.instances().remove(&core, name, query.force).await;
    removed.map(|()| StatusCode::ACCEPTED).map_err(problem)
}

/// Port of another instance and a credential for it, so that a client can switch to it.
#[utoipa::path(post, path = "/system/instances/{name}/access", operation_id = "accessInstance", tag = "system",
    params(("name" = String, Path)), security(("bearer" = ["admin"])),
    request_body = InstanceAccessRequest,
    responses((status = 200, body = InstanceAccessDto),
        (status = 404, description = "Unknown instance (instance-unknown)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "It does not run (instance-not-running)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid client name (client-name-invalid)", body = Problem, content_type = "application/problem+json"))
)]
async fn access(
    State(core): State<CoreHandle>,
    Path(name): Path<String>,
    Json(request): Json<InstanceAccessRequest>,
) -> ApiResult<PrivateJson<InstanceAccessDto>> {
    core.instances()
        .access(&core, name, request.client_name)
        .await
        .map(private_json)
        .map_err(problem)
}

fn internal(error: impl std::fmt::Display) -> ApiProblem {
    tracing::error!(%error, "reading the group setup failed");
    ApiProblem::new(ProblemCode::Internal, "internal error")
}

/// The group this instance is set up for. `GET /coordination` tells how the group is doing.
#[utoipa::path(get, path = "/system/group", operation_id = "getGroupSetup", tag = "system",
    security(("bearer" = ["read"])),
    responses((status = 200, body = GroupSetupDto))
)]
async fn group_setup(State(core): State<CoreHandle>) -> ApiResult<Json<GroupSetupDto>> {
    let local = core.instances().list(&core).await.map_err(problem)?;
    let names: Vec<_> = local.instances.into_iter().map(|i| i.name).collect();
    tokio::task::spawn_blocking(move || Json(group::describe(&core, &names)))
        .await
        .map_err(internal)
}

/// Form a group of instances on this computer, or change it. The keys are exchanged and the
/// instances restart after this answer. Members on other computers join with an invitation.
#[utoipa::path(put, path = "/system/group", operation_id = "formGroup", tag = "system",
    params(("force" = Option<bool>, Query, description = "Also restart instances that are working")),
    security(("bearer" = ["admin"])), request_body = GroupRequest,
    responses((status = 202, description = "The instances restart"),
        (status = 404, description = "Unknown instance (instance-unknown)", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "An instance is working (instance-busy)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid values (group-invalid)", body = Problem, content_type = "application/problem+json"))
)]
async fn form_group(
    State(core): State<CoreHandle>,
    Query(query): Query<InterruptQuery>,
    Json(request): Json<GroupRequest>,
) -> ApiResult<StatusCode> {
    let formed = core
        .instances()
        .form_group(&core, request, query.force)
        .await;
    formed.map(|()| StatusCode::ACCEPTED).map_err(problem)
}

/// Dissolve the group of this instance. Its members on this computer restart after this answer.
#[utoipa::path(delete, path = "/system/group", operation_id = "dissolveGroup", tag = "system",
    params(("force" = Option<bool>, Query, description = "Also restart instances that are working")),
    security(("bearer" = ["admin"])),
    responses((status = 202, description = "The instances restart"),
        (status = 409, description = "An instance is working (instance-busy)", body = Problem, content_type = "application/problem+json"))
)]
async fn dissolve_group(
    State(core): State<CoreHandle>,
    Query(query): Query<InterruptQuery>,
) -> ApiResult<StatusCode> {
    let dissolved = core.instances().dissolve_group(&core, query.force).await;
    dissolved.map(|()| StatusCode::ACCEPTED).map_err(problem)
}

/// Let an instance on another computer join the group this instance leads. The code contains a
/// key and stays valid until the member is taken out of the group or invited again.
#[utoipa::path(post, path = "/system/group/invitations", operation_id = "inviteGroupMember", tag = "system",
    security(("bearer" = ["admin"])), request_body = GroupInviteRequest,
    responses((status = 200, body = GroupInvitationDto),
        (status = 409, description = "Not the leader (coordination-not-leader) or closed to the network (group-not-in-network)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid name (group-invalid)", body = Problem, content_type = "application/problem+json"))
)]
async fn invite(
    State(core): State<CoreHandle>,
    Json(request): Json<GroupInviteRequest>,
) -> ApiResult<PrivateJson<GroupInvitationDto>> {
    let looked = core.clone();
    let addresses = tokio::task::spawn_blocking(move || network_addresses(&looked))
        .await
        .map_err(internal)?;
    group::invite(&core, &request.name, &addresses)
        .await
        .map(private_json)
        .map_err(problem)
}

/// Join the group of another computer with the code of its leader. This instance restarts after
/// this answer.
#[utoipa::path(post, path = "/system/group/join", operation_id = "joinGroup", tag = "system",
    params(("force" = Option<bool>, Query, description = "Also restart instances that are working")),
    security(("bearer" = ["admin"])), request_body = GroupJoinRequest,
    responses((status = 202, description = "The instance restarts"),
        (status = 409, description = "It belongs to a group (group-exists) or is working (instance-busy)", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Damaged code (group-code-invalid)", body = Problem, content_type = "application/problem+json"),
        (status = 503, description = "The leader does not answer (group-leader-unreachable)", body = Problem, content_type = "application/problem+json"))
)]
async fn join(
    State(core): State<CoreHandle>,
    Query(query): Query<InterruptQuery>,
    Json(request): Json<GroupJoinRequest>,
) -> ApiResult<StatusCode> {
    let joined = group::join(&core, &request.code, query.force).await;
    joined.map(|()| StatusCode::ACCEPTED).map_err(problem)
}
