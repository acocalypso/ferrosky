// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Per-device actors.
//!
//! An actor owns one driver and is the only code that calls it. It serves commands from its
//! handles, polls the driver at `poll_interval`, and publishes a `watch` snapshot after every
//! poll or command. Long operations (exposure, slew, focuser move, filter change) are split
//! into steps so the actor keeps servicing abort commands and publishing status.

pub(crate) mod camera;
pub(crate) mod core;
pub(crate) mod dome;
pub(crate) mod filterwheel;
pub(crate) mod flat_device;
pub(crate) mod focuser;
pub(crate) mod mount;
pub(crate) mod rotator;
pub(crate) mod sensors;
pub(crate) mod switch;

pub use self::camera::spawn_camera;
pub use self::core::{ActorCtx, J2000Fn};
pub use self::dome::spawn_dome;
pub use self::filterwheel::spawn_filter_wheel;
pub use self::flat_device::spawn_flat_device;
pub use self::focuser::spawn_focuser;
pub use self::mount::{PointingModel, spawn_mount};
pub use self::rotator::spawn_rotator;
pub use self::sensors::{spawn_safety_monitor, spawn_weather};
pub use self::switch::spawn_switch;

use ferrosky_core::coords::{Epoch, Equatorial};

/// Convert equatorial coordinates of any epoch to J2000 with `ferrosky-astrometry`
/// (frame bias, IAU 2000 precession and IAU 2000B nutation).
///
/// `JNow` uses `now` as the epoch of date. Proper motion is ignored.
#[must_use]
pub fn default_to_j2000(eq: Equatorial, now: jiff::Timestamp) -> Equatorial {
    ferrosky_astrometry::transform(eq, Epoch::J2000, now)
}

pub(crate) fn default_to_j2000_fn(eq: Equatorial, now: jiff::Timestamp) -> Equatorial {
    default_to_j2000(eq, now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::units::Angle;

    fn eq(ra: f64, dec: f64, epoch: Epoch) -> Equatorial {
        Equatorial {
            ra: Angle::from_deg(ra),
            dec: Angle::from_deg(dec),
            epoch,
        }
    }

    #[test]
    fn j2000_is_identity() {
        let e = eq(10.0, 20.0, Epoch::J2000);
        assert_eq!(default_to_j2000(e, jiff::Timestamp::UNIX_EPOCH), e);
    }

    #[test]
    fn jnow_at_j2000_instant_is_identity() {
        let now = jiff::Timestamp::from_second(946_728_000).unwrap(); // 2000-01-01T12:00Z
        let r = default_to_j2000(eq(83.0, -5.0, Epoch::JNow), now);
        // True equator/equinox of date still differs from J2000 at the J2000 instant by
        // frame bias and nutation (tens of arcseconds), so allow 0.01 degrees.
        assert!((r.ra.deg() - 83.0).abs() < 1e-2);
        assert!((r.dec.deg() + 5.0).abs() < 1e-2);
    }

    #[test]
    fn jnow_2026_shifts_ra_about_a_third_of_a_degree() {
        let now = jiff::Timestamp::from_second(1_798_000_000).unwrap(); // late 2026
        let r = default_to_j2000(eq(0.3456, 0.0, Epoch::JNow), now);
        assert!(r.ra.wrap_pm180().deg().abs() < 0.02, "{}", r.ra.deg());
        assert!((r.dec.deg() + 0.15).abs() < 0.02, "{}", r.dec.deg());
    }
}
