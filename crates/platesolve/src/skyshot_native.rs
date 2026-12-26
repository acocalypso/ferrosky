// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Skyshot linked into the daemon. The index is memory-mapped once and shared by every solve
//! until it is reloaded after an installation or released before a removal.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

#[cfg(feature = "skyshot")]
use crate::skyshot_index;
use crate::skyshot_index::SkyshotPackage;
use crate::{Backend, Solution, SolveError, SolveOptions, Solver, io_error};

/// Where the native solver finds its index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexSource {
    /// Packages managed by the daemon below this `solvers` directory.
    Managed(PathBuf),
    /// One index directory configured by hand. Companions follow Skyshot's sibling layout.
    Directory(PathBuf),
}

/// The index set an engine was opened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedIndex {
    /// Main index directory.
    pub main: PathBuf,
    /// Managed packages in use, main index first. Empty for a configured directory.
    pub packages: Vec<SkyshotPackage>,
}

#[cfg(feature = "skyshot")]
struct Opened {
    engine: skyshot::Engine,
    deep: Option<skyshot::solve::DeepIndex>,
    wide: Option<skyshot::solve::WideIndex>,
    info: LoadedIndex,
}

#[cfg(not(feature = "skyshot"))]
struct Opened {
    info: LoadedIndex,
}

/// Skyshot running in-process, without an external executable.
pub struct SkyshotSolver {
    source: IndexSource,
    timeout: Duration,
    engine: RwLock<Option<Arc<Opened>>>,
}

impl SkyshotSolver {
    /// Whether this build links the Skyshot engine (cargo feature `skyshot`).
    pub const COMPILED: bool = cfg!(feature = "skyshot");

    /// Configures the solver. No index is opened until [`SkyshotSolver::reload`].
    pub fn new(source: IndexSource, timeout: Duration) -> Result<Self, SolveError> {
        let (IndexSource::Managed(path) | IndexSource::Directory(path)) = &source;
        if !path.is_absolute() {
            return Err(SolveError::InvalidRequest(
                "the Skyshot index path must be absolute",
            ));
        }
        if timeout.is_zero() {
            return Err(SolveError::InvalidRequest(
                "solver timeout must be positive",
            ));
        }
        Ok(Self {
            source,
            timeout,
            engine: RwLock::new(None),
        })
    }

    /// Index location.
    #[must_use]
    pub fn source(&self) -> &IndexSource {
        &self.source
    }

    /// The index set in use, when one is open.
    #[must_use]
    pub fn loaded(&self) -> Option<LoadedIndex> {
        self.current().map(|engine| engine.info.clone())
    }

    fn current(&self) -> Option<Arc<Opened>> {
        self.engine
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Releases the index. Solves already running keep their mapping until they return.
    pub fn unload(&self) {
        self.engine
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
    }

    /// Opens the installed index again, replacing the current one. Blocking (reads the index
    /// manifests and maps the files); call from a blocking context.
    ///
    /// Returns the loaded set, `None` when no index is installed, or the reason it cannot be
    /// opened. On failure no index stays loaded.
    pub fn reload_blocking(&self) -> Result<Option<LoadedIndex>, String> {
        self.unload();
        let engine = open(&self.source)?;
        let info = engine.as_ref().map(|engine| engine.info.clone());
        *self.engine.write().unwrap_or_else(PoisonError::into_inner) = engine.map(Arc::new);
        Ok(info)
    }

    /// [`SkyshotSolver::reload_blocking`] on the blocking pool.
    pub async fn reload(self: &Arc<Self>) -> Result<Option<LoadedIndex>, String> {
        let solver = Arc::clone(self);
        tokio::task::spawn_blocking(move || solver.reload_blocking())
            .await
            .map_err(|error| error.to_string())?
    }
}

/// Opens an extracted index directory to check it, then closes it. Blocking.
pub fn check_index(path: &Path) -> Result<(), String> {
    #[cfg(feature = "skyshot")]
    {
        skyshot::index::Index::open(path)
            .map(drop)
            .map_err(|error| format!("{error:#}"))
    }
    #[cfg(not(feature = "skyshot"))]
    {
        let _ = path;
        Ok(())
    }
}

/// Formats a Skyshot error with its causes.
#[cfg(feature = "skyshot")]
fn fail(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error:#}", path.display())
}

#[cfg(feature = "skyshot")]
fn open(source: &IndexSource) -> Result<Option<Opened>, String> {
    use skyshot::index::{FORMAT_VERSION_DEEP, Index};
    use skyshot::solve::{DeepIndex, WideIndex};

    match source {
        IndexSource::Directory(path) => {
            if !skyshot_index::index_files_present(path) {
                return Ok(None);
            }
            let engine = skyshot::Engine::open(path).map_err(|error| fail(path, error))?;
            Ok(Some(Opened {
                engine,
                deep: None,
                wide: None,
                info: LoadedIndex {
                    main: path.clone(),
                    packages: Vec::new(),
                },
            }))
        }
        IndexSource::Managed(solvers) => {
            let full = skyshot_index::detect(solvers, SkyshotPackage::Full);
            let wide = skyshot_index::detect(solvers, SkyshotPackage::Wide);
            let Some(main) = full.as_ref().or(wide.as_ref()) else {
                return Ok(None);
            };
            let engine =
                skyshot::Engine::open(&main.path).map_err(|error| fail(&main.path, error))?;
            let mut packages = vec![main.package];
            let mut deep_index = None;
            let mut wide_index = None;
            if main.package == SkyshotPackage::Full {
                if let Some(deep) = skyshot_index::detect(solvers, SkyshotPackage::Deep) {
                    let index = Index::open(&deep.path).map_err(|error| fail(&deep.path, error))?;
                    if index.manifest.version != FORMAT_VERSION_DEEP {
                        return Err(format!(
                            "{} is not a DEEP companion index",
                            deep.path.display()
                        ));
                    }
                    deep_index = Some(DeepIndex(Arc::new(index)));
                    packages.push(SkyshotPackage::Deep);
                }
                if let Some(wide) = &wide {
                    let index = Index::open(&wide.path).map_err(|error| fail(&wide.path, error))?;
                    wide_index = Some(WideIndex(Arc::new(index)));
                    packages.push(SkyshotPackage::Wide);
                }
            }
            Ok(Some(Opened {
                engine,
                deep: deep_index,
                wide: wide_index,
                info: LoadedIndex {
                    main: main.path.clone(),
                    packages,
                },
            }))
        }
    }
}

#[cfg(not(feature = "skyshot"))]
fn open(_source: &IndexSource) -> Result<Option<Opened>, String> {
    Err("this build does not include the native Skyshot solver".into())
}

impl Solver for SkyshotSolver {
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
            if !image.is_absolute() {
                return Err(SolveError::InvalidRequest(
                    "input FITS path must be absolute",
                ));
            }
            crate::cli::validate(options)?;
            let engine = self
                .current()
                .ok_or(SolveError::Requires("an installed Skyshot index"))?;
            let image = image.to_owned();
            let options = options.clone();
            let timeout = self.timeout;
            // The engine cannot be interrupted; its deadline bounds a cancelled solve.
            let task =
                tokio::task::spawn_blocking(move || solve(&engine, &image, &options, timeout));
            tokio::select! {
                biased;
                () = cancellation.cancelled() => Err(SolveError::Cancelled),
                result = task => result
                    .map_err(|error| io_error("run Skyshot", io::Error::other(error.to_string())))?,
            }
        })
    }

    fn backend(&self) -> Option<Backend> {
        Some(Backend::Skyshot)
    }

    fn is_available(&self) -> bool {
        self.current().is_some()
    }
}

#[cfg(feature = "skyshot")]
fn solve(
    engine: &Opened,
    image: &Path,
    options: &SolveOptions,
    timeout: Duration,
) -> Result<Solution, SolveError> {
    use skyshot::solve::SolveConfig;
    use std::fs::File;

    let metadata = image
        .metadata()
        .map_err(|error| SolveError::InputHeader(crate::WcsError::Read(error)))?;
    if !metadata.is_file() {
        return Err(SolveError::InvalidRequest(
            "input FITS must be a regular file",
        ));
    }
    let file = File::open(image).map_err(|error| SolveError::InputHeader(error.into()))?;
    let specs =
        crate::wcs::image_specs(io::BufReader::new(file)).map_err(SolveError::InputHeader)?;
    let defaults = SolveConfig::default();
    let mut config = SolveConfig {
        deadline_ms: timeout.as_secs_f64() * 1000.0,
        deep_index: engine.deep.clone(),
        wide_index: engine.wide.clone(),
        ..defaults
    };
    if let Some(stars) = options.max_stars {
        config.max_stars = stars.get() as usize;
    }
    if let Some(scale) = options.scale {
        // Skyshot defines the search field as pixel scale times the longer image edge.
        let long_edge = f64::from(specs.pixels[0].max(specs.pixels[1])) / 3600.0;
        let (minimum, maximum) = (
            scale.minimum_arcsec * long_edge,
            scale.maximum_arcsec * long_edge,
        );
        if minimum <= 0.0 || !maximum.is_finite() {
            return Err(SolveError::InvalidRequest("Skyshot field-of-view bounds"));
        }
        config.min_fov_deg = minimum;
        config.max_fov_deg = maximum;
    }
    let position = options
        .hint
        .map(|hint| [hint.center.ra.wrap_0_360().deg(), hint.center.dec.deg()]);
    let scale = options
        .scale
        .map(|scale| scale.minimum_arcsec.midpoint(scale.maximum_arcsec));
    if position.is_some() || scale.is_some() {
        config.hint = Some(skyshot::api::SolveHint {
            position,
            scale_arcsec: scale,
        });
    }
    let output = engine
        .engine
        .solve_path(image, &config)
        .map_err(|error| SolveError::Engine(format!("{error:#}")))?;
    let solution = output.solution;
    if solution.status != "solved" {
        return Err(SolveError::NoSolution(format!(
            "Skyshot found no verified match ({})",
            solution.status
        )));
    }
    let wcs = solution
        .wcs
        .as_ref()
        .ok_or_else(|| SolveError::NoSolution("Skyshot returned no WCS".into()))?;
    let wcs = crate::Wcs::from_fits(wcs.fits_header().as_bytes())?;
    let geometry = wcs.geometry(specs.pixels[0], specs.pixels[1])?;
    Ok(Solution {
        backend: Backend::Skyshot,
        wcs: Some(wcs),
        geometry,
    })
}

#[cfg(not(feature = "skyshot"))]
fn solve(
    _engine: &Opened,
    _image: &Path,
    _options: &SolveOptions,
    _timeout: Duration,
) -> Result<Solution, SolveError> {
    Err(SolveError::Requires(
        "a build with the native Skyshot solver",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_index_leaves_the_solver_unavailable() {
        let root = tempfile::tempdir().unwrap();
        let solver = Arc::new(
            SkyshotSolver::new(
                IndexSource::Managed(root.path().join("solvers")),
                Duration::from_secs(5),
            )
            .unwrap(),
        );
        if SkyshotSolver::COMPILED {
            assert_eq!(solver.reload().await.unwrap(), None);
        } else {
            assert!(solver.reload().await.is_err());
        }
        assert!(!solver.is_available());
        let image = root.path().join("frame.fits");
        let error = solver
            .solve(&image, &SolveOptions::default(), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(matches!(error, SolveError::Requires(_)), "{error}");
        assert!(
            SkyshotSolver::new(
                IndexSource::Directory("index".into()),
                Duration::from_secs(1)
            )
            .is_err()
        );
    }

    #[cfg(feature = "skyshot")]
    #[tokio::test]
    async fn broken_index_reports_an_error_and_stays_unloaded() {
        let root = tempfile::tempdir().unwrap();
        let dir = SkyshotPackage::Full.directory(root.path());
        std::fs::create_dir_all(&dir).unwrap();
        for name in [
            "manifest.json",
            "stars.bin",
            "cells.bin",
            "keys.bin",
            "codes.bin",
        ] {
            std::fs::write(dir.join(name), b"{}").unwrap();
        }
        let solver = Arc::new(
            SkyshotSolver::new(
                IndexSource::Managed(root.path().to_owned()),
                Duration::from_secs(5),
            )
            .unwrap(),
        );
        assert!(solver.reload().await.is_err());
        assert!(solver.loaded().is_none());
        assert!(check_index(&dir).is_err());
    }
}
