// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Saved observing targets in a profile.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::validate::{Violation, push};

/// A profile's favorite observing target, with J2000 coordinates.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TargetFavorite {
    /// Stable target identifier.
    pub id: Uuid,
    /// User-visible target name.
    pub name: String,
    /// J2000 right ascension in degrees.
    pub ra_deg: f64,
    /// J2000 declination in degrees.
    pub dec_deg: f64,
    /// Desired framing rotation in degrees.
    pub rotation_deg: Option<f64>,
    /// Optional observing notes.
    pub notes: Option<String>,
    /// Optional linked catalogue object.
    pub catalog_object_id: Option<String>,
}

pub(super) fn validate_all(targets: &[TargetFavorite], errors: &mut Vec<Violation>) {
    let mut ids = HashSet::new();
    for (index, target) in targets.iter().enumerate() {
        let base = format!("/targetFavorites/{index}");
        if !ids.insert(target.id) {
            push(
                errors,
                &format!("{base}/id"),
                "duplicate favorite target identifier".into(),
            );
        }
        if target.name.trim().is_empty() {
            push(errors, &format!("{base}/name"), "must be nonempty".into());
        }
        if target.name.chars().count() > 200 {
            push(
                errors,
                &format!("{base}/name"),
                "must be at most 200 characters".into(),
            );
        }
        if target
            .notes
            .as_ref()
            .is_some_and(|notes| notes.len() > 20_000)
        {
            push(
                errors,
                &format!("{base}/notes"),
                "must be at most 20000 bytes".into(),
            );
        }
        if target
            .catalog_object_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty() || id.len() > 200)
        {
            push(
                errors,
                &format!("{base}/catalogObjectId"),
                "must be 1 to 200 characters".into(),
            );
        }
        if !(0.0..360.0).contains(&target.ra_deg) {
            push(
                errors,
                &format!("{base}/raDeg"),
                "must be in [0, 360) degrees".into(),
            );
        }
        if !(-90.0..=90.0).contains(&target.dec_deg) {
            push(
                errors,
                &format!("{base}/decDeg"),
                "must be in [-90, 90] degrees".into(),
            );
        }
        if target
            .rotation_deg
            .is_some_and(|rotation| !rotation.is_finite())
        {
            push(
                errors,
                &format!("{base}/rotationDeg"),
                "must be finite".into(),
            );
        }
    }
}
