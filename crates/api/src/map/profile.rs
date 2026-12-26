// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile mapping.

use ferrosky_app::CoreHandle;
use ferrosky_profile::{Profile, ProfileError, ProfileSummary as DomainSummary};
use ferrosky_proto::{
    AnyJson, ProblemCode, ProfileDto, ProfileSummary, Timestamp, ValidationErrorItem,
};
use uuid::Uuid;

use crate::problem::ApiProblem;

/// Wire summary.
#[must_use]
pub fn summary(s: &DomainSummary) -> ProfileSummary {
    ProfileSummary {
        id: s.id,
        name: s.name.clone(),
        description: s.description.clone(),
        active: s.active,
        created_at: Timestamp(s.created_at),
        last_used_at: Some(Timestamp(s.last_used_at)),
    }
}

/// The settings document as JSON, plugin sections included, with every secret replaced by its
/// `{"set": bool}` status.
#[must_use]
pub fn settings_json(core: &CoreHandle, p: &Profile) -> serde_json::Value {
    core.settings_document(p)
}

/// Wire profile with settings; `active_id` marks the active profile.
#[must_use]
pub fn profile(core: &CoreHandle, p: &Profile, active_id: Uuid) -> ProfileDto {
    ProfileDto {
        id: p.id,
        name: p.name.clone(),
        description: p.description.clone(),
        active: p.id == active_id,
        created_at: Timestamp(p.created_at),
        last_used_at: Some(Timestamp(p.last_used_at)),
        site_configured: p.settings.site.is_configured(),
        settings: AnyJson(settings_json(core, p)),
    }
}

/// Problem for a store error. `NotFound` is a `404 not-found` (use
/// [`ApiProblem::validation_one`] yourself when the missing id came from a request body).
#[must_use]
pub fn problem(e: &ProfileError) -> ApiProblem {
    match e {
        ProfileError::NotFound => ApiProblem::new(ProblemCode::NotFound, "no such profile")
            .with_reason("profile-not-found", &[]),
        ProfileError::Active => ApiProblem::new(
            ProblemCode::InvalidState,
            "the active profile cannot be deleted",
        )
        .with_reason("profile-active-delete", &[]),
        ProfileError::Validation(v) => ApiProblem::validation(
            v.iter()
                .map(|v| ValidationErrorItem {
                    pointer: v.pointer.clone(),
                    message: v.message.clone(),
                })
                .collect(),
        ),
        ProfileError::PreconditionFailed => ApiProblem::new(
            ProblemCode::PreconditionFailed,
            "If-Match does not match the current ETag",
        )
        .with_reason("etag-mismatch", &[]),
        ProfileError::Io(_) | ProfileError::Parse(_) => {
            tracing::error!(error = %e, "profile store failure");
            ApiProblem::new(ProblemCode::Internal, "internal error")
        }
    }
}
