// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Continue a sequence after a restart of the daemon (`/sequencer/resume`, API.md section 9.5).

use crate::{Problem, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// The run that can be continued, if there is one.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SequenceResume {
    /// A run that a crash or stop of the daemon interrupted. Nothing moves until a client
    /// continues it.
    pub offer: Option<SequenceResumeOffer>,
}

/// An interrupted run.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SequenceResumeOffer {
    /// When the run started.
    pub started_at: Timestamp,
    /// When its progress was last stored, shortly before the interruption.
    pub saved_at: Timestamp,
    /// The run belongs to an earlier night (local noon at the site has passed since).
    pub earlier_night: bool,
    /// Completed items, without containers. A loop counts its current iteration.
    pub done: u32,
    /// Enabled items, without containers.
    pub total: u32,
    /// The item that starts again.
    pub next: Option<SequenceResumeItem>,
    /// Name of the target of this item.
    pub target_name: Option<String>,
    /// Continuing slews to the target and centers it before the item starts.
    pub moves_mount: bool,
    /// The sequence switches equipment profiles, so continuing needs the admin scope.
    pub needs_admin: bool,
    /// The job that continues the run right now: it connects the equipment and returns to the
    /// target. `POST /sequencer/stop` cancels it.
    pub job_id: Option<Uuid>,
    /// Why the last attempt to continue failed.
    pub error: Option<Problem>,
}

/// The item a continued run starts with.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SequenceResumeItem {
    /// Node ID in the sequence.
    pub id: Uuid,
    /// Item type, such as `imaging.takeExposure`.
    pub kind: String,
    /// Completed repetitions, for example frames of an exposure item.
    pub completed: u32,
    /// Repetitions in total, when the item has a fixed count.
    pub count: Option<u32>,
}
