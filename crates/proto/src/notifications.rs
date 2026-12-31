// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Notifications and session reports (M14, API.md section 17): channels, rules, deliveries,
//! reports and the event payloads of `notification.*` and `report.created`.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use uuid::Uuid;

/// An event that can raise a notification. A channel lists the rules it delivers.
#[derive(
    Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "camelCase")]
pub enum NotificationRule {
    /// The sequence ran to the end.
    SequenceFinished,
    /// The sequence stopped with an error.
    SequenceFailed,
    /// A job failed (not sequence jobs, meridian flips or notification tests).
    JobFailed,
    /// A device disconnected without being asked to.
    DeviceLost,
    /// The safety monitor reported unsafe.
    SafetyUnsafe,
    /// The guide star was lost.
    GuidingLost,
    /// A meridian flip failed.
    MeridianFlipFailed,
    /// An operator prompt opened and waits for an answer.
    PromptOpened,
    /// A captured frame could not be written to disk.
    ImageSaveFailed,
    /// A session report was created.
    SessionReport,
    /// A running sequence goes on, but needs attention.
    SequenceWarning,
}

impl NotificationRule {
    /// Every rule, in display order.
    pub const ALL: [Self; 11] = [
        Self::SequenceFinished,
        Self::SequenceFailed,
        Self::SequenceWarning,
        Self::JobFailed,
        Self::DeviceLost,
        Self::SafetyUnsafe,
        Self::GuidingLost,
        Self::MeridianFlipFailed,
        Self::PromptOpened,
        Self::ImageSaveFailed,
        Self::SessionReport,
    ];

    /// Wire name (camelCase).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SequenceFinished => "sequenceFinished",
            Self::SequenceFailed => "sequenceFailed",
            Self::JobFailed => "jobFailed",
            Self::DeviceLost => "deviceLost",
            Self::SafetyUnsafe => "safetyUnsafe",
            Self::GuidingLost => "guidingLost",
            Self::MeridianFlipFailed => "meridianFlipFailed",
            Self::PromptOpened => "promptOpened",
            Self::ImageSaveFailed => "imageSaveFailed",
            Self::SessionReport => "sessionReport",
            Self::SequenceWarning => "sequenceWarning",
        }
    }
}

/// Description of one rule (`GET /notifications/rules`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRuleInfo {
    /// Rule id.
    pub id: NotificationRule,
    /// What raises it.
    pub summary: String,
    /// `info`, `warning` or `error`.
    pub severity: String,
    /// Whether a new channel delivers it unless the request lists rules.
    pub default_enabled: bool,
    /// Repeats of the rule inside this window are merged into the first message (seconds).
    pub coalesce_seconds: u32,
}

/// Body of `GET /notifications/rules`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationRuleList {
    /// All rules.
    pub items: Vec<NotificationRuleInfo>,
}

/// Whether a secret value is stored. The value itself is never returned.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationSecret {
    /// A non-empty value is stored.
    pub set: bool,
}

/// A secret in a request: a new value, `""` to clear it, or the `{"set": bool}` placeholder
/// that a read returned (it keeps the stored value). An absent member keeps the stored value too.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(untagged)]
pub enum NotificationSecretInput {
    /// The placeholder of a read: keep what is stored.
    Placeholder(NotificationSecret),
    /// A new value (`""` clears).
    Value(String),
}

/// How an email channel protects the connection to the mail server.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EmailSecurity {
    /// TLS from the first byte (port 465).
    #[default]
    Tls,
    /// The connection starts in clear text and must switch to TLS (port 587).
    StartTls,
    /// No encryption (port 25): only for a mail server in the own network.
    None,
}

/// Settings of a channel in a request. Secrets are write-only.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChannelSettingsInput {
    /// ntfy.
    #[serde(rename_all = "camelCase")]
    Ntfy {
        /// Server URL (default `https://ntfy.sh`).
        server: Option<String>,
        /// Topic.
        topic: String,
        /// Access token (secret).
        token: Option<NotificationSecretInput>,
    },
    /// Pushover.
    #[serde(rename_all = "camelCase")]
    Pushover {
        /// Message API URL (default: the official endpoint).
        api_url: Option<String>,
        /// Application token (secret).
        app_token: Option<NotificationSecretInput>,
        /// User or group key (secret).
        user_key: Option<NotificationSecretInput>,
        /// Target device.
        device: Option<String>,
    },
    /// Discord webhook.
    #[serde(rename_all = "camelCase")]
    Discord {
        /// Webhook URL (secret).
        webhook_url: Option<NotificationSecretInput>,
    },
    /// Generic JSON webhook.
    #[serde(rename_all = "camelCase")]
    Webhook {
        /// Target URL (secret).
        url: Option<NotificationSecretInput>,
        /// Bearer token (secret).
        token: Option<NotificationSecretInput>,
    },
    /// Email through an SMTP server.
    #[serde(rename_all = "camelCase")]
    Email {
        /// Host name of the SMTP server.
        server: String,
        /// Port (default 465, 587 or 25, by `security`).
        port: Option<u16>,
        /// Protection of the connection (default `tls`).
        security: Option<EmailSecurity>,
        /// User name (default: no sign-in).
        username: Option<String>,
        /// Password (secret).
        password: Option<NotificationSecretInput>,
        /// Sender address (default: the user name).
        from: Option<String>,
        /// Recipients, 1 to 10.
        to: Vec<String>,
    },
}

/// Settings of a channel as read: secrets reduced to [`NotificationSecret`].
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ChannelSettingsView {
    /// ntfy.
    #[serde(rename_all = "camelCase")]
    Ntfy {
        /// Server URL.
        server: String,
        /// Topic.
        topic: String,
        /// Access token.
        token: NotificationSecret,
    },
    /// Pushover.
    #[serde(rename_all = "camelCase")]
    Pushover {
        /// Message API URL.
        api_url: String,
        /// Application token.
        app_token: NotificationSecret,
        /// User or group key.
        user_key: NotificationSecret,
        /// Target device.
        device: Option<String>,
    },
    /// Discord webhook.
    #[serde(rename_all = "camelCase")]
    Discord {
        /// Webhook URL.
        webhook_url: NotificationSecret,
    },
    /// Generic JSON webhook.
    #[serde(rename_all = "camelCase")]
    Webhook {
        /// Target URL.
        url: NotificationSecret,
        /// Bearer token.
        token: NotificationSecret,
    },
    /// Email through an SMTP server.
    #[serde(rename_all = "camelCase")]
    Email {
        /// Host name of the SMTP server.
        server: String,
        /// Port.
        port: u16,
        /// Protection of the connection.
        security: EmailSecurity,
        /// User name, `null` without a sign-in.
        username: Option<String>,
        /// Password.
        password: NotificationSecret,
        /// Sender address.
        from: String,
        /// Recipients.
        to: Vec<String>,
    },
}

/// Body of `POST /notifications/channels` and `PUT /notifications/channels/{id}`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationChannelInput {
    /// Display name (1 to 64 characters, unique).
    pub name: String,
    /// Deliver at all (default `true`).
    pub enabled: Option<bool>,
    /// Rules this channel delivers (default: the rules marked `defaultEnabled`).
    pub rules: Option<Vec<NotificationRule>>,
    /// Service settings.
    pub settings: ChannelSettingsInput,
}

/// A channel as read. The `ETag` header of a single read equals `etag`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationChannel {
    /// Channel id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Deliver at all.
    pub enabled: bool,
    /// Rules this channel delivers.
    pub rules: Vec<NotificationRule>,
    /// Where the channel sends to: host and port only, no credential.
    pub target: String,
    /// Settings; secrets are write-only.
    pub settings: ChannelSettingsView,
    /// Entity tag for `If-Match`.
    pub etag: String,
}

/// Body of `GET /notifications/channels`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationChannelList {
    /// Channels in creation order.
    pub items: Vec<NotificationChannel>,
}

/// How a delivery ended.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DeliveryOutcome {
    /// The service accepted the message.
    Delivered,
    /// Every attempt failed.
    Failed,
}

/// One delivery of one message to one channel.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDelivery {
    /// Sequence number, increasing (a decimal string).
    pub id: String,
    /// When the delivery ended.
    pub at: Timestamp,
    /// Channel.
    pub channel_id: Uuid,
    /// Channel name at that time.
    pub channel_name: String,
    /// Rule id, or `test` for a channel test and `report` for a manual report send.
    pub rule: String,
    /// Message title.
    pub title: String,
    /// Result.
    pub outcome: DeliveryOutcome,
    /// Attempts made (1 to 4).
    pub attempts: u32,
    /// Last error (never contains a secret).
    pub error: Option<String>,
    /// `timeout`, `connect`, `rejected`, `rateLimited`, `unavailable` or `invalid`.
    pub error_class: Option<String>,
}

/// Counters of the delivery queue since the daemon started.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationCounters {
    /// Messages accepted into the queue.
    pub queued: u64,
    /// Deliveries that succeeded.
    pub delivered: u64,
    /// Deliveries that failed after the last retry.
    pub failed: u64,
    /// Repeats merged into an earlier message inside the coalescing window.
    pub coalesced: u64,
    /// Messages dropped because the queue of 64 was full.
    pub dropped: u64,
}

/// Body of `GET /notifications/deliveries`: a page, newest first, with the counters.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationDeliveryPage {
    /// Deliveries of this page.
    pub items: Vec<NotificationDelivery>,
    /// Opaque cursor of the next page, `null` at the end.
    pub next_cursor: Option<String>,
    /// Queue counters.
    pub counters: NotificationCounters,
}

/// Why a session report was closed.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReportCloseReason {
    /// The sequence finished.
    SequenceFinished,
    /// The sequence failed.
    SequenceFailed,
    /// The sequence was stopped.
    SequenceStopped,
    /// A client closed it (`POST /notifications/reports`).
    Manual,
    /// Astronomical dawn.
    Dawn,
}

/// Totals of a session. Images are counted when they are saved.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportTotals {
    /// Saved images of every type.
    pub images: u32,
    /// Saved light frames.
    pub lights: u32,
    /// Exposure time of the light frames, seconds.
    pub exposure_s: f64,
    /// Median of the per-frame median HFR of the light frames, pixels.
    pub median_hfr_px: Option<f64>,
    /// Median star count per light frame.
    pub median_stars: Option<f64>,
    /// Saved images per frame type (`light`, `dark`, ...).
    pub frame_types: BTreeMap<String, u32>,
}

/// Light frames of one filter on one target.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportFilter {
    /// Filter name, `null` when the frame had none.
    pub filter: Option<String>,
    /// Frames.
    pub frames: u32,
    /// Exposure time, seconds.
    pub exposure_s: f64,
    /// Median of the per-frame median HFR, pixels.
    pub median_hfr_px: Option<f64>,
    /// Median star count per frame.
    pub median_stars: Option<f64>,
}

/// Light frames of one target.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportTarget {
    /// Target name, `null` when the frames carried none.
    pub name: Option<String>,
    /// Frames.
    pub frames: u32,
    /// Exposure time, seconds.
    pub exposure_s: f64,
    /// Per filter, in the order of the first frame.
    pub filters: Vec<ReportFilter>,
}

/// Guiding during the session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportGuiding {
    /// Guide steps seen.
    pub steps: u64,
    /// RMS of the RA error before correction.
    pub rms_ra: Option<f64>,
    /// RMS of the Dec error before correction.
    pub rms_dec: Option<f64>,
    /// Total RMS.
    pub rms_total: Option<f64>,
    /// `arcsec`, or `px` when the pixel scale was unknown.
    pub unit: String,
    /// Times the guide star was lost.
    pub star_lost: u32,
}

/// Autofocus runs.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReportAutofocus {
    /// Runs that finished.
    pub runs: u32,
    /// Runs that failed.
    pub failed: u32,
}

/// Meridian flips.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReportFlips {
    /// Flips started.
    pub started: u32,
    /// Flips that finished.
    pub finished: u32,
    /// Flips that failed.
    pub failed: u32,
}

/// Faults during the session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReportSafety {
    /// Times the safety monitor turned unsafe.
    pub unsafe_events: u32,
    /// Devices lost.
    pub devices_lost: u32,
    /// Frames that could not be written.
    pub save_failures: u32,
    /// Failed jobs.
    pub job_failures: u32,
}

/// A noteworthy moment of the session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportEvent {
    /// When.
    pub at: Timestamp,
    /// Rule id or `autofocus`, `flip`.
    pub kind: String,
    /// What happened.
    pub text: String,
}

impl ReportEvent {
    /// The part of the text that a translated name of the event does not say already: the cause
    /// of a failure or the device, empty when there is none.
    #[must_use]
    pub fn detail(&self) -> &str {
        let text = self.text.as_str();
        let after = |start: &str| text.strip_prefix(start).unwrap_or(text);
        match self.kind.as_str() {
            "interrupted" | "safetyUnsafe" | "domeReopened" => "",
            "recenterFailed" => after("Centering after the meridian flip failed: "),
            "diskLow" => after("Little free space for pictures: "),
            "autofocus" => after("Autofocus failed: "),
            "flip" if text == "Meridian flip finished" => "",
            "flip" => after("Meridian flip failed: "),
            "guidingLost" => after("Guide star lost: "),
            "deviceLost" => text.strip_suffix(" lost").unwrap_or(text),
            "imageSaveFailed" => after("A frame could not be saved: "),
            _ => text,
        }
    }

    /// A meridian flip that went well.
    #[must_use]
    pub fn flipped(&self) -> bool {
        self.kind == "flip" && self.detail().is_empty()
    }
}

/// The report of one session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionReport {
    /// Report id.
    pub id: Uuid,
    /// First event of the session.
    pub opened_at: Timestamp,
    /// When the session was closed.
    pub closed_at: Timestamp,
    /// Why it was closed.
    pub close_reason: ReportCloseReason,
    /// Sequence runs started during the session.
    pub sequence_runs: u32,
    /// Error of the last failed node when the sequence failed.
    pub sequence_error: Option<String>,
    /// Totals.
    pub totals: ReportTotals,
    /// Light frames per target and filter.
    pub targets: Vec<ReportTarget>,
    /// Guiding.
    pub guiding: ReportGuiding,
    /// Autofocus.
    pub autofocus: ReportAutofocus,
    /// Meridian flips.
    pub flips: ReportFlips,
    /// Faults.
    pub safety: ReportSafety,
    /// Noteworthy moments, at most 200.
    pub timeline: Vec<ReportEvent>,
    /// The last saved image, if any.
    pub last_image_id: Option<Uuid>,
    /// The course of the night, frames and details per target. Reports written before 0.2.56 have
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Box<crate::NightDetails>>,
}

/// One line of the report list and the payload of `report.created`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportSummary {
    /// Report id.
    pub id: Uuid,
    /// First event of the session.
    pub opened_at: Timestamp,
    /// When the session was closed.
    pub closed_at: Timestamp,
    /// Why it was closed.
    pub close_reason: ReportCloseReason,
    /// Saved images.
    pub images: u32,
    /// Light exposure time, seconds.
    pub exposure_s: f64,
    /// Target names.
    pub targets: Vec<String>,
}

/// Body of `GET /notifications/reports`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ReportPage {
    /// Reports of this page, newest first.
    pub items: Vec<ReportSummary>,
    /// Opaque cursor of the next page, `null` at the end.
    pub next_cursor: Option<String>,
}

/// Body of `POST /notifications/reports/{id}/send`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ReportSendRequest {
    /// Channels to send to (default: every enabled channel).
    pub channel_ids: Option<Vec<Uuid>>,
}

/// A channel that did not accept the message of a job.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationJobFailure {
    /// Channel.
    pub channel_id: Uuid,
    /// What went wrong (never contains a secret).
    pub error: String,
    /// `timeout`, `connect`, `rejected`, `rateLimited`, `unavailable` or `invalid`.
    pub error_class: String,
}

/// Result of the jobs `notifications.test` and `notifications.send-report`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NotificationJobResult {
    /// Channels that accepted the message.
    pub delivered: Vec<Uuid>,
    /// Channels that did not. A job fails only when nobody accepted the message.
    pub failed: Vec<NotificationJobFailure>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_tell_their_cause_without_their_name() {
        let detail = |kind: &str, text: &str| {
            let event = ReportEvent {
                at: Timestamp(jiff::Timestamp::UNIX_EPOCH),
                kind: kind.into(),
                text: text.into(),
            };
            (event.detail().to_owned(), event.flipped())
        };
        assert_eq!(
            detail("autofocus", "Autofocus failed: no minimum"),
            ("no minimum".into(), false)
        );
        assert_eq!(
            detail("flip", "Meridian flip finished"),
            (String::new(), true)
        );
        assert_eq!(
            detail("flip", "Meridian flip failed: no solution"),
            ("no solution".into(), false)
        );
        assert_eq!(
            detail("deviceLost", "camera zwo:1 lost"),
            ("camera zwo:1".into(), false)
        );
        assert_eq!(
            detail("jobFailed", "Job x failed: y"),
            ("Job x failed: y".into(), false)
        );
    }

    #[test]
    fn rule_names_match_serde() {
        for rule in NotificationRule::ALL {
            assert_eq!(
                serde_json::to_value(rule).unwrap(),
                serde_json::json!(rule.as_str())
            );
        }
    }

    #[test]
    fn secret_input_accepts_value_and_placeholder() {
        let value: NotificationSecretInput = serde_json::from_str("\"abc\"").unwrap();
        assert_eq!(value, NotificationSecretInput::Value("abc".into()));
        let keep: NotificationSecretInput = serde_json::from_str("{\"set\":true}").unwrap();
        assert_eq!(
            keep,
            NotificationSecretInput::Placeholder(NotificationSecret { set: true })
        );
    }

    #[test]
    fn settings_are_tagged_by_kind() {
        let input: ChannelSettingsInput =
            serde_json::from_str(r#"{"kind":"ntfy","topic":"t"}"#).unwrap();
        assert!(matches!(
            input,
            ChannelSettingsInput::Ntfy { server: None, .. }
        ));
    }
}
