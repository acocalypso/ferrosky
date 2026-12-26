// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/PolarAlignmentSolveCancellationTest.cs

//! Solver cleanup errors must not surface as alignment faults after cancellation.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::frame::{Pixels, RawFrame, SensorType};
use ferrosky_imaging::CapturedImage;
use ferrosky_platesolve::{Solution, SolveError, SolveHint};
use ferrosky_polar::workflow::acquisition::capture_and_solve;
use ferrosky_polar::workflow::seams::{PaCamera, PaCaptureParams, PaError, PaSolver};
use futures::future::BoxFuture;

struct Camera;

impl PaCamera for Camera {
    fn capture<'a>(
        &'a self,
        params: PaCaptureParams,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Arc<CapturedImage>, PaError>> {
        Box::pin(async move {
            Ok(Arc::new(CapturedImage {
                frame: RawFrame {
                    width: 1,
                    height: 1,
                    bit_depth: 16,
                    pixels: Pixels::from_shared(Arc::new([0])),
                    sensor_type: SensorType::Monochrome,
                    bayer_offset: (0, 0),
                    exposure_start: jiff::Timestamp::UNIX_EPOCH,
                    exposure_duration: params.exposure,
                },
                meta: Arc::default(),
            }))
        })
    }
}

struct FailingSolver;

impl PaSolver for FailingSolver {
    fn solve<'a>(
        &'a self,
        _image: &'a CapturedImage,
        _hint: Option<SolveHint>,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, PaError>> {
        Box::pin(async {
            ct.cancel();
            Err(SolveError::Io {
                stage: "solver cleanup",
                source: std::io::Error::other("path missing"),
            }
            .into())
        })
    }
}

#[tokio::test]
async fn treats_solver_cleanup_failure_as_cancellation() {
    let ct = CancellationToken::new();
    let result = capture_and_solve(
        &Camera,
        &FailingSolver,
        PaCaptureParams {
            exposure: Duration::from_secs(1),
            binning: Some(1),
            gain: None,
            offset: None,
        },
        None,
        &ct,
    )
    .await;
    assert!(matches!(result, Err(PaError::Cancelled)));
}
