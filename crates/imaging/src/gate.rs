// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The capture gate: how a dual-rig group (M11) pauses a sequence capture batch.
//!
//! A coordinated capture (`CaptureRequest::coordinated`, set for sequence batches only) asks
//! the gate before every frame and announces every exposure to it. An interrupted exposure is
//! aborted on the camera, discarded and retaken after the gate lets it through; the frame index
//! and the frame count do not change. Cancelling the job always wins over the gate. Without a
//! gate, or for an uncoordinated capture, nothing here runs.

use crate::ImagingError;
use ferrosky_core::CancellationToken;
use std::future::Future;
use std::pin::Pin;

/// A boxed future, as the gate's async method returns it.
pub type GateFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Coordination between the capture loop and the group.
pub trait CaptureGate: Send + Sync + 'static {
    /// Wait at a frame boundary until coordination allows the next exposure. Returns
    /// [`ImagingError::Cancelled`] when `ct` fires or the group asks the batch to stop.
    fn boundary<'a>(
        &'a self,
        ct: &'a CancellationToken,
    ) -> GateFuture<'a, Result<(), ImagingError>>;

    /// An exposure that ends at `exposure_end` starts now. The returned token is cancelled when
    /// coordination needs this exposure aborted.
    fn exposure_interrupt(&self, exposure_end: jiff::Timestamp) -> CancellationToken;

    /// The exposure announced by [`CaptureGate::exposure_interrupt`] has ended: it finished, it
    /// was aborted, or it failed. Called exactly once per announcement.
    fn exposure_ended(&self) {}
}
