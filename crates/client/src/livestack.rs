// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live stacking (`/livestack/*`, API.md section 21): one typed method per route.

use crate::{Client, ClientError};
use bytes::Bytes;
use ferrosky_proto::{
    Job, LivestackCompositeQuery, LivestackMasterKind, LivestackMasterList, LivestackMasterRequest,
    LivestackPreviewQuery, LivestackSaveRequest, LivestackSession, LivestackSessionCreate,
    LivestackSessionList, LivestackStack,
};
use reqwest::Method;
use std::time::Duration;
use uuid::Uuid;

/// The stack of a session as `u16` samples.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LivestackPixels {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Interleaved channels: 1 or 3.
    pub channels: u8,
    /// Frames in the stack.
    pub frames: u32,
    /// `width * height * channels` samples, rows top to bottom.
    pub data: Vec<u16>,
}

fn kind_name(kind: LivestackMasterKind) -> &'static str {
    match kind {
        LivestackMasterKind::Bias => "bias",
        LivestackMasterKind::Dark => "dark",
        LivestackMasterKind::Flat => "flat",
    }
}

fn header_number<T: std::str::FromStr>(
    headers: &reqwest::header::HeaderMap,
    name: &str,
) -> Result<T, ClientError> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse().ok())
        .ok_or_else(|| ClientError::Decode(format!("missing or bad header {name}")))
}

impl Client {
    /// `GET /livestack/sessions`: sessions, newest first, with the memory budget.
    pub async fn livestack_sessions(&self) -> Result<LivestackSessionList, ClientError> {
        self.get_json("/livestack/sessions").await
    }

    /// `POST /livestack/sessions` (control): start a session. A daemon whose budget cannot hold
    /// the stack answers 409 `livestack-memory-budget`.
    pub async fn create_livestack_session(
        &self,
        request: &LivestackSessionCreate,
    ) -> Result<LivestackSession, ClientError> {
        self.send_json(Method::POST, "/livestack/sessions", request)
            .await
    }

    /// `GET /livestack/sessions/{id}`.
    pub async fn livestack_session(&self, id: Uuid) -> Result<LivestackSession, ClientError> {
        self.get_json(&format!("/livestack/sessions/{id}")).await
    }

    /// `DELETE /livestack/sessions/{id}` (control): stop and remove.
    pub async fn delete_livestack_session(&self, id: Uuid) -> Result<(), ClientError> {
        let request = self.req(
            Method::DELETE,
            &format!("/livestack/sessions/{id}"),
            Some(self.inner.timeout),
        )?;
        self.send(request).await?;
        Ok(())
    }

    /// `POST /livestack/sessions/{id}/start` (control): run a stopped session again.
    pub async fn start_livestack_session(&self, id: Uuid) -> Result<LivestackSession, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/livestack/sessions/{id}/start"),
            &serde_json::json!({}),
        )
        .await
    }

    /// `POST /livestack/sessions/{id}/stop` (control): stop and free the stack.
    pub async fn stop_livestack_session(&self, id: Uuid) -> Result<LivestackSession, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/livestack/sessions/{id}/stop"),
            &serde_json::json!({}),
        )
        .await
    }

    /// `GET /livestack/sessions/{id}/stack`: size, counts, median and noise.
    pub async fn livestack_stack(&self, id: Uuid) -> Result<LivestackStack, ClientError> {
        self.get_json(&format!("/livestack/sessions/{id}/stack"))
            .await
    }

    /// `GET /livestack/sessions/{id}/stack/preview`: a JPEG or PNG.
    pub async fn livestack_preview(
        &self,
        id: Uuid,
        query: &LivestackPreviewQuery,
    ) -> Result<Bytes, ClientError> {
        let request = self
            .req(
                Method::GET,
                &format!("/livestack/sessions/{id}/stack/preview"),
                Some(self.inner.timeout),
            )?
            .query(query);
        Ok(self.send(request).await?.bytes().await?)
    }

    /// `GET /livestack/sessions/{id}/stack/pixels`: the stack as `u16` samples.
    pub async fn livestack_pixels(&self, id: Uuid) -> Result<LivestackPixels, ClientError> {
        let request = self.req(
            Method::GET,
            &format!("/livestack/sessions/{id}/stack/pixels"),
            Some(self.inner.timeout),
        )?;
        let response = self.send(request).await?;
        let headers = response.headers().clone();
        let body = response.bytes().await?;
        let (width, height, channels): (u32, u32, u8) = (
            header_number(&headers, "x-width")?,
            header_number(&headers, "x-height")?,
            header_number(&headers, "x-channels")?,
        );
        let data: Vec<u16> = body
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_le_bytes(*b))
            .collect();
        if data.len() != width as usize * height as usize * usize::from(channels) {
            return Err(ClientError::Decode(
                "pixel count does not match the headers".into(),
            ));
        }
        Ok(LivestackPixels {
            width,
            height,
            channels,
            frames: header_number(&headers, "x-frames")?,
            data,
        })
    }

    /// `POST /livestack/sessions/{id}/stack/save` (control): the `livestack.save` job; its
    /// result is a `LivestackSaved`.
    pub async fn save_livestack_stack(
        &self,
        id: Uuid,
        name: Option<&str>,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.job_request(
            Method::POST,
            &format!("/livestack/sessions/{id}/stack/save"),
            &LivestackSaveRequest {
                name: name.map(str::to_owned),
            },
            wait,
        )
        .await
    }

    /// `GET /livestack/composite`: an RGB PNG of up to three mono stacks.
    pub async fn livestack_composite(
        &self,
        query: &LivestackCompositeQuery,
    ) -> Result<Bytes, ClientError> {
        let request = self
            .req(
                Method::GET,
                "/livestack/composite",
                Some(self.inner.timeout),
            )?
            .query(query);
        Ok(self.send(request).await?.bytes().await?)
    }

    /// `GET /livestack/sessions/{id}/masters`.
    pub async fn livestack_masters(&self, id: Uuid) -> Result<LivestackMasterList, ClientError> {
        self.get_json(&format!("/livestack/sessions/{id}/masters"))
            .await
    }

    /// `PUT /livestack/sessions/{id}/masters/{kind}` (control): the `livestack.master` job.
    pub async fn set_livestack_master(
        &self,
        id: Uuid,
        kind: LivestackMasterKind,
        image_ids: &[Uuid],
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.job_request(
            Method::PUT,
            &format!("/livestack/sessions/{id}/masters/{}", kind_name(kind)),
            &LivestackMasterRequest {
                image_ids: image_ids.to_vec(),
            },
            wait,
        )
        .await
    }

    /// `DELETE /livestack/sessions/{id}/masters/{kind}` (control).
    pub async fn delete_livestack_master(
        &self,
        id: Uuid,
        kind: LivestackMasterKind,
    ) -> Result<(), ClientError> {
        let request = self.req(
            Method::DELETE,
            &format!("/livestack/sessions/{id}/masters/{}", kind_name(kind)),
            Some(self.inner.timeout),
        )?;
        self.send(request).await?;
        Ok(())
    }
}
