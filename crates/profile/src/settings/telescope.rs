// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Telescope section.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{MAX_NAME, Violation, check_length, check_range, push};

/// Which way the site goes when a mount connects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum MountSiteSync {
    /// The mount gets the profile's site when it has none. When the two differ, the clients show
    /// it and offer both directions.
    #[default]
    Ask,
    /// The mount gets the profile's site.
    ToMount,
    /// The profile gets the mount's site.
    FromMount,
    /// Nothing.
    Never,
}

/// When the mount gets the daemon's time after connecting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum MountTimeSync {
    /// Only when the mount reports no time.
    #[default]
    WhenMissing,
    /// At every connection.
    Always,
    /// Nothing.
    Never,
}

/// How the mount moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum MountType {
    /// What the driver says. A mount that says nothing counts as equatorial.
    #[default]
    AsReported,
    /// Altitude and azimuth, whatever the driver says.
    AltAzimuth,
    /// Right ascension and declination, whatever the driver says.
    Equatorial,
}

/// What one clockwise turn of the azimuth knob does to the mount, seen from behind it while
/// facing the pole.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AzimuthKnob {
    /// The mount turns to the left.
    #[default]
    Left,
    /// The mount turns to the right.
    Right,
}

/// What one clockwise turn of the altitude knob does to the mount.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AltitudeKnob {
    /// The polar axis rises.
    #[default]
    Up,
    /// The polar axis sinks.
    Down,
}

/// Optical train description.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent switches of the profile.
pub struct TelescopeSettings {
    /// Telescope name.
    #[schema(max_length = 200)]
    pub name: String,
    /// Focal length in millimetres.
    #[schema(minimum = 1.0, maximum = 50000.0)]
    pub focal_length_mm: f64,
    /// Aperture in millimetres.
    #[schema(minimum = 1.0, maximum = 10000.0)]
    pub aperture_mm: f64,
    /// Focal ratio; derived from focal length and aperture when absent.
    #[schema(minimum = 0.1, maximum = 100.0)]
    pub focal_ratio: Option<f64>,
    /// Swap East and West for `mount.jog` and the manual direction pad (mirrored optics or a
    /// mount whose primary axis runs the other way).
    pub reverse_ra: bool,
    /// Swap North and South for `mount.jog` and the manual direction pad (for example after a
    /// meridian flip on a German equatorial mount).
    pub reverse_dec: bool,
    /// Earliest automatic meridian flip, in sidereal minutes after transit (0 to 60). Used by
    /// flip triggers that set no window of their own. There is no default for a physical mount.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 0.0, maximum = 60.0)]
    pub flip_earliest_minutes: Option<f64>,
    /// Latest automatic meridian flip, in sidereal minutes after transit (0 to 60). Stay below
    /// the point where the telescope could touch the pier or tripod.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 0.0, maximum = 60.0)]
    pub flip_latest_minutes: Option<f64>,
    /// Stop the mount this many sidereal minutes before transit until the flip (0 to 60), for a
    /// telescope that would touch the pier or tripod already before the meridian. 0 keeps tracking.
    /// This and the next two settings belong to the simple flip trigger; the programmable one has
    /// its own steps.
    #[schema(minimum = 0.0, maximum = 60.0)]
    pub flip_pause_minutes: f64,
    /// Run autofocus after the flip.
    pub flip_autofocus: bool,
    /// Show the pictures after the flip turned by half a turn, so that they look like the ones
    /// before it. Files stay as the camera delivered them.
    pub flip_rotate_image: bool,
    /// The mount driver reports its pier side the wrong way round. INDI, ASCOM and Alpaca
    /// expect `east` while the telescope points west; some drivers report the opposite.
    pub pier_side_reversed: bool,
    /// How the mount moves. The tilt of the base is only measured for an alt-azimuth mount.
    pub mount_type: MountType,
    /// Which way the site goes when the mount connects.
    pub mount_site_sync: MountSiteSync,
    /// When the mount gets the daemon's time.
    pub mount_time_sync: MountTimeSync,
    /// Arcminutes that one turn of the azimuth knob of the mount moves the polar axis. With it the
    /// polar alignment says how many turns are left.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 0.1, maximum = 6000.0)]
    pub azimuth_knob_arcmin_per_turn: Option<f64>,
    /// Direction of the mount for a clockwise turn of the azimuth knob.
    pub azimuth_knob_clockwise: AzimuthKnob,
    /// Arcminutes that one turn of the altitude knob of the mount moves the polar axis.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 0.1, maximum = 6000.0)]
    pub altitude_knob_arcmin_per_turn: Option<f64>,
    /// Direction of the polar axis for a clockwise turn of the altitude knob.
    pub altitude_knob_clockwise: AltitudeKnob,
}

impl Default for TelescopeSettings {
    fn default() -> Self {
        Self {
            name: "RedCat 51".into(),
            focal_length_mm: 250.0,
            aperture_mm: 51.0,
            focal_ratio: None,
            reverse_ra: false,
            reverse_dec: false,
            flip_earliest_minutes: None,
            flip_latest_minutes: None,
            flip_pause_minutes: 0.0,
            flip_autofocus: false,
            flip_rotate_image: false,
            pier_side_reversed: false,
            mount_type: MountType::default(),
            mount_site_sync: MountSiteSync::default(),
            mount_time_sync: MountTimeSync::default(),
            azimuth_knob_arcmin_per_turn: None,
            azimuth_knob_clockwise: AzimuthKnob::default(),
            altitude_knob_arcmin_per_turn: None,
            altitude_knob_clockwise: AltitudeKnob::default(),
        }
    }
}

impl TelescopeSettings {
    /// Explicit focal ratio, else focal length / aperture.
    #[must_use]
    pub fn effective_focal_ratio(&self) -> f64 {
        self.focal_ratio
            .unwrap_or(self.focal_length_mm / self.aperture_mm)
    }

    /// Clockwise turns of the azimuth and altitude knob that correct a polar alignment error,
    /// negative for the other way. `None` for a knob whose travel is unknown. A positive azimuth
    /// error asks for a move to the left; a positive altitude error for a move down in the north and
    /// up in the south.
    #[must_use]
    pub fn knob_turns(&self, azimuth: f64, altitude: f64, northern: bool) -> [Option<f64>; 2] {
        let turns = |arcmin: f64, per_turn: Option<f64>, clockwise: bool| {
            per_turn.map(|per_turn| arcmin / if clockwise { per_turn } else { -per_turn })
        };
        [
            turns(
                azimuth,
                self.azimuth_knob_arcmin_per_turn,
                self.azimuth_knob_clockwise == AzimuthKnob::Left,
            ),
            turns(
                altitude,
                self.altitude_knob_arcmin_per_turn,
                (self.altitude_knob_clockwise == AltitudeKnob::Down) == northern,
            ),
        ]
    }

    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_length(out, p, "name", &self.name, MAX_NAME);
        check_range(out, p, "focalLengthMm", self.focal_length_mm, 1.0, 50_000.0);
        check_range(out, p, "apertureMm", self.aperture_mm, 1.0, 10_000.0);
        if let Some(r) = self.focal_ratio {
            check_range(out, p, "focalRatio", r, 0.1, 100.0);
        }
        for (field, arcmin) in [
            (
                "azimuthKnobArcminPerTurn",
                self.azimuth_knob_arcmin_per_turn,
            ),
            (
                "altitudeKnobArcminPerTurn",
                self.altitude_knob_arcmin_per_turn,
            ),
        ] {
            if let Some(arcmin) = arcmin {
                check_range(out, p, field, arcmin, 0.1, 6_000.0);
            }
        }
        for (field, minutes) in [
            ("flipEarliestMinutes", self.flip_earliest_minutes),
            ("flipLatestMinutes", self.flip_latest_minutes),
        ] {
            if let Some(minutes) = minutes {
                check_range(out, p, field, minutes, 0.0, 60.0);
            }
        }
        check_range(
            out,
            p,
            "flipPauseMinutes",
            self.flip_pause_minutes,
            0.0,
            60.0,
        );
        if let (Some(earliest), Some(latest)) =
            (self.flip_earliest_minutes, self.flip_latest_minutes)
            && earliest > latest
        {
            push(
                out,
                &format!("{p}/flipLatestMinutes"),
                "must not be before flipEarliestMinutes".into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knob_turns_follow_the_direction_of_the_knob_and_the_hemisphere() {
        let mut scope = TelescopeSettings::default();
        assert_eq!(scope.knob_turns(30.0, 30.0, true), [None, None]);
        scope.azimuth_knob_arcmin_per_turn = Some(60.0);
        scope.altitude_knob_arcmin_per_turn = Some(20.0);
        // Clockwise is left and up: left for +30, and down against the clock for +30 in the north.
        assert_eq!(scope.knob_turns(30.0, 30.0, true), [Some(0.5), Some(-1.5)]);
        assert_eq!(scope.knob_turns(30.0, 30.0, false), [Some(0.5), Some(1.5)]);
        scope.azimuth_knob_clockwise = AzimuthKnob::Right;
        scope.altitude_knob_clockwise = AltitudeKnob::Down;
        assert_eq!(scope.knob_turns(-30.0, 30.0, true), [Some(0.5), Some(1.5)]);
        let mut out = Vec::new();
        scope.azimuth_knob_arcmin_per_turn = Some(0.0);
        scope.validate("/telescope", &mut out);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn the_flip_window_must_be_ordered_and_within_an_hour() {
        let check = |earliest, latest| {
            let mut out = Vec::new();
            TelescopeSettings {
                flip_earliest_minutes: earliest,
                flip_latest_minutes: latest,
                ..TelescopeSettings::default()
            }
            .validate("/telescope", &mut out);
            out.len()
        };
        assert_eq!(check(None, None), 0);
        assert_eq!(check(Some(5.0), Some(10.0)), 0);
        assert_eq!(check(Some(10.0), Some(5.0)), 1);
        assert_eq!(check(Some(0.0), Some(61.0)), 1);
    }
}
