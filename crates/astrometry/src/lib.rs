// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Astrometry for acquisition and observing.
//!
//! Precession-nutation, sidereal time and the Earth rotation angle are hand-ported from ERFA
//! (BSD-3-Clause, Copyright (C) 2013-2023 `NumFOCUS` Foundation, derived from SOFA).

pub mod aberration;
pub mod coords_atlas;
pub mod crossing;
pub mod ephem;
mod iau2006;
pub mod iers;
pub mod meridian;
pub mod night;
pub mod optics;
pub mod precession;
pub mod refraction;
pub mod sidereal;
pub mod sphere;
pub mod tilt;
pub mod time;
pub mod transform;

pub use crossing::{Crossing, CrossingDirection, CrossingError, find_crossings};
pub use iers::{Dut1, Dut1Source, IersCache};
pub use meridian::{airmass, expected_pier_side, hour_angle, time_to_meridian};
pub use refraction::{Atmosphere, to_observed_horizontal};
pub use sidereal::{
    Astrometry, local_sidereal_time, local_sidereal_time_with_dut1, to_horizontal,
    to_horizontal_with_dut1,
};
pub use time::{julian_date_tt, tai_minus_utc};
pub use transform::{j2000_to_jnow, jnow_to_j2000, transform};
