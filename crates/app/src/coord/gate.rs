// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The imaging side of the coordination service: the capture gate of sequence batches and the
//! header cards every frame carries (`FSKINST`, `FSKGRP`, `FSKBARR`, `FSKDIST`, `FSKDITH`,
//! `FSKGUIDE`).

use super::{CoordService, GroupAction};
use ferrosky_coord::engine::CoordError;
use ferrosky_coord::participant::GateState;
use ferrosky_core::CancellationToken;
use ferrosky_core::meta::{GenericHeader, HeaderValue};
use ferrosky_imaging::{CaptureGate, ExtraHeadersFn, GateFuture, ImagingError};
use ferrosky_proto::Timestamp;
use std::sync::Arc;
use tokio::sync::broadcast::error::RecvError;

/// Connects the capture loop to the coordination service: frame boundaries wait for the
/// participant gate, and a running exposure is aborted when the group asks for it.
#[derive(Clone, Debug)]
pub struct CoordGate {
    service: CoordService,
}

impl CoordGate {
    /// A gate for `service`.
    #[must_use]
    pub fn new(service: CoordService) -> Self {
        Self { service }
    }
}

impl CaptureGate for CoordGate {
    fn boundary<'a>(
        &'a self,
        ct: &'a CancellationToken,
    ) -> GateFuture<'a, Result<(), ImagingError>> {
        Box::pin(async move {
            self.service
                .boundary(ct)
                .await
                .map_err(|error| match error {
                    CoordError::Cancelled => ImagingError::Cancelled,
                    other => ImagingError::Internal(other.to_string()),
                })
        })
    }

    fn exposure_interrupt(&self, exposure_end: jiff::Timestamp) -> CancellationToken {
        // Subscribe before announcing the exposure so no abort is missed.
        let mut actions = self.service.group_actions();
        self.service.exposure_started(Timestamp(exposure_end));
        let token = CancellationToken::new();
        // A barrier that closed the gate between the boundary and this exposure must not run
        // alongside it: abort at once, the capture is retaken after the release.
        if matches!(
            self.service.gate_state(),
            Some(GateState::Closing { .. } | GateState::Closed { .. })
        ) {
            token.cancel();
            return token;
        }
        let listener = token.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = listener.cancelled() => break,
                    action = actions.recv() => match action {
                        Ok(GroupAction::AbortExposure) => {
                            listener.cancel();
                            break;
                        }
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => break,
                    },
                }
            }
        });
        token
    }

    fn exposure_ended(&self) {
        self.service.exposure_ended();
    }
}

fn text(key: &str, value: impl Into<String>, comment: &str) -> GenericHeader {
    GenericHeader {
        key: key.to_owned(),
        value: HeaderValue::Str(value.into()),
        comment: Some(comment.to_owned()),
    }
}

fn flag(key: &str, value: bool, comment: &str) -> GenericHeader {
    GenericHeader {
        key: key.to_owned(),
        value: HeaderValue::Bool(value),
        comment: Some(comment.to_owned()),
    }
}

/// The header cards of a frame: `FSKINST` always, the group cards only in a group. The source
/// reads the flag log of the service (O(1)) and never blocks.
#[must_use]
pub fn group_headers(service: CoordService) -> ExtraHeadersFn {
    Arc::new(move |start, end| {
        let mut cards = vec![text(
            "FSKINST",
            service.instance(),
            "Ferrosky instance name",
        )];
        if let Some(flags) = service.frame_flags(Timestamp(start), Timestamp(end)) {
            cards.push(text("FSKGRP", flags.group, "Coordination group"));
            if let Some(barrier) = flags.last_barrier {
                cards.push(text(
                    "FSKBARR",
                    barrier.to_string(),
                    "Last released barrier",
                ));
            }
            cards.push(flag("FSKDIST", flags.disturbed, "Overlapped a mount move"));
            cards.push(flag(
                "FSKDITH",
                flags.dither_available,
                "Leader link up, dither ok",
            ));
            cards.push(flag("FSKGUIDE", flags.guiding_ok, "Leader guiding steady"));
        }
        cards
    })
}
