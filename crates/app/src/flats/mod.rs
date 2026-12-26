// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The flats engine shared by `/flats/runs` and the sequencer's flat instructions.
//!
//! A run is one daemon job that holds the camera, filter wheel, focuser, flat device and mount
//! from setup to light-off, so it continues when the client that started it disconnects.
//!
//! ```text
//! preparing -> for each light entry:  setup [awaitingCover] -> calibrating -> acquiring
//!           -> dark flats (entry darks and trainedDark entries): setup [awaitingCover] -> darkFlats
//!           -> cleanup (light off, cover restored after success) -> finished
//! ```
//!
//! Entries fail independently: a failed entry marks its dark flats skipped and the run goes on
//! unless `stop_on_failure` is set. The job fails when any entry failed and is cancelled on
//! cancellation or when the operator aborts a cover prompt. Each item ends `succeeded`,
//! `failed`, `skipped` or `cancelled`.

mod acquire;
mod dither;
mod optics;
mod report;
#[cfg(test)]
mod tests;
mod training;

use std::{collections::BTreeMap, time::Duration};

use ferrosky_core::error::ErrorKind;
use ferrosky_imaging::CaptureRequest;
use ferrosky_proto::{
    FlatEntryRequest, FlatEntryStatus, FlatItemState, FlatMode, FlatRunPhase, TrainedExposureDto,
};
use serde_json::json;

use crate::{
    CoreHandle,
    jobs::{JobCtx, JobError, JobOutcome, JobSnapshot, JobSpec, ResourceId},
};
use acquire::{Plan, Shot, acquire_fixed, acquire_panel, acquire_sky};
use optics::{Optics, Prepared, Setup};
use report::Reporter;
use training::Calibration;

pub use acquire::{FlatError, require_safe};
pub use optics::COVER_PROMPT_OPTIONS;

/// Job kind of `POST /flats/runs`.
pub const RUN_KIND: &str = "flats.run";
/// Most entries in one run.
pub const MAX_ENTRIES: usize = 64;
/// Most frames of one entry.
pub const MAX_COUNT: u32 = 10_000;
/// Default wait for a cover confirmation.
pub const DEFAULT_COVER_PROMPT_TIMEOUT: Duration = Duration::from_mins(30);
/// Accepted cover prompt timeouts, seconds.
pub const COVER_PROMPT_TIMEOUT_S: std::ops::RangeInclusive<f64> = 10.0..=86_400.0;
/// Longest exposure when the camera reports no limit.
const MAX_EXPOSURE_S: f64 = 86_400.0;

/// Devices a run reserves. Holding the mount and focuser keeps other jobs from slewing (which
/// would move a sky flat field or a panel mounted on the telescope) or refocusing between the
/// measured and the captured frames.
const RESOURCES: [&str; 5] = ["camera", "filterWheel", "focuser", "flatDevice", "mount"];

/// How a run gets a manual cover or panel into place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CoverPolicy {
    /// Never ask (sequencer instructions). Dark flats then need `confirmed`, a motorized or
    /// closed cover, or a mechanical shutter.
    Unattended {
        /// The operator confirmed beforehand that the telescope is covered.
        confirmed: bool,
    },
    /// Ask through a `flatCover` prompt that waits at most `timeout`.
    Prompt {
        /// Prompt timeout.
        timeout: Duration,
    },
}

/// One entry with the capture template the caller validated against the camera.
#[derive(Clone, Debug)]
pub struct PlannedEntry {
    /// Entry parameters.
    pub request: FlatEntryRequest,
    /// Camera, binning, gain, offset, readout mode, filter and save flag. The engine sets
    /// exposure, frame type and job.
    pub capture: CaptureRequest,
}

/// A complete flat run.
#[derive(Clone, Debug)]
pub struct FlatRunPlan {
    /// Entries in acquisition order.
    pub entries: Vec<PlannedEntry>,
    /// Leave a motorized cover closed (`Some(true)`) or open it (`Some(false)`) afterwards;
    /// `None` restores the state at the start.
    pub keep_panel_closed: Option<bool>,
    /// Manual cover handling.
    pub cover: CoverPolicy,
    /// Stop at the first failed entry.
    pub stop_on_failure: bool,
    /// Move a tracking mount a little between sky flats.
    pub dither: bool,
}

/// A rejected entry parameter: JSON pointer below the entry and message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryProblem {
    /// Pointer relative to the entry, e.g. `/minExposureS`.
    pub pointer: &'static str,
    /// What is wrong.
    pub message: String,
}

/// Check one entry's counts and bounds before any device is touched.
///
/// # Errors
/// The first invalid parameter.
pub fn check_entry(entry: &FlatEntryRequest) -> Result<(), EntryProblem> {
    let problem = |pointer, message: &str| {
        Err(EntryProblem {
            pointer,
            message: message.to_owned(),
        })
    };
    if !(1..=MAX_COUNT).contains(&entry.count) {
        return problem(
            "/count",
            &format!("flat count must be between 1 and {MAX_COUNT}"),
        );
    }
    if entry.dark_count > MAX_COUNT {
        return problem(
            "/darkCount",
            &format!("dark flat count must be at most {MAX_COUNT}"),
        );
    }
    if entry.dark_count > 0 && entry.mode.is_dark() {
        return problem(
            "/darkCount",
            "trainedDark entries take their frames from count",
        );
    }
    let fraction = |value: f64| value > 0.0 && value < 1.0;
    if !fraction(entry.target_fraction)
        || !fraction(entry.tolerance_fraction)
        || entry.target_fraction * (1.0 + entry.tolerance_fraction) >= 1.0
    {
        return problem(
            "/targetFraction",
            "flat target and tolerance must select an interval below saturation",
        );
    }
    for (pointer, value) in [
        ("/exposureS", entry.exposure_s),
        ("/minExposureS", entry.min_exposure_s),
        ("/maxExposureS", entry.max_exposure_s),
    ] {
        if let Some(value) = value
            && !(value > 0.0 && value <= MAX_EXPOSURE_S)
        {
            return problem(pointer, "flat exposure bounds must be finite and positive");
        }
    }
    if entry
        .min_exposure_s
        .zip(entry.max_exposure_s)
        .is_some_and(|(lo, hi)| lo > hi)
    {
        return problem("/minExposureS", "flat bounds are reversed");
    }
    if entry
        .min_brightness
        .zip(entry.max_brightness)
        .is_some_and(|(lo, hi)| lo > hi)
    {
        return problem("/minBrightness", "flat bounds are reversed");
    }
    Ok(())
}

impl CoreHandle {
    /// Start a flat run as a daemon job of `kind`.
    ///
    /// # Errors
    /// A needed device resource is held by another job, or the daemon is shutting down.
    pub fn flat_run_job(
        &self,
        kind: &'static str,
        plan: FlatRunPlan,
    ) -> Result<JobSnapshot, JobError> {
        let core = self.clone();
        self.jobs().spawn(
            JobSpec {
                kind,
                resources: RESOURCES.into_iter().map(ResourceId).collect(),
                preempt: false,
            },
            move |ctx| async move { run(core, plan, ctx).await },
        )
    }

    /// Stored trained flat exposures, newest first.
    ///
    /// # Errors
    /// The store directory cannot be read.
    pub async fn flat_trained_exposures(&self) -> Result<Vec<TrainedExposureDto>, String> {
        let root = self.paths().data.join(training::DIR);
        tokio::task::spawn_blocking(move || training::list(&root))
            .await
            .map_err(|error| error.to_string())?
    }

    /// Delete one trained exposure; `Ok(false)` when it does not exist.
    ///
    /// # Errors
    /// The file cannot be removed.
    pub async fn delete_flat_trained_exposure(&self, id: String) -> Result<bool, String> {
        let root = self.paths().data.join(training::DIR);
        tokio::task::spawn_blocking(move || training::delete(&root, &id))
            .await
            .map_err(|error| error.to_string())?
    }

    /// Delete every trained exposure and return how many were removed.
    ///
    /// # Errors
    /// The store cannot be read or a file cannot be removed.
    pub async fn clear_flat_trained_exposures(&self) -> Result<u32, String> {
        let root = self.paths().data.join(training::DIR);
        tokio::task::spawn_blocking(move || training::clear(&root))
            .await
            .map_err(|error| error.to_string())?
    }

    /// Keep the trained flats of an imported profile. They fit any camera of that profile
    /// until the camera in use has been trained.
    ///
    /// # Errors
    /// A file cannot be written.
    pub async fn import_flat_trained_exposures(
        &self,
        profile_id: uuid::Uuid,
        flats: Vec<ImportedFlat>,
    ) -> Result<(), String> {
        let root = self.paths().data.join(training::DIR);
        for flat in flats {
            let key = training::TrainingKey {
                profile_id,
                camera_id: training::ANY_CAMERA.into(),
                filter: flat.filter,
                binning: Some(flat.binning),
                gain: flat.gain,
                offset: flat.offset,
                readout_mode: None,
            };
            let calibration = Calibration {
                exposure_s: flat.exposure_s.min(MAX_EXPOSURE_S),
                brightness: Some(flat.brightness),
            };
            training::save(root.clone(), key, calibration).await?;
        }
        Ok(())
    }
}

/// A trained flat exposure from another program's profile.
#[derive(Clone, Debug)]
pub struct ImportedFlat {
    /// Filter id of the profile, or `None` without a filter wheel.
    pub filter: Option<String>,
    /// Binning.
    pub binning: u8,
    /// Gain, `None` for the camera's own.
    pub gain: Option<i32>,
    /// Offset, `None` for the camera's own.
    pub offset: Option<i32>,
    /// Panel brightness.
    pub brightness: u32,
    /// Exposure, seconds.
    pub exposure_s: f64,
}

/// Store the English message and the reason id of an entry error.
fn set_entry_error(entry: &mut FlatEntryStatus, error: Option<FlatError>) {
    entry.error = error.as_ref().map(|error| error.message().to_owned());
    entry.error_reason = error.and_then(|error| error.reason()).map(str::to_owned);
    entry.error_reason_args.clear();
}

fn initial_status(entries: &[PlannedEntry]) -> Vec<FlatEntryStatus> {
    entries
        .iter()
        .map(|entry| FlatEntryStatus {
            mode: entry.request.mode,
            filter: entry.request.filter.clone(),
            state: FlatItemState::Pending,
            count: entry.request.count,
            frames_done: 0,
            dark_state: (entry.request.dark_count > 0).then_some(FlatItemState::Pending),
            dark_count: entry.request.dark_count,
            dark_frames_done: 0,
            exposure_s: None,
            brightness: None,
            adu: None,
            target_adu: None,
            level: None,
            attempts: 0,
            image_ids: Vec::new(),
            error: None,
            error_reason: None,
            error_reason_args: BTreeMap::new(),
        })
        .collect()
}

/// Item of the dark phase: a `trainedDark` entry or the dark flats of a light entry.
enum DarkItem {
    Trained(usize),
    Matching(usize, Calibration),
}

struct Run {
    core: CoreHandle,
    report: Reporter,
    entries: Vec<PlannedEntry>,
    plans: Vec<Option<Plan>>,
    calibrations: Vec<Option<Calibration>>,
    optics: Optics,
    stop_on_failure: bool,
    dither: bool,
    failures: Vec<(usize, FlatError)>,
}

async fn run(core: CoreHandle, plan: FlatRunPlan, ctx: JobCtx) -> JobOutcome {
    let FlatRunPlan {
        entries,
        keep_panel_closed,
        cover,
        stop_on_failure,
        dither,
    } = plan;
    let report = Reporter::new(ctx, initial_status(&entries));
    report.phase(FlatRunPhase::Preparing, None);
    let mut run = Run {
        optics: Optics::new(&core, cover),
        plans: vec![None; entries.len()],
        calibrations: vec![None; entries.len()],
        core,
        report,
        entries,
        stop_on_failure,
        dither,
        failures: Vec::new(),
    };
    run.light_phase().await;
    run.dark_phase().await;
    run.finish(keep_panel_closed).await
}

impl Run {
    fn cancelled(&self) -> bool {
        self.report.ctx.token.is_cancelled()
    }

    fn stopped(&self) -> bool {
        self.cancelled() || (self.stop_on_failure && !self.failures.is_empty())
    }

    /// Record the end of an entry's light (or trained dark) frames.
    fn settle(&mut self, index: usize, result: Result<Option<String>, FlatError>) {
        let cancelled = self.cancelled();
        let (state, error) = match result {
            Ok(None) => (FlatItemState::Succeeded, None),
            Ok(Some(reason)) => (FlatItemState::Skipped, Some(FlatError::from(reason))),
            Err(_) if cancelled => (FlatItemState::Cancelled, None),
            Err(error) => {
                self.failures.push((index, error.clone()));
                (FlatItemState::Failed, Some(error))
            }
        };
        let skip_darks = state != FlatItemState::Succeeded;
        self.report.entry(index, |entry| {
            entry.state = state;
            set_entry_error(entry, error);
            if skip_darks && entry.dark_state.is_some() {
                entry.dark_state = Some(if cancelled {
                    FlatItemState::Cancelled
                } else {
                    FlatItemState::Skipped
                });
            }
        });
    }

    async fn light_phase(&mut self) {
        for index in 0..self.entries.len() {
            if self.entries[index].request.mode.is_dark() {
                continue;
            }
            if self.stopped() {
                break;
            }
            self.report
                .entry(index, |entry| entry.state = FlatItemState::Running);
            let result = self.light_entry(index).await;
            self.settle(index, result);
        }
    }

    /// Plan, prepare and acquire one light entry. `Ok(Some(reason))` means skipped.
    async fn light_entry(&mut self, index: usize) -> Result<Option<String>, FlatError> {
        let request = self.entries[index].request.clone();
        if request.mode == FlatMode::Sky {
            require_safe(&self.core)?;
        }
        let plan = Plan::new(
            &self.core,
            &request,
            &self.entries[index].capture,
            self.report.ctx.id,
        )?;
        self.plans[index] = Some(plan.clone());
        let trained = if request.mode == FlatMode::Trained {
            let root = self.core.paths().data.join(training::DIR);
            Some(training::load(root, &plan.key).await?)
        } else {
            None
        };
        if let Prepared::Skipped(reason) = self
            .optics
            .prepare(&self.core, &self.report, index, Setup::of(request.mode))
            .await?
        {
            return Ok(Some(reason));
        }
        let shot = Shot {
            core: &self.core,
            report: &self.report,
            index,
            plan: &plan,
            target: request.target_fraction,
            tolerance: request.tolerance_fraction,
            dark: false,
            dark_counter: false,
        };
        let calibration = if let Some(calibration) = trained {
            self.report.phase(FlatRunPhase::Acquiring, Some(index));
            if let Some(brightness) = calibration.brightness {
                let panel = self
                    .optics
                    .panel()
                    .ok_or("flat illuminator is not connected")?;
                panel
                    .set_brightness(brightness)
                    .await
                    .map_err(|error| error.to_string())?;
                acquire::wait_ready(panel, &self.report.ctx.token).await?;
            }
            acquire_fixed(
                &shot,
                calibration.exposure_s,
                calibration.brightness,
                request.count,
            )
            .await?;
            calibration
        } else {
            self.report.phase(FlatRunPhase::Calibrating, Some(index));
            if request.mode == FlatMode::Sky {
                acquire_sky(&shot, &request, self.dither).await?
            } else {
                let panel = self
                    .optics
                    .panel()
                    .ok_or("flat illuminator is not connected")?;
                acquire_panel(&shot, panel, &request).await?
            }
        };
        self.calibrations[index] = Some(calibration);
        Ok(None)
    }

    fn dark_items(&self) -> Vec<DarkItem> {
        let status = self.report.snapshot();
        let mut items = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.request.mode.is_dark() {
                items.push(DarkItem::Trained(index));
            } else if status.entries[index].dark_state == Some(FlatItemState::Pending)
                && let Some(calibration) = self.calibrations[index]
            {
                items.push(DarkItem::Matching(index, calibration));
            }
        }
        items
    }

    async fn dark_phase(&mut self) {
        let items = self.dark_items();
        for item in items {
            if self.stopped() {
                break;
            }
            match item {
                DarkItem::Trained(index) => {
                    self.report
                        .entry(index, |entry| entry.state = FlatItemState::Running);
                    let result = self.trained_dark(index).await;
                    self.settle(index, result);
                }
                DarkItem::Matching(index, calibration) => {
                    self.report.entry(index, |entry| {
                        entry.dark_state = Some(FlatItemState::Running);
                    });
                    let result = self.matching_darks(index, calibration).await;
                    self.settle_darks(index, result);
                }
            }
        }
    }

    async fn trained_dark(&mut self, index: usize) -> Result<Option<String>, FlatError> {
        let request = self.entries[index].request.clone();
        let plan = Plan::new(
            &self.core,
            &request,
            &self.entries[index].capture,
            self.report.ctx.id,
        )?;
        let root = self.core.paths().data.join(training::DIR);
        let calibration = training::load(root, &plan.key).await?;
        if let Prepared::Skipped(reason) = self
            .optics
            .prepare(&self.core, &self.report, index, Setup::Dark)
            .await?
        {
            return Ok(Some(reason));
        }
        self.report.phase(FlatRunPhase::DarkFlats, Some(index));
        let shot = Shot {
            core: &self.core,
            report: &self.report,
            index,
            plan: &plan,
            target: request.target_fraction,
            tolerance: request.tolerance_fraction,
            dark: true,
            dark_counter: false,
        };
        acquire_fixed(&shot, calibration.exposure_s, None, request.count).await?;
        Ok(None)
    }

    async fn matching_darks(
        &mut self,
        index: usize,
        calibration: Calibration,
    ) -> Result<Option<String>, FlatError> {
        let plan = self.plans[index]
            .as_ref()
            .ok_or("the light flats of this entry were not planned")?
            .dark();
        if let Prepared::Skipped(reason) = self
            .optics
            .prepare(&self.core, &self.report, index, Setup::Dark)
            .await?
        {
            return Ok(Some(reason));
        }
        self.report.phase(FlatRunPhase::DarkFlats, Some(index));
        let request = &self.entries[index].request;
        let shot = Shot {
            core: &self.core,
            report: &self.report,
            index,
            plan: &plan,
            target: request.target_fraction,
            tolerance: request.tolerance_fraction,
            dark: true,
            dark_counter: true,
        };
        acquire_fixed(&shot, calibration.exposure_s, None, request.dark_count).await?;
        Ok(None)
    }

    fn settle_darks(&mut self, index: usize, result: Result<Option<String>, FlatError>) {
        let cancelled = self.cancelled();
        let (state, error) = match result {
            Ok(None) => (FlatItemState::Succeeded, None),
            Ok(Some(reason)) => (FlatItemState::Skipped, Some(FlatError::from(reason))),
            Err(_) if cancelled => (FlatItemState::Cancelled, None),
            Err(error) => {
                let reason = error.reason();
                let mut error = FlatError::from(format!("dark flats: {error}"));
                if let Some(reason) = reason {
                    error = error.with_reason(reason);
                }
                self.failures.push((index, error.clone()));
                (FlatItemState::Failed, Some(error))
            }
        };
        self.report.entry(index, |entry| {
            entry.dark_state = Some(state);
            if error.is_some() {
                set_entry_error(entry, error);
            }
        });
    }

    async fn finish(self, keep_panel_closed: Option<bool>) -> JobOutcome {
        let cancelled = self.cancelled();
        self.report.close_open_items(if cancelled {
            FlatItemState::Cancelled
        } else {
            FlatItemState::Skipped
        });
        self.report.phase(FlatRunPhase::Cleanup, None);
        let succeeded = !cancelled && self.failures.is_empty();
        let cleanup = self
            .optics
            .cleanup(&self.core, &self.report, succeeded, keep_panel_closed)
            .await;
        self.report.update(|status| {
            status.phase = FlatRunPhase::Finished;
            status.entry_index = None;
        });
        let status = self.report.snapshot();
        if cancelled {
            return JobOutcome::Cancelled;
        }
        let image_ids: Vec<_> = status
            .entries
            .iter()
            .flat_map(|entry| entry.image_ids.iter().copied())
            .collect();
        let mut result = serde_json::to_value(&status).unwrap_or_else(|_| json!({}));
        if let Some(object) = result.as_object_mut() {
            object.insert("imageIds".into(), json!(image_ids));
        }
        // A single failure of a single-entry run keeps its reason; joined messages have none.
        let reason = match (self.entries.len(), self.failures.as_slice(), &cleanup) {
            (1, [(_, error)], Ok(())) if status.warnings.is_empty() => error.reason(),
            _ => None,
        };
        let mut errors: Vec<String> = if self.entries.len() == 1 {
            self.failures
                .into_iter()
                .map(|(_, error)| error.to_string())
                .collect()
        } else {
            self.failures
                .into_iter()
                .map(|(index, error)| format!("flat entry {}: {error}", index + 1))
                .collect()
        };
        if let Err(error) = cleanup {
            errors.push(error);
        }
        if errors.is_empty() {
            return JobOutcome::Succeeded(result);
        }
        errors.extend(status.warnings.iter().cloned());
        let mut extra = serde_json::Map::new();
        extra.insert("run".into(), result);
        let outcome = JobOutcome::Failed {
            kind: ErrorKind::Driver,
            message: errors.join("; "),
            extra,
        };
        match reason {
            Some(id) => outcome.with_reason(id, []),
            None => outcome,
        }
    }
}
