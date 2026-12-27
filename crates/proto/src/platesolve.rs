// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Requests and results for plate solving.

use crate::{Coordinates, Uuid};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Image to submit to a configured plate solver.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlateSolveRequest {
    /// A capture available from the image catalog.
    pub image_id: Uuid,
    /// Optional configured provider. Omit for automatic selection and fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub solver: Option<PlateSolver>,
}

/// Capture a fresh frame for plate solving.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureSolveRequest {
    /// Acquisition parameters. Plate-solving images are retained in memory.
    pub capture: crate::LiveViewRequest,
}

/// Read an image from a configured root for plate solving.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FileSolveRequest {
    /// Configured file root alias.
    pub root: String,
    /// Path relative to the root.
    pub path: String,
}

/// Slew and use repeated plate solutions to refine pointing.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CenterRequest {
    /// Desired J2000 center.
    pub target: Coordinates,
    /// Exposure settings for each iteration.
    pub capture: crate::LiveViewRequest,
    /// Angular tolerance in arcseconds, default 30.
    pub tolerance_arcsec: Option<f64>,
    /// Desired position angle of increasing FITS Y, measured east of north.
    /// Required by center-and-rotate and rejected by center.
    pub position_angle_deg: Option<f64>,
    /// Position-angle tolerance in degrees for center-and-rotate, default 1.
    pub rotation_tolerance_deg: Option<f64>,
    /// Exposures to solve before giving up, 1 to 10. Default 5, and up to 10 while every correction
    /// still brings the target clearly closer.
    pub max_attempts: Option<u8>,
    /// Sync the mount to each solution before re-slewing, default true. When false, or when
    /// the mount rejects the sync, the next slew target is offset by the measured error.
    pub sync: Option<bool>,
    /// Let the daemon refuse a target below the horizon of the site (`slew-below-horizon`) or
    /// a running sequence (`sequence-running`), as for a slew. Default `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<bool>,
}

/// How a centering iteration corrected the pointing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum CenterCorrection {
    /// The field was within tolerance.
    None,
    /// The mount was synced to the solution and slewed to the target again.
    Sync,
    /// The slew target was offset by the measured error.
    Offset,
}

/// One centering iteration.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CenterIteration {
    /// One-based exposure number.
    pub attempt: u8,
    /// Measured field, or none when the exposure did not solve.
    pub solution: Option<PlateSolveResult>,
    /// Distance between the measured center and the target.
    pub error_arcsec: Option<f64>,
    /// Requested minus measured position angle, in degrees.
    pub rotation_error_deg: Option<f64>,
    /// Correction applied after this iteration.
    pub correction: CenterCorrection,
    /// Solver error when the exposure did not solve.
    pub solve_error: Option<String>,
}

/// Result of a center or center-and-rotate job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CenterResult {
    /// Exposures used, including the final verification.
    pub iterations: u8,
    /// Final distance between the measured center and the target.
    pub error_arcsec: f64,
    /// Final position-angle error in degrees, for center-and-rotate.
    pub rotation_error_deg: Option<f64>,
    /// Final solution.
    pub solution: PlateSolveResult,
    /// Every iteration in order.
    pub history: Vec<CenterIteration>,
}

/// Result of a solve-and-sync job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SolveAndSyncResult {
    /// Measured field the mount was synced to.
    pub solution: PlateSolveResult,
    /// Mount coordinates reported before the sync, when available.
    pub mount_before: Option<Coordinates>,
    /// Distance between the reported and the measured position before the sync.
    pub pointing_error_arcsec: Option<f64>,
}

/// Job stream notification for plate solving.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlateSolveEvent {
    /// Id of the solve or observatory job.
    pub job_id: Uuid,
    /// Image being solved when it came from a camera.
    pub image_id: Option<Uuid>,
    /// Solution, on `platesolve.finished` after a successful attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<PlateSolveResult>,
    /// Provider-labelled failure, on `platesolve.finished` after an unsuccessful attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Plate solver that produced the solution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlateSolver {
    /// Local Arcsec solver.
    Arcsec,
    /// Local Skyshot solver.
    Skyshot,
    /// Local ASTAP.
    Astap,
    /// Local astrometry.net solve-field.
    SolveField,
    /// Astrometry.net's web service.
    AstrometryNet,
    /// `PlaneWave` `PlateSolve2`.
    PlateSolve2,
    /// `PlaneWave` `PlateSolve3`.
    PlateSolve3,
    /// All Sky Plate Solver.
    Asps,
    /// Simulator truth with bounded noise, for development and tests.
    Simulator,
}

/// Response of `GET /platesolve/solvers`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlateSolverStatus {
    /// Providers that can solve now, in automatic order. These are valid for
    /// `PlateSolveRequest.solver`.
    pub configured: Vec<PlateSolver>,
    /// Solvers with managed data, currently Skyshot when this build links it or an external
    /// Skyshot executable is configured.
    pub solvers: Vec<SolverInfo>,
}

/// State and installable data of one solver.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SolverInfo {
    /// Solver.
    pub kind: PlateSolver,
    /// Whether the solver runs inside the daemon or as a configured executable.
    pub runtime: SolverRuntime,
    /// Current state.
    pub state: SolverState,
    /// Installed index packages.
    pub installed_packages: Vec<InstalledSolverPackage>,
    /// Packages the daemon can download and install on request.
    pub available_packages: Vec<SolverPackage>,
    /// Message of the last failed installation, kept until the next attempt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    /// Terms of the index data, which is separate from the solver's code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_licence: Option<SolverDataLicence>,
}

/// Where a solver runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SolverRuntime {
    /// Linked into the daemon.
    Native,
    /// A configured executable.
    External,
}

/// State of a solver with managed data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum SolverState {
    /// No usable index is installed.
    NotInstalled,
    /// An installation job is running.
    Installing {
        /// The `platesolve.skyshot.install` job; cancel it with `DELETE /jobs/{id}`.
        #[serde(rename = "jobId")]
        job_id: Uuid,
        /// Package being installed.
        package: SolverPackageId,
        /// Current step.
        phase: SolverInstallPhase,
        /// Bytes done in this step.
        bytes: u64,
        /// Bytes of this step.
        total: u64,
    },
    /// The solver can solve.
    Ready,
    /// The installed index cannot be used.
    Error {
        /// Reason.
        message: String,
    },
}

/// Skyshot index package.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SolverPackageId {
    /// Learned full-sky index (default).
    Full,
    /// Small wide-field index.
    Wide,
    /// Narrow-field companion of `full`.
    Deep,
}

impl SolverPackageId {
    /// Every package, the default first.
    pub const ALL: [Self; 3] = [Self::Full, Self::Wide, Self::Deep];

    /// Wire name, also used in URLs.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Wide => "wide",
            Self::Deep => "deep",
        }
    }

    /// Parses [`SolverPackageId::as_str`].
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|package| package.as_str() == name)
    }
}

/// Step of an index installation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum SolverInstallPhase {
    /// Downloading the archive (resumes a previous partial download).
    Download,
    /// Checking the archive's SHA-256.
    Verify,
    /// Unpacking.
    Extract,
    /// Checking the index and moving it into place.
    Finalize,
}

/// An installed index package.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstalledSolverPackage {
    /// Package.
    pub package: SolverPackageId,
    /// Release bundle, or none for an index copied in by hand.
    pub bundle_id: Option<String>,
    /// Whether the loaded engine uses it (a `deep` package needs `full`).
    pub active: bool,
}

/// An index package the daemon can install.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SolverPackage {
    /// Package.
    pub package: SolverPackageId,
    /// Release bundle.
    pub bundle_id: String,
    /// Download size in bytes.
    pub download_bytes: u64,
    /// Disk space of the installed index in bytes.
    pub installed_bytes: u64,
    /// Smallest field of view the package covers (longer image side), degrees.
    pub fov_min_deg: f64,
    /// Largest field of view the package covers, degrees.
    pub fov_max_deg: f64,
    /// Package that must be installed first.
    pub requires: Option<SolverPackageId>,
    /// The package to install first.
    pub recommended: bool,
    /// Bytes of an interrupted download that the next installation resumes.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub partial_bytes: u64,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if signature"
)]
fn is_zero(value: &u64) -> bool {
    *value == 0
}

/// Terms of solver data that is not distributed with Ferrosky.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SolverDataLicence {
    /// Stable key for client translations, e.g. `skyshot-data-noncommercial`.
    pub text_key: String,
    /// English summary.
    pub summary: String,
    /// Page with the full terms.
    pub url: String,
}

/// Body of `POST /platesolve/solvers/skyshot/install`.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SolverInstallRequest {
    /// Package to install, default `full`.
    #[serde(default = "default_package")]
    pub package: SolverPackageId,
}

fn default_package() -> SolverPackageId {
    SolverPackageId::Full
}

/// `detail` of a `platesolve.skyshot.install` job's progress.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SolverInstallProgress {
    /// Package being installed.
    pub package: SolverPackageId,
    /// Current step.
    pub phase: SolverInstallPhase,
    /// Bytes done in this step.
    pub bytes: u64,
    /// Bytes of this step.
    pub total: u64,
}

/// Orientation of increasing FITS axes relative to east and north.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum PlateParity {
    /// The axes preserve the east/north orientation.
    Positive,
    /// The axes reverse the east/north orientation.
    Negative,
    /// The provider supplied a center and angle without parity.
    Unknown,
}

/// Successful plate-solve job result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PlateSolveResult {
    /// Catalog image that was solved.
    pub image_id: Option<Uuid>,
    /// Solver that found the solution.
    pub solver: PlateSolver,
    /// Image center in J2000 coordinates.
    pub center: Coordinates,
    /// Image scale along the FITS X axis.
    pub scale_x_arcsec_per_px: f64,
    /// Image scale along the FITS Y axis.
    pub scale_y_arcsec_per_px: f64,
    /// Direction of increasing FITS Y, measured east of north.
    pub position_angle_deg: f64,
    /// Orientation of increasing FITS axes.
    pub parity: PlateParity,
}
