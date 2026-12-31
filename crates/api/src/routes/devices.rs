// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discovery, connection and driver-specific properties for every equipment slot.

use crate::extract::{Json, OptJson, Path, PreferWait};
use crate::map::devices;
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};
use axum::extract::State;
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::core::slot_name;
use ferrosky_app::device_names::{MAX_LENGTH, NameError};
use ferrosky_app::jobs::ResourceId;
use ferrosky_core::{error::ErrorKind, kind::DeviceKind};
use ferrosky_equipment::{AnyHandle, DeviceDescriptor};
use ferrosky_proto::{
    AnyJson, ConnectRequest, DeviceDescriptorDto, DeviceNameRequest, DeviceNamesDto,
    DevicePropertyDto, DeviceStateDto, DevicesSummaryDto, GenericDeviceStateDto, Job, Page,
    Problem, ProblemCode, Scope,
};
use serde_json::{Map, Value};
use std::time::Duration;

type DescriptorPage = Page<DeviceDescriptorDto>;
type PropertyPage = Page<DevicePropertyDto>;

const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn slot(path: &str) -> ApiResult<DeviceKind> {
    DeviceKind::from_api_path(path).ok_or_else(|| {
        ApiProblem::new(
            ProblemCode::DeviceNotFound,
            format!("unknown device kind {path}"),
        )
        .with_reason("device-kind-unknown", &[("kind", path.to_string())])
    })
}

pub(super) fn not_connected(kind: DeviceKind) -> ApiProblem {
    ApiProblem::new(
        ProblemCode::NotConnected,
        format!("{} is not connected", kind.api_path()),
    )
    .with_reason(
        "no-device-connected",
        &[("device", kind.api_path().to_owned())],
    )
}

fn connected(core: &CoreHandle, kind: DeviceKind) -> ApiResult<AnyHandle> {
    core.equipment()
        .handle(kind)
        .filter(AnyHandle::is_connected)
        .ok_or_else(|| not_connected(kind))
}

fn descriptors(core: &CoreHandle, items: &[DeviceDescriptor]) -> Json<DescriptorPage> {
    let items = items.iter().map(|item| devices::descriptor(core, item));
    Json(Page::all(items.collect()))
}

fn requested_id(
    core: &CoreHandle,
    kind: DeviceKind,
    request: Option<ConnectRequest>,
) -> ApiResult<String> {
    request
        .and_then(|request| request.device_id)
        .or_else(|| {
            core.profiles()
                .active()
                .settings
                .devices
                .get(kind)
                .device_id
                .clone()
        })
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| {
            ApiProblem::new(ProblemCode::InvalidArgument, "no device selected")
                .with_reason("no-device-selected", &[])
        })
}

async fn properties(handle: &AnyHandle) -> ApiResult<Json<PropertyPage>> {
    let items = handle.properties().await?;
    Ok(Json(Page::all(
        items.into_iter().map(devices::property).collect(),
    )))
}

/// Summarize every equipment slot.
#[utoipa::path(get, path = "/devices", operation_id = "listDevices", tag = "devices",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "All twelve equipment slots", body = DevicesSummaryDto),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json")
    ))]
async fn list(State(core): State<CoreHandle>) -> Json<DevicesSummaryDto> {
    Json(devices::summaries(&core))
}

/// Return the last published snapshot of one slot.
#[utoipa::path(get, path = "/devices/{kind}", operation_id = "getDevice", tag = "devices",
    security(("bearer" = ["read"])),
    params(("kind" = String, Path, description = "Equipment kind in kebab-case")),
    responses(
        (status = 200, description = "Equipment snapshot; capabilities and status depend on kind", body = DeviceStateDto<AnyJson, AnyJson>),
        (status = 404, description = "Unknown equipment kind", body = Problem, content_type = "application/problem+json")
    ))]
async fn get(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
) -> ApiResult<Json<GenericDeviceStateDto>> {
    Ok(Json(devices::state(&core, slot(&path)?)))
}

/// List devices from the discovery cache.
#[utoipa::path(get, path = "/devices/{kind}/available", operation_id = "listAvailableDevices", tag = "devices",
    security(("bearer" = ["read"])),
    params(("kind" = String, Path, description = "Equipment kind in kebab-case")),
    responses(
        (status = 200, description = "Cached discovery results", body = Page<DeviceDescriptorDto>),
        (status = 404, description = "Unknown equipment kind", body = Problem, content_type = "application/problem+json")
    ))]
async fn available(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
) -> ApiResult<Json<DescriptorPage>> {
    Ok(descriptors(
        &core,
        &core.equipment().available_with_claims(slot(&path)?).await?,
    ))
}

/// Refresh the discovery cache.
#[utoipa::path(post, path = "/devices/{kind}/rescan", operation_id = "rescanDevices", tag = "devices",
    security(("bearer" = ["control"])),
    params(("kind" = String, Path, description = "Equipment kind in kebab-case")),
    responses(
        (status = 200, description = "Refreshed discovery results", body = Page<DeviceDescriptorDto>),
        (status = 404, description = "Unknown equipment kind", body = Problem, content_type = "application/problem+json")
    ))]
async fn rescan(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
) -> ApiResult<Json<DescriptorPage>> {
    Ok(descriptors(
        &core,
        &core.equipment().rescan(slot(&path)?).await?,
    ))
}

/// The names the user gave to devices of this computer.
#[utoipa::path(get, path = "/devices/names", operation_id = "getDeviceNames", tag = "devices",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Own names by device id", body = DeviceNamesDto)))]
async fn names(State(core): State<CoreHandle>) -> Json<DeviceNamesDto> {
    Json(DeviceNamesDto {
        names: (*core.device_names().all()).clone(),
    })
}

/// Name a device, or go back to the name of its driver. The name holds in every instance on the
/// computer. Drivers, image headers and file names keep the name of the driver.
#[utoipa::path(put, path = "/devices/names", operation_id = "setDeviceName", tag = "devices",
    security(("bearer" = ["control"])), request_body = DeviceNameRequest,
    responses(
        (status = 200, description = "Own names by device id", body = DeviceNamesDto),
        (status = 422, description = "Invalid name or missing id", body = Problem, content_type = "application/problem+json")
    ))]
async fn set_name(
    State(core): State<CoreHandle>,
    Json(request): Json<DeviceNameRequest>,
) -> ApiResult<Json<DeviceNamesDto>> {
    let store = core.device_names().clone();
    let DeviceNameRequest { device_id, name } = request;
    let stored = tokio::task::spawn_blocking(move || store.set(&device_id, name.as_deref())).await;
    match stored.map_err(|error| ApiProblem::new(ProblemCode::Internal, error.to_string()))? {
        Ok(names) => Ok(Json(DeviceNamesDto {
            names: (*names).clone(),
        })),
        Err(NameError::Io(error)) => {
            tracing::error!(%error, "could not store the name of a device");
            Err(ApiProblem::new(ProblemCode::Internal, "internal error"))
        }
        Err(error @ NameError::NoDevice) => {
            Err(ApiProblem::validation_one("/deviceId", error.to_string())
                .with_reason("no-device-selected", &[]))
        }
        Err(error @ NameError::Invalid) => {
            Err(ApiProblem::validation_one("/name", error.to_string())
                .with_reason("device-name-invalid", &[("max", MAX_LENGTH.to_string())]))
        }
    }
}

/// Connect a selected or explicitly named device.
#[utoipa::path(put, path = "/devices/{kind}/connection", operation_id = "connectDevice", tag = "devices",
    security(("bearer" = ["control"])),
    params(
        ("kind" = String, Path, description = "Equipment kind in kebab-case"),
        ("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")
    ),
    request_body = Option<ConnectRequest>,
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Connect job accepted", body = Job),
        (status = 400, description = "No device selected or invalid device ID", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown equipment kind", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Another device is connected, the slot is busy or the hardware is claimed", body = Problem, content_type = "application/problem+json")
    ))]
async fn connect(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
    wait: PreferWait,
    OptJson(request): OptJson<ConnectRequest>,
) -> ApiResult<Response> {
    let kind = slot(&path)?;
    let id = requested_id(&core, kind, request)?;
    if let Some(handle) = core.equipment().handle(kind)
        && handle.descriptor().id != id
    {
        return Err(ApiProblem::new(
            ProblemCode::AlreadyConnected,
            format!("{} is already open as {path}", handle.descriptor().id),
        )
        .with_reason(
            "device-already-open",
            &[
                ("device", handle.descriptor().id.clone()),
                ("slot", path.clone()),
            ],
        ));
    }
    core.equipment().check_connect_claim(kind, &id).await?;
    let job = core.connect_job(kind, Some(id))?;
    Ok(job_response(&core, job, wait).await)
}

/// Disconnect from a slot, cancelling a pending connect first.
#[utoipa::path(delete, path = "/devices/{kind}/connection", operation_id = "disconnectDevice", tag = "devices",
    security(("bearer" = ["control"])),
    params(("kind" = String, Path, description = "Equipment kind in kebab-case")),
    responses(
        (status = 200, description = "Disconnected equipment snapshot", body = DeviceStateDto<AnyJson, AnyJson>),
        (status = 404, description = "Unknown equipment kind", body = Problem, content_type = "application/problem+json"),
        (status = 504, description = "Disconnect timed out", body = Problem, content_type = "application/problem+json")
    ))]
async fn disconnect(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
) -> ApiResult<Json<GenericDeviceStateDto>> {
    let kind = slot(&path)?;
    tokio::time::timeout(DISCONNECT_TIMEOUT, async {
        if let Some(id) = core.jobs().holder(&ResourceId(slot_name(kind)))
            && core.jobs().get(id).is_some_and(|job| {
                matches!(
                    job.kind,
                    "device.connect" | ferrosky_proto::polar::POLAR_ALIGNMENT_KIND
                )
            })
        {
            let _ = core.jobs().cancel(id);
            if core
                .jobs()
                .wait(id, DISCONNECT_TIMEOUT)
                .await
                .is_some_and(|job| !job.state.is_finished())
            {
                return Err(ApiProblem::new(
                    ProblemCode::Timeout,
                    "device job cancellation timed out",
                )
                .with_reason("device-cancel-timeout", &[]));
            }
        }
        core.equipment()
            .disconnect(kind)
            .await
            .map_err(ApiProblem::from)
    })
    .await
    .map_err(|_| {
        ApiProblem::new(ProblemCode::Timeout, "disconnect timed out")
            .with_reason("device-disconnect-timeout", &[])
    })??;
    Ok(Json(devices::state(&core, kind)))
}

/// List a connected device's driver properties.
#[utoipa::path(get, path = "/devices/{kind}/properties", operation_id = "getDeviceProperties", tag = "devices",
    security(("bearer" = ["read"])),
    params(("kind" = String, Path, description = "Equipment kind in kebab-case")),
    responses(
        (status = 200, description = "Driver properties", body = Page<DevicePropertyDto>),
        (status = 409, description = "Device is not connected or busy", body = Problem, content_type = "application/problem+json")
    ))]
async fn get_properties(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
) -> ApiResult<Json<PropertyPage>> {
    properties(&connected(&core, slot(&path)?)?).await
}

/// Open a disconnected local driver's native setup dialog.
#[utoipa::path(post, path = "/devices/{kind}/setup-dialog", operation_id = "openDeviceSetupDialog", tag = "devices",
    security(("bearer" = ["admin"])),
    params(
        ("kind" = String, Path, description = "Equipment kind in kebab-case"),
        ("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")
    ),
    request_body = Option<ConnectRequest>,
    responses(
        (status = 200, description = "Finished setup job when waiting", body = Job),
        (status = 202, description = "Setup job accepted", body = Job),
        (status = 400, description = "No device selected", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown equipment kind", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Equipment is open, busy or claimed", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "No native setup dialog", body = Problem, content_type = "application/problem+json")
    )
)]
async fn setup_dialog(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
    wait: PreferWait,
    OptJson(request): OptJson<ConnectRequest>,
) -> ApiResult<Response> {
    let kind = slot(&path)?;
    let id = requested_id(&core, kind, request)?;
    if core.equipment().handle(kind).is_some() {
        return Err(ApiProblem::new(
            ProblemCode::ResourceBusy,
            "disconnect the equipment before opening its setup dialog",
        )
        .with_reason("device-setup-needs-disconnect", &[]));
    }
    let equipment = core.equipment();
    let mut descriptor = equipment
        .available(kind)
        .into_iter()
        .find(|device| device.id == id);
    if descriptor.is_none() {
        descriptor = equipment
            .rescan(kind)
            .await?
            .into_iter()
            .find(|device| device.id == id);
    }
    let descriptor = descriptor.ok_or_else(|| {
        ApiProblem::new(
            ProblemCode::DeviceNotFound,
            format!("device {id} not found"),
        )
        .with_reason("device-not-found", &[("id", id.clone())])
    })?;
    if !descriptor.has_setup_dialog {
        return Err(
            ApiProblem::new(ProblemCode::NotSupported, "no native setup dialog")
                .with_reason("device-no-setup-dialog", &[]),
        );
    }
    equipment.check_connect_claim(kind, &id).await?;
    let job = core.setup_dialog_job(kind, id)?;
    Ok(job_response(&core, job, wait).await)
}

/// Update a set of driver properties and return the updated values.
#[utoipa::path(patch, path = "/devices/{kind}/properties", operation_id = "patchDeviceProperties", tag = "devices",
    security(("bearer" = ["control"])),
    params(("kind" = String, Path, description = "Equipment kind in kebab-case")),
    request_body = Object,
    responses(
        (status = 200, description = "Updated driver properties", body = Page<DevicePropertyDto>),
        (status = 409, description = "Device is not connected or busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Unknown or invalid driver property", body = Problem, content_type = "application/problem+json")
    ))]
async fn patch_properties(
    State(core): State<CoreHandle>,
    Path(path): Path<String>,
    Json(values): Json<Map<String, Value>>,
) -> ApiResult<Json<PropertyPage>> {
    let handle = connected(&core, slot(&path)?)?;
    if !values.is_empty() {
        handle.set_properties(values).await.map_err(|error| {
            if error.kind == ErrorKind::InvalidArgument {
                ApiProblem::validation_one("", error.message)
            } else {
                ApiProblem::from(error)
            }
        })?;
    }
    properties(&handle).await
}

/// Generic equipment routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/devices" => list, Scope::Read);
    let table = route!(table, GET "/devices/names" => names, Scope::Read);
    let table = route!(table, PUT "/devices/names" => set_name, Scope::Control);
    let table = route!(table, GET "/devices/{kind}" => get, Scope::Read);
    let table = route!(table, GET "/devices/{kind}/available" => available, Scope::Read);
    let table = route!(table, POST "/devices/{kind}/rescan" => rescan, Scope::Control);
    let table = route!(table, PUT "/devices/{kind}/connection" => connect, Scope::Control);
    let table = route!(table, DELETE "/devices/{kind}/connection" => disconnect, Scope::Control);
    let table = route!(table, GET "/devices/{kind}/properties" => get_properties, Scope::Read);
    let table =
        route!(table, PATCH "/devices/{kind}/properties" => patch_properties, Scope::Control);
    route!(table, POST "/devices/{kind}/setup-dialog" => setup_dialog, Scope::Admin)
}

/// OpenAPI operations for generic equipment routes.
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    list,
    get,
    names,
    set_name,
    available,
    rescan,
    connect,
    disconnect,
    get_properties,
    patch_properties,
    setup_dialog
))]
pub struct Doc;
