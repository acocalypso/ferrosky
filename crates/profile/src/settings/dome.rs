// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Measured geometry and motion limits for software dome synchronization.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range};

/// Measurements relative to the center of the dome and the mount axes.
///
/// Software dome following projects the telescope's optical axis onto a sphere of
/// `radius_mm` and turns the slit to where the axis leaves the dome (N.I.N.A.'s
/// `DomeSynchronization` model). All lengths are millimetres. The mount offsets locate the
/// intersection of the mount axes relative to the dome centre (the centre of the sphere at the
/// height where the dome hemisphere begins). When the profile has no `dome` section, following
/// is refused for real devices and the simulator uses a centred 1 m dome.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct DomeSettings {
    /// Radius of the dome sphere in mm, 1 to 100 000. Required; there is no usable default.
    #[schema(minimum = 1.0, maximum = 100_000.0)]
    pub radius_mm: f64,
    /// Offset of the mount-axes intersection from the dome centre toward north, in mm
    /// (negative is south). In the southern hemisphere it is still measured toward north.
    #[schema(minimum = -100_000.0, maximum = 100_000.0)]
    pub mount_north_mm: f64,
    /// Offset of the mount-axes intersection from the dome centre toward east, in mm
    /// (negative is west).
    #[schema(minimum = -100_000.0, maximum = 100_000.0)]
    pub mount_east_mm: f64,
    /// Height of the mount-axes intersection above the dome centre, in mm (negative is below).
    #[schema(minimum = -100_000.0, maximum = 100_000.0)]
    pub mount_up_mm: f64,
    /// German equatorial mounts: distance from the RA/Dec axes intersection along the
    /// declination axis to the optical axis, in mm. Must be zero for alt-az and fork mounts.
    #[schema(minimum = -100_000.0, maximum = 100_000.0)]
    pub gem_axis_mm: f64,
    /// Fork mounts on a wedge: horizontal distance from the declination axis base to the
    /// optical axis, in mm, positive to the right when facing the pole.
    #[schema(minimum = -100_000.0, maximum = 100_000.0)]
    pub dec_offset_mm: f64,
    /// Side-by-side saddles: offset of the optical axis from the saddle centre, in mm,
    /// positive to the right as in N.I.N.A.'s "lateral axis" setting.
    #[schema(minimum = -100_000.0, maximum = 100_000.0)]
    pub lateral_axis_mm: f64,
    /// Largest difference between the dome and the computed slit azimuth that is tolerated
    /// before the dome is moved, in degrees (0.001 to 30, default 2).
    #[schema(minimum = 0.001, maximum = 30.0)]
    pub azimuth_tolerance_deg: f64,
    /// Longest wait for earlier motion to finish and the dome to align, in seconds
    /// (1 to 900, default 120).
    #[schema(minimum = 1.0, maximum = 900.0)]
    pub sync_timeout_s: f64,
}

impl Default for DomeSettings {
    fn default() -> Self {
        Self {
            radius_mm: 0.0,
            mount_north_mm: 0.0,
            mount_east_mm: 0.0,
            mount_up_mm: 0.0,
            gem_axis_mm: 0.0,
            dec_offset_mm: 0.0,
            lateral_axis_mm: 0.0,
            azimuth_tolerance_deg: 2.0,
            sync_timeout_s: 120.0,
        }
    }
}

impl DomeSettings {
    /// Append range violations under `parent`; each offset must lie inside the dome radius.
    pub(crate) fn validate(&self, parent: &str, out: &mut Vec<Violation>) {
        check_range(out, parent, "radiusMm", self.radius_mm, 1.0, 100_000.0);
        for (field, value) in [
            ("mountNorthMm", self.mount_north_mm),
            ("mountEastMm", self.mount_east_mm),
            ("mountUpMm", self.mount_up_mm),
            ("gemAxisMm", self.gem_axis_mm),
            ("decOffsetMm", self.dec_offset_mm),
            ("lateralAxisMm", self.lateral_axis_mm),
        ] {
            check_range(out, parent, field, value, -self.radius_mm, self.radius_mm);
        }
        check_range(
            out,
            parent,
            "azimuthToleranceDeg",
            self.azimuth_tolerance_deg,
            0.001,
            30.0,
        );
        check_range(out, parent, "syncTimeoutS", self.sync_timeout_s, 1.0, 900.0);
    }
}
