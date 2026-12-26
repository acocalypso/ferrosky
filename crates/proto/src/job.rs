// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Jobs.

use crate::{Problem, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Job lifecycle state.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum JobState {
    /// Waiting for resources.
    Queued,
    /// Running.
    Running,
    /// Finished successfully.
    Succeeded,
    /// Finished with an error.
    Failed,
    /// Cancelled.
    Cancelled,
}

impl JobState {
    /// True for `succeeded`, `failed` and `cancelled`.
    #[must_use]
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// Job progress.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    /// 0..1 or `null` when unknown.
    pub fraction: Option<f64>,
    /// Human readable phase.
    pub message: Option<String>,
    /// Kind-specific live details, e.g. `FlatRunStatus` for `flats.run`; `null` otherwise.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub detail: Option<serde_json::Value>,
}

/// A long-running operation.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    /// Job id (`UUIDv7`).
    pub id: Uuid,
    /// Kind, e.g. `camera.capture`.
    pub kind: String,
    /// State.
    pub state: JobState,
    /// Progress.
    pub progress: JobProgress,
    /// Claimed device resources.
    pub resources: Vec<String>,
    /// Creation time.
    pub created_at: Timestamp,
    /// Start time.
    pub started_at: Option<Timestamp>,
    /// Finish time.
    pub finished_at: Option<Timestamp>,
    /// Kind-specific result.
    #[schema(value_type = Option<Object>)]
    pub result: Option<serde_json::Value>,
    /// Failure.
    pub error: Option<Problem>,
}

/// Query of `GET /jobs`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobListQuery {
    /// Filter by state.
    pub state: Option<JobState>,
    /// Filter by kind.
    pub kind: Option<String>,
    /// Page size.
    pub limit: Option<u32>,
    /// Cursor.
    pub cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_roundtrip_keeps_nulls() {
        let j = Job {
            id: Uuid::nil(),
            kind: "camera.capture".into(),
            state: JobState::Running,
            progress: JobProgress::default(),
            resources: vec!["camera".into()],
            created_at: Timestamp::now(),
            started_at: None,
            finished_at: None,
            result: None,
            error: None,
        };
        let v = serde_json::to_value(&j).unwrap();
        for k in ["startedAt", "finishedAt", "result", "error"] {
            assert!(v.get(k).is_some_and(serde_json::Value::is_null), "{k}");
        }
        assert!(v["progress"]["fraction"].is_null());
        let back: Job = serde_json::from_value(v).unwrap();
        assert_eq!(back.state, JobState::Running);
        assert!(!JobState::Queued.is_terminal() && JobState::Failed.is_terminal());
    }
}
