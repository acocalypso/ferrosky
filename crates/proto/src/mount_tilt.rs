// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Tilt of an alt-azimuth mount whose base is not level.

use crate::Timestamp;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Body of `POST /observatory/mount-tilt`.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountTiltRequest {
    /// Exposure settings for each field.
    pub capture: crate::LiveViewRequest,
    /// Fields to measure, 3 to 8. Default 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<u8>,
    /// First azimuth in degrees, 0 to 360. The mount goes from here clockwise (through east when it
    /// starts in the north) to `azimuthToDeg`. Default: 60 degrees left of where it points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azimuth_from_deg: Option<f64>,
    /// Last azimuth in degrees, 0 to 360. Default: 120 degrees after the first one. At least 40
    /// degrees are needed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azimuth_to_deg: Option<f64>,
    /// Correct gotos and tracking with the result. Default true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compensate: Option<bool>,
}

/// Body of `PUT /devices/mount/tilt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MountTiltUpdate {
    /// Correct gotos and tracking with the measured tilt.
    pub compensate: bool,
}

/// A measured tilt.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MountTiltDto {
    /// Angle between the azimuth axis and the vertical in degrees.
    pub lean_deg: f64,
    /// Azimuth of the side where the base is low, in degrees. Raising this side levels the mount.
    pub low_side_azimuth_deg: f64,
    /// Standard error of the lean in degrees.
    pub uncertainty_deg: f64,
    /// Mean distance (RMS) between the model and the measured fields in arcseconds.
    pub residual_arcsec: f64,
    /// Zero point of the azimuth axis: sky minus mount, in degrees.
    pub azimuth_offset_deg: f64,
    /// Zero point of the altitude axis: sky minus mount, in degrees.
    pub altitude_offset_deg: f64,
    /// Solved fields.
    pub points: u8,
    /// When it was measured.
    pub measured_at: Timestamp,
}

/// How the tracking makes up for the tilt now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum MountTiltTracking {
    /// The correction is off, or nothing is measured.
    #[default]
    Off,
    /// The mount tracks at a matching rate.
    Rate,
    /// Guide pulses follow the drift.
    Pulses,
    /// The mount takes neither rates nor pulses: only gotos are corrected.
    GotoOnly,
    /// The guider corrects the drift, so the tilt correction rests.
    Guiding,
    /// Waits until the mount tracks at the sidereal rate and does not slew.
    Waiting,
    /// The drift is faster than the mount can be guided.
    TooFast,
}

/// Tilt of the mount and what is done about it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MountTiltState {
    /// The connected mount is an alt-azimuth mount, from its driver or the setting
    /// `/telescope/mountType`.
    pub applies: bool,
    /// The last measurement of this connection.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measured: Option<MountTiltDto>,
    /// Gotos and tracking are corrected.
    pub compensate: bool,
    /// How the tracking is corrected now.
    pub tracking: MountTiltTracking,
    /// Drift that the tilt causes where the mount points, in arcseconds per second on the sky.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift_arcsec_per_s: Option<f64>,
}
