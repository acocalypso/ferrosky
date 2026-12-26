// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Autofocus and image analysis endpoints.

use crate::{Client, ClientError};
use bytes::Bytes;
use ferrosky_autofocus::run::{Region, RunReport, RunRequest, StepStar};
use ferrosky_proto::{Job, Page};
use reqwest::Method;
use serde_json::json;
use std::time::Duration;
use uuid::Uuid;

/// A retained preview of one autofocus step.
#[derive(Clone, Debug, PartialEq)]
pub struct StepPreviewImage {
    /// Encoded JPEG, long edge at most 512 px.
    pub jpeg: Bytes,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Preview pixels per sensor pixel.
    pub scale: f32,
}

impl Client {
    /// Start an autofocus sweep on the daemon.
    pub async fn autofocus_start(
        &self,
        request: &RunRequest,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job("/autofocus/runs", request, wait).await
    }

    /// List completed sweep reports.
    pub async fn autofocus_reports(
        &self,
        before: Option<Uuid>,
        limit: u32,
    ) -> Result<Page<RunReport>, ClientError> {
        let query = self
            .req(Method::GET, "/autofocus/reports", Some(self.inner.timeout))?
            .query(&[("limit", limit)]);
        let query = if let Some(id) = before {
            query.query(&[("before", id)])
        } else {
            query
        };
        Self::decode(self.send(query).await?).await
    }

    /// Read one report by run ID.
    pub async fn autofocus_report(&self, id: Uuid) -> Result<RunReport, ClientError> {
        self.get_json(&format!("/autofocus/reports/{id}")).await
    }

    /// Read the most recent report.
    pub async fn autofocus_latest(&self) -> Result<RunReport, ClientError> {
        self.get_json("/autofocus/reports/latest").await
    }

    /// Start a Bahtinov mask analysis for a retained image.
    pub async fn analyze_bahtinov(
        &self,
        image_id: Uuid,
        region: Option<Region>,
    ) -> Result<Job, ClientError> {
        self.post_job(
            "/analysis/bahtinov",
            &json!({"imageId": image_id, "region": region}),
            None,
        )
        .await
    }

    /// Start star photometry for a retained image.
    pub async fn analyze_star_metrics(&self, image_id: Uuid) -> Result<Job, ClientError> {
        self.post_job(
            "/analysis/star-metrics",
            &json!({"imageId": image_id}),
            None,
        )
        .await
    }

    /// Fetch the preview of one step of a run. A 404 error means the daemon no longer keeps it.
    pub async fn autofocus_step_preview(
        &self,
        run: Uuid,
        index: u16,
    ) -> Result<StepPreviewImage, ClientError> {
        let request = self.req(
            Method::GET,
            &format!("/autofocus/runs/{run}/steps/{index}/preview"),
            Some(self.inner.timeout),
        )?;
        let response = self.send(request).await?;
        let header = |name: &str| -> Result<String, ClientError> {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
                .ok_or_else(|| ClientError::Decode(format!("missing header {name}")))
        };
        let bad = |name: &str| ClientError::Decode(format!("bad header {name}"));
        let width = header("X-Width")?.parse().map_err(|_| bad("X-Width"))?;
        let height = header("X-Height")?.parse().map_err(|_| bad("X-Height"))?;
        let scale = header("X-Scale")?.parse().map_err(|_| bad("X-Scale"))?;
        Ok(StepPreviewImage {
            jpeg: response.bytes().await?,
            width,
            height,
            scale,
        })
    }

    /// List the detected stars of one step, in preview coordinates.
    pub async fn autofocus_step_stars(
        &self,
        run: Uuid,
        index: u16,
    ) -> Result<Page<StepStar>, ClientError> {
        self.get_json(&format!("/autofocus/runs/{run}/steps/{index}/stars"))
            .await
    }
}
