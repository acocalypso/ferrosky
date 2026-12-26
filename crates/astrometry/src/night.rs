// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The observing night and its solar and lunar events at a site.
//!
//! One night is the span between two local mean solar noons. Everything that needs twilight,
//! darkness or Sun and Moon positions (the night forecast, sequence deadlines, the scheduler)
//! computes it here so the answers cannot drift apart.

use std::collections::HashMap;
use std::time::Duration;

use ferrosky_core::coords::{Horizontal, Site};
use ferrosky_core::units::Angle;
use jiff::Timestamp;

use crate::ephem::{Body, BodyPosition, position};
use crate::{Astrometry, Crossing, CrossingDirection, CrossingError, IersCache, find_crossings};

const SOLAR_DAY: i64 = 86_400;
const SOLAR_NOON: i64 = SOLAR_DAY / 2;
const SCAN_STEP: Duration = Duration::from_secs(300);

/// Solar altitude that defines a twilight level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SolarLevel {
    /// Sunrise and sunset, -0.8333 degrees.
    Horizon,
    /// Civil twilight, -6 degrees.
    Civil,
    /// Nautical twilight, -12 degrees.
    Nautical,
    /// Astronomical twilight, -18 degrees.
    Astronomical,
}

impl SolarLevel {
    /// Solar altitude threshold in degrees.
    #[must_use]
    pub const fn threshold_deg(self) -> f64 {
        match self {
            Self::Horizon => -0.8333,
            Self::Civil => -6.0,
            Self::Nautical => -12.0,
            Self::Astronomical => -18.0,
        }
    }
}

/// One observing night, from local mean solar noon to the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ObservingNight {
    /// Start (local mean noon), UTC.
    pub start: Timestamp,
    /// End (the following local mean noon), UTC.
    pub end: Timestamp,
}

/// The observing night that contains `at` for an east-positive longitude.
///
/// # Errors
///
/// Returns [`CrossingError::InvalidWindow`] when the night is outside the supported time range.
pub fn observing_night(at: Timestamp, longitude: Angle) -> Result<ObservingNight, CrossingError> {
    // Longitude gives 240 seconds of local mean solar time per degree east.
    #[allow(clippy::cast_possible_truncation)]
    let offset_seconds = (longitude.deg() * 240.0).round() as i64;
    let start = (at.as_second() + offset_seconds - SOLAR_NOON).div_euclid(SOLAR_DAY) * SOLAR_DAY
        + SOLAR_NOON
        - offset_seconds;
    let parse = |seconds| Timestamp::from_second(seconds).map_err(|_| CrossingError::InvalidWindow);
    Ok(ObservingNight {
        start: parse(start)?,
        end: parse(start + SOLAR_DAY)?,
    })
}

/// Compute the topocentric ephemeris and geometric horizontal coordinates of a body.
#[must_use]
pub fn local_position(
    body: Body,
    time: Timestamp,
    site: &Site,
    iers: Option<&IersCache>,
) -> Option<(BodyPosition, Horizontal)> {
    let position = position(body, time, Some(site))?;
    let (orientation, _) = Astrometry::from_iers(time, iers, None);
    let horizontal = orientation.to_horizontal(position.equatorial, site);
    Some((position, horizontal))
}

/// Memoised Sun altitudes, so several twilight levels of one night share their evaluations.
#[derive(Debug, Default)]
pub struct SunAltitudes {
    samples: HashMap<Timestamp, Angle>,
}

impl SunAltitudes {
    /// Create an empty cache.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Geometric Sun altitude at `time`.
    pub fn altitude(
        &mut self,
        time: Timestamp,
        site: &Site,
        iers: Option<&IersCache>,
    ) -> Option<Angle> {
        if let Some(altitude) = self.samples.get(&time) {
            return Some(*altitude);
        }
        let (_, sun) = local_position(Body::Sun, time, site, iers)?;
        self.samples.insert(time, sun.alt);
        Some(sun.alt)
    }

    /// Crossings of the Sun through `threshold_deg` in `[start, end)`.
    ///
    /// # Errors
    ///
    /// Returns the crossing search error.
    pub fn crossings(
        &mut self,
        start: Timestamp,
        end: Timestamp,
        threshold_deg: f64,
        site: &Site,
        iers: Option<&IersCache>,
    ) -> Result<Vec<Crossing>, CrossingError> {
        threshold_crossings(start, end, threshold_deg, |time| {
            self.altitude(time, site, iers)
        })
    }
}

/// Sign changes of `altitude(t) - threshold` in a window, scanned every five minutes.
///
/// # Errors
///
/// Returns the crossing search error.
pub fn threshold_crossings(
    start: Timestamp,
    end: Timestamp,
    threshold_deg: f64,
    mut altitude: impl FnMut(Timestamp) -> Option<Angle>,
) -> Result<Vec<Crossing>, CrossingError> {
    let threshold = Angle::from_deg(threshold_deg);
    find_crossings(start, end, SCAN_STEP, |time| {
        altitude(time).map(|alt| alt - threshold)
    })
}

/// Crossings of the Moon through `threshold_deg` during a night.
///
/// # Errors
///
/// Returns the crossing search error.
pub fn moon_crossings(
    night: &ObservingNight,
    site: &Site,
    iers: Option<&IersCache>,
    threshold_deg: f64,
) -> Result<Vec<Crossing>, CrossingError> {
    threshold_crossings(night.start, night.end, threshold_deg, |time| {
        local_position(Body::Moon, time, site, iers).map(|(_, horizontal)| horizontal.alt)
    })
}

/// Crossings of the Sun through the threshold of `level` during a night.
///
/// # Errors
///
/// Returns the crossing search error.
pub fn solar_crossings(
    night: &ObservingNight,
    site: &Site,
    iers: Option<&IersCache>,
    level: SolarLevel,
) -> Result<Vec<Crossing>, CrossingError> {
    SunAltitudes::new().crossings(night.start, night.end, level.threshold_deg(), site, iers)
}

/// First Sun crossing of an arbitrary threshold and direction in `window`.
///
/// # Errors
///
/// Returns the crossing search error.
pub fn solar_crossing(
    window: [Timestamp; 2],
    site: &Site,
    iers: Option<&IersCache>,
    threshold_deg: f64,
    direction: CrossingDirection,
) -> Result<Option<Timestamp>, CrossingError> {
    let [start, end] = window;
    Ok(SunAltitudes::new()
        .crossings(start, end, threshold_deg, site, iers)?
        .into_iter()
        .find(|event| event.direction == direction)
        .map(|event| event.at))
}

/// Windows during which the Sun is below the threshold of `level`, in chronological order.
///
/// A Sun that stays below it all night gives the whole night; one that never gets below gives no
/// window.
///
/// # Errors
///
/// Returns the crossing search error.
pub fn dark_windows(
    night: &ObservingNight,
    site: &Site,
    iers: Option<&IersCache>,
    level: SolarLevel,
) -> Result<Vec<[Timestamp; 2]>, CrossingError> {
    let mut sun = SunAltitudes::new();
    let events = sun.crossings(night.start, night.end, level.threshold_deg(), site, iers)?;
    let at_start = sun
        .altitude(night.start, site, iers)
        .ok_or(CrossingError::Unavailable(night.start))?;
    Ok(darkness(
        night.start,
        night.end,
        at_start.deg() < level.threshold_deg(),
        &events,
    ))
}

/// Dark spans from the crossings of a threshold and the darkness at the start.
#[must_use]
pub fn darkness(
    start: Timestamp,
    end: Timestamp,
    dark_at_start: bool,
    events: &[Crossing],
) -> Vec<[Timestamp; 2]> {
    let mut windows = Vec::new();
    let mut opening = dark_at_start.then_some(start);
    for event in events {
        match event.direction {
            CrossingDirection::Falling => opening = Some(event.at),
            CrossingDirection::Rising => {
                if let Some(start) = opening.take() {
                    windows.push([start, event.at]);
                }
            }
        }
    }
    if let Some(start) = opening {
        windows.push([start, end]);
    }
    windows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    fn munich() -> Site {
        Site {
            latitude: Angle::from_deg(48.137),
            longitude: Angle::from_deg(11.575),
            elevation_m: 520.0,
        }
    }

    #[test]
    fn local_noon_can_be_on_the_previous_utc_date() {
        let night = observing_night(time("2026-06-01T05:00:00Z"), Angle::from_deg(30.0)).unwrap();
        assert_eq!(night.start, time("2026-05-31T10:00:00Z"));
        assert_eq!(night.end, time("2026-06-01T10:00:00Z"));
    }

    #[test]
    fn darkness_covers_polar_night_and_excludes_polar_day() {
        let start = time("2026-01-01T12:00:00Z");
        let end = time("2026-01-02T12:00:00Z");
        assert_eq!(darkness(start, end, false, &[]).len(), 0);
        assert_eq!(darkness(start, end, true, &[]), vec![[start, end]]);
    }

    #[test]
    fn midlatitude_autumn_night_has_one_ordered_dark_window() {
        let night = observing_night(time("2026-09-24T22:00:00Z"), Angle::from_deg(11.575)).unwrap();
        let site = munich();
        let windows = dark_windows(&night, &site, None, SolarLevel::Astronomical).unwrap();
        let events = solar_crossings(&night, &site, None, SolarLevel::Astronomical).unwrap();
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0], [events[0].at, events[1].at]);
        let civil = dark_windows(&night, &site, None, SolarLevel::Civil).unwrap();
        assert!(civil[0][0] <= windows[0][0] && civil[0][1] >= windows[0][1]);
    }

    #[test]
    fn polar_night_is_all_dark_and_polar_day_has_none() {
        let site = Site {
            latitude: Angle::from_deg(78.0),
            longitude: Angle::from_deg(15.0),
            elevation_m: 0.0,
        };
        let winter = observing_night(time("2026-12-21T00:00:00Z"), site.longitude).unwrap();
        let windows = dark_windows(&winter, &site, None, SolarLevel::Civil).unwrap();
        assert_eq!(windows, vec![[winter.start, winter.end]]);
        let summer = observing_night(time("2026-06-21T00:00:00Z"), site.longitude).unwrap();
        let none = dark_windows(&summer, &site, None, SolarLevel::Astronomical).unwrap();
        assert_eq!(none.len(), 0);
    }
}
