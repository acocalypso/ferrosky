// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Offline survey management.
use crate::{
    extract::{Json, PreferWait},
    problem::{ApiProblem, ApiResult},
    route,
    server::{RouteTable, job_response},
};
use axum::{extract::State, response::Response};
use ferrosky_app::CoreHandle;
use ferrosky_proto::{Job, MAX_DSS_ORDER, ProblemCode, Scope, SurveyDownload, SurveyStatus};

/// Downloaded sky survey images (DSS2) and the disk space they use.
#[utoipa::path(get,path="/surveys/downloads",operation_id="surveyStatus",tag="surveys",security(("bearer"=["read"])),responses((status=200,description="DSS2 offline inventory",body=SurveyStatus)))]
async fn status(State(core): State<CoreHandle>) -> ApiResult<axum::Json<SurveyStatus>> {
    core.survey_status()
        .await
        .map(axum::Json)
        .map_err(|_| ApiProblem::new(ProblemCode::Internal, "Cannot read DSS2 inventory"))
}

/// Download DSS2 sky survey images for offline use.
#[utoipa::path(post,path="/surveys/downloads",operation_id="downloadSurvey",tag="surveys",security(("bearer"=["admin"])),request_body=SurveyDownload,params(("Prefer"=Option<String>,Header,description="Wait for the job (wait=N, seconds)")),responses((status=200,description="Finished job (Prefer: wait)",body=Job),(status=202,description="Fetch missing DSS2 files",body=Job)))]
async fn start(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<SurveyDownload>,
) -> ApiResult<Response> {
    if request.order > MAX_DSS_ORDER {
        return Err(
            ApiProblem::new(ProblemCode::InvalidArgument, "Unsupported DSS2 order")
                .with_reason("survey-order", &[]),
        );
    }
    let job = core.survey_job(Some(request.order))?;
    Ok(job_response(&core, job, wait).await)
}

/// Delete all downloaded DSS2 sky survey images.
#[utoipa::path(delete,path="/surveys/downloads",operation_id="deleteSurvey",tag="surveys",security(("bearer"=["admin"])),params(("Prefer"=Option<String>,Header,description="Wait for the job (wait=N, seconds)")),responses((status=200,description="Finished job (Prefer: wait)",body=Job),(status=202,description="Delete offline DSS2 files",body=Job)))]
async fn remove(State(core): State<CoreHandle>, wait: PreferWait) -> ApiResult<Response> {
    let job = core.survey_job(None)?;
    Ok(job_response(&core, job, wait).await)
}

use crate::extract::{Path, Query};
use axum::response::IntoResponse;
use ferrosky_app::core::{SurveyImage, survey_properties};
use ferrosky_proto::{SurveySource, surveys};

#[derive(serde::Deserialize)]
struct Mode {
    #[serde(default)]
    offline: bool,
}

fn allowed(source: &str) -> ApiResult<SurveySource> {
    surveys()
        .into_iter()
        .find(|survey| survey.id == source)
        .ok_or_else(unknown)
}

fn unknown() -> ApiProblem {
    ApiProblem::new(ProblemCode::NotFound, "Unknown survey").with_reason("survey-unknown", &[])
}

/// Available sky surveys with attribution.
#[utoipa::path(get,path="/surveys/sources",operation_id="surveySources",tag="surveys",security(("bearer"=["read"])),responses((status=200,description="Allowed surveys",body=[SurveySource])))]
async fn sources() -> axum::Json<Vec<SurveySource>> {
    axum::Json(surveys())
}

/// HiPS properties of a sky survey.
#[utoipa::path(get,path="/surveys/{source}/properties",operation_id="surveyProperties",tag="surveys",security(("bearer"=["read"])),params(("source"=String,Path)),responses((status=200,description="Survey metadata",body=String,content_type="text/plain")))]
async fn properties(Path(source): Path<String>) -> ApiResult<String> {
    survey_properties(&source).ok_or_else(unknown)
}

async fn image(
    core: CoreHandle,
    source: &str,
    key: Option<(u8, u64)>,
    mode: Mode,
) -> ApiResult<Response> {
    let picture = core
        .survey_image(source, key, mode.offline)
        .await
        .map_err(|_| {
            ApiProblem::new(ProblemCode::Unavailable, "Survey image unavailable")
                .with_reason("survey-image", &[])
        })?;
    match picture {
        SurveyImage::Picture(bytes) => {
            Ok(([(axum::http::header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
        }
        SurveyImage::Empty => Err(ApiProblem::new(
            ProblemCode::NotFound,
            "The survey has no picture of this place",
        )
        .with_reason("survey-empty", &[])),
        SurveyImage::NotStored => Err(ApiProblem::new(
            ProblemCode::NotFound,
            "Survey image is not stored locally",
        )
        .with_reason("survey-offline", &[])),
    }
}

/// All-sky preview image of a sky survey.
#[utoipa::path(get,path="/surveys/{source}/allsky",operation_id="surveyAllsky",tag="surveys",security(("bearer"=["read"])),params(("source"=String,Path),("offline"=Option<bool>,Query)),responses((status=200,description="Allsky sheet",body=Vec<u8>,content_type="image/jpeg")))]
async fn allsky(
    State(core): State<CoreHandle>,
    Path(source): Path<String>,
    Query(mode): Query<Mode>,
) -> ApiResult<Response> {
    allowed(&source)?;
    image(core, &source, None, mode).await
}

/// One image tile of a sky survey, for the sky atlas.
#[utoipa::path(get,path="/surveys/{source}/tiles/{order}/{dir}/{file}",operation_id="surveyTile",tag="surveys",security(("bearer"=["read"])),params(("source"=String,Path),("order"=u8,Path),("dir"=u64,Path),("file"=String,Path),("offline"=Option<bool>,Query)),responses((status=200,description="Survey JPEG",body=Vec<u8>,content_type="image/jpeg")))]
async fn tile(
    State(core): State<CoreHandle>,
    Path((source, order, dir, file)): Path<(String, u8, u64, String)>,
    Query(mode): Query<Mode>,
) -> ApiResult<Response> {
    let survey = allowed(&source)?;
    let invalid = || {
        ApiProblem::new(ProblemCode::InvalidArgument, "Invalid survey tile")
            .with_reason("survey-tile", &[])
    };
    let index = file
        .strip_suffix(".jpg")
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(invalid)?;
    if order > survey.max_order
        || index >= 12u64 << (2 * order)
        || dir != index / 10000 * 10000
        || format!("{index}.jpg") != file
    {
        return Err(invalid());
    }
    image(core, &source, Some((order, index)), mode).await
}

pub(crate) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/surveys/sources" => sources, Scope::Read);
    let table = route!(table, GET "/surveys/{source}/properties" => properties, Scope::Read);
    let table = route!(table, GET "/surveys/{source}/allsky" => allsky, Scope::Read);
    let table =
        route!(table, GET "/surveys/{source}/tiles/{order}/{dir}/{file}" => tile, Scope::Read);
    let table = route!(table, GET "/surveys/downloads" => status, Scope::Read);
    let table = route!(table, POST "/surveys/downloads" => start, Scope::Admin);
    route!(table, DELETE "/surveys/downloads" => remove, Scope::Admin)
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(status, start, remove, sources, properties, allsky, tile))]
pub(crate) struct Doc;
