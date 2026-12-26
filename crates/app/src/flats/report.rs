// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Live run status: the job's `progress.detail`, its result, and `flats.frame` events.

use ferrosky_proto::{FlatEntryStatus, FlatItemState, FlatRunPhase, FlatRunStatus};
use parking_lot::Mutex;

use crate::jobs::JobCtx;

/// Shared status of one run; every change is published as job progress.
pub(super) struct Reporter {
    pub ctx: JobCtx,
    status: Mutex<FlatRunStatus>,
    total_frames: u32,
}

impl Reporter {
    pub(super) fn new(ctx: JobCtx, entries: Vec<FlatEntryStatus>) -> Self {
        let total_frames = entries
            .iter()
            .map(|entry| entry.count.saturating_add(entry.dark_count))
            .fold(0u32, u32::saturating_add);
        Self {
            ctx,
            status: Mutex::new(FlatRunStatus {
                phase: FlatRunPhase::Preparing,
                entry_index: None,
                prompt_id: None,
                entries,
                warnings: Vec::new(),
            }),
            total_frames,
        }
    }

    /// Change the status and publish it.
    pub(super) fn update(&self, change: impl FnOnce(&mut FlatRunStatus)) {
        let mut status = self.status.lock();
        change(&mut status);
        let done = status
            .entries
            .iter()
            .map(|entry| entry.frames_done.saturating_add(entry.dark_frames_done))
            .fold(0u32, u32::saturating_add);
        let fraction = if self.total_frames == 0 {
            None
        } else {
            Some(f64::from(done) / f64::from(self.total_frames))
        };
        let message = message(&status);
        let detail = serde_json::to_value(&*status).unwrap_or(serde_json::Value::Null);
        drop(status);
        self.ctx.progress_detail(fraction, Some(&message), detail);
    }

    /// Change one entry.
    pub(super) fn entry(&self, index: usize, change: impl FnOnce(&mut FlatEntryStatus)) {
        self.update(|status| {
            if let Some(entry) = status.entries.get_mut(index) {
                change(entry);
            }
        });
    }

    /// Enter a phase for an entry.
    pub(super) fn phase(&self, phase: FlatRunPhase, index: Option<usize>) {
        self.update(|status| {
            status.phase = phase;
            status.entry_index = index.and_then(|index| u32::try_from(index).ok());
        });
    }

    /// Record a warning that does not fail the run.
    pub(super) fn warn(&self, warning: String) {
        self.update(|status| status.warnings.push(warning));
    }

    /// Copy of the current status.
    pub(super) fn snapshot(&self) -> FlatRunStatus {
        self.status.lock().clone()
    }

    /// Mark every unfinished item with `state`.
    pub(super) fn close_open_items(&self, state: FlatItemState) {
        self.update(|status| {
            for entry in &mut status.entries {
                if !entry.state.is_terminal() {
                    entry.state = state;
                }
                if entry.dark_state.is_some_and(|dark| !dark.is_terminal()) {
                    entry.dark_state = Some(state);
                }
            }
        });
    }
}

fn message(status: &FlatRunStatus) -> String {
    let entry = status
        .entry_index
        .and_then(|index| Some((index, status.entries.get(usize::try_from(index).ok()?)?)));
    let label = entry.map(|(index, entry)| {
        format!(
            "entry {}/{}{}",
            index + 1,
            status.entries.len(),
            entry
                .filter
                .as_deref()
                .map_or_else(String::new, |filter| format!(" ({filter})"))
        )
    });
    let level = entry
        .and_then(|(_, entry)| entry.level)
        .map_or_else(String::new, |level| {
            format!(", flat level {:.1}%", level * 100.0)
        });
    let phase = match status.phase {
        FlatRunPhase::Preparing => "preparing flats",
        FlatRunPhase::Setup => "preparing the optical path",
        FlatRunPhase::AwaitingCover => "waiting for cover confirmation",
        FlatRunPhase::Calibrating => "searching the flat exposure",
        FlatRunPhase::Acquiring => "acquiring flats",
        FlatRunPhase::DarkFlats => "acquiring dark flats",
        FlatRunPhase::Cleanup => "restoring the flat device",
        FlatRunPhase::Finished => "flats finished",
    };
    match label {
        Some(label) => format!("{phase}: {label}{level}"),
        None => phase.to_owned(),
    }
}
