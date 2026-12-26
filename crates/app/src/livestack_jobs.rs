// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Jobs of the live-stack service: `livestack.save` and `livestack.master`.

use super::{CoreHandle, Preemption, failed};
use crate::jobs::{JobError, JobOutcome, JobSnapshot};
use crate::livestack::LivestackError;
use ferrosky_core::error::ErrorKind;
use ferrosky_proto::LivestackMasterKind;
use uuid::Uuid;

/// Why a live-stack job could not be started.
#[derive(Debug, thiserror::Error)]
pub enum LivestackJobError {
    /// The session does not exist or holds no stack.
    #[error(transparent)]
    Livestack(#[from] LivestackError),
    /// The job manager refused the job.
    #[error(transparent)]
    Job(#[from] JobError),
}

fn outcome(error: &LivestackError) -> JobOutcome {
    let kind = match error {
        LivestackError::NotFound(_) | LivestackError::ImageNotFound(_) => ErrorKind::NotFound,
        LivestackError::Invalid(_) | LivestackError::Mismatch(_) => ErrorKind::InvalidArgument,
        LivestackError::NoStack(_)
        | LivestackError::State(_)
        | LivestackError::MemoryBudget { .. } => ErrorKind::Conflict,
        LivestackError::Io(_) => ErrorKind::Io,
    };
    failed(kind, error.to_string()).with_reason(error.reason(), Vec::<(String, String)>::new())
}

impl CoreHandle {
    /// Write a session's stack as FITS and register the images. Job `livestack.save`; the
    /// result is a `LivestackSaved`.
    ///
    /// # Errors
    /// [`LivestackJobError::Livestack`] for an unknown session or one without a stack (checked
    /// before the job starts) and [`LivestackJobError::Job`] when the job manager refuses.
    pub fn livestack_save_job(
        &self,
        id: Uuid,
        name: Option<String>,
    ) -> Result<JobSnapshot, LivestackJobError> {
        self.livestack().stack_info_light(id)?;
        Ok(self.run_job(
            "livestack.save",
            Vec::new(),
            Preemption::Never,
            move |core, ctx| async move {
                ctx.progress(Some(0.1), Some("writing the stack"));
                let service = core.livestack().clone();
                let saved = tokio::task::spawn_blocking(move || service.save(id, name.as_deref()))
                    .await
                    .map_err(|e| failed(ErrorKind::Internal, e.to_string()))?;
                match saved {
                    Ok(saved) => Ok(serde_json::to_value(saved).unwrap_or_default()),
                    Err(error) => Err(outcome(&error)),
                }
            },
        )?)
    }

    /// Average saved images into a master of a session. Job `livestack.master`; the result is
    /// a `LivestackMasterInfo`.
    ///
    /// # Errors
    /// [`LivestackJobError::Livestack`] for an unknown session and
    /// [`LivestackJobError::Job`] when the job manager refuses.
    pub fn livestack_master_job(
        &self,
        id: Uuid,
        kind: LivestackMasterKind,
        images: Vec<Uuid>,
    ) -> Result<JobSnapshot, LivestackJobError> {
        self.livestack().get(id)?;
        Ok(self.run_job(
            "livestack.master",
            Vec::new(),
            Preemption::Never,
            move |core, ctx| async move {
                ctx.progress(Some(0.1), Some("reading the calibration frames"));
                let service = core.livestack().clone();
                let built =
                    tokio::task::spawn_blocking(move || service.set_master(id, kind, &images))
                        .await
                        .map_err(|e| failed(ErrorKind::Internal, e.to_string()))?;
                match built {
                    Ok(info) => Ok(serde_json::to_value(info).unwrap_or_default()),
                    Err(error) => Err(outcome(&error)),
                }
            },
        )?)
    }
}
