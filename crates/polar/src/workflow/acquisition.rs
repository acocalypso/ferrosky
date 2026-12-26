// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Instructions/PolarAlignment.cs (Solve, one capture/solve attempt)

//! Capture and solve one polar-alignment observation.

use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_imaging::CapturedImage;
use ferrosky_platesolve::{Solution, SolveHint};

use super::seams::{PaCamera, PaCaptureParams, PaError, PaSolver};

/// A solution paired with the original image and its exposure time.
#[derive(Clone, Debug)]
pub struct SolvedObservation {
    /// The unsaved, shared capture used by the solver.
    pub image: Arc<CapturedImage>,
    /// Solve geometry for the original frame.
    pub solution: Solution,
}

/// Run one capture and solve attempt.
///
/// Cancellation takes priority over adapter results. Adapters receive the same token so
/// they can abort or clean up their work before returning. The session chooses whether to
/// retry reference measurements or report a failed adjustment sample.
pub async fn capture_and_solve(
    camera: &dyn PaCamera,
    solver: &dyn PaSolver,
    params: PaCaptureParams,
    hint: Option<SolveHint>,
    cancellation: &CancellationToken,
) -> Result<SolvedObservation, PaError> {
    check_cancelled(cancellation)?;
    let image = camera.capture(params, cancellation).await;
    check_cancelled(cancellation)?;
    let image = image?;

    let solution = solver.solve(&image, hint, cancellation).await;
    check_cancelled(cancellation)?;
    Ok(SolvedObservation {
        image,
        solution: solution?,
    })
}

fn check_cancelled(cancellation: &CancellationToken) -> Result<(), PaError> {
    if cancellation.is_cancelled() {
        return Err(PaError::Cancelled);
    }
    Ok(())
}
