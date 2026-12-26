// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! GNSS state, site sync and time sync (M14, API.md section 18).

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// State of the GNSS service.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GnssStateKind {
    /// No receiver is configured; nothing runs.
    Off,
    /// A receiver is configured and the daemon is connecting or waiting for a fix.
    Searching,
    /// A fix arrived recently.
    Fix,
    /// The receiver is unreachable or the link broke; the daemon keeps retrying.
    Error,
}

/// How the receiver obtained a position.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GnssFixQuality {
    /// Standalone GPS or GNSS fix.
    Gps,
    /// Differential fix.
    Dgps,
    /// Precise positioning service.
    Pps,
    /// Real-time kinematic, fixed.
    RtkFixed,
    /// Real-time kinematic, float.
    RtkFloat,
    /// Dead reckoning.
    Estimated,
}

/// The newest GNSS position.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GnssFixDto {
    /// Geodetic latitude in degrees, north positive.
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    pub longitude_deg: f64,
    /// Height above mean sea level in metres.
    pub elevation_m: f64,
    /// Satellite UTC of the fix, when the receiver reported a date.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc: Option<Timestamp>,
    /// Fix quality.
    pub quality: GnssFixQuality,
    /// Satellites used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub satellites: Option<u32>,
    /// Horizontal dilution of precision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdop: Option<f64>,
    /// When the daemon received the fix.
    pub received_at: Timestamp,
}

/// Body of `GET /site/gnss` and payload of the `gnss.state` topic.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GnssStateDto {
    /// Service state.
    pub state: GnssStateKind,
    /// Configured source (`nmeaSerial` or `gpsd`); absent while off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Stable kebab-case reason while the state is `error` (`gnss-link-lost`,
    /// `gnss-connect-failed`, `gnss-device-not-found`, `gnss-host-invalid`, `gnss-no-fix`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// English detail of the reason or of a missing fix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The newest fix, kept after the link broke so the age tells how stale it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<GnssFixDto>,
    /// Age of `fix` in seconds at the time of the response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix_age_s: Option<f64>,
    /// When the state last changed.
    pub since: Timestamp,
}

/// Where a site sync takes the position from.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum SiteSyncSource {
    /// The client sends its position (phone or laptop GPS) in the request.
    Device,
    /// The receiver configured under `gnss`.
    Gnss,
    /// The observing site configured in a planetarium program (M14 wave 3).
    Planetarium,
    /// The site stored in the connected mount.
    Mount,
}

/// Body of `POST /site/sync`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SiteSyncRequest {
    /// Position source.
    pub source: SiteSyncSource,
    /// Latitude in degrees (source `device`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latitude_deg: Option<f64>,
    /// Longitude in degrees (source `device`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub longitude_deg: Option<f64>,
    /// Elevation in metres (source `device`); the current site elevation is kept when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elevation_m: Option<f64>,
    /// How long source `gnss` waits for a fix, in seconds (default 30, at most 300).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_s: Option<f64>,
    /// Program to ask for source `planetarium`; the profile's `planetarium.preferred` when
    /// absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planetarium: Option<crate::PlanetariumSource>,
    /// Accept a move beyond `[site] confirmDistanceKm`.
    #[serde(default)]
    pub confirm: bool,
}

/// Result of the job `site.sync`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SiteSyncResult {
    /// Position source that was used.
    pub source: SiteSyncSource,
    /// Great-circle distance between the previous and the new site in kilometres.
    pub distance_km: f64,
    /// New latitude in degrees.
    pub latitude_deg: f64,
    /// New longitude in degrees.
    pub longitude_deg: f64,
    /// New elevation in metres.
    pub elevation_m: f64,
    /// `ETag` of the site after the sync (the value `GET /site` returns).
    pub etag: String,
    /// False when the site already had these values.
    pub changed: bool,
    /// The GNSS fix that was used (source `gnss`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fix: Option<GnssFixDto>,
    /// The planetarium program that answered (source `planetarium`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planetarium: Option<crate::PlanetariumSource>,
}

/// Where the daemon clock comes from.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TimeClockSource {
    /// The host clock, unadjusted.
    #[default]
    System,
    /// The host clock plus a daemon offset installed by a time sync.
    Offset,
}

/// Where a time sync takes the time from.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TimeSyncSource {
    /// The client sends its UTC in the request.
    Client,
    /// The satellite time of the newest GNSS fix.
    Gnss,
    /// The clock of the connected mount, for example one with GPS.
    Mount,
}

/// What a time sync may change.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TimeSyncMode {
    /// Set the host clock when `canSetHostClock`, otherwise install an offset.
    #[default]
    Auto,
    /// Set the host clock only; refused with `clock-set-not-permitted` when that is not allowed.
    Host,
    /// Install a daemon clock offset only.
    Offset,
}

/// What a time sync changed.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TimeSyncApplied {
    /// The host clock was set (Linux timedate1).
    Host,
    /// A daemon clock offset was installed.
    Offset,
    /// The difference was below `[time] minOffsetS`; nothing changed.
    None,
}

/// Body of `POST /system/time/sync`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TimeSyncRequest {
    /// Time source.
    pub source: TimeSyncSource,
    /// The client's current UTC (source `client`; required there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utc: Option<Timestamp>,
    /// Mode (default `auto`).
    #[serde(default)]
    pub mode: TimeSyncMode,
    /// Sync although an exposure or a sequence is running.
    #[serde(default)]
    pub force: bool,
}

/// Body of the answer to `POST /system/time/sync`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TimeSyncResult {
    /// What changed.
    pub applied: TimeSyncApplied,
    /// Source that was used.
    pub source: TimeSyncSource,
    /// The daemon clock was this many seconds behind the source before the sync (negative when
    /// ahead).
    pub delta_s: f64,
    /// Daemon clock offset after the sync, in seconds.
    pub offset_s: f64,
    /// The daemon clock after the sync.
    pub utc: Timestamp,
    /// Why `auto` used an offset instead of the host clock (`clock-set-not-permitted`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
}
