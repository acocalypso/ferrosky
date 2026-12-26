// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The `peer` guider source: the leader's guider as a read-only mirror.

use crate::mirror::PeerMirror;
use ferrosky_core::CancellationToken;
use ferrosky_core::meta::RmsMeta;
use ferrosky_guiding::{
    CalibrationInfo, DitherSpec, GuideFrameSnapshot, GuideStepRecord, Guider, GuiderError,
    GuiderNotification, GuiderSource, GuiderStatus, SettleReport, SettleSpec, StarSelection,
};
use futures::future::BoxFuture;
use jiff::Timestamp;
use std::sync::Arc;
use tokio::sync::{broadcast, watch};

/// A [`Guider`] that mirrors the leader's guider. Connecting only starts the mirror; start,
/// stop, dither, star selection and calibration are refused with
/// [`GuiderError::PeerReadOnly`]. A follower dithers through a coordination request instead.
pub struct PeerGuider {
    mirror: Arc<PeerMirror>,
}

impl PeerGuider {
    /// A guider reading from `mirror`.
    #[must_use]
    pub fn new(mirror: Arc<PeerMirror>) -> Self {
        Self { mirror }
    }
}

fn refused<T: Send + 'static>() -> BoxFuture<'static, Result<T, GuiderError>> {
    Box::pin(async { Err(GuiderError::PeerReadOnly) })
}

impl Guider for PeerGuider {
    fn source(&self) -> GuiderSource {
        GuiderSource::Peer
    }

    fn status(&self) -> watch::Receiver<GuiderStatus> {
        self.mirror.guider_status()
    }

    fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.mirror.guider_notifications()
    }

    fn connect<'a>(&'a self, _ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(async move {
            if self.mirror.link_is_up() {
                self.mirror.refresh().await;
            }
            Ok(())
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        Box::pin(async { Ok(()) })
    }

    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        refused()
    }

    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        refused()
    }

    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        refused()
    }

    fn select_star(&self, _x: f64, _y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
        refused()
    }

    fn start_guiding<'a>(
        &'a self,
        _force_calibration: bool,
        _settle: SettleSpec,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        refused()
    }

    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        refused()
    }

    fn set_paused(&self, _paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
        refused()
    }

    fn dither<'a>(
        &'a self,
        _d: DitherSpec,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        refused()
    }

    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        refused()
    }

    fn calibration(&self) -> Option<CalibrationInfo> {
        None
    }

    fn steps_after(&self, _seq: u64, _limit: usize) -> Vec<GuideStepRecord> {
        Vec::new()
    }

    fn rms_window(&self, _from: Timestamp, _to: Timestamp) -> Option<RmsMeta> {
        None
    }

    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        None
    }
}
