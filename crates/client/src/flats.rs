// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat runs and trained exposures (`/flats/*`).

use crate::{Client, ClientError};
use ferrosky_proto::{
    FlatRunRequest, FlatRunStatus, Job, Page, TrainedExposureDto, TrainedExposuresCleared,
};
use reqwest::Method;
use std::time::Duration;
use uuid::Uuid;

impl Client {
    /// `POST /flats/runs`: start a server-side flat run. It keeps running when this client
    /// disconnects; `wait` asks the server to hold the response until it finishes.
    pub async fn flats_start(
        &self,
        request: &FlatRunRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/flats/runs", request, wait).await
    }

    /// `GET /flats/runs`: runs in the job history, newest first.
    pub async fn flat_runs(&self) -> Result<Page<Job>, ClientError> {
        self.get_json("/flats/runs").await
    }

    /// `GET /flats/runs/{id}`.
    pub async fn flat_run(&self, id: Uuid) -> Result<Job, ClientError> {
        self.get_json(&format!("/flats/runs/{id}")).await
    }

    /// `DELETE /flats/runs/{id}`: cancel a run (idempotent).
    pub async fn cancel_flat_run(&self, id: Uuid) -> Result<Job, ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/flats/runs/{id}"),
            Some(self.inner.timeout),
        )?;
        Self::decode(self.send(rb).await?).await
    }

    /// `GET /flats/trained-exposures`.
    pub async fn trained_flat_exposures(&self) -> Result<Page<TrainedExposureDto>, ClientError> {
        self.get_json("/flats/trained-exposures").await
    }

    /// `DELETE /flats/trained-exposures/{id}`.
    pub async fn delete_trained_flat_exposure(&self, id: &str) -> Result<(), ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/flats/trained-exposures/{}", urlencoding_segment(id)),
            Some(self.inner.timeout),
        )?;
        self.send(rb).await?;
        Ok(())
    }

    /// `DELETE /flats/trained-exposures`: remove every trained exposure.
    pub async fn clear_trained_flat_exposures(
        &self,
    ) -> Result<TrainedExposuresCleared, ClientError> {
        let rb = self.req(
            Method::DELETE,
            "/flats/trained-exposures",
            Some(self.inner.timeout),
        )?;
        Self::decode(self.send(rb).await?).await
    }
}

/// The live run status in a `flats.run` job's progress, or its final status in the result.
#[must_use]
pub fn flat_run_status(job: &Job) -> Option<FlatRunStatus> {
    let value = job.result.clone().or_else(|| job.progress.detail.clone())?;
    serde_json::from_value(value).ok()
}

/// Trained exposure ids are hex hashes; anything else is percent-encoded so it cannot change
/// the path.
fn urlencoding_segment(id: &str) -> String {
    id.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}
