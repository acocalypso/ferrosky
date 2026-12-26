// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Mount DTOs.

use crate::{AltAzDto, Coordinates, EpochDto, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Pier side.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PierSideDto {
    /// East.
    East,
    /// West.
    West,
    /// Unknown.
    Unknown,
}

/// Tracking mode.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TrackingModeDto {
    /// Sidereal.
    Sidereal,
    /// Lunar.
    Lunar,
    /// Solar.
    Solar,
    /// King.
    King,
    /// Not tracking.
    Stopped,
}

/// A tracking rate on top of sidereal, for comets and asteroids: the change of each
/// coordinate in arcseconds per SI second. RA is positive with RA increasing and is not
/// multiplied by the cosine of the declination; Dec is positive northwards. Also the body of
/// `PUT /devices/mount/tracking-offset`, where zeros stop the offset.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TrackingOffsetDto {
    /// Right ascension, arcseconds per second.
    pub ra_arcsec_per_s: f64,
    /// Declination, arcseconds per second.
    pub dec_arcsec_per_s: f64,
}

/// Mount alignment mode.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AlignmentModeDto {
    /// Alt-az.
    AltAz,
    /// Polar (fork).
    Polar,
    /// German equatorial.
    GermanPolar,
}

/// Observing site.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SiteDto {
    /// Latitude, degrees.
    pub latitude_deg: f64,
    /// Longitude, degrees east.
    pub longitude_deg: f64,
    /// Elevation, metres.
    pub elevation_m: f64,
}

/// Axis rate range.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AxisRateDto {
    /// Minimum, deg/s.
    pub min_deg_s: f64,
    /// Maximum, deg/s.
    pub max_deg_s: f64,
}

/// Mount capabilities.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct MountCapabilitiesDto {
    /// Equatorial slew.
    pub can_slew: bool,
    /// Alt-az slew.
    pub can_slew_alt_az: bool,
    /// Sync.
    pub can_sync: bool,
    /// Park.
    pub can_park: bool,
    /// Unpark.
    pub can_unpark: bool,
    /// Set park position.
    pub can_set_park: bool,
    /// Find home.
    pub can_find_home: bool,
    /// Pulse guide.
    pub can_pulse_guide: bool,
    /// Set pier side.
    pub can_set_pier_side: bool,
    /// Set tracking.
    pub can_set_tracking: bool,
    /// Set a tracking rate offset.
    #[serde(default)]
    pub can_set_tracking_offset: bool,
    /// Move primary axis.
    pub can_move_primary_axis: bool,
    /// Move secondary axis.
    pub can_move_secondary_axis: bool,
    /// Axis rates.
    pub axis_rates_deg_s: Vec<AxisRateDto>,
    /// Tracking modes.
    pub tracking_modes: Vec<TrackingModeDto>,
    /// Alignment.
    pub alignment_mode: AlignmentModeDto,
    /// Coordinate system of the device.
    pub equatorial_system: EpochDto,
}

/// Mount status.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
pub struct MountStatusDto {
    /// Whether the mount knows where it points. A mount without encoders may not until the first
    /// sync; `coordinates` is then zero and must not be shown, the other position fields are
    /// null.
    #[serde(default = "yes")]
    pub pointing_known: bool,
    /// Coordinates in the device epoch.
    pub coordinates: Coordinates,
    /// J2000 copy.
    pub coordinates_j2000: Option<Coordinates>,
    /// Altitude.
    pub alt_deg: Option<f64>,
    /// Azimuth.
    pub az_deg: Option<f64>,
    /// Sidereal time, degrees.
    pub sidereal_time_deg: Option<f64>,
    /// Hour angle, degrees.
    pub hour_angle_deg: Option<f64>,
    /// Pier side.
    pub pier_side: PierSideDto,
    /// Slewing.
    pub slewing: bool,
    /// Tracking.
    pub tracking: bool,
    /// Tracking mode.
    pub tracking_mode: TrackingModeDto,
    /// Rate offset from sidereal that is active now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_offset: Option<TrackingOffsetDto>,
    /// Parked.
    pub at_park: bool,
    /// At home.
    pub at_home: bool,
    /// Pulse guiding.
    pub pulse_guiding: bool,
    /// Seconds to the meridian.
    pub time_to_meridian_s: Option<f64>,
    /// Seconds to the flip.
    pub time_to_flip_s: Option<f64>,
    /// Site.
    pub site: Option<SiteDto>,
    /// Mount UTC clock.
    pub utc: Option<Timestamp>,
    /// Mount clock minus daemon clock in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_offset_s: Option<f64>,
    /// Distance between the mount's site and the site of the active profile in kilometres.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_offset_km: Option<f64>,
    /// RA guide rate, x sidereal.
    pub guide_rate_ra_x_sidereal: Option<f64>,
    /// Dec guide rate, x sidereal.
    pub guide_rate_dec_x_sidereal: Option<f64>,
}

/// Body of `POST /devices/mount/slew` (exactly one of `target`, `altAz`).
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SlewRequest {
    /// Equatorial target.
    pub target: Option<Coordinates>,
    /// Horizontal target.
    pub alt_az: Option<AltAzDto>,
    /// Let the daemon refuse the slew when the target is below the horizon of the site
    /// (`slew-below-horizon`) or a sequence is running (`sequence-running`). Default `false`:
    /// a client that asks the user first repeats the request without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guard: Option<bool>,
}

/// Body of `POST /devices/mount/sync`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SyncRequest {
    /// Coordinates to sync to.
    pub target: Coordinates,
}

/// Body of `POST /devices/mount/time-and-site`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct MountTimeAndSiteRequest {
    /// Set the mount's clock to the daemon clock.
    pub time: bool,
    /// Send the site of the active profile.
    pub site: bool,
}

impl Default for MountTimeAndSiteRequest {
    fn default() -> Self {
        Self {
            time: true,
            site: true,
        }
    }
}

/// What became of one value sent to the mount.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MountWriteResult {
    /// The mount took it.
    Set,
    /// The mount does not take it, for example because it has GPS.
    Unsupported,
    /// Not asked for.
    Skipped,
}

/// Result of `POST /devices/mount/time-and-site`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct MountTimeAndSiteResult {
    /// The clock.
    pub time: MountWriteResult,
    /// The site.
    pub site: MountWriteResult,
}

const fn yes() -> bool {
    true
}

/// Body of `PUT /devices/mount/tracking`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct TrackingRequest {
    /// Mode (`stopped` stops).
    pub mode: TrackingModeDto,
}

/// Pulse / jog direction.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PulseDirectionDto {
    /// North.
    North,
    /// South.
    South,
    /// East.
    East,
    /// West.
    West,
}

/// Body of `POST /devices/mount/pulse`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PulseRequest {
    /// Direction.
    pub direction: PulseDirectionDto,
    /// Duration, seconds.
    pub duration_s: f64,
}
