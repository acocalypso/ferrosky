// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filter selection and the profile/wheel filter list.

use super::devices::not_connected;
use crate::extract::{Json, PreferWait};
use crate::map::devices;
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::{RouteTable, job_response};
use axum::extract::State;
use axum::response::Response;
use ferrosky_app::CoreHandle;
use ferrosky_app::core::FilterSelector;
use ferrosky_core::kind::DeviceKind;
use ferrosky_proto::{FilterDto, FilterSelectRequest, Job, Problem, Scope};
use uuid::Uuid;

fn selector(filter: String) -> FilterSelector {
    if let Ok(id) = Uuid::parse_str(&filter) {
        FilterSelector::Id(id)
    } else if let Some(slot) = filter
        .strip_prefix("slot:")
        .and_then(|value| value.parse().ok())
    {
        FilterSelector::Slot(slot)
    } else {
        FilterSelector::Name(filter)
    }
}

/// Move the wheel to a filter ID, name or zero-based slot.
#[utoipa::path(post, path = "/devices/filter-wheel/select", operation_id = "selectFilter", tag = "filterWheel",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    request_body = FilterSelectRequest,
    responses(
        (status = 200, description = "Finished job when waiting", body = Job),
        (status = 202, description = "Filter selection accepted", body = Job),
        (status = 409, description = "Wheel disconnected or a resource is busy", body = Problem, content_type = "application/problem+json"),
        (status = 422, description = "Invalid filter selector", body = Problem, content_type = "application/problem+json")
    ))]
async fn select(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<FilterSelectRequest>,
) -> ApiResult<Response> {
    let focus = request.apply_focus_offset.unwrap_or(true);
    let target = filter_target(request)?;
    if !core
        .equipment()
        .filter_wheel()
        .is_some_and(|wheel| wheel.is_connected())
    {
        return Err(not_connected(DeviceKind::FilterWheel));
    }
    let job = core.filter_select_job(target, focus)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn filter_target(request: FilterSelectRequest) -> ApiResult<FilterSelector> {
    match (request.filter, request.slot) {
        (Some(filter), None) if !filter.trim().is_empty() => Ok(selector(filter)),
        (Some(_), None) => Err(ApiProblem::validation_one("/filter", "must not be empty")),
        (None, Some(slot)) => u16::try_from(slot)
            .map(FilterSelector::Slot)
            .map_err(|_| ApiProblem::validation_one("/slot", "outside the supported slot range")),
        _ => Err(ApiProblem::validation_one(
            "",
            "provide exactly one of filter and slot",
        )),
    }
}

/// List profile filters and the wheel's other slots.
#[utoipa::path(get, path = "/devices/filter-wheel/filters", operation_id = "listFilters", tag = "filterWheel",
    security(("bearer" = ["read"])),
    responses(
        (status = 200, description = "Filters by slot", body = [FilterDto]),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json")
    ))]
async fn filters(State(core): State<CoreHandle>) -> Json<Vec<FilterDto>> {
    Json(devices::filters(&core))
}

/// Filter wheel routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table =
        route!(RouteTable::new(), POST "/devices/filter-wheel/select" => select, Scope::Control);
    route!(table, GET "/devices/filter-wheel/filters" => filters, Scope::Read)
}

/// OpenAPI operations for filter wheel routes.
#[derive(utoipa::OpenApi)]
#[openapi(paths(select, filters))]
pub struct Doc;
