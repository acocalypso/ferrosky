// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The night report: what a session report knows beyond its totals (API.md section 17).
//!
//! Everything here is optional on the wire: reports of older daemons have none of it.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use utoipa::ToSchema;
use uuid::Uuid;

/// What the time of the night went into. An instant belongs to exactly one use.
#[derive(
    Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(rename_all = "camelCase")]
pub enum NightUse {
    /// The shutter was open for a light frame.
    Exposure,
    /// Conditions were unsafe.
    Unsafe,
    /// Ferrosky did not run.
    Offline,
    /// Meridian flip.
    Flip,
    /// Autofocus.
    Autofocus,
    /// Slewing, centering and rotating to the target.
    Centering,
    /// Dithering, settling and starting the guider.
    Guiding,
    /// Flats, darks and other calibration frames.
    Calibration,
    /// Cooling, warming, dome, covers and other device steps.
    Devices,
    /// A step of the sequence waited for a time or an altitude.
    Waiting,
    /// Readout, saving and everything without a name.
    Other,
}

/// A stretch of the night with one use.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightSpan {
    /// What happened.
    pub kind: NightUse,
    /// Index into `targets` of an exposure span.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<u32>,
    /// Start.
    pub from: Timestamp,
    /// End.
    pub to: Timestamp,
}

/// Time spent on one use.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightTime {
    /// What happened.
    pub kind: NightUse,
    /// Seconds. The sum over all entries is the length of the session.
    pub seconds: f64,
    /// How often it happened; 0 when it cannot be counted.
    pub count: u32,
}

/// A device that was connected during the session.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct NightDevice {
    /// Slot, for example `camera`.
    pub kind: String,
    /// Name.
    pub name: String,
}

/// One saved light frame.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightFrame {
    /// Start of the exposure.
    pub at: Timestamp,
    /// Index into `targets`.
    pub target: u32,
    /// Filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<String>,
    /// Exposure time, seconds.
    pub exposure_s: f64,
    /// Median half-flux radius, pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hfr_px: Option<f64>,
    /// Median full width at half maximum, pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fwhm_px: Option<f64>,
    /// Median eccentricity, 0 (round) to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eccentricity: Option<f64>,
    /// Stars found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stars: Option<u32>,
    /// Median pixel value: the brightness of the background.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<f64>,
    /// Guiding error (RMS) during the exposure, arcseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guiding_arcsec: Option<f64>,
    /// Altitude of the telescope, degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub altitude_deg: Option<f64>,
    /// Sensor temperature, degrees Celsius.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensor_c: Option<f64>,
    /// Temperature at the focuser, or of the weather station without one, degrees Celsius.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature_c: Option<f64>,
    /// Focuser position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focuser_position: Option<i32>,
    /// Much less sharp than the frames of the same target and filter: the HFR is above 1.3 times
    /// their median.
    #[serde(default)]
    pub blurred: bool,
    /// Far fewer stars than the frames of the same target and filter: below half their median.
    #[serde(default)]
    pub few_stars: bool,
}

/// One autofocus run that fitted a curve.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightFocus {
    /// When the curve was fitted.
    pub at: Timestamp,
    /// Best position, focuser steps.
    pub position: f64,
    /// Expected value of the focus metric there (HFR in pixels, or contrast).
    pub value: f64,
    /// Quality of the fit, up to 1.
    pub r_squared: f64,
}

/// Smallest, largest and typical value of a measurement.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightRange {
    /// Smallest value.
    pub min: f64,
    /// Largest value.
    pub max: f64,
    /// Median.
    pub median: f64,
    /// Standard deviation as a share of the mean; `null` for one value or a mean of 0.
    pub variation: Option<f64>,
}

/// Quality of a set of frames. A measurement no frame had is `null`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightQuality {
    /// Half-flux radius, pixels.
    pub hfr_px: Option<NightRange>,
    /// Full width at half maximum, pixels.
    pub fwhm_px: Option<NightRange>,
    /// Eccentricity.
    pub eccentricity: Option<NightRange>,
    /// Stars per frame.
    pub stars: Option<NightRange>,
    /// Background, pixel values.
    pub background: Option<NightRange>,
    /// Guiding error, arcseconds.
    pub guiding_arcsec: Option<NightRange>,
}

/// A point of an altitude curve.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightAltitude {
    /// When.
    pub at: Timestamp,
    /// Altitude of the target, degrees.
    pub target_deg: f64,
    /// Altitude of the Moon, degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moon_deg: Option<f64>,
}

/// An earlier session with the same target.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightHistory {
    /// Its report.
    pub report_id: Uuid,
    /// When it began.
    pub opened_at: Timestamp,
    /// Frames.
    pub frames: u32,
    /// Exposure time, seconds.
    pub exposure_s: f64,
    /// Median HFR, pixels.
    pub median_hfr_px: Option<f64>,
}

/// More about one target, in the order of `SessionReport::targets`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightTarget {
    /// Start of the first frame.
    pub first_at: Timestamp,
    /// End of the last frame.
    pub last_at: Timestamp,
    /// Right ascension (J2000), degrees.
    pub ra_deg: Option<f64>,
    /// Declination (J2000), degrees.
    pub dec_deg: Option<f64>,
    /// Position angle of the frame, degrees.
    pub position_angle_deg: Option<f64>,
    /// Quality of its frames.
    pub quality: NightQuality,
    /// Altitude during the session, empty without coordinates or a site.
    pub altitude: Vec<NightAltitude>,
    /// A picture is stored: `GET /notifications/reports/{id}/pictures/{index}`.
    pub picture: bool,
    /// Earlier sessions with a target of this name, newest first.
    pub history: Vec<NightHistory>,
    /// Exposure time of all sessions with this target, this one included, seconds.
    pub total_exposure_s: f64,
    /// The same per filter; frames without a filter count under an empty name.
    pub total_by_filter: BTreeMap<String, f64>,
}

/// The details of a night.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct NightDetails {
    /// Profile that was active.
    pub profile: Option<String>,
    /// Offset of the local time to UTC at the start, minutes. Reports show local time.
    pub utc_offset_min: i32,
    /// Connected devices.
    pub devices: Vec<NightDevice>,
    /// Where the time went, largest first.
    pub time: Vec<NightTime>,
    /// Exposure time as a share of the usable time (the session without unsafe and offline
    /// time), 0 to 1. `null` for a session without usable time.
    pub yield_share: Option<f64>,
    /// The course of the night without gaps; short stretches are merged into their neighbours.
    pub spans: Vec<NightSpan>,
    /// Saved light frames in the order of their exposure, at most 3000.
    pub frames: Vec<NightFrame>,
    /// Autofocus runs that fitted a curve.
    pub autofocus: Vec<NightFocus>,
    /// Quality of all light frames.
    pub quality: NightQuality,
    /// Details per target, in the order of `targets`.
    pub targets: Vec<NightTarget>,
}

/// Language of a report page.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ReportLanguage {
    /// English.
    #[default]
    En,
    /// German.
    De,
}

/// How night reports are written (`GET` and `PUT /notifications/report-settings`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct ReportSettings {
    /// Language of the messages and of the pages that are sent or saved.
    pub language: ReportLanguage,
    /// Save each report as an HTML page in the folder `Reports` of the picture folder.
    pub save_page: bool,
    /// Attach the page to messages of channels that can carry a file (email and Discord).
    pub attach_page: bool,
}

impl Default for ReportSettings {
    fn default() -> Self {
        Self {
            language: ReportLanguage::default(),
            save_page: true,
            attach_page: true,
        }
    }
}
