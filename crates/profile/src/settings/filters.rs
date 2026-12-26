// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Filter list entries.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::validate::{Violation, push};

/// One filter of the wheel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct FilterSettings {
    /// Stable filter id.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Wheel slot (0-based).
    pub slot: u16,
    /// Focuser offset relative to the reference filter, in steps.
    pub focus_offset_steps: i32,
    /// Optional capture overrides for autofocus with this filter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub autofocus: Option<ferrosky_autofocus::run::ExposureSettings>,
}

pub(crate) fn validate_all(filters: &[FilterSettings], p: &str, out: &mut Vec<Violation>) {
    for (i, f) in filters.iter().enumerate() {
        if f.name.trim().is_empty() {
            push(out, &format!("{p}/{i}/name"), "must not be empty".into());
        }
        if f.id.is_nil() {
            push(out, &format!("{p}/{i}/id"), "must be a non-nil UUID".into());
        }
        if filters[..i].iter().any(|g| g.slot == f.slot) {
            push(out, &format!("{p}/{i}/slot"), "duplicate slot".into());
        }
        if !f.id.is_nil() && filters[..i].iter().any(|g| g.id == f.id) {
            push(out, &format!("{p}/{i}/id"), "duplicate id".into());
        }
        if let Some(exposure) = &f.autofocus {
            if exposure
                .exposure_s
                .is_some_and(|seconds| !(0.0..=86_400.0).contains(&seconds))
            {
                push(
                    out,
                    &format!("{p}/{i}/autofocus/exposureS"),
                    "must be between 0 and 86400".into(),
                );
            }
            if exposure
                .binning
                .is_some_and(|binning| binning == 0 || u8::try_from(binning).is_err())
            {
                push(
                    out,
                    &format!("{p}/{i}/autofocus/binning"),
                    "must be between 1 and 255".into(),
                );
            }
        }
    }
}
