// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offline local landscape packs.
use crate::{
    extract::{Path, PreferWait},
    problem::{ApiProblem, ApiResult},
    route,
    server::{RouteTable, job_response},
};
use axum::{
    extract::State,
    response::{IntoResponse, Response},
};
use ferrosky_app::CoreHandle;
use ferrosky_proto::{Job, ProblemCode, Scope};

/// List the installed horizon landscapes for the sky view.
#[utoipa::path(get,path="/landscapes",operation_id="landscapes",tag="landscapes",security(("bearer"=["read"])),responses((status=200,description="Installed landscape ids",body=Vec<String>)))]
async fn list(State(core): State<CoreHandle>) -> ApiResult<axum::Json<Vec<String>>> {
    core.landscapes().await.map(axum::Json).map_err(|_| {
        ApiProblem::new(ProblemCode::Unavailable, "Landscape storage unavailable")
            .with_reason("landscape-storage", &[])
    })
}
fn missing() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "Unknown landscape or tile")
        .with_reason("landscape-missing", &[])
}
/// HiPS properties of a horizon landscape.
#[utoipa::path(get,path="/landscapes/{id}/properties",operation_id="landscapeProperties",tag="landscapes",security(("bearer"=["read"])),params(("id"=String,Path)),responses((status=200,description="Local sky layout",body=String,content_type="text/plain")))]
async fn properties(
    State(core): State<CoreHandle>,
    Path(id): Path<String>,
) -> ApiResult<&'static str> {
    if !core
        .landscapes()
        .await
        .map_err(|_| missing())?
        .contains(&id)
    {
        return Err(missing());
    }
    Ok("hips_order = 0\nhips_tile_width = 256\nhips_frame = horizontal\nhips_tile_format = png\n")
}
async fn png(core: CoreHandle, id: String, index: Option<u8>) -> ApiResult<Response> {
    let data = core.landscape(id, index).await.map_err(|_| missing())?;
    Ok(([(axum::http::header::CONTENT_TYPE, "image/png")], data).into_response())
}
/// All-sky overview image of a horizon landscape.
#[utoipa::path(get,path="/landscapes/{id}/allsky",operation_id="landscapeSheet",tag="landscapes",security(("bearer"=["read"])),params(("id"=String,Path)),responses((status=200,description="Four by three HEALPix sheet",body=Vec<u8>,content_type="image/png")))]
async fn sheet(State(core): State<CoreHandle>, Path(id): Path<String>) -> ApiResult<Response> {
    png(core, id, None).await
}
/// One image tile of a horizon landscape.
#[utoipa::path(get,path="/landscapes/{id}/tiles/0/{index}",operation_id="landscapeTile",tag="landscapes",security(("bearer"=["read"])),params(("id"=String,Path),("index"=u8,Path)),responses((status=200,description="Order zero tile",body=Vec<u8>,content_type="image/png")))]
async fn tile(
    State(core): State<CoreHandle>,
    Path((id, index)): Path<(String, u8)>,
) -> ApiResult<Response> {
    png(core, id, Some(index)).await
}
/// Upload a panorama picture and convert it into a custom horizon landscape.
#[utoipa::path(post,path="/landscapes/custom",operation_id="installLandscape",tag="landscapes",security(("bearer"=["admin"])),request_body(content=Vec<u8>,content_type="image/png"),params(("Prefer"=Option<String>,Header,description="Wait for the job (wait=N, seconds)")),responses((status=200,description="Finished job (Prefer: wait)",body=Job),(status=202,description="Convert panorama",body=Job)))]
async fn install(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    data: axum::body::Bytes,
) -> ApiResult<Response> {
    let job = core.install_landscape(data.to_vec())?;
    Ok(job_response(&core, job, wait).await)
}
pub(crate) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(),GET "/landscapes"=>list,Scope::Read);
    let table = route!(table,GET "/landscapes/{id}/properties"=>properties,Scope::Read);
    let table = route!(table,GET "/landscapes/{id}/allsky"=>sheet,Scope::Read);
    let table = route!(table,GET "/landscapes/{id}/tiles/0/{index}"=>tile,Scope::Read);
    route!(table,POST "/landscapes/custom"=>install,Scope::Admin).with_body_limit(8 * 1024 * 1024)
}
#[derive(utoipa::OpenApi)]
#[openapi(paths(list, properties, sheet, tile, install))]
pub(crate) struct Doc;
