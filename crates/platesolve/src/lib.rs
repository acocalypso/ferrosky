// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Cancellable plate-solving adapters for FITS images.

mod cli;
mod legacy;
mod oracle;
pub mod skyshot_index;
mod skyshot_native;
mod wcs;
mod web;

use std::io;
use std::num::{NonZeroU8, NonZeroU32};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::Arc;

use ferrosky_core::coords::Equatorial;
use ferrosky_core::units::Angle;
use futures::future::BoxFuture;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use cli::{CliSolver, CommandPlan};
pub use oracle::{OracleNoise, OracleSolver, TruthSource};
pub use skyshot_index::SkyshotPackage;
pub use skyshot_native::{IndexSource, LoadedIndex, SkyshotSolver, check_index};
pub use wcs::{Geometry, Parity, Wcs, WcsError, header_geometry};
pub use web::WebSolver;

/// Supported plate-solving providers.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Backend {
    /// ASTAP and its local star database.
    Astap,
    /// arcsec using its ASTAP-compatible command line and local catalogue.
    Arcsec,
    /// Skyshot with a local plate-solving index, linked in or as an external executable.
    Skyshot,
    /// Local astrometry.net `solve-field` and installed indices.
    SolveField,
    /// Astrometry.net's compatible HTTPS service.
    AstrometryNet,
    /// PlaneWave PlateSolve2.
    PlateSolve2,
    /// PlaneWave PlateSolve3.
    PlateSolve3,
    /// All Sky Plate Solver.
    Asps,
    /// Deterministic solver that reports a simulator's true pointing.
    Simulator,
}

impl Backend {
    /// Human-readable provider name used in error messages.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Astap => "ASTAP",
            Self::Arcsec => "arcsec",
            Self::Skyshot => "Skyshot",
            Self::SolveField => "solve-field",
            Self::AstrometryNet => "astrometry.net",
            Self::PlateSolve2 => "PlateSolve2",
            Self::PlateSolve3 => "PlateSolve3",
            Self::Asps => "All Sky Plate Solver",
            Self::Simulator => "simulator",
        }
    }

    /// Whether the provider can search the whole sky without a pointing hint.
    #[must_use]
    pub const fn supports_blind(self) -> bool {
        !matches!(self, Self::PlateSolve2)
    }

    /// Whether the provider is a Windows-only executable.
    #[must_use]
    pub const fn windows_only(self) -> bool {
        matches!(self, Self::PlateSolve2 | Self::PlateSolve3 | Self::Asps)
    }
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// A sky-position constraint for a targeted solve.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct SolveHint {
    /// Approximate pointing in J2000 equatorial coordinates.
    pub center: Equatorial,
    /// Maximum search radius around the pointing.
    pub radius: Angle,
}

/// Pixel-scale range for local astrometry.net and Skyshot.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct ScaleRange {
    /// Lower bound in arcseconds per pixel.
    pub minimum_arcsec: f64,
    /// Upper bound in arcseconds per pixel.
    pub maximum_arcsec: f64,
}

/// Optical measurements for providers which require an approximate field size.
#[derive(Debug, Copy, Clone, PartialEq)]
pub struct Optics {
    /// Effective focal length in millimetres.
    pub focal_length_mm: f64,
    /// Effective binned pixel pitch along the FITS X axis, in micrometres.
    pub pixel_size_um: f64,
}

/// Optional constraints for a solve attempt.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SolveOptions {
    /// Restrict this request to a configured provider, without fallback.
    pub provider: Option<Backend>,
    /// Pointing to search near, or none for a blind solve.
    pub hint: Option<SolveHint>,
    /// Approximate vertical field of view for ASTAP. None enables ASTAP's automatic field search.
    pub field_height: Option<Angle>,
    /// Approximate horizontal field of view for legacy solvers.
    pub field_width: Option<Angle>,
    /// Optional optical calibration. When absent, local solvers use the FITS header.
    pub optics: Option<Optics>,
    /// Optional arcseconds-per-pixel bounds for local astrometry.net and Skyshot.
    pub scale: Option<ScaleRange>,
    /// Positive image downsampling factor, or the selected solver's default.
    pub downsample: Option<NonZeroU8>,
    /// Positive limit on the number of stars the solver uses, or its default.
    pub max_stars: Option<NonZeroU32>,
}

/// A solver's calibrated sky solution for the input image.
#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    /// Provider that solved the image.
    pub backend: Backend,
    /// Projection from FITS pixels to the sky, when returned by the provider.
    pub wcs: Option<Wcs>,
    /// Center, orientation and scale evaluated on the original image.
    pub geometry: Geometry,
}

/// Failure to solve an existing FITS image.
#[derive(Debug, Error)]
pub enum SolveError {
    /// The request was cancelled.
    #[error("plate solve cancelled")]
    Cancelled,
    /// The tool spent its execution budget.
    #[error("plate solver timed out")]
    Timeout,
    /// Solver paths or supplied constraints were invalid.
    #[error("invalid plate solve request: {0}")]
    InvalidRequest(&'static str),
    /// This provider requires additional calibration or a pointing hint.
    #[error("plate solver requires {0}")]
    Requires(&'static str),
    /// An input FITS header could not supply image geometry.
    #[error("invalid input FITS header: {0}")]
    InputHeader(#[source] WcsError),
    /// The solver ran but found no match.
    #[error("plate solver found no match: {0}")]
    NoSolution(String),
    /// An in-process solver rejected the image or failed.
    #[error("plate solver failed: {0}")]
    Engine(String),
    /// The executable returned a failure status without a usable result.
    #[error("plate solver exited with {0}")]
    Process(ExitStatus),
    /// The opt-in HTTPS solver returned a malformed response or failed to respond.
    #[error("astrometry.net {0} failed")]
    Web(&'static str),
    /// An I/O operation failed.
    #[error("plate solver {stage}: {source}")]
    Io {
        /// Operation that failed.
        stage: &'static str,
        /// Underlying I/O error.
        source: io::Error,
    },
    /// The solution contained invalid or unsupported celestial coordinates.
    #[error(transparent)]
    Wcs(#[from] WcsError),
    /// A named provider failed.
    #[error("{backend}: {source}")]
    Provider {
        /// Provider that reported the error.
        backend: Backend,
        /// The provider's error.
        source: Box<Self>,
    },
    /// Both the requested attempt and the blind fallback failed.
    #[error("primary solve failed ({primary}); blind solve failed ({blind})")]
    Fallback {
        /// The requested attempt's error.
        primary: Box<Self>,
        /// The blind attempt's error.
        blind: Box<Self>,
    },
}

impl SolveError {
    /// The innermost error, skipping provider labels. For a failed blind fallback this is the
    /// blind attempt's error.
    #[must_use]
    pub fn root(&self) -> &Self {
        match self {
            Self::Provider { source, .. } => source.root(),
            Self::Fallback { blind, .. } => blind.root(),
            other => other,
        }
    }

    /// Whether the error is a cancellation, possibly behind provider labels.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        matches!(self.root(), Self::Cancelled)
    }

    fn labeled(self, backend: Option<Backend>) -> Self {
        match (backend, self) {
            (_, error @ (Self::Provider { .. } | Self::Fallback { .. })) | (None, error) => error,
            (Some(backend), error) => Self::Provider {
                backend,
                source: Box::new(error),
            },
        }
    }
}

/// A cancellable plate-solving provider.
pub trait Solver: Send + Sync {
    /// Solves an already saved FITS image.
    fn solve<'a>(
        &'a self,
        image: &'a Path,
        options: &'a SolveOptions,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, SolveError>>;

    /// The provider this solver runs first, when it has a single identity.
    fn backend(&self) -> Option<Backend> {
        None
    }

    /// Whether the solver can run now. A solver whose data is not installed yet reports
    /// `false` and is left out of automatic selection.
    fn is_available(&self) -> bool {
        true
    }
}

/// Attempts one solver first and optionally retries with a blind solver.
pub struct SolverChain {
    primary: Arc<dyn Solver>,
    blind: Option<Arc<dyn Solver>>,
    unhinted: Option<Box<Self>>,
    providers: Vec<(Backend, Arc<dyn Solver>)>,
}

impl SolverChain {
    /// Configures a primary solver and an optional blind fallback.
    #[must_use]
    pub fn new(primary: Arc<dyn Solver>, blind: Option<Arc<dyn Solver>>) -> Self {
        Self {
            primary,
            blind,
            unhinted: None,
            providers: Vec::new(),
        }
    }

    /// Expose the configured providers for explicit single-provider requests.
    #[must_use]
    pub fn with_providers(mut self, providers: Vec<(Backend, Arc<dyn Solver>)>) -> Self {
        self.providers = providers;
        self
    }

    /// Available providers, without installation paths or credentials.
    pub fn providers(&self) -> impl Iterator<Item = Backend> + '_ {
        self.providers.iter().map(|(provider, _)| *provider)
    }

    /// Selects a different provider order when the request starts without a pointing hint.
    #[must_use]
    pub fn with_unhinted(mut self, chain: Self) -> Self {
        self.unhinted = Some(Box::new(chain));
        self
    }
}

impl Solver for SolverChain {
    fn solve<'a>(
        &'a self,
        image: &'a Path,
        options: &'a SolveOptions,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, SolveError>> {
        Box::pin(async move {
            if cancellation.is_cancelled() {
                return Err(SolveError::Cancelled);
            }
            if let Some(selected) = options.provider {
                let (_, solver) = self
                    .providers
                    .iter()
                    .find(|(backend, _)| *backend == selected)
                    .ok_or(SolveError::InvalidRequest(
                        "requested solver is not configured",
                    ))?;
                return solver
                    .solve(image, options, cancellation)
                    .await
                    .map_err(|error| error.labeled(Some(selected)));
            }
            if options.hint.is_none()
                && let Some(chain) = &self.unhinted
            {
                return chain.solve(image, options, cancellation).await;
            }
            let primary = match self.primary.solve(image, options, cancellation).await {
                Ok(solution) => return Ok(solution),
                Err(error)
                    if matches!(
                        error.root(),
                        SolveError::Cancelled
                            | SolveError::InvalidRequest(_)
                            | SolveError::InputHeader(_)
                    ) =>
                {
                    return Err(error);
                }
                Err(error) => error.labeled(self.primary.backend()),
            };
            let Some(blind) = &self.blind else {
                return Err(primary);
            };
            // Retrying the same provider without a hint repeats the same blind search.
            if options.hint.is_none() && Arc::ptr_eq(&self.primary, blind) {
                return Err(primary);
            }
            if cancellation.is_cancelled() {
                return Err(SolveError::Cancelled);
            }
            let blind_options = SolveOptions {
                hint: None,
                ..options.clone()
            };
            match blind.solve(image, &blind_options, cancellation).await {
                Ok(solution) => Ok(solution),
                Err(error) if error.is_cancelled() => Err(SolveError::Cancelled),
                Err(error) => Err(SolveError::Fallback {
                    primary: Box::new(primary),
                    blind: Box::new(error.labeled(blind.backend())),
                }),
            }
        })
    }

    fn backend(&self) -> Option<Backend> {
        self.primary.backend()
    }
}

fn io_error(stage: &'static str, source: io::Error) -> SolveError {
    SolveError::Io { stage, source }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use ferrosky_core::coords::Epoch;

    use super::*;

    struct FixtureSolver {
        success: bool,
        calls: Mutex<Vec<bool>>,
    }

    impl FixtureSolver {
        fn new(success: bool) -> Arc<Self> {
            Arc::new(Self {
                success,
                calls: Mutex::new(Vec::new()),
            })
        }
    }

    impl Solver for FixtureSolver {
        fn solve<'a>(
            &'a self,
            _image: &'a Path,
            options: &'a SolveOptions,
            _cancellation: &'a CancellationToken,
        ) -> BoxFuture<'a, Result<Solution, SolveError>> {
            Box::pin(async move {
                self.calls.lock().unwrap().push(options.hint.is_some());
                if !self.success {
                    return Err(SolveError::NoSolution("fixture".into()));
                }
                let header = b"PLTSOLVD=T\nCRVAL1=90\nCRVAL2=0\nCRPIX1=1\nCRPIX2=1\nCD1_1=0.001\nCD2_2=0.001\n";
                let wcs = Wcs::from_astap_ini(header.as_slice())?;
                let geometry = wcs.geometry(16, 16)?;
                Ok(Solution {
                    backend: Backend::Astap,
                    wcs: Some(wcs),
                    geometry,
                })
            })
        }
    }

    #[tokio::test]
    async fn explicit_provider_never_uses_another_solver() {
        let primary = FixtureSolver::new(true);
        let selected = FixtureSolver::new(false);
        let chain = SolverChain::new(primary.clone(), None).with_providers(vec![
            (Backend::Arcsec, primary.clone()),
            (Backend::Skyshot, selected.clone()),
        ]);
        let token = CancellationToken::new();
        for provider in [Backend::Skyshot, Backend::Astap] {
            let options = SolveOptions {
                provider: Some(provider),
                ..Default::default()
            };
            assert!(
                chain
                    .solve(Path::new("field.fits"), &options, &token)
                    .await
                    .is_err()
            );
        }
        assert_eq!(*selected.calls.lock().unwrap(), [false]);
        assert_eq!(*primary.calls.lock().unwrap(), Vec::<bool>::new());
    }

    #[tokio::test]
    async fn retry_drops_position_hint_and_does_not_run_when_cancelled() {
        let targeted = FixtureSolver::new(false);
        let blind = FixtureSolver::new(true);
        let chain = SolverChain::new(targeted.clone(), Some(blind.clone()));
        let options = SolveOptions {
            hint: Some(SolveHint {
                center: Equatorial {
                    ra: Angle::from_hours(6.0),
                    dec: Angle::ZERO,
                    epoch: Epoch::J2000,
                },
                radius: Angle::from_deg(4.0),
            }),
            ..SolveOptions::default()
        };
        let cancellation = CancellationToken::new();
        let image = Path::new("unused fixture");
        assert!(chain.solve(image, &options, &cancellation).await.is_ok());
        assert_eq!(*targeted.calls.lock().unwrap(), [true]);
        assert_eq!(*blind.calls.lock().unwrap(), [false]);
        cancellation.cancel();
        assert!(matches!(
            chain.solve(image, &options, &cancellation).await,
            Err(SolveError::Cancelled)
        ));
        assert_eq!(*targeted.calls.lock().unwrap(), [true]);
        assert_eq!(*blind.calls.lock().unwrap(), [false]);
    }

    #[tokio::test]
    async fn alternate_order_is_used_only_without_a_pointing_hint() {
        let targeted = FixtureSolver::new(true);
        let blind = FixtureSolver::new(true);
        let chain = SolverChain::new(targeted.clone(), None)
            .with_unhinted(SolverChain::new(blind.clone(), None));
        let image = Path::new("unused fixture");
        let cancellation = CancellationToken::new();
        let options = SolveOptions {
            hint: Some(SolveHint {
                center: Equatorial {
                    ra: Angle::from_hours(6.0),
                    dec: Angle::ZERO,
                    epoch: Epoch::J2000,
                },
                radius: Angle::from_deg(4.0),
            }),
            ..SolveOptions::default()
        };
        assert!(chain.solve(image, &options, &cancellation).await.is_ok());
        assert!(
            chain
                .solve(image, &SolveOptions::default(), &cancellation)
                .await
                .is_ok()
        );
        assert_eq!(*targeted.calls.lock().unwrap(), [true]);
        assert_eq!(*blind.calls.lock().unwrap(), [false]);
    }
}
