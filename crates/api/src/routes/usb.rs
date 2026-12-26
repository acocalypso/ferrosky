// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Attached USB devices and driver candidates.

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_proto::{
    Page, Scope,
    usb::{UsbDeviceDto, UsbDriverBackend, UsbDriverCandidateDto},
};
use utoipa::OpenApi;

use crate::{extract::Json, route, server::RouteTable};

#[derive(OpenApi)]
#[openapi(
    paths(devices),
    components(schemas(UsbDeviceDto, UsbDriverBackend, UsbDriverCandidateDto))
)]
pub(super) struct Doc;

pub(super) fn routes() -> RouteTable<CoreHandle> {
    route!(RouteTable::new(), GET "/devices/usb" => devices, Scope::Read)
}

/// List the USB devices connected to the server computer.
#[utoipa::path(get, path = "/devices/usb", operation_id = "getUsbDevices", tag = "devices",
    responses((status = 200, body = Page<UsbDeviceDto>)),
    security(("bearer" = ["read"]))
)]
async fn devices(State(core): State<CoreHandle>) -> Json<Page<UsbDeviceDto>> {
    Json(Page::all(core.usb_devices()))
}
