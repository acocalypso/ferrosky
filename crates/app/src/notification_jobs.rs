// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Jobs of the notification service: `notifications.test` and `notifications.send-report`.

use super::{CoreHandle, Preemption, failed};
use crate::jobs::{JobError, JobOutcome, JobSnapshot};
use crate::notifications::NotificationError;
use ferrosky_core::error::ErrorKind;
use ferrosky_notify::NotifyError;
use serde_json::json;
use uuid::Uuid;

/// Why a notification job could not be started.
#[derive(Debug, thiserror::Error)]
pub enum NotificationJobError {
    /// The channel or report does not exist.
    #[error(transparent)]
    Notification(#[from] NotificationError),
    /// The job manager refused the job.
    #[error(transparent)]
    Job(#[from] JobError),
}

/// The failed outcome for a delivery error: the reason `notification-delivery-failed` with the
/// channel name and the (secret-free) cause.
fn delivery_failed(channel: &str, source: &NotifyError) -> JobOutcome {
    let kind = match source {
        NotifyError::Timeout => ErrorKind::Timeout,
        NotifyError::Invalid(_) => ErrorKind::InvalidArgument,
        _ => ErrorKind::Driver,
    };
    failed(kind, format!("delivery to {channel} failed: {source}")).with_reason(
        "notification-delivery-failed",
        [
            ("channel".to_owned(), channel.to_owned()),
            ("detail".to_owned(), source.to_string()),
        ],
    )
}

fn outcome(error: NotificationError) -> JobOutcome {
    match error {
        NotificationError::Delivery { channel, source } => delivery_failed(&channel, &source),
        NotificationError::NotFound(id) => failed(ErrorKind::NotFound, error_text(id, "channel"))
            .with_reason(
                "notification-channel-not-found",
                [("id".to_owned(), id.to_string())],
            ),
        NotificationError::ReportNotFound(id) => {
            failed(ErrorKind::NotFound, error_text(id, "report")).with_reason(
                "notification-report-not-found",
                [("id".to_owned(), id.to_string())],
            )
        }
        other => failed(ErrorKind::Internal, other.to_string()),
    }
}

fn error_text(id: Uuid, what: &str) -> String {
    format!("{what} {id} not found")
}

impl CoreHandle {
    /// Send a test message to one channel. Job `notifications.test`; result
    /// `{delivered: [id], failed: []}`. A refusal fails the job with the reason
    /// `notification-delivery-failed`.
    ///
    /// # Errors
    /// [`NotificationJobError::Notification`] for an unknown channel (checked before the job
    /// starts) and [`NotificationJobError::Job`] when the job manager refuses.
    pub fn notification_test_job(&self, id: Uuid) -> Result<JobSnapshot, NotificationJobError> {
        self.notifications().channel(id)?;
        Ok(self.run_job(
            "notifications.test",
            Vec::new(),
            Preemption::Never,
            move |core, _ctx| async move {
                match core.notifications().test_channel(id).await {
                    Ok(()) => Ok(json!({"delivered": [id], "failed": []})),
                    Err(error) => Err(outcome(error)),
                }
            },
        )?)
    }

    /// Send a stored report to the given channels (default: every enabled channel). Job
    /// `notifications.send-report`; fails with `notification-delivery-failed` only when no
    /// channel accepted the message.
    ///
    /// # Errors
    /// [`NotificationJobError::Notification`] for an unknown report or channel and
    /// [`NotificationJobError::Job`] when the job manager refuses.
    pub fn notification_send_report_job(
        &self,
        report: Uuid,
        channels: Option<Vec<Uuid>>,
    ) -> Result<JobSnapshot, NotificationJobError> {
        self.notifications().report(report)?;
        for id in channels.iter().flatten() {
            self.notifications().channel(*id)?;
        }
        Ok(self.run_job(
            "notifications.send-report",
            Vec::new(),
            Preemption::Never,
            move |core, _ctx| async move {
                match core
                    .notifications()
                    .send_report(report, channels.as_deref())
                    .await
                {
                    Ok(result) => Ok(serde_json::to_value(result).unwrap_or_default()),
                    Err(error) => Err(outcome(error)),
                }
            },
        )?)
    }
}
