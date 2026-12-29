// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Request, sampling and reporting contracts for a focuser sweep.

use crate::fit::{FitCurve, FitMethod, FocusFit, FocusPoint, Goal};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Image quantity optimized by autofocus.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Metric {
    /// Minimize the median half-flux radius of detected stars.
    #[default]
    Hfr,
    /// Maximize spatial contrast on a bright object or star field.
    Contrast,
}

impl Metric {
    /// Direction of improvement for curve fitting.
    #[must_use]
    pub const fn goal(self) -> Goal {
        match self {
            Self::Hfr => Goal::Minimize,
            Self::Contrast => Goal::Maximize,
        }
    }
}

/// How the stars of a frame are found and measured. Only for the HFR metric.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum StarDetection {
    /// Bright peaks, the same detection as for guiding and picture statistics. Fast, but it
    /// misses the rings that a telescope with a central obstruction shows far from focus.
    Ferrosky,
    /// Structures of any size, ported from the Hocus Focus plugin. It also measures stars far
    /// from focus.
    #[default]
    HocusFocus,
}

/// Direction used for the last part of a compensated movement.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Approach {
    /// Finish on decreasing encoder steps.
    #[default]
    Inward,
    /// Finish on increasing encoder steps.
    Outward,
}

/// Compensation for play in the focusing mechanism.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", tag = "mode", deny_unknown_fields)]
pub enum Backlash {
    /// Send the requested position directly.
    #[default]
    Disabled,
    /// Move beyond the target and approach it consistently from the selected direction.
    Overshoot {
        /// Encoder steps past the target.
        steps: u32,
        /// Direction of the final move.
        approach: Approach,
    },
    /// Add configured slack to the first move following a direction reversal.
    Offset {
        /// Compensation for a change to inward motion.
        #[serde(rename = "inwardSteps")]
        inward_steps: u32,
        /// Compensation for a change to outward motion.
        #[serde(rename = "outwardSteps")]
        outward_steps: u32,
    },
}

/// Sampling and acceptance settings shared by profile defaults and individual runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RunOptions {
    /// Encoder spacing between adjacent samples.
    #[schema(minimum = 1)]
    pub step_size: u32,
    /// Odd number of positions centred around the starting position. The sweep measures up to
    /// as many again when the best focus turns out to be close to one end.
    #[schema(minimum = 5, maximum = 31)]
    pub samples: u8,
    /// Number of frames combined into one point.
    #[schema(minimum = 1, maximum = 16)]
    pub frames_per_point: u8,
    /// Image quantity to optimize.
    pub metric: Metric,
    /// Star detection for the HFR metric.
    pub star_detection: StarDetection,
    /// Curve fitting method.
    pub fit: FitMethod,
    /// Minimum acceptable coefficient of determination.
    #[schema(minimum = 0.0, maximum = 1.0)]
    pub min_r_squared: f64,
    /// Optional focuser compensation.
    pub backlash: Backlash,
    /// Mechanical settling delay after moving.
    #[schema(maximum = 60000)]
    pub settle_ms: u64,
    /// Keep a small preview and the star list of each step in memory for the Focus view.
    ///
    /// Turn this off on very small hosts to skip the preview rendering.
    pub step_previews: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            step_size: 100,
            samples: 9,
            frames_per_point: 1,
            metric: Metric::Hfr,
            star_detection: StarDetection::default(),
            fit: FitMethod::TrendHyperbolic,
            min_r_squared: 0.8,
            backlash: Backlash::Disabled,
            settle_ms: 0,
            step_previews: true,
        }
    }
}

/// The [`RunOptions`] of a report. API clients of version 0.2.27 and earlier refuse a report with an
/// option they do not know, so a new option gets its own field in [`RunReport`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportOptions {
    /// Encoder spacing between adjacent samples.
    pub step_size: u32,
    /// Planned number of positions.
    pub samples: u8,
    /// Number of frames combined into one point.
    pub frames_per_point: u8,
    /// Image quantity to optimize.
    pub metric: Metric,
    /// Curve fitting method.
    pub fit: FitMethod,
    /// Minimum acceptable coefficient of determination.
    pub min_r_squared: f64,
    /// Optional focuser compensation.
    pub backlash: Backlash,
    /// Mechanical settling delay after moving.
    pub settle_ms: u64,
    /// Whether previews and star lists of the steps were kept.
    pub step_previews: bool,
}

impl From<&RunOptions> for ReportOptions {
    fn from(options: &RunOptions) -> Self {
        Self {
            step_size: options.step_size,
            samples: options.samples,
            frames_per_point: options.frames_per_point,
            metric: options.metric,
            fit: options.fit,
            min_r_squared: options.min_r_squared,
            backlash: options.backlash,
            settle_ms: options.settle_ms,
            step_previews: options.step_previews,
        }
    }
}

impl Default for ReportOptions {
    fn default() -> Self {
        Self::from(&RunOptions::default())
    }
}

/// One invalid autofocus setting.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {message}")]
pub struct OptionsError {
    /// JSON field name.
    pub field: &'static str,
    /// Expected range or relationship.
    pub message: &'static str,
}

impl RunOptions {
    /// Check bounds before requesting an equipment job.
    ///
    /// # Errors
    /// One of the sampling, timing or compensation values is invalid.
    pub fn validate(&self) -> Result<(), OptionsError> {
        let error = if self.step_size == 0 || i32::try_from(self.step_size).is_err() {
            ("stepSize", "must be a positive encoder step count")
        } else if !(5..=31).contains(&self.samples) || self.samples.is_multiple_of(2) {
            ("samples", "must be an odd number from 5 to 31")
        } else if !(1..=16).contains(&self.frames_per_point) {
            ("framesPerPoint", "must be between 1 and 16")
        } else if !(0.0..=1.0).contains(&self.min_r_squared) {
            ("minRSquared", "must be between 0 and 1")
        } else if self.settle_ms > 60_000 {
            ("settleMs", "must be at most 60 seconds")
        } else {
            return self.backlash.validate();
        };
        Err(OptionsError {
            field: error.0,
            message: error.1,
        })
    }

    /// Plan equally spaced samples within the focuser's travel.
    ///
    /// # Errors
    /// Invalid sweep options, a centre outside the travel, or insufficient travel.
    pub fn positions(
        &self,
        center: i32,
        minimum: i32,
        maximum: i32,
    ) -> Result<Vec<i32>, OptionsError> {
        self.validate()?;
        if minimum > maximum || !(minimum..=maximum).contains(&center) {
            return Err(OptionsError {
                field: "initialPosition",
                message: "must be within the focuser travel",
            });
        }
        let step = i64::from(self.step_size);
        let half = i64::from(self.samples / 2) * step;
        let lower_limit = i64::from(minimum);
        let upper_limit = i64::from(maximum) - half * 2;
        let outside_travel = || OptionsError {
            field: "stepSize",
            message: "the requested sweep does not fit within the focuser travel",
        };
        if upper_limit < lower_limit {
            return Err(outside_travel());
        }
        let first = (i64::from(center) - half).clamp(lower_limit, upper_limit);
        (0..self.samples)
            .map(|index| {
                i32::try_from(first + i64::from(index) * step).map_err(|_| outside_travel())
            })
            .collect()
    }
}

impl Backlash {
    fn validate(self) -> Result<(), OptionsError> {
        let steps_fit = match self {
            Self::Disabled => true,
            Self::Overshoot { steps, .. } => i32::try_from(steps).is_ok(),
            Self::Offset {
                inward_steps,
                outward_steps,
            } => i32::try_from(inward_steps.max(outward_steps)).is_ok(),
        };
        if steps_fit {
            Ok(())
        } else {
            Err(OptionsError {
                field: "backlash",
                message: "step counts must fit the focuser encoder",
            })
        }
    }
}

/// Optional filter-specific exposure parameters.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct ExposureSettings {
    /// Exposure length in seconds.
    pub exposure_s: Option<f64>,
    /// Symmetric camera binning.
    pub binning: Option<u32>,
    /// Camera gain.
    pub gain: Option<i32>,
    /// Camera offset.
    pub offset: Option<i32>,
}

/// Capture region in binned sensor pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Region {
    /// Left edge.
    pub x_px: u32,
    /// Top edge.
    pub y_px: u32,
    /// Width.
    pub width_px: u32,
    /// Height.
    pub height_px: u32,
}

/// Start a sweep using the active profile and optional overrides.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct RunRequest {
    /// Exposure, in seconds.
    pub exposure_s: Option<f64>,
    /// Horizontal and vertical binning.
    pub binning: Option<u32>,
    /// Camera gain.
    pub gain: Option<i32>,
    /// Camera offset.
    pub offset: Option<i32>,
    /// Region of interest.
    pub subframe: Option<Region>,
    /// Filter ID or name. Omit to use the current filter.
    pub filter: Option<String>,
    /// Centre of the initial bracket. Omit to start from the current focuser position.
    pub initial_position: Option<i32>,
    /// Sweep options. Omit to use the active profile's defaults.
    pub options: Option<RunOptions>,
}

/// Sweep result, retained even when a run cannot establish focus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    /// The autofocus job identifier.
    pub id: Uuid,
    /// Time of the first operation.
    pub started_at: jiff::Timestamp,
    /// Time the run finished.
    pub finished_at: jiff::Timestamp,
    /// Sampling and acceptance settings used for this run.
    pub options: ReportOptions,
    /// Star detection of a run with the HFR metric. Reports from older daemons have none; they
    /// measured with `ferrosky`.
    #[serde(default)]
    pub star_detection: Option<StarDetection>,
    /// Filter used by the camera when it can be identified.
    pub filter: Option<String>,
    /// Focus position at entry.
    pub original_position: i32,
    /// Focus position at completion, when reported by the focuser.
    pub final_position: Option<i32>,
    /// Measurements in acquisition order, without the steps that showed no stars.
    pub points: Vec<FocusPoint>,
    /// The fitted optimum, including its quality.
    pub fit: Option<FocusFit>,
    /// End state of the run.
    pub outcome: RunOutcome,
    /// Error from restoring the original position after an unsuccessful or cancelled run.
    pub restoration_error: Option<String>,
    /// Per-step measurement details in acquisition order. Empty in reports from older daemons.
    #[serde(default)]
    pub steps: Vec<FocusStep>,
    /// The fitted curve sampled for plotting, when a fit was calculated.
    #[serde(default)]
    pub curve: Option<FitCurve>,
}

impl RunReport {
    /// The report of a run that starts now with the focuser at `position`.
    #[must_use]
    pub fn begin(
        id: Uuid,
        started_at: jiff::Timestamp,
        options: &RunOptions,
        filter: Option<String>,
        position: i32,
    ) -> Self {
        Self {
            id,
            started_at,
            finished_at: started_at,
            options: options.into(),
            star_detection: (options.metric == Metric::Hfr).then_some(options.star_detection),
            filter,
            original_position: position,
            final_position: Some(position),
            points: Vec::new(),
            fit: None,
            outcome: RunOutcome::Cancelled,
            restoration_error: None,
            steps: Vec::new(),
            curve: None,
        }
    }
}

/// Size of a retained step preview.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepPreviewInfo {
    /// Preview width in pixels.
    pub width: u16,
    /// Preview height in pixels.
    pub height: u16,
    /// Preview pixels per sensor pixel.
    pub scale: f32,
}

/// One measured step of a run, in acquisition order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FocusStep {
    /// Zero-based acquisition order.
    pub index: u16,
    /// Absolute focuser position.
    pub position: i32,
    /// The metric used for the fit. Zero when the frame showed no stars.
    pub value: f64,
    /// Stars used for the statistics. Only for the HFR metric.
    pub star_count: Option<u32>,
    /// Median star radius (HFR) in sensor pixels, as the star detection measures it. Only for the
    /// HFR metric.
    pub hfr_px: Option<f64>,
    /// Median full width at half maximum in sensor pixels. Only for the HFR metric.
    pub fwhm_px: Option<f64>,
    /// Exposure length of the frames, in seconds.
    pub exposure_s: f64,
    /// The fit excluded this step: it showed no stars, or so few that its value is noise.
    /// Settled at the end of the run, so live events only mark steps without stars.
    pub rejected: bool,
    /// Size of the preview, when one was rendered. The image can be gone from the daemon later.
    pub preview: Option<StepPreviewInfo>,
}

/// One detected star of a step preview.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StepStar {
    /// Horizontal centre in preview pixels.
    pub x: f32,
    /// Vertical centre in preview pixels.
    pub y: f32,
    /// Half-flux radius in sensor pixels. Multiply by the preview scale to draw it.
    pub hfr_px: f32,
    /// Whether the star contributed to the step's median.
    pub used: bool,
}

/// Terminal disposition of a focus run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum RunOutcome {
    /// A valid fit was applied.
    Succeeded,
    /// The caller stopped the run.
    Cancelled,
    /// A measurement, move or fit failed.
    Failed {
        /// Reason shown to the operator.
        message: String,
    },
}

/// Live measurement acquired during an autofocus run.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FocusPointEvent {
    /// Autofocus job identifier.
    pub run_id: Uuid,
    /// New point to display.
    pub point: FocusPoint,
    /// Details of the step, including its preview size.
    #[serde(default)]
    pub step: Option<FocusStep>,
}

/// Calculated optimum for an autofocus run.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct FocusFitEvent {
    /// Autofocus job identifier.
    pub run_id: Uuid,
    /// Calculated optimum, before its quality gate is applied.
    pub fit: FocusFit,
    /// The fitted curve sampled for plotting.
    #[serde(default)]
    pub curve: Option<FitCurve>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_from_before_the_star_detection_still_load() {
        let old = r#"{"stepSize": 50, "samples": 9, "metric": "hfr", "fit": "trendHyperbolic"}"#;
        let options: RunOptions = serde_json::from_str(old).unwrap();
        assert_eq!(options.star_detection, StarDetection::HocusFocus);
        let chosen: RunOptions = serde_json::from_str(r#"{"starDetection": "ferrosky"}"#).unwrap();
        assert_eq!(chosen.star_detection, StarDetection::Ferrosky);
        // Clients that know no star detection must be able to read the options of a report.
        let report = serde_json::to_value(ReportOptions::from(&chosen)).unwrap();
        assert!(report.get("starDetection").is_none());
        assert_eq!(report.as_object().unwrap().len(), 9);
    }
}
