// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A deterministic solver that reports a known sky geometry, for simulators and tests.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ferrosky_core::coords::{Epoch, Equatorial};
use ferrosky_core::units::Angle;
use futures::future::BoxFuture;
use tokio_util::sync::CancellationToken;

use crate::{Backend, Geometry, Solution, SolveError, SolveOptions, Solver, WcsError, io_error};

/// Supplies the true geometry of an image with the given FITS dimensions.
pub type TruthSource = Arc<dyn Fn([u32; 2]) -> Result<Geometry, SolveError> + Send + Sync>;

/// Deterministic measurement noise added to the true geometry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OracleNoise {
    /// Largest center error in arcseconds.
    pub center_arcsec: f64,
    /// Largest position-angle error in degrees.
    pub angle_deg: f64,
    /// Seed of the noise sequence.
    pub seed: u64,
}

impl Default for OracleNoise {
    fn default() -> Self {
        Self {
            center_arcsec: 2.0,
            angle_deg: 0.02,
            seed: 0x5eed,
        }
    }
}

/// Reports the geometry of a [`TruthSource`] plus bounded, reproducible noise.
///
/// It reads only the FITS dimensions of the input and never starts a process, so it can stand
/// in for a real solver when the image shows a synthetic sky.
pub struct OracleSolver {
    truth: TruthSource,
    noise: OracleNoise,
    latency: Duration,
    calls: AtomicU64,
}

impl OracleSolver {
    /// Creates a solver over a truth source with the given noise and simulated solve time.
    #[must_use]
    pub fn new(truth: TruthSource, noise: OracleNoise, latency: Duration) -> Self {
        Self {
            truth,
            noise,
            latency,
            calls: AtomicU64::new(0),
        }
    }

    fn perturb(&self, mut geometry: Geometry) -> Geometry {
        let call = self.calls.fetch_add(1, Ordering::Relaxed);
        let mut state = self.noise.seed ^ call.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut uniform = || {
            // SplitMix64; the top 53 bits map to [0, 1).
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            #[allow(
                clippy::cast_precision_loss,
                reason = "53-bit mantissa by construction"
            )]
            let value = (z >> 11) as f64 / (1_u64 << 53) as f64;
            value
        };
        let distance = Angle::from_arcsec(self.noise.center_arcsec * uniform());
        let bearing = Angle::from_deg(360.0 * uniform());
        geometry.center = offset(geometry.center, bearing, distance);
        geometry.position_angle = (geometry.position_angle
            + Angle::from_deg(self.noise.angle_deg * (2.0 * uniform() - 1.0)))
        .wrap_0_360();
        geometry
    }
}

impl Solver for OracleSolver {
    fn solve<'a>(
        &'a self,
        image: &'a Path,
        options: &'a SolveOptions,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, SolveError>> {
        Box::pin(async move {
            crate::cli::validate(options)?;
            let path = image.to_owned();
            let dimensions = tokio::task::spawn_blocking(move || {
                let file = File::open(path)
                    .map_err(|error| SolveError::InputHeader(WcsError::Read(error)))?;
                crate::wcs::dimensions(BufReader::new(file)).map_err(SolveError::InputHeader)
            });
            let dimensions = tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(SolveError::Cancelled),
                result = dimensions => result
                    .map_err(|error| io_error("read image size", std::io::Error::other(error)))??,
            };
            tokio::select! {
                biased;
                () = cancellation.cancelled() => return Err(SolveError::Cancelled),
                () = tokio::time::sleep(self.latency) => {}
            }
            let geometry = self.perturb((self.truth)(dimensions)?);
            Ok(Solution {
                backend: Backend::Simulator,
                wcs: None,
                geometry,
            })
        })
    }

    fn backend(&self) -> Option<Backend> {
        Some(Backend::Simulator)
    }
}

/// Moves `distance` along a great circle leaving `origin` at `bearing` east of north.
fn offset(origin: Equatorial, bearing: Angle, distance: Angle) -> Equatorial {
    let (sin_dec, cos_dec) = origin.dec.rad().sin_cos();
    let (sin_d, cos_d) = distance.rad().sin_cos();
    let (sin_b, cos_b) = bearing.rad().sin_cos();
    let dec = (sin_dec * cos_d + cos_dec * sin_d * cos_b)
        .clamp(-1.0, 1.0)
        .asin();
    let ra = origin.ra.rad() + (sin_b * sin_d * cos_dec).atan2(cos_d - sin_dec * dec.sin());
    Equatorial {
        ra: Angle::from_rad(ra).wrap_0_360(),
        dec: Angle::from_rad(dec),
        epoch: Epoch::J2000,
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;
    use crate::Parity;

    fn truth() -> TruthSource {
        Arc::new(|[width, _]| {
            Ok(Geometry {
                center: Equatorial {
                    ra: Angle::from_deg(359.999),
                    dec: Angle::from_deg(45.0),
                    epoch: Epoch::J2000,
                },
                scale_arcsec_per_px: [f64::from(width) / 1000.0; 2],
                position_angle: Angle::from_deg(10.0),
                parity: Parity::Positive,
            })
        })
    }

    fn fits(width: u32, height: u32) -> tempfile::NamedTempFile {
        let mut header = String::new();
        for card in [
            "SIMPLE  =                    T".to_owned(),
            "BITPIX  =                   16".to_owned(),
            "NAXIS   =                    2".to_owned(),
            format!("NAXIS1  = {width:>20}"),
            format!("NAXIS2  = {height:>20}"),
            "END".to_owned(),
        ] {
            write!(header, "{card:<80}").unwrap();
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), format!("{header:<2880}")).unwrap();
        file
    }

    #[tokio::test]
    async fn noise_is_bounded_and_reproducible() {
        let image = fits(1200, 800);
        let noise = OracleNoise {
            center_arcsec: 3.0,
            angle_deg: 0.05,
            seed: 7,
        };
        let solve = |solver: OracleSolver, path: std::path::PathBuf| async move {
            let token = CancellationToken::new();
            let mut results = Vec::new();
            for _ in 0..20 {
                results.push(
                    solver
                        .solve(&path, &SolveOptions::default(), &token)
                        .await
                        .unwrap(),
                );
            }
            results
        };
        let path = image.path().to_owned();
        let first = solve(
            OracleSolver::new(truth(), noise, Duration::ZERO),
            path.clone(),
        )
        .await;
        let second = solve(OracleSolver::new(truth(), noise, Duration::ZERO), path).await;
        assert_eq!(first, second);
        let true_center = Equatorial {
            ra: Angle::from_deg(359.999),
            dec: Angle::from_deg(45.0),
            epoch: Epoch::J2000,
        };
        for solution in &first {
            assert_eq!(solution.backend, Backend::Simulator);
            assert!((solution.geometry.scale_arcsec_per_px[0] - 1.2).abs() < 1e-12);
            let error = separation(solution.geometry.center, true_center);
            assert!(error <= 3.0 + 1e-9, "{error}");
            let angle = (solution.geometry.position_angle - Angle::from_deg(10.0)).wrap_pm180();
            assert!(angle.deg().abs() <= 0.05 + 1e-12);
        }
        assert_ne!(first[0].geometry.center, first[1].geometry.center);
    }

    #[tokio::test]
    async fn cancellation_interrupts_the_simulated_solve_time() {
        let image = fits(10, 10);
        let solver = OracleSolver::new(truth(), OracleNoise::default(), Duration::from_secs(60));
        let token = CancellationToken::new();
        let cancel = token.clone();
        let started = std::time::Instant::now();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            cancel.cancel();
        });
        let result = solver
            .solve(image.path(), &SolveOptions::default(), &token)
            .await;
        assert!(matches!(result, Err(SolveError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    fn separation(a: Equatorial, b: Equatorial) -> f64 {
        let (sa, ca) = a.dec.rad().sin_cos();
        let (sb, cb) = b.dec.rad().sin_cos();
        let cos = sa * sb + ca * cb * (a.ra - b.ra).rad().cos();
        Angle::from_rad(cos.clamp(-1.0, 1.0).acos()).arcsec()
    }
}
