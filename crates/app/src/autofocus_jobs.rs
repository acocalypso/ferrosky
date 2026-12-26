// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Cancellable autofocus sweeps through the daemon's device actors.

#[path = "autofocus_jobs/previews.rs"]
mod previews;
#[path = "autofocus_jobs/reports.rs"]
mod reports;

use super::{CoreHandle, Preemption, failed};
use crate::jobs::{JobCtx, JobError, JobOutcome, JobSnapshot, ResourceId};
use ferrosky_autofocus::{
    analysis::{AnalysisError, Measurement, measure_detailed},
    fit::{FocusPoint, fit_with_curve},
    preview::{RenderedPreview, render_step_preview},
    run::{
        Approach, Backlash, FocusFitEvent, FocusPointEvent, FocusStep, OptionsError, RunOptions,
        RunOutcome, RunReport,
    },
    sweep::{extension, unreliable},
};
use ferrosky_core::{
    CancellationToken,
    error::{DeviceError, ErrorKind, HasErrorKind},
    kind::DeviceKind,
    meta::ImageType,
};
use ferrosky_equipment::{FilterWheelHandle, FocuserHandle, FocuserStatus};
use ferrosky_imaging::{CameraSlot, CaptureRequest};
use serde_json::Value;
use std::{cmp::Ordering, path::PathBuf, time::Duration};
use uuid::Uuid;

pub use previews::{StepPreview, StepPreviews};
pub use reports::AutofocusReportError;

const RECOVERY_WAIT: Duration = Duration::from_secs(8);
/// Bound for returning the focuser, which can take minutes on slow focusers over long travel.
const FOCUS_RECOVERY_WAIT: Duration = Duration::from_secs(300);
/// Bound for returning the filter wheel to the original filter.
const FILTER_RECOVERY_WAIT: Duration = Duration::from_secs(60);

/// Failure to admit an autofocus sweep.
#[derive(Debug, thiserror::Error)]
pub enum AutofocusJobError {
    /// Camera, focuser or required filter wheel is disconnected.
    #[error("autofocus requires a connected {0:?}")]
    NotConnected(DeviceKind),
    /// A focuser snapshot is missing or the focuser is moving.
    #[error("the focuser is not ready for autofocus")]
    FocuserBusy,
    /// Autofocus measures the main imaging camera.
    #[error("autofocus requires the main imaging camera")]
    WrongCamera,
    /// Sweep options cannot be used with the focuser.
    #[error(transparent)]
    Options(#[from] OptionsError),
    /// A device resource is claimed or the daemon is shutting down.
    #[error(transparent)]
    Job(#[from] JobError),
}

impl CoreHandle {
    /// Reserve the camera, focuser and connected filter wheel for an autofocus sweep.
    ///
    /// # Errors
    /// Required equipment is unavailable, the sweep options are invalid, or a job holds a resource.
    pub fn autofocus_job(
        &self,
        mut capture: CaptureRequest,
        initial_position: Option<i32>,
        options: RunOptions,
    ) -> Result<JobSnapshot, AutofocusJobError> {
        if capture.camera != CameraSlot::Camera {
            return Err(AutofocusJobError::WrongCamera);
        }
        if !self
            .equipment()
            .camera()
            .is_some_and(|camera| camera.is_connected())
        {
            return Err(AutofocusJobError::NotConnected(DeviceKind::Camera));
        }
        let focuser = FocusDevice::connected(self)?;
        options.positions(
            initial_position.unwrap_or(focuser.status.position),
            0,
            focuser.max,
        )?;
        let wheel = connected_wheel(self);
        if capture.filter.is_some() && wheel.is_none() {
            return Err(AutofocusJobError::NotConnected(DeviceKind::FilterWheel));
        }
        let mut resources = vec![
            ResourceId("autofocus"),
            ResourceId("camera"),
            ResourceId("focuser"),
        ];
        if wheel.is_some() {
            resources.push(ResourceId("filterWheel"));
        }
        capture.save = false;
        capture.image_type = ImageType::Snapshot;
        Ok(self.run_job(
            "autofocus.run",
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                core.0.step_previews.begin(ctx.id);
                core.run_autofocus(capture, initial_position, options, &ctx)
                    .await
            },
        )?)
    }

    /// Return a page of persisted run reports, newest first by run ID.
    ///
    /// # Errors
    /// A report could not be read or decoded.
    pub async fn autofocus_reports(
        &self,
        before: Option<Uuid>,
        limit: usize,
    ) -> Result<Vec<RunReport>, AutofocusReportError> {
        let directory = self.autofocus_directory();
        tokio::task::spawn_blocking(move || reports::list(&directory, before, limit)).await?
    }

    /// Read the durable report for one run.
    ///
    /// # Errors
    /// The report does not exist or cannot be decoded.
    pub async fn autofocus_report(&self, id: Uuid) -> Result<RunReport, AutofocusReportError> {
        let directory = self.autofocus_directory();
        tokio::task::spawn_blocking(move || reports::read(&directory, id)).await?
    }

    /// Focuser steps from the wheel's current filter to `slot`, using the profile offsets and
    /// then the driver-reported ones, as a filter change job does.
    fn filter_focus_delta(&self, wheel: &FilterWheelHandle, slot: u16) -> i64 {
        let state = wheel.state();
        let profile = self.profiles().active();
        let offset = |slot: u16| {
            profile
                .settings
                .filters
                .iter()
                .find(|filter| filter.slot == slot)
                .map(|filter| filter.focus_offset_steps)
                .or_else(|| {
                    state
                        .capabilities
                        .as_ref()
                        .and_then(|caps| caps.focus_offsets.get(usize::from(slot)).copied())
                })
                .unwrap_or(0)
        };
        state
            .status
            .and_then(|status| status.slot)
            .map_or(0, |current| {
                i64::from(offset(slot)) - i64::from(offset(current))
            })
    }

    /// A retained step preview of the current or previous autofocus run.
    #[must_use]
    pub fn autofocus_step_preview(&self, run: Uuid, index: u16) -> Option<StepPreview> {
        self.0.step_previews.get(run, index)
    }

    fn autofocus_directory(&self) -> PathBuf {
        self.paths().data.join("autofocus")
    }

    async fn run_autofocus(
        &self,
        mut capture: CaptureRequest,
        initial_position: Option<i32>,
        options: RunOptions,
        ctx: &JobCtx,
    ) -> Result<Value, JobOutcome> {
        let device = FocusDevice::connected(self)
            .map_err(|error| failed(ErrorKind::NotConnected, error.to_string()))?;
        let wheel = connected_wheel(self);
        let original_filter = wheel.as_ref().and_then(|wheel| wheel.state().status);
        let started_at = self.clock().now();
        let filter = capture.filter.clone().or_else(|| {
            original_filter
                .as_ref()
                .and_then(|status| status.filter_name.clone())
        });
        let position = device.status.position;
        let mut report = RunReport::begin(ctx.id, started_at, &options, filter, position);
        let original_slot = if capture.filter.is_some() {
            original_filter.and_then(|status| status.slot)
        } else {
            None
        };
        capture.job_id = Some(ctx.id);
        let mut sweep = Sweep::new(device);
        let result = sweep
            .perform(
                self,
                &capture,
                (initial_position, &options),
                &mut report,
                ctx,
            )
            .await;
        let result = if ctx.token.is_cancelled() {
            Err(RunError::Cancelled)
        } else {
            result
        };
        let filter = wheel
            .as_ref()
            .zip(original_slot)
            .map(|(wheel, slot)| FilterRestore {
                focus_delta: self.filter_focus_delta(wheel, slot),
                wheel,
                slot,
            });
        let backlash = report.options.backlash;
        report.restoration_error = sweep
            .restore(
                result.is_err(),
                backlash,
                filter,
                &self.shutdown_token(),
                ctx,
            )
            .await;
        report.final_position = sweep
            .device
            .handle
            .state()
            .status
            .map(|status| status.position);
        report.finished_at = self.clock().now();
        report.outcome = match &result {
            Ok(()) => RunOutcome::Succeeded,
            Err(RunError::Cancelled) => RunOutcome::Cancelled,
            Err(RunError::Failed(_, message)) => RunOutcome::Failed {
                message: message.clone(),
            },
        };
        let directory = self.autofocus_directory();
        let persisted = tokio::task::spawn_blocking(move || {
            reports::write(&directory, &report)?;
            Ok::<_, AutofocusReportError>(report)
        })
        .await;
        let report = match persisted {
            Ok(Ok(report)) => report,
            Ok(Err(error)) => {
                return Err(failed(
                    ErrorKind::Io,
                    format!("cannot store autofocus report: {error}"),
                ));
            }
            Err(error) => {
                return Err(failed(
                    ErrorKind::Internal,
                    format!("autofocus report worker failed: {error}"),
                ));
            }
        };
        result.map_err(|error| match error {
            RunError::Cancelled => JobOutcome::Cancelled,
            RunError::Failed(kind, message) => failed(kind, message),
        })?;
        ctx.progress(Some(1.0), Some("Autofocus complete"));
        serde_json::to_value(report).map_err(|error| failed(ErrorKind::Internal, error.to_string()))
    }
}

struct FocusDevice {
    handle: FocuserHandle,
    status: FocuserStatus,
    max: i32,
}

impl FocusDevice {
    fn connected(core: &CoreHandle) -> Result<Self, AutofocusJobError> {
        let handle = core
            .equipment()
            .focuser()
            .filter(|device| device.is_connected())
            .ok_or(AutofocusJobError::NotConnected(DeviceKind::Focuser))?;
        let state = handle.state();
        let caps = state.capabilities.ok_or(AutofocusJobError::FocuserBusy)?;
        let status = state
            .status
            .filter(|status| !status.moving)
            .ok_or(AutofocusJobError::FocuserBusy)?;
        Ok(Self {
            handle,
            status,
            // Zero or less: the driver does not know its travel.
            max: if caps.max_step > 0 {
                caps.max_step
            } else {
                i32::MAX
            },
        })
    }
}

fn connected_wheel(core: &CoreHandle) -> Option<FilterWheelHandle> {
    core.equipment()
        .filter_wheel()
        .filter(|wheel| wheel.is_connected())
}

enum RunError {
    Cancelled,
    Failed(ErrorKind, String),
}

impl From<DeviceError> for RunError {
    fn from(error: DeviceError) -> Self {
        Self::from_kind(error.kind, error.message)
    }
}

impl RunError {
    fn from_kind(kind: ErrorKind, message: impl Into<String>) -> Self {
        if kind == ErrorKind::Cancelled {
            Self::Cancelled
        } else {
            Self::Failed(kind, message.into())
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Motion {
    Untouched,
    // A move was submitted, but the complete compensated move has not returned.
    Unconfirmed,
    Settled,
}

struct Sweep {
    device: FocusDevice,
    encoder: i32,
    logical: i32,
    bias: i64,
    direction: Option<Ordering>,
    motion: Motion,
    disabled_compensation: bool,
}

impl Sweep {
    fn new(device: FocusDevice) -> Self {
        let position = device.status.position;
        Self {
            device,
            encoder: position,
            logical: position,
            bias: 0,
            direction: None,
            motion: Motion::Untouched,
            disabled_compensation: false,
        }
    }

    async fn perform(
        &mut self,
        core: &CoreHandle,
        capture: &CaptureRequest,
        (initial, options): (Option<i32>, &RunOptions),
        report: &mut RunReport,
        ctx: &JobCtx,
    ) -> Result<(), RunError> {
        cancelled(&ctx.token)?;
        let mut positions = options
            .positions(initial.unwrap_or(self.logical), 0, self.device.max)
            .map_err(|error| RunError::Failed(ErrorKind::InvalidArgument, error.to_string()))?;
        if matches!(
            options.backlash,
            Backlash::Overshoot {
                approach: Approach::Inward,
                ..
            }
        ) {
            positions.reverse();
        }
        if self.device.status.temperature_compensation {
            self.device
                .handle
                .set_temperature_compensation(false)
                .await?;
            self.disabled_compensation = true;
        }
        let margin = margin(options.backlash);
        let mut planned = positions.into_iter();
        while let Some(position) = planned.next().or_else(|| {
            extension(
                &report.steps,
                options,
                margin,
                self.device.max.saturating_sub(margin),
            )
        }) {
            self.move_focus(position, options.backlash, &ctx.token)
                .await?;
            settle(options.settle_ms, &ctx.token).await?;
            let (measurement, rendered) = measure_point(core, capture, options, &ctx.token).await?;
            let point = FocusPoint {
                position: self.logical,
                value: measurement.value,
            };
            let index = u16::try_from(report.steps.len()).unwrap_or(u16::MAX);
            let starless = measurement.star_count == Some(0);
            let step = FocusStep {
                index,
                position: point.position,
                value: point.value,
                star_count: measurement.star_count,
                hfr_px: measurement.hfr_px,
                fwhm_px: measurement.fwhm_px,
                exposure_s: capture.exposure.as_secs_f64(),
                rejected: starless,
                preview: rendered.as_ref().map(|preview| preview.info),
            };
            if let Some(rendered) = rendered {
                core.0.step_previews.insert(ctx.id, index, rendered);
            }
            if !starless {
                report.points.push(point);
            }
            report.steps.push(step.clone());
            core.emit_autofocus_point(FocusPointEvent {
                run_id: ctx.id,
                point,
                step: Some(step),
            });
            // Without a star up to the starting position there is nothing to focus on.
            if report.points.is_empty() && report.steps.len() > usize::from(options.samples / 2) {
                return Err(RunError::Failed(
                    ErrorKind::Driver,
                    AnalysisError::NoStars.to_string(),
                ));
            }
            let measured = u8::try_from(report.steps.len()).unwrap_or(options.samples);
            ctx.progress(
                Some((0.9 * f64::from(measured) / f64::from(options.samples)).min(0.9)),
                Some("Sampling focus"),
            );
        }
        cancelled(&ctx.token)?;
        self.apply(core, report, ctx).await
    }

    /// Fit the measured steps and move to the best focus.
    async fn apply(
        &mut self,
        core: &CoreHandle,
        report: &mut RunReport,
        ctx: &JobCtx,
    ) -> Result<(), RunError> {
        let options = &report.options;
        ctx.progress(Some(0.93), Some("Fitting focus curve"));
        let marks = unreliable(&report.steps);
        for (step, rejected) in report.steps.iter_mut().zip(marks) {
            step.rejected = rejected;
        }
        let points: Vec<FocusPoint> = report
            .steps
            .iter()
            .filter(|step| !step.rejected)
            .map(|step| FocusPoint {
                position: step.position,
                value: step.value,
            })
            .collect();
        let method = options.fit;
        let goal = options.metric.goal();
        let (fitted, curve) =
            tokio::task::spawn_blocking(move || fit_with_curve(&points, method, goal))
                .await
                .map_err(|error| RunError::Failed(ErrorKind::Internal, error.to_string()))?
                .map_err(|error| RunError::Failed(ErrorKind::Driver, error.to_string()))?;
        report.fit = Some(fitted);
        report.curve = Some(curve.clone());
        core.emit_autofocus_fit(FocusFitEvent {
            run_id: ctx.id,
            fit: fitted,
            curve: Some(curve),
        });
        if !fitted.r_squared.is_finite() || fitted.r_squared < options.min_r_squared {
            return Err(RunError::Failed(
                ErrorKind::Driver,
                format!(
                    "focus fit R² {:.3} is below the required {:.3}",
                    fitted.r_squared, options.min_r_squared,
                ),
            ));
        }
        let target = fitted_position(fitted.position, self.device.max)?;
        ctx.progress(Some(0.97), Some("Applying fitted focus"));
        self.move_focus(target, options.backlash, &ctx.token)
            .await?;
        settle(options.settle_ms, &ctx.token).await
    }

    async fn move_focus(
        &mut self,
        position: i32,
        backlash: Backlash,
        cancel: &CancellationToken,
    ) -> Result<(), RunError> {
        cancelled(cancel)?;
        let direction = position.cmp(&self.logical);
        if direction == Ordering::Equal {
            return Ok(());
        }
        match backlash {
            Backlash::Disabled => {}
            Backlash::Overshoot { steps, approach } => {
                let expected = match approach {
                    Approach::Inward => Ordering::Less,
                    Approach::Outward => Ordering::Greater,
                };
                if steps > 0 && direction != expected {
                    let offset = match approach {
                        Approach::Inward => i64::from(steps),
                        Approach::Outward => -i64::from(steps),
                    };
                    let beyond = bounded(i64::from(position) + offset, self.device.max)?;
                    self.move_encoder(beyond, cancel).await?;
                }
            }
            Backlash::Offset {
                inward_steps,
                outward_steps,
            } => {
                if self.direction.is_some_and(|previous| previous != direction) {
                    self.bias += if direction == Ordering::Less {
                        -i64::from(inward_steps)
                    } else {
                        i64::from(outward_steps)
                    };
                }
            }
        }
        cancelled(cancel)?;
        let target = bounded(i64::from(position) + self.bias, self.device.max)?;
        self.move_encoder(target, cancel).await?;
        self.logical = bounded(i64::from(self.encoder) - self.bias, self.device.max)?;
        self.direction = Some(direction);
        self.motion = Motion::Settled;
        Ok(())
    }

    async fn move_encoder(
        &mut self,
        position: i32,
        cancel: &CancellationToken,
    ) -> Result<(), RunError> {
        self.motion = Motion::Unconfirmed;
        self.encoder = self.device.handle.move_to(position, cancel).await?;
        Ok(())
    }

    // A cancelled move can stop between samples, even on the first leg of an
    // overshoot. The last logical position and offset then describe neither
    // the encoder nor the loaded side of the mechanism.
    async fn restore_position(
        &mut self,
        position: i32,
        backlash: Backlash,
        shutdown: &CancellationToken,
    ) -> Result<(), RunError> {
        if self.motion != Motion::Unconfirmed {
            return self.move_focus(position, backlash, shutdown).await;
        }
        self.bias = 0;
        if let Backlash::Overshoot { .. } = backlash
            && let Some(status) = self.device.handle.state().status
            && status.position != position
        {
            self.logical = status.position;
            self.move_focus(position, backlash, shutdown).await?;
        } else {
            // Always command the original encoder position, even on a stale read.
            self.move_encoder(position, shutdown).await?;
        }
        if self.encoder != position {
            return Err(RunError::Failed(
                ErrorKind::Driver,
                format!("focuser stopped at {} instead of {position}", self.encoder),
            ));
        }
        Ok(())
    }

    /// Return the equipment after a sweep.
    ///
    /// A failed or cancelled run moves the focuser back to its starting position with the
    /// sweep's backlash compensation. An explicitly requested autofocus filter is replaced by
    /// the original filter after every run; after a successful run the focuser follows the
    /// filters' focus offset difference so the fitted focus carries over.
    async fn restore(
        &mut self,
        rollback: bool,
        backlash: Backlash,
        filter: Option<FilterRestore<'_>>,
        shutdown: &CancellationToken,
        ctx: &JobCtx,
    ) -> Option<String> {
        let filter = filter.filter(|filter| {
            filter.wheel.state().status.and_then(|state| state.slot) != Some(filter.slot)
        });
        let required = (rollback && self.motion != Motion::Untouched)
            || filter.is_some()
            || self.disabled_compensation;
        if !required {
            return None;
        }
        if shutdown.is_cancelled() {
            return Some("daemon shutdown interrupted autofocus recovery".into());
        }
        ctx.progress(None, Some("Restoring focus equipment"));
        let mut errors = Vec::new();
        if let Some(filter) = &filter {
            record_recovery(
                &mut errors,
                "filter",
                tokio::time::timeout(
                    FILTER_RECOVERY_WAIT,
                    filter.wheel.select(filter.slot, shutdown),
                )
                .await,
            );
        }
        let focus = if rollback && self.motion != Motion::Untouched {
            Some(i64::from(self.device.status.position))
        } else if !rollback && let Some(filter) = filter.as_ref().filter(|f| f.focus_delta != 0) {
            Some(i64::from(self.logical) + filter.focus_delta)
        } else {
            None
        };
        if let Some(position) = focus {
            let max = self.device.max;
            let moved = async {
                let position = bounded(position, max)?;
                self.restore_position(position, backlash, shutdown).await
            };
            match tokio::time::timeout(FOCUS_RECOVERY_WAIT, moved).await {
                Ok(Ok(())) => {}
                Ok(Err(RunError::Cancelled)) => errors.push("focuser position: cancelled".into()),
                Ok(Err(RunError::Failed(_, message))) => {
                    errors.push(format!("focuser position: {message}"));
                }
                Err(_) => errors.push("focuser position: restoration timed out".into()),
            }
        }
        if self.disabled_compensation && !shutdown.is_cancelled() {
            let restore = self.device.handle.set_temperature_compensation(true);
            record_recovery(
                &mut errors,
                "temperature compensation",
                tokio::time::timeout(RECOVERY_WAIT, restore).await,
            );
        }
        (!errors.is_empty()).then(|| errors.join(", "))
    }
}

/// The original filter to select again after an autofocus run with its own filter.
struct FilterRestore<'a> {
    wheel: &'a FilterWheelHandle,
    slot: u16,
    /// Focuser steps from the autofocus filter to the original one.
    focus_delta: i64,
}

fn record_recovery<T>(
    errors: &mut Vec<String>,
    stage: &str,
    result: Result<Result<T, DeviceError>, tokio::time::error::Elapsed>,
) {
    match result {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => errors.push(format!("{stage}: {}", error.message)),
        Err(_) => errors.push(format!("{stage}: restoration timed out")),
    }
}

/// Room that the compensated moves of steps beyond the planned sweep need.
fn margin(backlash: Backlash) -> i32 {
    let steps = match backlash {
        Backlash::Disabled => 0,
        Backlash::Overshoot { steps, .. } => steps,
        Backlash::Offset {
            inward_steps,
            outward_steps,
        } => inward_steps.saturating_add(outward_steps),
    };
    i32::try_from(steps).unwrap_or(i32::MAX)
}

fn bounded(position: i64, max: i32) -> Result<i32, RunError> {
    i32::try_from(position)
        .ok()
        .filter(|position| (0..=max).contains(position))
        .ok_or_else(|| {
            RunError::Failed(
                ErrorKind::InvalidArgument,
                format!("backlash-compensated focuser position {position} is outside 0..={max}"),
            )
        })
}

fn fitted_position(position: f64, max: i32) -> Result<i32, RunError> {
    let position = position.round();
    if !(0.0..=f64::from(max)).contains(&position) {
        return Err(RunError::Failed(
            ErrorKind::InvalidArgument,
            "fitted position is outside the focuser range".into(),
        ));
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "rounded and checked against the i32 focuser range"
    )]
    Ok(position as i32)
}

fn cancelled(cancel: &CancellationToken) -> Result<(), RunError> {
    if cancel.is_cancelled() {
        Err(RunError::Cancelled)
    } else {
        Ok(())
    }
}

async fn settle(ms: u64, cancel: &CancellationToken) -> Result<(), RunError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(RunError::Cancelled),
        () = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
    }
}

/// One frame's measurement and, when previews are on, its rendered preview.
type Measured = (Measurement, Option<RenderedPreview>);

async fn measure_point(
    core: &CoreHandle,
    capture: &CaptureRequest,
    options: &RunOptions,
    cancel: &CancellationToken,
) -> Result<Measured, RunError> {
    let mut measurements: Vec<Measured> = Vec::with_capacity(usize::from(options.frames_per_point));
    for _ in 0..options.frames_per_point {
        cancelled(cancel)?;
        let image = core
            .imaging()
            .capture(capture.clone(), cancel)
            .await
            .map_err(|error| RunError::from_kind(error.kind(), error.to_string()))?;
        let metric = options.metric;
        let detection = options.star_detection;
        let previews = options.step_previews;
        // Detection runs once and the preview comes from the frame that is already in memory.
        let measured = tokio::task::spawn_blocking(move || {
            let measurement = match measure_detailed(&image.frame, metric, detection) {
                // Far from focus a frame can be empty. The other steps still count.
                Err(AnalysisError::NoStars) => Measurement {
                    value: 0.0,
                    star_count: Some(0),
                    hfr_px: None,
                    fwhm_px: None,
                    stars: Vec::new(),
                },
                other => other?,
            };
            let rendered = previews
                .then(|| render_step_preview(&image.frame, &measurement.stars))
                .flatten();
            Ok::<_, AnalysisError>((measurement, rendered))
        })
        .await
        .map_err(|error| RunError::Failed(ErrorKind::Internal, error.to_string()))?
        .map_err(|error| RunError::Failed(ErrorKind::Driver, error.to_string()))?;
        measurements.push(measured);
    }
    if measurements.iter().any(|(m, _)| m.star_count != Some(0)) {
        measurements.retain(|(m, _)| m.star_count != Some(0));
    }
    measurements.sort_unstable_by(|a, b| a.0.value.total_cmp(&b.0.value));
    let middle = measurements.len() / 2;
    let value = measurements
        .get(middle)
        .map(|(m, _)| m.value)
        .ok_or_else(|| {
            RunError::Failed(
                ErrorKind::InvalidArgument,
                "a focus point needs at least one frame".into(),
            )
        })?;
    let value = if measurements.len().is_multiple_of(2) {
        f64::midpoint(measurements[middle - 1].0.value, value)
    } else {
        value
    };
    // Report the frame nearest the point's value, so the preview matches the number.
    let nearest = measurements
        .into_iter()
        .min_by(|a, b| {
            (a.0.value - value)
                .abs()
                .total_cmp(&(b.0.value - value).abs())
        })
        .ok_or_else(|| {
            RunError::Failed(
                ErrorKind::InvalidArgument,
                "a focus point needs at least one frame".into(),
            )
        })?;
    let (mut measurement, rendered) = nearest;
    measurement.value = value;
    if measurement.hfr_px.is_some() {
        measurement.hfr_px = Some(value);
    }
    Ok((measurement, rendered))
}
