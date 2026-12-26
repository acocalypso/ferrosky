// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera geometry and transactional mosaic favourites.
use super::images::BinaryBody;
use crate::extract::{Json, PreferWait};
use crate::server::{RouteTable, job_response};
use crate::{ApiProblem, ApiResult, route};
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::response::Response;
use ferrosky_app::{CoreHandle, core::FramingSource};
use ferrosky_astrometry::optics::{self, CameraFieldOfView, ImagingTrain};
use ferrosky_core::{
    coords::{Epoch, Equatorial},
    units::Angle,
};
use ferrosky_proto::{
    Job, Problem, ProblemCode, Scope, Uuid,
    catalog::TargetFavoriteRequest,
    framing::{
        Field, FieldRequest, FileFraming, FileFramingRequest, Mosaic, MosaicRequest, Pointing,
        Train,
    },
};
use futures::StreamExt;
use std::io::Write;
use tokio::sync::mpsc;

fn invalid(message: &str) -> ApiProblem {
    ApiProblem::new(ProblemCode::InvalidArgument, message.to_owned())
        .with_reason("atlas-framing-invalid", &[])
}

fn geometry(core: &CoreHandle, train: Option<Train>) -> ApiResult<(Field, CameraFieldOfView)> {
    let train = if let Some(train) = train {
        train
    } else {
        let caps = core
            .equipment()
            .camera()
            .and_then(|camera| camera.state().capabilities)
            .ok_or_else(|| invalid("Connect a camera or supply the imaging train"))?;
        Train {
            width_px: caps.width,
            height_px: caps.height,
            pixel_um: caps.pixel_size_um,
            focal_mm: core.profiles().active().settings.telescope.focal_length_mm,
        }
    };
    let f = optics::calculate_camera_field_of_view(&ImagingTrain {
        sensor_width_px: f64::from(train.width_px),
        sensor_height_px: f64::from(train.height_px),
        pixel_size_microns: train.pixel_um,
        focal_length_mm: train.focal_mm,
        aperture_mm: None,
    })
    .map_err(|e| invalid(&e.to_string()))?;
    if !(0.0..180.).contains(&f.width_deg)
        || !(0.0..180.).contains(&f.height_deg)
        || f.pixel_scale_arcsec_per_pixel <= 0.
    {
        return Err(invalid("Invalid angular field"));
    }
    Ok((
        Field {
            train,
            width_deg: f.width_deg,
            height_deg: f.height_deg,
            diagonal_deg: f.diagonal_deg,
            scale_arcsec: f.pixel_scale_arcsec_per_pixel,
        },
        f,
    ))
}

fn layout(core: &CoreHandle, q: &MosaicRequest) -> ApiResult<Mosaic> {
    let name = q.name.trim();
    if name.is_empty()
        || name.chars().count() > 100
        || !(0.0..360.).contains(&q.ra_deg)
        || !(-90.0..=90.).contains(&q.dec_deg)
        || !q.rotation_deg.is_finite()
        || !(1..=256).contains(&q.columns.saturating_mul(q.rows))
    {
        return Err(invalid(
            "Provide a target, J2000 position and 1 to 256 panels",
        ));
    }
    let (field, optics) = geometry(core, q.train)?;
    let rotation_deg = q.rotation_deg.rem_euclid(360.);
    let center = Equatorial {
        ra: Angle::from_deg(q.ra_deg),
        dec: Angle::from_deg(q.dec_deg),
        epoch: Epoch::J2000,
    };
    let panels = optics::mosaic_panels(center, &optics, q.columns, q.rows, q.overlap, rotation_deg)
        .ok_or_else(|| invalid("Overlap must be in [0,1)"))?
        .into_iter()
        .map(|p| Pointing {
            name: format!("{name} R{} C{}", p.row + 1, p.column + 1),
            ra_deg: p.center.ra.deg().rem_euclid(360.),
            dec_deg: p.center.dec.deg(),
            rotation_deg,
        })
        .collect();
    Ok(Mosaic { field, panels })
}

/// Field of view and image scale of the camera and telescope, for framing a target.
#[utoipa::path(post,path="/framing/fov",operation_id="framingFov",tag="framing",security(("bearer"=["read"])),request_body=FieldRequest,responses((status=200,description="Camera geometry",body=Field)))]
async fn fov(
    State(core): State<CoreHandle>,
    Json(q): Json<FieldRequest>,
) -> ApiResult<Json<Field>> {
    Ok(Json(geometry(&core, q.train)?.0))
}

/// Plan the panel positions of a mosaic without saving them.
#[utoipa::path(post,path="/framing/mosaic",operation_id="framingMosaic",tag="framing",security(("bearer"=["read"])),request_body=MosaicRequest,responses((status=200,description="Preview pointings",body=Mosaic)))]
async fn mosaic(
    State(core): State<CoreHandle>,
    Json(q): Json<MosaicRequest>,
) -> ApiResult<Json<Mosaic>> {
    Ok(Json(layout(&core, &q)?))
}

/// Plan a mosaic and save its panels as favorite targets.
#[utoipa::path(post,path="/framing/mosaic/targets",operation_id="saveMosaic",tag="framing",security(("bearer"=["control"])),request_body=MosaicRequest,responses((status=200,description="Save all pointings as favourites",body=Mosaic)))]
async fn save(
    State(core): State<CoreHandle>,
    Json(q): Json<MosaicRequest>,
) -> ApiResult<Json<Mosaic>> {
    let profile = core.profiles().active().id;
    let plan = layout(&core, &q)?;
    let entries = plan
        .panels
        .iter()
        .map(|p| {
            super::catalog::favorite(
                Uuid::now_v7(),
                TargetFavoriteRequest {
                    name: p.name.clone(),
                    ra_deg: p.ra_deg,
                    dec_deg: p.dec_deg,
                    rotation_deg: Some(p.rotation_deg),
                    notes: None,
                    catalog_object_id: None,
                },
            )
        })
        .collect::<Vec<_>>();
    core.profiles()
        .update_settings(profile, |settings| {
            settings.target_favorites.extend(entries.clone());
        })
        .map_err(|e| crate::map::profile::problem(&e))?;
    super::catalog::favorites_changed(&core, profile);
    Ok(Json(plan))
}

/// Take the framing over from a picture on the daemon's computer: position, angle and field.
///
/// The coordinates come from the header of the FITS file; without valid ones a plate solver looks
/// for them, with the hints of the header when there are any.
#[utoipa::path(post, path = "/framing/file", operation_id = "framingFile", tag = "framing",
    security(("bearer" = ["control"])), request_body = FileFramingRequest,
    responses((status = 202, description = "Framing job", body = Job),
              (status = 200, description = "Finished job with a FileFraming on success", body = Job),
              (status = 409, description = "Solver is busy", body = Problem, content_type = "application/problem+json")))]
async fn file(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<FileFramingRequest>,
) -> ApiResult<Response> {
    let job = core.framing_file_job(FramingSource::Root {
        root: request.root,
        path: request.path,
    })?;
    Ok(job_response(&core, job, wait).await)
}

/// Take the framing over from an uploaded picture. The picture is not kept.
#[utoipa::path(post, path = "/framing/file/upload", operation_id = "framingUpload", tag = "framing",
    security(("bearer" = ["control"])),
    request_body(content = BinaryBody, content_type = "application/octet-stream"),
    responses((status = 202, description = "Framing job", body = Job),
              (status = 200, description = "Finished job with a FileFraming on success", body = Job),
              (status = 409, description = "Solver or upload is busy", body = Problem, content_type = "application/problem+json")))]
async fn upload(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    body: Body,
) -> ApiResult<Response> {
    let permit = core.framing_upload_permit().ok_or_else(|| {
        ApiProblem::new(
            ProblemCode::ResourceBusy,
            "another picture is being uploaded",
        )
        .with_reason("framing-file-busy", &[])
    })?;
    let max = core.config().files.max_upload_bytes;
    let (send, mut receive) = mpsc::channel::<Bytes>(2);
    let owner = core.clone();
    let task = tokio::task::spawn_blocking(move || {
        let mut file = owner.framing_upload()?;
        while let Some(bytes) = receive.blocking_recv() {
            file.write_all(&bytes)?;
        }
        Ok::<_, std::io::Error>(file)
    });
    let mut body = body.into_data_stream();
    let mut size = 0_u64;
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| {
            ApiProblem::new(ProblemCode::BadRequest, "invalid upload body")
                .with_reason("upload-invalid", &[])
        })?;
        size = size.saturating_add(chunk.len() as u64);
        if size > max {
            return Err(
                ApiProblem::new(ProblemCode::BadRequest, "the picture is too large")
                    .with_reason("framing-file-too-large", &[]),
            );
        }
        if send.send(chunk).await.is_err() {
            break;
        }
    }
    drop(send);
    let file = task
        .await
        .map_err(|_| ApiProblem::new(ProblemCode::Internal, "upload task failed"))?
        .map_err(|error| super::files::problem(&error))?;
    // The next upload may begin while the solver looks at this one.
    drop(permit);
    let job = core.framing_file_job(FramingSource::Upload(file))?;
    Ok(job_response(&core, job, wait).await)
}

pub(crate) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/framing/fov" => fov, Scope::Read);
    let table = route!(table, POST "/framing/mosaic" => mosaic, Scope::Read);
    let table = route!(table, POST "/framing/mosaic/targets" => save, Scope::Control);
    let table = route!(table, POST "/framing/file" => file, Scope::Control);
    route!(table, POST "/framing/file/upload" => upload, Scope::Control)
}
#[derive(utoipa::OpenApi)]
#[openapi(
    paths(fov, mosaic, save, file, upload),
    components(schemas(FileFraming))
)]
pub(crate) struct Doc;
