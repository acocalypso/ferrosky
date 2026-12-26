// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Domain-to-wire mapping.
pub mod aux_devices;
pub mod devices;
pub mod images;
pub mod profile;

use crate::problem::{ApiProblem, from_kind};
use ferrosky_app::jobs::{JobError, JobOutcome, JobSnapshot, JobStateKind};
use ferrosky_app::logging::LogRecord;
use ferrosky_app::prompt::{Prompt, PromptKind};
use ferrosky_proto::{
    AnyJson, InstanceInfo, Job, JobProgress, JobState, LogEntryDto, LogLevelDto, Problem,
    ProblemCode, PromptDto, PromptState, Timestamp,
};

/// Identity of the local daemon, shared by HTTP and WebSocket responses.
#[must_use]
pub fn instance_dto(core: &ferrosky_app::CoreHandle) -> InstanceInfo {
    let instance = core.instance();
    InstanceInfo {
        name: instance.name.clone(),
        id: instance.id,
        port: instance.port,
        role: core.role(),
    }
}

/// Problem of a failed job outcome: the `ErrorKind` mapping plus the job's `extra` members, with
/// the reason id and arguments carried over to `reason` / `reasonArgs`.
#[must_use]
pub fn failed_problem(
    kind: ferrosky_core::error::ErrorKind,
    message: &str,
    extra: &serde_json::Map<String, serde_json::Value>,
) -> Problem {
    let mut p = from_kind(kind, message).0;
    for (k, v) in extra {
        match (k.as_str(), v) {
            (ferrosky_app::jobs::REASON_KEY, serde_json::Value::String(id)) => {
                p.reason = Some(id.clone());
            }
            (ferrosky_app::jobs::REASON_ARGS_KEY, serde_json::Value::Object(args)) => {
                p.reason_args = args
                    .iter()
                    .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                    .collect();
            }
            _ => {
                p.extensions.insert(k.clone(), v.clone());
            }
        }
    }
    p
}

/// Wire job of a job snapshot.
#[must_use]
pub fn job_dto(s: &JobSnapshot) -> Job {
    let (result, error) = match &s.outcome {
        Some(JobOutcome::Succeeded(v)) => (Some(v.clone()), None),
        Some(JobOutcome::Failed {
            kind,
            message,
            extra,
        }) => (None, Some(failed_problem(*kind, message, extra))),
        Some(JobOutcome::Cancelled) | None => (None, None),
    };
    Job {
        id: s.id,
        kind: s.kind.to_owned(),
        state: match s.state {
            JobStateKind::Queued => JobState::Queued,
            JobStateKind::Running => JobState::Running,
            JobStateKind::Succeeded => JobState::Succeeded,
            JobStateKind::Failed => JobState::Failed,
            JobStateKind::Cancelled => JobState::Cancelled,
        },
        progress: JobProgress {
            fraction: s.progress.fraction,
            message: s.progress.message.clone(),
            detail: s.progress.detail.clone(),
        },
        resources: s.resources.iter().map(|r| r.0.to_owned()).collect(),
        created_at: Timestamp(s.created_at),
        started_at: s.started_at.map(Timestamp),
        finished_at: s.finished_at.map(Timestamp),
        result,
        error,
    }
}

/// Wire state of a job state filter.
#[must_use]
pub fn job_state_kind(s: JobState) -> JobStateKind {
    match s {
        JobState::Queued => JobStateKind::Queued,
        JobState::Running => JobStateKind::Running,
        JobState::Succeeded => JobStateKind::Succeeded,
        JobState::Failed => JobStateKind::Failed,
        JobState::Cancelled => JobStateKind::Cancelled,
    }
}

impl From<&JobError> for ApiProblem {
    fn from(e: &JobError) -> Self {
        match e {
            JobError::ShuttingDown => Self::new(ProblemCode::InvalidState, e.to_string())
                .with_reason("daemon-shutting-down", &[]),
            JobError::PeerReadOnly {
                leader,
                connect: true,
            } => Self::new(ProblemCode::PeerReadOnly, e.to_string()).with_reason(
                "follower-mount-must-be-read-only",
                &[("leader", leader.clone().unwrap_or_else(|| "-".to_owned()))],
            ),
            JobError::PeerReadOnly {
                leader,
                connect: false,
            } => Self::new(ProblemCode::PeerReadOnly, e.to_string()).with_reason(
                "peer-read-only",
                &[("leader", leader.clone().unwrap_or_else(|| "-".to_owned()))],
            ),
            JobError::ResourceBusy {
                resource,
                blocking_job,
                blocking_kind,
            } => Self::new(ProblemCode::ResourceBusy, e.to_string())
                .with("blockingJobId", blocking_job)
                .with("blockingJobKind", blocking_kind)
                .with("resource", resource.0)
                .with_reason(
                    "resource-busy",
                    &[
                        ("resource", resource.0.to_owned()),
                        ("job", blocking_job.to_string()),
                    ],
                ),
        }
    }
}

impl From<JobError> for ApiProblem {
    fn from(e: JobError) -> Self {
        Self::from(&e)
    }
}

fn prompt_kind_name(k: &PromptKind) -> &'static str {
    match k {
        PromptKind::Confirm | PromptKind::PluginPermissions(_) => "confirm",
        PromptKind::Choice => "choice",
        PromptKind::ManualFilterChange { .. } => "manualFilterChange",
        PromptKind::ManualRotator { .. } => "manualRotator",
        PromptKind::FlatCover => "flatCover",
    }
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// Wire prompt. `state`/`answer` describe how it ended (`Open`/`None` while waiting).
#[must_use]
pub fn prompt_dto(p: &Prompt, state: PromptState, answer: Option<usize>) -> PromptDto {
    PromptDto {
        id: p.id,
        kind: prompt_kind_name(&p.kind).to_owned(),
        title: p.title.clone(),
        message: p.message.clone(),
        options: p.options.clone(),
        default_option: Some(index(p.default_option)),
        expires_at: Some(Timestamp(p.expires_at)),
        state,
        answer: answer.map(index),
        plugin: match &p.kind {
            PromptKind::PluginPermissions(request) => {
                Some(Box::new(crate::routes::plugins::approval_dto(request)))
            }
            _ => None,
        },
        filter: match &p.kind {
            PromptKind::ManualFilterChange { filter } => Some(filter.clone()),
            _ => None,
        },
        rotation: match p.kind {
            PromptKind::ManualRotator {
                target_deg,
                turn_deg,
            } => Some(ferrosky_proto::ManualRotationDto {
                target_deg,
                turn_deg,
            }),
            _ => None,
        },
    }
}

/// Wire log level.
#[must_use]
pub fn log_level_dto(l: tracing::Level) -> LogLevelDto {
    match l {
        tracing::Level::TRACE => LogLevelDto::Trace,
        tracing::Level::DEBUG => LogLevelDto::Debug,
        tracing::Level::INFO => LogLevelDto::Info,
        tracing::Level::WARN => LogLevelDto::Warn,
        tracing::Level::ERROR => LogLevelDto::Error,
    }
}

/// Domain log level of a wire level.
#[must_use]
pub fn log_level(l: LogLevelDto) -> tracing::Level {
    match l {
        LogLevelDto::Trace => tracing::Level::TRACE,
        LogLevelDto::Debug => tracing::Level::DEBUG,
        LogLevelDto::Info => tracing::Level::INFO,
        LogLevelDto::Warn => tracing::Level::WARN,
        LogLevelDto::Error => tracing::Level::ERROR,
    }
}

/// Wire log entry.
#[must_use]
pub fn log_entry_dto(r: &LogRecord) -> LogEntryDto {
    LogEntryDto {
        seq: r.seq,
        at: r.at,
        level: log_level_dto(r.level),
        target: r.target.clone(),
        message: r.message.clone(),
        fields: AnyJson(serde_json::Value::Object(r.fields.clone())),
    }
}
