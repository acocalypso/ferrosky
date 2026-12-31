// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Notifications and session reports (`/notifications/*`, API.md section 17): one typed method
//! per route.

use crate::{Client, ClientError};
use ferrosky_proto::{
    Job, NotificationChannel, NotificationChannelInput, NotificationChannelList,
    NotificationDeliveryPage, NotificationRuleList, ReportLanguage, ReportPage, ReportSendRequest,
    ReportSettings, SessionReport,
};
use reqwest::{Method, header};
use std::time::Duration;
use uuid::Uuid;

/// Output format of a rendered session report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportFormat {
    /// The JSON document.
    Json,
    /// Markdown text.
    Markdown,
    /// A self-contained HTML page.
    Html,
}

impl ReportFormat {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Markdown => "markdown",
            Self::Html => "html",
        }
    }
}

fn page_path(base: &str, limit: Option<u32>, cursor: Option<&str>) -> String {
    let mut parts = Vec::new();
    if let Some(limit) = limit {
        parts.push(format!("limit={limit}"));
    }
    if let Some(cursor) = cursor {
        parts.push(format!("cursor={cursor}"));
    }
    if parts.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", parts.join("&"))
    }
}

impl Client {
    /// `GET /notifications/channels`: channels in creation order; secrets are write-only.
    pub async fn notification_channels(&self) -> Result<NotificationChannelList, ClientError> {
        self.get_json("/notifications/channels").await
    }

    /// `POST /notifications/channels` (admin).
    pub async fn create_notification_channel(
        &self,
        input: &NotificationChannelInput,
    ) -> Result<NotificationChannel, ClientError> {
        self.send_json(Method::POST, "/notifications/channels", input)
            .await
    }

    /// `GET /notifications/channels/{id}`; the `etag` field equals the `ETag` header.
    pub async fn notification_channel(&self, id: Uuid) -> Result<NotificationChannel, ClientError> {
        self.get_json(&format!("/notifications/channels/{id}"))
            .await
    }

    /// `PUT /notifications/channels/{id}` (admin); `etag` becomes `If-Match`. A secret left out
    /// keeps its stored value.
    pub async fn replace_notification_channel(
        &self,
        id: Uuid,
        etag: Option<&str>,
        input: &NotificationChannelInput,
    ) -> Result<NotificationChannel, ClientError> {
        let mut rb = self
            .req(
                Method::PUT,
                &format!("/notifications/channels/{id}"),
                Some(self.inner.timeout),
            )?
            .json(input);
        if let Some(etag) = etag {
            rb = rb.header(header::IF_MATCH, etag);
        }
        Self::decode(self.send(rb).await?).await
    }

    /// `DELETE /notifications/channels/{id}` (admin).
    pub async fn delete_notification_channel(
        &self,
        id: Uuid,
        etag: Option<&str>,
    ) -> Result<(), ClientError> {
        let mut rb = self.req(
            Method::DELETE,
            &format!("/notifications/channels/{id}"),
            Some(self.inner.timeout),
        )?;
        if let Some(etag) = etag {
            rb = rb.header(header::IF_MATCH, etag);
        }
        self.send(rb).await?;
        Ok(())
    }

    /// `POST /notifications/channels/{id}/test` (control): the `notifications.test` job.
    pub async fn test_notification_channel(
        &self,
        id: Uuid,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.job_request(
            Method::POST,
            &format!("/notifications/channels/{id}/test"),
            &serde_json::json!({}),
            wait,
        )
        .await
    }

    /// `GET /notifications/rules`: the events that can raise a notification.
    pub async fn notification_rules(&self) -> Result<NotificationRuleList, ClientError> {
        self.get_json("/notifications/rules").await
    }

    /// `GET /notifications/deliveries`: recent deliveries, newest first, with counters.
    pub async fn notification_deliveries(
        &self,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<NotificationDeliveryPage, ClientError> {
        self.get_json(&page_path("/notifications/deliveries", limit, cursor))
            .await
    }

    /// `GET /notifications/reports`: stored session reports, newest first.
    pub async fn session_reports(
        &self,
        limit: Option<u32>,
        cursor: Option<&str>,
    ) -> Result<ReportPage, ClientError> {
        self.get_json(&page_path("/notifications/reports", limit, cursor))
            .await
    }

    /// `POST /notifications/reports` (control): close the open session by hand.
    pub async fn close_session_report(&self) -> Result<SessionReport, ClientError> {
        self.send_json(
            Method::POST,
            "/notifications/reports",
            &serde_json::json!({}),
        )
        .await
    }

    /// `GET /notifications/reports/latest`.
    pub async fn latest_session_report(&self) -> Result<SessionReport, ClientError> {
        self.get_json("/notifications/reports/latest").await
    }

    /// `GET /notifications/reports/{id}` as JSON.
    pub async fn session_report(&self, id: Uuid) -> Result<SessionReport, ClientError> {
        self.get_json(&format!("/notifications/reports/{id}")).await
    }

    /// `GET /notifications/reports/{id}?format=...` as text (`id` may be a report id or
    /// `latest`).
    pub async fn session_report_text(
        &self,
        id: &str,
        format: ReportFormat,
    ) -> Result<String, ClientError> {
        let rb = self.req(
            Method::GET,
            &format!("/notifications/reports/{id}?format={}", format.as_str()),
            Some(self.inner.timeout),
        )?;
        let response = self.send(rb).await?;
        response.text().await.map_err(ClientError::from)
    }

    /// `GET /notifications/reports/{id}?format=html&lang=...`: the report as one page.
    pub async fn session_report_page(
        &self,
        id: Uuid,
        language: ReportLanguage,
    ) -> Result<String, ClientError> {
        let lang = match language {
            ReportLanguage::En => "en",
            ReportLanguage::De => "de",
        };
        let rb = self.req(
            Method::GET,
            &format!("/notifications/reports/{id}?format=html&lang={lang}"),
            Some(self.inner.timeout),
        )?;
        self.send(rb).await?.text().await.map_err(ClientError::from)
    }

    /// `DELETE /notifications/reports/{id}` (control).
    pub async fn delete_session_report(&self, id: Uuid) -> Result<(), ClientError> {
        self.unit(Method::DELETE, &format!("/notifications/reports/{id}"), &())
            .await
    }

    /// `GET /notifications/reports/{id}/pictures/{index}`: the picture of a target as JPEG.
    pub async fn session_report_picture(
        &self,
        id: Uuid,
        index: usize,
    ) -> Result<bytes::Bytes, ClientError> {
        let rb = self.req(
            Method::GET,
            &format!("/notifications/reports/{id}/pictures/{index}"),
            Some(self.inner.timeout),
        )?;
        self.send(rb)
            .await?
            .bytes()
            .await
            .map_err(ClientError::from)
    }

    /// `GET /notifications/report-settings`.
    pub async fn report_settings(&self) -> Result<ReportSettings, ClientError> {
        self.get_json("/notifications/report-settings").await
    }

    /// `PUT /notifications/report-settings` (admin).
    pub async fn replace_report_settings(
        &self,
        settings: &ReportSettings,
    ) -> Result<ReportSettings, ClientError> {
        self.send_json(Method::PUT, "/notifications/report-settings", settings)
            .await
    }

    /// `POST /notifications/reports/{id}/send` (control): the `notifications.send-report` job.
    /// `channels` limits the channels (default: every enabled one).
    pub async fn send_session_report(
        &self,
        id: Uuid,
        channels: Option<Vec<Uuid>>,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.job_request(
            Method::POST,
            &format!("/notifications/reports/{id}/send"),
            &ReportSendRequest {
                channel_ids: channels,
            },
            wait,
        )
        .await
    }
}
