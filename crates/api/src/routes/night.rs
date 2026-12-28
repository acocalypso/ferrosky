// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Observing night, twilight and Moon visibility at the active site.

use axum::extract::State;
use ferrosky_app::CoreHandle;
use ferrosky_astrometry::ephem::Body;
use ferrosky_astrometry::night::{
    SolarLevel, SunAltitudes, darkness, local_position, moon_crossings, observing_night,
};
use ferrosky_astrometry::{Crossing, CrossingDirection, CrossingError, IersCache};
use ferrosky_core::coords::Site;
use ferrosky_core::units::Angle;
use ferrosky_proto::night::{DarkWindow, NightCrossings, NightForecast, NightMoon, NightQuery};
use ferrosky_proto::{Problem, ProblemCode, Scope};
use jiff::Timestamp;
use utoipa::OpenApi;

use crate::extract::{Json, Query};
use crate::server::RouteTable;
use crate::{ApiProblem, ApiResult, route};

/// Observing-night API and wire schemas.
#[derive(OpenApi)]
#[openapi(
    paths(get_night),
    components(schemas(NightForecast, NightCrossings, NightMoon, DarkWindow))
)]
pub struct Doc;

/// Register the observing-night endpoint.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    route!(RouteTable::new(), GET "/night" => get_night, Scope::Read)
}

/// Tonight's sunset, twilight, dark hours and moon at the observing site.
#[utoipa::path(
    get,
    path = "/night",
    params(NightQuery),
    responses(
        (status = 200, body = NightForecast),
        (status = 400, body = Problem, content_type = "application/problem+json"),
        (status = 503, body = Problem, content_type = "application/problem+json")
    ),
    security(("bearer" = ["read"]))
)]
async fn get_night(
    State(core): State<CoreHandle>,
    Query(query): Query<NightQuery>,
) -> ApiResult<Json<NightForecast>> {
    let at = query.at.map_or_else(|| core.clock().now(), |at| at.0);
    let profile = core.profiles().active();
    let configured = &profile.settings.site;
    let site = Site {
        latitude: Angle::from_deg(configured.latitude_deg),
        longitude: Angle::from_deg(configured.longitude_deg),
        elevation_m: configured.elevation_m,
    };
    let site_configured = Some(configured.is_configured());
    let iers = core.iers().cloned();
    let night = tokio::task::spawn_blocking(move || forecast(at, &site, iers.as_deref()))
        .await
        .map_err(|_| ApiProblem::new(ProblemCode::Internal, "night calculation was interrupted"))?
        .map_err(problem)?;
    Ok(Json(NightForecast {
        site_configured,
        ..night
    }))
}

pub(super) fn problem(error: CrossingError) -> ApiProblem {
    match error {
        CrossingError::InvalidWindow => {
            ApiProblem::new(ProblemCode::InvalidArgument, error.to_string())
                .with_reason("night-window-invalid", &[])
        }
        CrossingError::Unavailable(_) | CrossingError::EvaluationLimit => {
            ApiProblem::new(ProblemCode::Unavailable, error.to_string())
                .with_reason("night-unavailable", &[])
        }
    }
}

fn forecast(
    at: Timestamp,
    site: &Site,
    iers: Option<&IersCache>,
) -> Result<NightForecast, CrossingError> {
    let night = observing_night(at, site.longitude)?;
    let (start, end) = (night.start, night.end);
    let mut sun = SunAltitudes::new();
    let mut solar =
        |level: SolarLevel| sun.crossings(start, end, level.threshold_deg(), site, iers);
    let sun_horizon = solar(SolarLevel::Horizon)?;
    let civil = solar(SolarLevel::Civil)?;
    let nautical = solar(SolarLevel::Nautical)?;
    let astronomical = solar(SolarLevel::Astronomical)?;
    let sun_at_start = sun
        .altitude(start, site, iers)
        .ok_or(CrossingError::Unavailable(start))?;
    let dark_windows = darkness(
        start,
        end,
        sun_at_start.deg() < SolarLevel::Astronomical.threshold_deg(),
        &astronomical,
    )
    .into_iter()
    .map(|[start, end]| DarkWindow {
        start: start.into(),
        end: end.into(),
    })
    .collect();
    let (moon_position, moon) =
        local_position(Body::Moon, at, site, iers).ok_or(CrossingError::Unavailable(at))?;
    let moon_events = moon_crossings(&night, site, iers, SolarLevel::Horizon.threshold_deg())?;
    Ok(NightForecast {
        at: at.into(),
        window_start: start.into(),
        window_end: end.into(),
        sun_horizon: crossings(&sun_horizon),
        civil: crossings(&civil),
        nautical: crossings(&nautical),
        astronomical: crossings(&astronomical),
        dark_windows,
        moon: NightMoon {
            altitude_deg: moon.alt.deg(),
            azimuth_deg: moon.az.deg(),
            illumination_fraction: moon_position.phase_fraction,
            horizon: crossings(&moon_events),
        },
        site_configured: None,
    })
}

/// The longest dark stretch of the observing night: astronomical darkness, else the deepest
/// twilight that the night reaches, else the whole night.
pub(super) fn darkest_span(
    at: Timestamp,
    site: &Site,
    iers: Option<&IersCache>,
) -> Result<[Timestamp; 2], CrossingError> {
    let night = observing_night(at, site.longitude)?;
    let (start, end) = (night.start, night.end);
    let mut sun = SunAltitudes::new();
    let at_start = sun
        .altitude(start, site, iers)
        .ok_or(CrossingError::Unavailable(start))?
        .deg();
    for level in [
        SolarLevel::Astronomical,
        SolarLevel::Nautical,
        SolarLevel::Civil,
        SolarLevel::Horizon,
    ] {
        let limit = level.threshold_deg();
        let events = sun.crossings(start, end, limit, site, iers)?;
        let longest = darkness(start, end, at_start < limit, &events)
            .into_iter()
            .max_by_key(|[from, to]| to.duration_since(*from));
        if let Some(span) = longest {
            return Ok(span);
        }
    }
    Ok([start, end])
}

fn crossings(events: &[Crossing]) -> NightCrossings {
    let mut result = NightCrossings {
        rising: Vec::new(),
        falling: Vec::new(),
    };
    for event in events {
        match event.direction {
            CrossingDirection::Rising => result.rising.push(event.at.into()),
            CrossingDirection::Falling => result.falling.push(event.at.into()),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn time(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    #[test]
    fn forecasts_solar_twilight_and_moon_for_a_midlatitude_site() {
        let at = time("2026-09-24T22:00:00Z");
        let site = Site {
            latitude: Angle::from_deg(48.137),
            longitude: Angle::from_deg(11.575),
            elevation_m: 520.0,
        };
        let result = forecast(at, &site, None).unwrap();
        assert_eq!(result.sun_horizon.falling.len(), 1);
        assert_eq!(result.astronomical.rising.len(), 1);
        assert!(result.sun_horizon.falling[0] <= result.civil.falling[0]);
        assert!(result.civil.falling[0] <= result.nautical.falling[0]);
        assert!(result.nautical.falling[0] <= result.astronomical.falling[0]);
        assert_eq!(result.dark_windows.len(), 1);
        assert_eq!(result.dark_windows[0].start, result.astronomical.falling[0]);
        assert_eq!(result.dark_windows[0].end, result.astronomical.rising[0]);
        assert!((0.0..=1.0).contains(&result.moon.illumination_fraction.unwrap()));
    }
}
