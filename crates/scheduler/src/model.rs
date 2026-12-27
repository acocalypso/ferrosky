// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The scheduler's project data model. Every type is a wire schema (camelCase, unknown fields
//! rejected); ranges are enforced by [`Project::validate`](crate::validate).

use ferrosky_sequencer::build::J2000;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[cfg(test)]
pub(crate) mod tests;

const fn yes() -> bool {
    true
}

fn new_id() -> Uuid {
    Uuid::new_v4()
}

/// A scheduler project: a set of targets that share constraints, grading and priority.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Project {
    /// Stable identifier; generated when omitted on create.
    #[serde(default = "new_id")]
    pub id: Uuid,
    /// Display name, 1 to 200 characters.
    pub name: String,
    /// Disabled projects are never planned.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Priority rank, 0 = highest; dense and maintained by the store.
    #[serde(default)]
    pub rank: u32,
    /// Minimum visit length in minutes, 1 to 600.
    #[serde(default = "default_minimum_time")]
    pub minimum_time_minutes: u32,
    /// Visibility constraints shared by all targets.
    #[serde(default)]
    pub constraints: Constraints,
    /// How exposures of one target are ordered.
    #[serde(default)]
    pub exposure_order: ExposureOrder,
    /// Frame grading rules.
    #[serde(default)]
    pub grading: GradingRules,
    /// Per-project override of the profile's rule weights.
    #[serde(default)]
    pub weights: Option<RuleWeights>,
    /// The targets, 1 to 64.
    pub targets: Vec<SchedTarget>,
    /// Free notes, at most 20000 bytes.
    #[serde(default)]
    pub notes: Option<String>,
}

const fn default_minimum_time() -> u32 {
    30
}

/// One target of a project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SchedTarget {
    /// Stable identifier; generated when omitted on create.
    #[serde(default = "new_id")]
    pub id: Uuid,
    /// Name, 1 to 200 characters; used as the frames' target name.
    pub name: String,
    /// J2000 coordinates.
    pub coordinates: J2000,
    /// Framing rotation in degrees, `[0, 360)`.
    #[serde(default)]
    pub rotation_deg: Option<f64>,
    /// Catalogue object this target was created from.
    #[serde(default)]
    pub catalog_object_id: Option<String>,
    /// Disabled targets are never planned.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The exposure goals, 1 to 16.
    pub goals: Vec<ExposureGoal>,
}

/// A wanted number of frames with one filter and camera setting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExposureGoal {
    /// Stable identifier; generated when omitted on create.
    #[serde(default = "new_id")]
    pub id: Uuid,
    /// Filter name or id of the active profile.
    #[serde(default)]
    pub filter: Option<String>,
    /// Exposure length in seconds, `(0, 3600]`.
    pub exposure_s: f64,
    /// Camera gain.
    #[serde(default)]
    pub gain: Option<i32>,
    /// Camera offset.
    #[serde(default)]
    pub offset: Option<i32>,
    /// Binning factor, 1 to 8.
    #[serde(default)]
    pub binning: Option<u32>,
    /// Number of wanted frames, 1 to 10000.
    pub wanted: u32,
    /// Disabled goals are skipped.
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Darkest twilight this goal may run in.
    #[serde(default)]
    pub twilight: TwilightLimit,
    /// Moon avoidance of this goal.
    #[serde(default)]
    pub moon: MoonAvoidance,
}

impl ExposureGoal {
    /// Static Moon tolerance score: 0 when avoidance is off, 1 when the Moon must be down,
    /// else `separation * width / (180 * 14)`. The lowest score is the most tolerant goal.
    #[must_use]
    pub fn moon_tolerance(&self) -> f64 {
        let moon = &self.moon;
        if !moon.enabled {
            0.0
        } else if moon.must_be_down {
            1.0
        } else {
            moon.separation_deg * moon.width_days / (180.0 * 14.0)
        }
    }
}

/// How dark the sky must be, with a margin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TwilightLimit {
    /// Twilight level.
    #[serde(default)]
    pub level: Twilight,
    /// Margin in minutes that shrinks the span at both ends, 0 to 120.
    #[serde(default)]
    pub offset_minutes: u32,
}

impl Default for TwilightLimit {
    fn default() -> Self {
        Self {
            level: Twilight::Astronomical,
            offset_minutes: 0,
        }
    }
}

/// Twilight level; `Any` allows the whole night including daylight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Twilight {
    /// Sun below -18 degrees.
    #[default]
    Astronomical,
    /// Sun below -12 degrees.
    Nautical,
    /// Sun below -6 degrees.
    Civil,
    /// No twilight limit.
    Any,
}

/// Age-dependent Moon avoidance of one goal.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoonAvoidance {
    /// Avoidance is evaluated only when enabled.
    #[serde(default)]
    pub enabled: bool,
    /// Separation `d` at full Moon in degrees, 0 to 180.
    #[serde(default = "default_separation")]
    pub separation_deg: f64,
    /// Lorentzian width `w` in days, 0.5 to 14.
    #[serde(default = "default_width")]
    pub width_days: f64,
    /// Optional relaxation by Moon altitude.
    #[serde(default)]
    pub relax: Option<MoonRelax>,
    /// Reject while the Moon is above `relax.maxAltDeg` (or above 0 without relax).
    #[serde(default)]
    pub must_be_down: bool,
}

const fn default_separation() -> f64 {
    60.0
}

const fn default_width() -> f64 {
    7.0
}

impl Default for MoonAvoidance {
    fn default() -> Self {
        Self {
            enabled: false,
            separation_deg: default_separation(),
            width_days: default_width(),
            relax: None,
            must_be_down: false,
        }
    }
}

/// Relaxation of Moon avoidance with Moon altitude.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MoonRelax {
    /// Width scale applied below `maxAltDeg`, 0 to 10.
    pub scale: f64,
    /// At or below this altitude avoidance is off, -15 to 90.
    pub min_alt_deg: f64,
    /// At or above this altitude avoidance is full, -15 to 90, above `minAltDeg`.
    pub max_alt_deg: f64,
}

/// Visibility constraints of a project.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Constraints {
    /// Minimum altitude in degrees, 0 to 89.
    #[serde(default = "default_min_altitude")]
    pub min_altitude_deg: f64,
    /// Maximum altitude in degrees, above the minimum, at most 90.
    #[serde(default)]
    pub max_altitude_deg: Option<f64>,
    /// Use `max(minAltitude, horizon + offset)`.
    #[serde(default = "yes")]
    pub use_horizon: bool,
    /// Offset added to the custom horizon, -10 to 30.
    #[serde(default)]
    pub horizon_offset_deg: f64,
    /// Allowed hour-angle window in hours, each -12 to 12, start before end.
    #[serde(default)]
    pub hour_angle_h: Option<[f64; 2]>,
    /// Meridian handling.
    #[serde(default)]
    pub meridian: MeridianMode,
    /// First observing night, inclusive.
    #[serde(default)]
    #[schema(value_type = Option<String>, format = Date)]
    pub start_date: Option<jiff::civil::Date>,
    /// Last observing night, inclusive.
    #[serde(default)]
    #[schema(value_type = Option<String>, format = Date)]
    pub end_date: Option<jiff::civil::Date>,
}

const fn default_min_altitude() -> f64 {
    30.0
}

impl Default for Constraints {
    fn default() -> Self {
        Self {
            min_altitude_deg: default_min_altitude(),
            max_altitude_deg: None,
            use_horizon: true,
            horizon_offset_deg: 0.0,
            hour_angle_h: None,
            meridian: MeridianMode::Flip,
            start_date: None,
            end_date: None,
        }
    }
}

/// Meridian handling of a project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum MeridianMode {
    /// A visit may cross the meridian; the sequence flips.
    #[default]
    Flip,
    /// Keep only transit plus or minus the window.
    #[schema(rename_all = "camelCase")]
    Avoid {
        /// Window half width in minutes, 1 to 360.
        window_minutes: u32,
    },
}

/// How the exposures of one target are ordered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ExposureOrder {
    /// Goal order, each until done.
    #[default]
    Batch,
    /// Each goal `framesPerSwitch` times in turn; 0 repeats the first goal until done.
    #[schema(rename_all = "camelCase")]
    Cycle {
        /// Frames per switch, 0 to 100.
        frames_per_switch: u32,
    },
    /// The most Moon tolerant goal first while the Moon is up.
    MoonTolerantFirst,
}

/// Which metrics take part in relative grading.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag per metric is the wire schema"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradedMetrics {
    /// Star count.
    #[serde(default = "yes")]
    pub star_count: bool,
    /// Half-flux radius.
    #[serde(default = "yes")]
    pub hfr: bool,
    /// Full width at half maximum.
    #[serde(default)]
    pub fwhm: bool,
    /// Star eccentricity.
    #[serde(default)]
    pub eccentricity: bool,
}

impl Default for GradedMetrics {
    fn default() -> Self {
        Self {
            star_count: true,
            hfr: true,
            fwhm: false,
            eccentricity: false,
        }
    }
}

/// Grading rules of a project.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GradingRules {
    /// Grading is applied only when enabled.
    #[serde(default)]
    pub enabled: bool,
    /// Reject frames whose guide RMS exceeds this value in arcseconds.
    #[serde(default)]
    pub max_guide_rms_arcsec: Option<f64>,
    /// Accept frames whose HFR is at or below this value in pixels, whatever the population says.
    #[serde(default)]
    pub auto_accept_hfr_px: Option<f64>,
    /// Window half width in robust sigmas, 1 to 10.
    #[serde(default = "default_sigma_k")]
    pub sigma_k: f64,
    /// Metrics under relative test.
    #[serde(default)]
    pub metrics: GradedMetrics,
    /// A value better than the median always passes.
    #[serde(default = "yes")]
    pub accept_improvement: bool,
    /// Smallest comparable population for relative tests, 3 to 100.
    #[serde(default = "default_min_samples")]
    pub min_samples: u32,
    /// Largest comparable population, at least `minSamples`, at most 500.
    #[serde(default = "default_population")]
    pub population_size: u32,
    /// Hold frames pending until this percentage of the goal is acquired, 0 to 100.
    #[serde(default)]
    pub delay_percent: u32,
}

const fn default_sigma_k() -> f64 {
    3.0
}

const fn default_min_samples() -> u32 {
    5
}

const fn default_population() -> u32 {
    30
}

impl Default for GradingRules {
    fn default() -> Self {
        Self {
            enabled: false,
            max_guide_rms_arcsec: None,
            auto_accept_hfr_px: None,
            sigma_k: default_sigma_k(),
            metrics: GradedMetrics::default(),
            accept_improvement: true,
            min_samples: default_min_samples(),
            population_size: default_population(),
            delay_percent: 0,
        }
    }
}

/// Weights of the scoring rules, 0 to 100 each; normalised by their sum when scoring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleWeights {
    /// Project priority.
    pub priority: u32,
    /// Percent complete.
    pub percent_complete: u32,
    /// Setting soonest.
    pub setting_soonest: u32,
    /// Meridian-window preference.
    pub meridian_window: u32,
    /// Switch stickiness.
    pub stickiness: u32,
    /// Moon tolerance.
    pub moon_tolerance: u32,
}

impl Default for RuleWeights {
    fn default() -> Self {
        Self {
            priority: 50,
            percent_complete: 50,
            setting_soonest: 50,
            meridian_window: 75,
            stickiness: 67,
            moon_tolerance: 0,
        }
    }
}
