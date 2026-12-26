// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded in-memory store of step previews for the current and the previous autofocus run.

use bytes::Bytes;
use ferrosky_autofocus::{
    preview::{MAX_JPEG_BYTES, RenderedPreview},
    run::{StepPreviewInfo, StepStar},
};
use std::{collections::VecDeque, sync::Mutex};
use uuid::Uuid;

/// Runs whose previews are kept: the current one and the one before it.
const RUNS: usize = 2;
/// Steps kept per run.
const STEPS_PER_RUN: usize = 64;

/// One retained preview and its stars.
#[derive(Clone, Debug)]
pub struct StepPreview {
    /// Encoded JPEG, at most 64 KiB.
    pub jpeg: Bytes,
    /// Geometry of the preview.
    pub info: StepPreviewInfo,
    /// Detected stars in preview coordinates.
    pub stars: Vec<StepStar>,
}

struct RunPreviews {
    run: Uuid,
    steps: Vec<(u16, StepPreview)>,
}

/// Previews of the last two autofocus runs. Nothing is written to disk.
#[derive(Default)]
pub struct StepPreviews {
    runs: Mutex<VecDeque<RunPreviews>>,
}

impl StepPreviews {
    /// Register a new run and drop the oldest one when more than two are kept.
    pub fn begin(&self, run: Uuid) {
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.push_back(RunPreviews {
            run,
            steps: Vec::new(),
        });
        while runs.len() > RUNS {
            runs.pop_front();
        }
    }

    /// Keep a rendered preview of a step. Ignored for an unknown or full run.
    pub fn insert(&self, run: Uuid, index: u16, rendered: RenderedPreview) {
        if rendered.jpeg.len() > MAX_JPEG_BYTES {
            return;
        }
        let mut runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = runs.iter_mut().find(|entry| entry.run == run)
            && entry.steps.len() < STEPS_PER_RUN
            && entry.steps.iter().all(|(step, _)| *step != index)
        {
            entry.steps.push((
                index,
                StepPreview {
                    jpeg: Bytes::from(rendered.jpeg),
                    info: rendered.info,
                    stars: rendered.stars,
                },
            ));
        }
    }

    /// The preview of one step, while the run is still kept.
    #[must_use]
    pub fn get(&self, run: Uuid, index: u16) -> Option<StepPreview> {
        let runs = self
            .runs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        runs.iter()
            .find(|entry| entry.run == run)?
            .steps
            .iter()
            .find(|(step, _)| *step == index)
            .map(|(_, preview)| preview.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered() -> RenderedPreview {
        RenderedPreview {
            jpeg: vec![1, 2, 3],
            info: StepPreviewInfo {
                width: 8,
                height: 8,
                scale: 1.0,
            },
            stars: Vec::new(),
        }
    }

    #[test]
    fn keeps_two_runs_and_bounds_steps() {
        let store = StepPreviews::default();
        let runs: Vec<Uuid> = (0..3).map(|_| Uuid::now_v7()).collect();
        for run in &runs {
            store.begin(*run);
            for index in 0..70 {
                store.insert(*run, index, rendered());
            }
        }
        assert!(store.get(runs[0], 0).is_none());
        assert!(store.get(runs[1], 63).is_some());
        assert!(store.get(runs[1], 64).is_none());
        assert!(store.get(runs[2], 0).is_some());
        let mut oversized = rendered();
        oversized.jpeg = vec![0; MAX_JPEG_BYTES + 1];
        store.insert(runs[2], 100, oversized);
        assert!(store.get(runs[2], 100).is_none());
    }
}
