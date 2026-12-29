// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plate-solving jobs and solver-driven observatory operations.

use crate::extract::{Json, PreferWait};
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::routes::{imaging::build_preview_request, mount};
use crate::server::{RouteTable, job_response};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use ferrosky_app::core::{
    CenterOptions, DEFAULT_CENTER_ATTEMPTS, PlateSolveError, SolverIndexError, skyshot_package,
};
use ferrosky_app::{CoreHandle, jobs::JobSnapshot};
use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use ferrosky_equipment::SlewTarget;
use ferrosky_proto::{
    CaptureSolveRequest, CenterRequest, EpochDto, FileSolveRequest, Job, PlateSolveRequest,
    PlateSolverStatus, Problem, ProblemCode, Scope, SolverInstallRequest, SolverPackageId,
};

pub(super) fn problem(error: PlateSolveError) -> ApiProblem {
    match error {
        PlateSolveError::Disabled => {
            ApiProblem::new(ProblemCode::NotSupported, "no plate solver is configured")
                .with_reason("platesolve-no-solver", &[])
        }
        PlateSolveError::ImageNotFound(id) => {
            ApiProblem::new(ProblemCode::ImageNotFound, format!("image {id} not found"))
                .with_reason("image-not-found", &[("id", id.to_string())])
        }
        PlateSolveError::NoSavedFits(id) => ApiProblem::new(
            ProblemCode::InvalidState,
            format!("image {id} must be saved as uncompressed FITS before it can be solved"),
        )
        .with_reason("platesolve-needs-fits", &[("image", id.to_string())]),
        PlateSolveError::Job(error) => error.into(),
        PlateSolveError::Solve(error) => {
            tracing::error!(%error, "failed to prepare plate solve");
            ApiProblem::new(ProblemCode::Internal, "could not prepare plate solve")
        }
    }
}

fn index_problem(error: SolverIndexError) -> ApiProblem {
    match error {
        SolverIndexError::NotSupported => {
            ApiProblem::new(ProblemCode::NotSupported, error.to_string())
                .with_reason("skyshot-not-supported", &[])
        }
        SolverIndexError::Busy => ApiProblem::new(ProblemCode::ResourceBusy, error.to_string())
            .with_reason("skyshot-install-busy", &[]),
        SolverIndexError::Requires { .. } | SolverIndexError::Io(_) => {
            ApiProblem::new(ProblemCode::InvalidState, error.to_string())
                .with_reason("skyshot-install-blocked", &[])
        }
        SolverIndexError::NotInstalled(_) => {
            ApiProblem::new(ProblemCode::NotFound, error.to_string())
                .with_reason("skyshot-not-installed", &[])
        }
        SolverIndexError::Job(error) => error.into(),
    }
}

/// List the plate solvers and whether they are ready to use.
#[utoipa::path(get, path = "/platesolve/solvers", operation_id = "listPlateSolvers", tag = "platesolve",
    security(("bearer" = ["read"])),
    responses((status = 200, description = "Solvers that can run now, and the state of the Skyshot index", body = PlateSolverStatus)))]
async fn solvers(State(core): State<CoreHandle>) -> axum::Json<PlateSolverStatus> {
    axum::Json(core.plate_solver_status())
}

/// Download and install a Skyshot plate solving star index.
#[utoipa::path(post, path = "/platesolve/solvers/skyshot/install", operation_id = "installSkyshotIndex", tag = "platesolve",
    security(("bearer" = ["admin"])), request_body = SolverInstallRequest,
    params(("Prefer" = Option<String>, Header, description = "Wait for the job (wait=N, seconds)")),
    responses(
        (status = 200, description = "Finished job (Prefer: wait)", body = Job),
        (status = 202, description = "`platesolve.skyshot.install` job; progress detail is a SolverInstallProgress", body = Job),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Requires the admin scope", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "An installation is running, or the package needs `full` first", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "This daemon has no Skyshot solver", body = Problem, content_type = "application/problem+json")
    ))]
async fn install_skyshot(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<SolverInstallRequest>,
) -> ApiResult<Response> {
    let job = core
        .skyshot_install_job(skyshot_package(request.package))
        .map_err(index_problem)?;
    Ok(job_response(&core, job, wait).await)
}

/// Delete an installed Skyshot star index package.
#[utoipa::path(delete, path = "/platesolve/solvers/skyshot/packages/{package}", operation_id = "removeSkyshotIndex", tag = "platesolve",
    security(("bearer" = ["admin"])),
    params(("package" = SolverPackageId, Path, description = "`full`, `wide` or `deep`")),
    responses(
        (status = 204, description = "Removed, including any partial download"),
        (status = 403, description = "Requires the admin scope", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Unknown or not installed package", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "An installation is running or the files are in use", body = Problem, content_type = "application/problem+json")
    ))]
async fn remove_skyshot(
    State(core): State<CoreHandle>,
    Path(package): Path<String>,
) -> ApiResult<StatusCode> {
    let package = SolverPackageId::parse(&package).ok_or_else(|| {
        ApiProblem::new(ProblemCode::NotFound, "unknown Skyshot package")
            .with_reason("skyshot-package-unknown", &[])
    })?;
    core.skyshot_remove(skyshot_package(package))
        .await
        .map_err(index_problem)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Plate solve a captured image to find where the telescope points.
#[utoipa::path(post, path = "/platesolve/solve", operation_id = "solveImage", tag = "platesolve",
    security(("bearer" = ["control"])),
    params(("Prefer" = Option<String>, Header, description = "`wait=N` (N <= 60) returns the finished job if it completes in time")),
    request_body = PlateSolveRequest,
    responses(
        (status = 200, description = "Finished job with a PlateSolveResult on success", body = Job),
        (status = 202, description = "Job accepted; Location points at the job", body = Job),
        (status = 400, description = "Malformed request", body = Problem, content_type = "application/problem+json"),
        (status = 401, description = "Unauthenticated", body = Problem, content_type = "application/problem+json"),
        (status = 403, description = "Forbidden", body = Problem, content_type = "application/problem+json"),
        (status = 404, description = "Image not found", body = Problem, content_type = "application/problem+json"),
        (status = 409, description = "Image has no saved FITS file or solver is busy", body = Problem, content_type = "application/problem+json"),
        (status = 415, description = "Unsupported media type", body = Problem, content_type = "application/problem+json"),
        (status = 501, description = "No local plate solver configured", body = Problem, content_type = "application/problem+json")
    ))]
async fn post_solve(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<PlateSolveRequest>,
) -> ApiResult<Response> {
    let job = core
        .plate_solve_with(request.image_id, request.solver)
        .map_err(|error| {
            if request.solver.is_some() && matches!(error, PlateSolveError::Disabled) {
                ApiProblem::new(
                    ProblemCode::NotSupported,
                    "requested plate solver is not configured",
                )
                .with_reason("platesolve-solver-not-configured", &[])
            } else {
                problem(error)
            }
        })?;
    Ok(job_response(&core, job, wait).await)
}

/// Take an exposure and plate solve it.
#[utoipa::path(post, path = "/platesolve/solve/capture", operation_id = "captureAndSolve", tag = "platesolve",
    security(("bearer" = ["control"])), request_body = CaptureSolveRequest,
    responses((status = 202, description = "Capture and solve job", body = Job),
              (status = 200, description = "Finished job with a PlateSolveResult on success", body = Job),
              (status = 409, description = "Camera or solver is busy", body = Problem, content_type = "application/problem+json"),
              (status = 501, description = "No plate solver is configured", body = Problem, content_type = "application/problem+json")))]
async fn capture_solve(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<CaptureSolveRequest>,
) -> ApiResult<Response> {
    let capture = build_preview_request(&core, request.capture)?;
    let job = core.capture_solve_job(capture).map_err(problem)?;
    Ok(job_response(&core, job, wait).await)
}

/// Plate solve an image file from disk.
#[utoipa::path(post, path = "/platesolve/solve/file", operation_id = "solveFile", tag = "platesolve",
    security(("bearer" = ["control"])), request_body = FileSolveRequest,
    responses((status = 202, description = "File solve job", body = Job),
              (status = 200, description = "Finished job with a PlateSolveResult on success", body = Job),
              (status = 409, description = "Solver is busy", body = Problem, content_type = "application/problem+json"),
              (status = 501, description = "No plate solver is configured", body = Problem, content_type = "application/problem+json")))]
async fn file_solve(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<FileSolveRequest>,
) -> ApiResult<Response> {
    let job = core
        .file_solve_job(request.root, request.path)
        .map_err(problem)?;
    Ok(job_response(&core, job, wait).await)
}

/// Plate solve the current view and sync the mount to the solved position.
#[utoipa::path(post, path = "/observatory/solve-and-sync", operation_id = "solveAndSync", tag = "observatory",
    security(("bearer" = ["control"])), request_body = CaptureSolveRequest,
    responses((status = 202, description = "Solve and sync job", body = Job),
              (status = 200, description = "Finished job with a SolveAndSyncResult on success", body = Job),
              (status = 409, description = "Camera, mount or solver is busy", body = Problem, content_type = "application/problem+json"),
              (status = 501, description = "No plate solver is configured", body = Problem, content_type = "application/problem+json")))]
async fn solve_and_sync(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<CaptureSolveRequest>,
) -> ApiResult<Response> {
    let job = solve_and_sync_job(&core, request)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn solve_and_sync_job(
    core: &CoreHandle,
    request: CaptureSolveRequest,
) -> ApiResult<JobSnapshot> {
    let capture = build_preview_request(core, request.capture)?;
    core.solve_and_sync_job(capture).map_err(problem)
}

/// Slew to a target and center it with plate solving.
///
/// Moves the mount and takes exposures.
#[utoipa::path(post, path = "/observatory/center", operation_id = "centerObservatory", tag = "observatory",
    security(("bearer" = ["control"])), request_body = CenterRequest,
    responses((status = 202, description = "Centering job", body = Job),
              (status = 200, description = "Finished job with a CenterResult on success", body = Job),
              (status = 400, description = "Invalid target or tolerance", body = Problem, content_type = "application/problem+json"),
              (status = 409, description = "Camera, mount or solver is busy; with `guard` also a target below the horizon or a running sequence", body = Problem, content_type = "application/problem+json"),
              (status = 501, description = "No plate solver is configured", body = Problem, content_type = "application/problem+json")))]
async fn center(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<CenterRequest>,
) -> ApiResult<Response> {
    start_center(core, wait, request, false).await
}

/// Center a target with plate solving and rotate the camera to the wanted angle.
///
/// Moves the mount and the rotator and takes exposures.
#[utoipa::path(post, path = "/observatory/center-and-rotate", operation_id = "centerAndRotate", tag = "observatory",
    security(("bearer" = ["control"])), request_body = CenterRequest,
    responses((status = 202, description = "Center and rotate job", body = Job),
              (status = 200, description = "Finished job with a CenterResult on success", body = Job),
              (status = 400, description = "Invalid target, angle or tolerance", body = Problem, content_type = "application/problem+json"),
              (status = 409, description = "Camera, mount, rotator or solver is busy; with `guard` also a target below the horizon or a running sequence", body = Problem, content_type = "application/problem+json"),
              (status = 501, description = "No plate solver is configured", body = Problem, content_type = "application/problem+json")))]
async fn center_and_rotate(
    State(core): State<CoreHandle>,
    wait: PreferWait,
    Json(request): Json<CenterRequest>,
) -> ApiResult<Response> {
    start_center(core, wait, request, true).await
}

async fn start_center(
    core: CoreHandle,
    wait: PreferWait,
    request: CenterRequest,
    rotate: bool,
) -> ApiResult<Response> {
    if request.guard == Some(true) {
        let target = mount::equatorial(&request.target, "/target")?;
        mount::guard_slew(&core, &SlewTarget::Equatorial(target))?;
    }
    let job = center_job(&core, request, rotate)?;
    Ok(job_response(&core, job, wait).await)
}

pub(super) fn center_job(
    core: &CoreHandle,
    request: CenterRequest,
    rotate: bool,
) -> ApiResult<JobSnapshot> {
    let coordinates = &request.target;
    if coordinates.epoch != EpochDto::J2000
        || !(0.0..360.0).contains(&coordinates.ra_deg)
        || !(-90.0..=90.0).contains(&coordinates.dec_deg)
    {
        return Err(ApiProblem::validation_one(
            "/target",
            "expected valid J2000 equatorial coordinates",
        ));
    }
    let position_angle = match (rotate, request.position_angle_deg) {
        (false, None) => None,
        (true, Some(angle)) if (0.0..360.0).contains(&angle) => Some(Angle::from_deg(angle)),
        _ => {
            return Err(ApiProblem::validation_one(
                "/positionAngleDeg",
                "center-and-rotate requires an angle in [0, 360)",
            ));
        }
    };
    let tolerance = request.tolerance_arcsec.unwrap_or(30.0);
    if !(1.0..=3600.0).contains(&tolerance) {
        return Err(ApiProblem::validation_one(
            "/toleranceArcsec",
            "must be in [1, 3600]",
        ));
    }
    let rotation_tolerance = request.rotation_tolerance_deg.unwrap_or(1.0);
    if !(0.01..=45.0).contains(&rotation_tolerance) {
        return Err(ApiProblem::validation_one(
            "/rotationToleranceDeg",
            "must be in [0.01, 45]",
        ));
    }
    let max_attempts = request.max_attempts.unwrap_or(DEFAULT_CENTER_ATTEMPTS);
    if !(1..=10).contains(&max_attempts) {
        return Err(ApiProblem::validation_one(
            "/maxAttempts",
            "must be in [1, 10]",
        ));
    }
    let target = Equatorial {
        ra: Angle::from_deg(coordinates.ra_deg),
        dec: Angle::from_deg(coordinates.dec_deg),
        epoch: Epoch::J2000,
    };
    let options = CenterOptions {
        tolerance: Angle::from_arcsec(tolerance),
        position_angle,
        rotation_tolerance: Angle::from_deg(rotation_tolerance),
        max_attempts,
        extend: request.max_attempts.is_none(),
        sync: request.sync.unwrap_or(true),
        ..CenterOptions::new(target, build_preview_request(core, request.capture)?)
    };
    core.center_job(options).map_err(problem)
}

pub(crate) fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), GET "/platesolve/solvers" => solvers, Scope::Read);
    let table =
        route!(table, POST "/platesolve/solvers/skyshot/install" => install_skyshot, Scope::Admin);
    let table = route!(table, DELETE "/platesolve/solvers/skyshot/packages/{package}" => remove_skyshot, Scope::Admin);
    let table = route!(table, POST "/platesolve/solve" => post_solve, Scope::Control);
    let table = route!(table, POST "/platesolve/solve/capture" => capture_solve, Scope::Control);
    let table = route!(table, POST "/platesolve/solve/file" => file_solve, Scope::Control);
    let table = route!(table, POST "/observatory/solve-and-sync" => solve_and_sync, Scope::Control);
    let table = route!(table, POST "/observatory/center" => center, Scope::Control);
    route!(table, POST "/observatory/center-and-rotate" => center_and_rotate, Scope::Control)
}

#[derive(utoipa::OpenApi)]
#[openapi(paths(
    solvers,
    install_skyshot,
    remove_skyshot,
    post_solve,
    capture_solve,
    file_solve,
    solve_and_sync,
    center,
    center_and_rotate
))]
pub(crate) struct Doc;
