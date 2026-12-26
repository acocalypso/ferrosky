// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-night cache of target windows.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use jiff::Timestamp;
use uuid::Uuid;

use super::{NightContext, SiteModel, SkyError, TargetWindows, target_windows};
use crate::model::{Project, SchedTarget};

/// Largest number of cached targets; the cache is cleared when it is reached.
const CAPACITY: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Key {
    target: Uuid,
    coordinates: [u64; 2],
    night_start: Timestamp,
    site: u64,
    constraints: u64,
}

/// Windows per (target id, coordinates, night start, site, constraints). A new night clears the
/// cache; an edit of the coordinates, site or constraints misses and recomputes.
#[derive(Debug, Default)]
pub struct WindowCache {
    night_start: Option<Timestamp>,
    entries: HashMap<Key, Arc<TargetWindows>>,
}

/// Hash of everything in the project and target that changes the windows (not the wanted
/// counts or camera settings, so progress and exposure edits keep the entry).
fn constraints_hash(project: &Project, target: &SchedTarget) -> u64 {
    let mut hasher = DefaultHasher::new();
    let c = &project.constraints;
    c.min_altitude_deg.to_bits().hash(&mut hasher);
    c.max_altitude_deg.map(f64::to_bits).hash(&mut hasher);
    c.use_horizon.hash(&mut hasher);
    c.horizon_offset_deg.to_bits().hash(&mut hasher);
    c.hour_angle_h
        .map(|[a, b]| [a.to_bits(), b.to_bits()])
        .hash(&mut hasher);
    c.meridian.hash(&mut hasher);
    c.start_date.hash(&mut hasher);
    c.end_date.hash(&mut hasher);
    project.minimum_time_minutes.hash(&mut hasher);
    for goal in &target.goals {
        goal.id.hash(&mut hasher);
        goal.enabled.hash(&mut hasher);
        goal.twilight.hash(&mut hasher);
        let moon = &goal.moon;
        moon.enabled.hash(&mut hasher);
        moon.must_be_down.hash(&mut hasher);
        moon.separation_deg.to_bits().hash(&mut hasher);
        moon.width_days.to_bits().hash(&mut hasher);
        moon.relax
            .map(|r| {
                [
                    r.scale.to_bits(),
                    r.min_alt_deg.to_bits(),
                    r.max_alt_deg.to_bits(),
                ]
            })
            .hash(&mut hasher);
    }
    hasher.finish()
}

impl WindowCache {
    /// An empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of cached targets.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The cached windows of a target, computed on a miss.
    ///
    /// # Errors
    ///
    /// Returns the error of [`target_windows`].
    pub fn get_or_compute(
        &mut self,
        ctx: &NightContext,
        site: &SiteModel,
        project: &Project,
        target: &SchedTarget,
    ) -> Result<Arc<TargetWindows>, SkyError> {
        if self.night_start != Some(ctx.night.start) || self.entries.len() >= CAPACITY {
            self.entries.clear();
            self.night_start = Some(ctx.night.start);
        }
        let key = Key {
            target: target.id,
            coordinates: [
                target.coordinates.ra_deg.to_bits(),
                target.coordinates.dec_deg.to_bits(),
            ],
            night_start: ctx.night.start,
            site: site.key(),
            constraints: constraints_hash(project, target),
        };
        if let Some(hit) = self.entries.get(&key) {
            return Ok(Arc::clone(hit));
        }
        let windows = Arc::new(target_windows(ctx, site, project, target)?);
        self.entries.insert(key, Arc::clone(&windows));
        Ok(windows)
    }
}
