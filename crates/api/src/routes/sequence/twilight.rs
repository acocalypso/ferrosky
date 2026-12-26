// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Solar deadlines use the observing site's twilight crossings.

use std::collections::HashMap;

use ferrosky_app::CoreHandle;
use ferrosky_astrometry::{CrossingDirection, IersCache, ephem::Body};
use ferrosky_core::{coords::Site, units::Angle};
use jiff::{SignedDuration, Timestamp, civil, tz::TimeZone};
use serde::Deserialize;
use tokio::sync::Mutex;

use ferrosky_astrometry::night;

#[derive(Clone, Copy, Deserialize, Eq, Hash, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) enum SolarEvent {
    Sunrise,
    Sunset,
    CivilDawn,
    CivilDusk,
    NauticalDawn,
    NauticalDusk,
    AstronomicalDawn,
    AstronomicalDusk,
}

impl SolarEvent {
    fn crossing(self) -> (f64, CrossingDirection) {
        let threshold = match self {
            Self::Sunrise | Self::Sunset => -0.8333,
            Self::CivilDawn | Self::CivilDusk => -6.0,
            Self::NauticalDawn | Self::NauticalDusk => -12.0,
            Self::AstronomicalDawn | Self::AstronomicalDusk => -18.0,
        };
        let direction = match self {
            Self::Sunrise | Self::CivilDawn | Self::NauticalDawn | Self::AstronomicalDawn => {
                CrossingDirection::Rising
            }
            _ => CrossingDirection::Falling,
        };
        (threshold, direction)
    }
}

type CrossingKey = (SolarEvent, [u64; 3], [Timestamp; 2]);

/// Run-scoped cache of solar deadlines per event, site and observing night.
#[derive(Default)]
pub(super) struct SolarDeadlines(Mutex<HashMap<CrossingKey, Timestamp>>);

impl SolarDeadlines {
    /// Deadline of `event` plus `offset_minutes` during the observing night containing `start`.
    ///
    /// The night runs from local mean noon at the active site's longitude to the next one, so
    /// the result does not depend on the daemon's time zone. When the event does not occur
    /// that night (polar day or night), the deadline is the start of the night if the Sun is
    /// already past the event's altitude in its direction, otherwise the end of the night.
    pub(super) async fn deadline(
        &self,
        core: &CoreHandle,
        start: Timestamp,
        event: SolarEvent,
        offset_minutes: i32,
    ) -> Result<Timestamp, String> {
        let profile = core.profiles().active();
        let configured = &profile.settings.site;
        let site = Site {
            latitude: Angle::from_deg(configured.latitude_deg),
            longitude: Angle::from_deg(configured.longitude_deg),
            elevation_m: configured.elevation_m,
        };
        let window = observing_night(start, configured.longitude_deg)?;
        let key = (
            event,
            [
                configured.latitude_deg.to_bits(),
                configured.longitude_deg.to_bits(),
                configured.elevation_m.to_bits(),
            ],
            window,
        );
        let mut deadlines = self.0.lock().await;
        let deadline = if let Some(deadline) = deadlines.get(&key) {
            *deadline
        } else {
            let iers = core.iers().cloned();
            let deadline = tokio::task::spawn_blocking(move || {
                event_deadline(window, &site, iers.as_deref(), event)
            })
            .await
            .map_err(|error| error.to_string())??;
            if deadlines.len() >= 32 {
                deadlines.clear();
            }
            deadlines.insert(key, deadline);
            deadline
        };
        deadline
            .checked_add(SignedDuration::from_secs(i64::from(offset_minutes) * 60))
            .map_err(|error| error.to_string())
    }
}

/// Solar event time in `window`, or the window edge it degenerates to when the event is absent.
fn event_deadline(
    window: [Timestamp; 2],
    site: &Site,
    iers: Option<&IersCache>,
    event: SolarEvent,
) -> Result<Timestamp, String> {
    let (altitude, direction) = event.crossing();
    if let Some(crossing) = night::solar_crossing(window, site, iers, altitude, direction)
        .map_err(|error| error.to_string())?
    {
        return Ok(crossing);
    }
    // Local midnight represents the night: a Sun that stays past the threshold in the
    // event's direction means the event has effectively happened already.
    let midnight = window[0]
        .checked_add(SignedDuration::from_hours(12))
        .map_err(|error| error.to_string())?;
    let (_, sun) = night::local_position(Body::Sun, midnight, site, iers)
        .ok_or("solar altitude is unavailable for this observing night")?;
    let above = sun.alt.deg() >= altitude;
    let passed = match direction {
        CrossingDirection::Rising => above,
        CrossingDirection::Falling => !above,
    };
    tracing::warn!(
        threshold_deg = altitude,
        sun_altitude_deg = sun.alt.deg(),
        passed,
        "the selected solar event does not occur during this observing night; using the night's {} as its deadline",
        if passed { "start" } else { "end" },
    );
    Ok(if passed { window[0] } else { window[1] })
}

/// Observing night containing `start`: local mean noon at `longitude_deg` (east positive) to
/// the following local mean noon, in UTC.
pub(super) fn observing_night(
    start: Timestamp,
    longitude_deg: f64,
) -> Result<[Timestamp; 2], String> {
    if !(-180.0..=180.0).contains(&longitude_deg) {
        return Err("site longitude must be in [-180, 180] degrees".into());
    }
    let offset = SignedDuration::try_from_secs_f64(longitude_deg * 240.0)
        .map_err(|error| error.to_string())?;
    let local = start
        .checked_add(offset)
        .map_err(|error| error.to_string())?
        .to_zoned_datetime(TimeZone::UTC);
    let noon = civil::time(12, 0, 0, 0);
    let date = if local.time() < noon {
        local
            .date()
            .yesterday()
            .map_err(|error| error.to_string())?
    } else {
        local.date()
    };
    let begin = date
        .to_datetime(noon)
        .to_zoned_datetime(TimeZone::UTC)
        .map_err(|error| error.to_string())?
        .timestamp()
        .checked_sub(offset)
        .map_err(|error| error.to_string())?;
    let end = begin
        .checked_add(SignedDuration::from_hours(24))
        .map_err(|error| error.to_string())?;
    Ok([begin, end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(latitude_deg: f64, longitude_deg: f64) -> Site {
        Site {
            latitude: Angle::from_deg(latitude_deg),
            longitude: Angle::from_deg(longitude_deg),
            elevation_m: 0.0,
        }
    }

    fn at(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    fn deadline(start: &str, site: &Site, event: SolarEvent) -> Timestamp {
        let window = observing_night(at(start), site.longitude.deg()).unwrap();
        event_deadline(window, site, None, event).unwrap()
    }

    #[test]
    fn the_night_follows_local_mean_noon_at_the_site() {
        // Greenwich: a morning start belongs to the previous evening's night.
        let window = observing_night(at("2026-03-29T04:00:00Z"), 0.0).unwrap();
        assert_eq!(
            window,
            [at("2026-03-28T12:00:00Z"), at("2026-03-29T12:00:00Z")]
        );
        // Hawaii (155.5 W): local mean noon is 22:22 UTC.
        let window = observing_night(at("2026-07-01T08:00:00Z"), -155.5).unwrap();
        assert_eq!(
            window,
            [at("2026-06-30T22:22:00Z"), at("2026-07-01T22:22:00Z")]
        );
        let window = observing_night(at("2026-07-01T23:00:00Z"), -155.5).unwrap();
        assert_eq!(window[0], at("2026-07-01T22:22:00Z"));
        assert!(observing_night(at("2026-07-01T23:00:00Z"), 200.0).is_err());
    }

    #[test]
    fn twilight_at_a_site_far_from_the_daemon_zone_uses_the_site_night() {
        // Mauna Kea, 2026-06-30 local night. Sunset is near 05:15 UTC and sunrise near
        // 15:50 UTC on 1 July; a Europe-based daemon zone would split this night at 10:00 UTC.
        let mauna_kea = site(19.82, -155.47);
        let start = "2026-07-01T08:00:00Z";
        let sunset = deadline(start, &mauna_kea, SolarEvent::Sunset);
        let sunrise = deadline(start, &mauna_kea, SolarEvent::Sunrise);
        assert!(
            sunset > at("2026-07-01T05:00:00Z") && sunset < at("2026-07-01T05:30:00Z"),
            "{sunset}"
        );
        assert!(
            sunrise > at("2026-07-01T15:35:00Z") && sunrise < at("2026-07-01T16:05:00Z"),
            "{sunrise}"
        );
        let dusk = deadline(start, &mauna_kea, SolarEvent::AstronomicalDusk);
        let dawn = deadline(start, &mauna_kea, SolarEvent::AstronomicalDawn);
        assert!(sunset < dusk && dusk < dawn && dawn < sunrise);
    }

    #[test]
    fn polar_day_and_night_resolve_to_the_edges_of_the_night() {
        // Longyearbyen (78.2 N, 15.6 E).
        let svalbard = site(78.2, 15.6);
        let summer = "2026-06-21T22:00:00Z";
        let window = observing_night(at(summer), 15.6).unwrap();
        // Midnight sun: it never gets dark, so dusk never arrives and dawn has already passed.
        assert_eq!(
            deadline(summer, &svalbard, SolarEvent::AstronomicalDusk),
            window[1]
        );
        assert_eq!(deadline(summer, &svalbard, SolarEvent::Sunset), window[1]);
        assert_eq!(
            deadline(summer, &svalbard, SolarEvent::NauticalDawn),
            window[0]
        );
        assert_eq!(deadline(summer, &svalbard, SolarEvent::Sunrise), window[0]);

        let winter = "2026-12-21T22:00:00Z";
        let window = observing_night(at(winter), 15.6).unwrap();
        // Polar night: the Sun stays below the horizon all day, so sunset has already passed
        // and sunrise does not come before the night ends.
        assert_eq!(deadline(winter, &svalbard, SolarEvent::Sunset), window[0]);
        assert_eq!(deadline(winter, &svalbard, SolarEvent::Sunrise), window[1]);
        // The Sun reaches about -11.6 degrees at local noon: civil twilight never occurs,
        // but astronomical dawn is a real crossing during the morning.
        assert_eq!(
            deadline(winter, &svalbard, SolarEvent::CivilDusk),
            window[0]
        );
        let dawn = deadline(winter, &svalbard, SolarEvent::AstronomicalDawn);
        assert!(window[0] < dawn && dawn < window[1], "{dawn}");
    }
}
