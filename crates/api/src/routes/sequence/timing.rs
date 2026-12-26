// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/SequenceItem/Utility/WaitForTime.cs
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Conditions/AltitudeCondition.cs

//! Sequence gating against the host clock and the active observing site.

use std::time::Duration;

use ferrosky_astrometry::{
    Astrometry, IersCache,
    ephem::{Body, position},
    night,
};
use ferrosky_core::{
    CancellationToken,
    coords::{Equatorial, Horizontal, Site},
    units::Angle,
};
use ferrosky_equipment::SlewTarget;
use ferrosky_expr::Expression;
use ferrosky_profile::settings::SiteSettings;
use ferrosky_proto::{Coordinates, SlewRequest};
use ferrosky_sequencer::Node;
use jiff::{Timestamp, civil::Time, tz::TimeZone};
use serde::Deserialize;
use uuid::Uuid;

use super::host::{AppHost, message};
use super::twilight::SolarEvent;
use crate::routes::{catalog, mount};

const CLOCK_POLL: Duration = Duration::from_secs(1);
const EXPRESSION_POLL: Duration = Duration::from_secs(5);

/// Return whether this kind is a timed or astronomical wait handled by the host.
pub(super) fn is_wait(kind: &str) -> bool {
    matches!(
        kind,
        "utility.waitForTime"
            | "utility.waitUntil"
            | "utility.waitForAltitude"
            | "utility.waitForSunAltitude"
            | "utility.waitForMoonAltitude"
            | "utility.waitUntilAboveHorizon"
    )
}

/// Return whether this kind is a clock or observing condition.
pub(super) fn is_condition(kind: &str) -> bool {
    matches!(
        kind,
        "condition.time"
            | "condition.timeSpan"
            | "condition.altitude"
            | "condition.sunAltitude"
            | "condition.moonAltitude"
            | "condition.moonIllumination"
            | "condition.aboveHorizon"
    )
}

/// Wait for the chosen predicate or until the node is cancelled.
pub(super) async fn execute(
    host: &AppHost,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let predicate = Predicate::parse(host, node)?;
    let clock = host.core.clock();
    if let Predicate::Clock(schedule) = &predicate {
        let deadline = schedule.deadline(clock.now(), &clock.zone())?;
        return poll_until(cancel, CLOCK_POLL, || Ok(clock.now() >= deadline)).await;
    }
    if let Predicate::Solar(event, offset) = &predicate {
        let deadline = host
            .solar_deadlines
            .deadline(&host.core, clock.now(), *event, *offset)
            .await?;
        return poll_until(cancel, CLOCK_POLL, || Ok(clock.now() >= deadline)).await;
    }
    let interval = if matches!(predicate, Predicate::Expression(_)) {
        EXPRESSION_POLL
    } else {
        CLOCK_POLL
    };
    poll_until(cancel, interval, || {
        predicate.check(host, node.id, clock.now(), Duration::ZERO)
    })
    .await
}

/// Evaluate a condition using elapsed time since the containing block began.
pub(super) async fn condition(
    host: &AppHost,
    node: &Node,
    elapsed: Duration,
) -> Result<bool, String> {
    let predicate = Predicate::parse(host, node)?;
    let now = host.core.clock().now();
    if let Predicate::Solar(event, offset) = predicate {
        let start = now
            .checked_sub(elapsed)
            .map_err(|error| error.to_string())?;
        let deadline = host
            .solar_deadlines
            .deadline(&host.core, start, event, offset)
            .await?;
        return Ok(now < deadline);
    }
    predicate.check(host, node.id, now, elapsed)
}

/// Validate timing parameters and resolved target coordinates without waiting.
pub(super) fn validate(host: &AppHost, node: &Node) -> Result<(), String> {
    Predicate::parse(host, node).map(|_| ())
}

async fn poll_until(
    cancel: &CancellationToken,
    interval: Duration,
    mut ready: impl FnMut() -> Result<bool, String>,
) -> Result<(), String> {
    while !cancel.is_cancelled() {
        if ready()? {
            return Ok(());
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            () = tokio::time::sleep(interval) => {}
        }
    }
    Ok(())
}

enum Predicate {
    Clock(Schedule),
    Solar(SolarEvent, i32),
    Elapsed(Duration),
    Expression(Expression),
    Target(Equatorial, TargetGate),
    Body(Body, f64, Comparison),
    MoonIllumination(f64, Comparison),
}

impl Predicate {
    fn parse(host: &AppHost, node: &Node) -> Result<Self, String> {
        Ok(match node.kind.as_str() {
            "utility.waitForTime" | "condition.time" => match host.params::<TimeParams>(node)? {
                TimeParams::Wall(params) => Self::Clock(Schedule::parse(params)?),
                TimeParams::Solar(params) => Self::Solar(params.provider, params.offset_minutes),
            },
            "condition.timeSpan" => {
                let params: DurationParams = host.params(node)?;
                let duration = Duration::try_from_secs_f64(params.duration_s)
                    .map_err(|_| "durationS must be a non-negative, representable duration")?;
                Self::Elapsed(duration)
            }
            "utility.waitUntil" => {
                let params: ExpressionParams = host.params(node)?;
                Self::Expression(
                    Expression::parse(&params.expression).map_err(|error| error.to_string())?,
                )
            }
            "utility.waitForAltitude" | "condition.altitude" => {
                let params: TargetAltitudeParams = host.params(node)?;
                let minimum = altitude(params.altitude_deg)?;
                let gate = match (node.kind.as_str(), params.comparison) {
                    ("condition.altitude", None) => TargetGate::RisingOrAbove(minimum),
                    (_, comparison) => {
                        TargetGate::Altitude(minimum, comparison.unwrap_or(Comparison::Gte))
                    }
                };
                Self::Target(equatorial(params.target)?, gate)
            }
            "utility.waitUntilAboveHorizon" | "condition.aboveHorizon" => {
                let params: HorizonParams = host.params(node)?;
                let comparison = if node.kind == "condition.aboveHorizon" {
                    Comparison::Gte
                } else {
                    Comparison::Gt
                };
                Self::Target(
                    equatorial(params.target)?,
                    TargetGate::Horizon(altitude(params.offset_deg)?, comparison),
                )
            }
            "utility.waitForSunAltitude"
            | "condition.sunAltitude"
            | "utility.waitForMoonAltitude"
            | "condition.moonAltitude" => {
                let params: BodyAltitudeParams = host.params(node)?;
                let body =
                    if node.kind.ends_with("SunAltitude") || node.kind == "condition.sunAltitude" {
                        Body::Sun
                    } else {
                        Body::Moon
                    };
                Self::Body(body, altitude(params.altitude_deg)?, params.comparison)
            }
            "condition.moonIllumination" => {
                let params: IlluminationParams = host.params(node)?;
                if !(0.0..=1.0).contains(&params.illumination_fraction) {
                    return Err("illuminationFraction must be in [0, 1]".to_owned());
                }
                Self::MoonIllumination(params.illumination_fraction, params.comparison)
            }
            _ => return Err(format!("unknown time or altitude predicate {}", node.kind)),
        })
    }

    fn check(
        &self,
        host: &AppHost,
        id: Uuid,
        now: Timestamp,
        elapsed: Duration,
    ) -> Result<bool, String> {
        match self {
            Self::Clock(schedule) => {
                let start = now
                    .checked_sub(elapsed)
                    .map_err(|error| error.to_string())?;
                Ok(now < schedule.deadline(start, &host.core.clock().zone())?)
            }
            Self::Solar(..) => Err("solar deadlines require the asynchronous clock".into()),
            Self::Elapsed(duration) => Ok(elapsed < *duration),
            Self::Expression(expression) => host
                .evaluate_compiled(id, expression)?
                .to_bool()
                .map_err(|error| error.to_string()),
            Self::Target(target, gate) => {
                let profile = host.core.profiles().active();
                gate.check(
                    *target,
                    now,
                    &profile.settings.site,
                    host.core.iers().map(AsRef::as_ref),
                )
            }
            Self::Body(body, threshold, comparison) => {
                let profile = host.core.profiles().active();
                let site = configured_site(&profile.settings.site);
                let (_, horizontal) = night::local_position(
                    *body,
                    now,
                    &site,
                    host.core.iers().map(AsRef::as_ref),
                )
                .ok_or("solar-system altitude is unavailable at the current time and site")?;
                Ok(comparison.passes(horizontal.alt.deg(), *threshold))
            }
            Self::MoonIllumination(threshold, comparison) => {
                let phase = position(Body::Moon, now, None)
                    .and_then(|position| position.phase_fraction)
                    .ok_or("Moon illumination is unavailable at the current time")?;
                Ok(comparison.passes(phase, *threshold))
            }
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Comparison {
    Lt,
    Lte,
    Gt,
    Gte,
}

impl Comparison {
    fn passes(self, value: f64, limit: f64) -> bool {
        match self {
            Self::Lt => value < limit,
            Self::Lte => value <= limit,
            Self::Gt => value > limit,
            Self::Gte => value >= limit,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Provider {
    #[default]
    Local,
    Utc,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TimeParams {
    Wall(ClockParams),
    Solar(SolarParams),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SolarParams {
    provider: SolarEvent,
    #[serde(default)]
    offset_minutes: i32,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClockParams {
    time: String,
    #[serde(default)]
    provider: Provider,
    rollover_time: Option<String>,
}

struct Schedule {
    time: Time,
    provider: Provider,
    rollover: Time,
}

impl Schedule {
    fn parse(params: ClockParams) -> Result<Self, String> {
        Ok(Self {
            time: clock_time(&params.time, "time")?,
            provider: params.provider,
            rollover: params.rollover_time.as_deref().map_or_else(
                || Ok(jiff::civil::time(12, 0, 0, 0)),
                |value| clock_time(value, "rolloverTime"),
            )?,
        })
    }

    fn deadline(&self, start: Timestamp, local_zone: &TimeZone) -> Result<Timestamp, String> {
        let zone = match self.provider {
            Provider::Local => local_zone,
            Provider::Utc => &TimeZone::UTC,
        };
        let local = start.to_zoned_datetime(zone.clone());
        let date = match (local.time() < self.rollover, self.time < self.rollover) {
            (true, false) => local.date().yesterday(),
            (false, true) => local.date().tomorrow(),
            _ => Ok(local.date()),
        }
        .map_err(|error| error.to_string())?;
        Ok(zone
            .to_ambiguous_zoned_datetime(date.to_datetime(self.time))
            .compatible()
            .map_err(|error| error.to_string())?
            .timestamp())
    }
}

fn clock_time(value: &str, field: &str) -> Result<Time, String> {
    let valid_format = matches!(value.len(), 5 | 8)
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 2 | 5) {
                byte == b':'
            } else {
                byte.is_ascii_digit()
            }
        });
    if valid_format
        && (value.len() == 5 || value.as_bytes()[6] <= b'5')
        && let Ok(time) = value.parse()
    {
        return Ok(time);
    }
    Err(format!(
        "{field} must be a time in HH:MM or HH:MM:SS format"
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpressionParams {
    expression: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DurationParams {
    duration_s: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TargetAltitudeParams {
    target: Option<Coordinates>,
    altitude_deg: f64,
    comparison: Option<Comparison>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HorizonParams {
    target: Option<Coordinates>,
    #[serde(default)]
    offset_deg: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BodyAltitudeParams {
    altitude_deg: f64,
    comparison: Comparison,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct IlluminationParams {
    illumination_fraction: f64,
    comparison: Comparison,
}

enum TargetGate {
    Altitude(f64, Comparison),
    RisingOrAbove(f64),
    Horizon(f64, Comparison),
}

impl TargetGate {
    fn check(
        &self,
        target: Equatorial,
        now: Timestamp,
        settings: &SiteSettings,
        iers: Option<&IersCache>,
    ) -> Result<bool, String> {
        let site = configured_site(settings);
        let horizontal = |at| -> Horizontal {
            let (orientation, _) = Astrometry::from_iers(at, iers, None);
            orientation.to_horizontal(target, &site)
        };
        let current = horizontal(now);
        Ok(match self {
            Self::Altitude(minimum, comparison) => comparison.passes(current.alt.deg(), *minimum),
            Self::RisingOrAbove(minimum) => {
                if current.alt.deg() >= *minimum {
                    return Ok(true);
                }
                let after = now
                    .checked_add(CLOCK_POLL)
                    .map_err(|error| error.to_string())?;
                horizontal(after).alt.deg() > current.alt.deg()
            }
            Self::Horizon(offset, comparison) => {
                let mut horizon = settings.horizon.clone();
                horizon.sort_unstable_by(|a, b| a.azimuth_deg.total_cmp(&b.azimuth_deg));
                comparison.passes(
                    current.alt.deg(),
                    catalog::horizon_degrees(current.az, &horizon) + offset,
                )
            }
        })
    }
}

/// Convert the active profile's geodetic observing location.
pub(super) fn configured_site(settings: &SiteSettings) -> Site {
    Site {
        latitude: Angle::from_deg(settings.latitude_deg),
        longitude: Angle::from_deg(settings.longitude_deg),
        elevation_m: settings.elevation_m,
    }
}

fn altitude(value: f64) -> Result<f64, String> {
    if (-90.0..=90.0).contains(&value) {
        Ok(value)
    } else {
        Err("altitude or horizon offset must be in [-90, 90] degrees".to_owned())
    }
}

fn equatorial(target: Option<Coordinates>) -> Result<Equatorial, String> {
    let target =
        target.ok_or("provide target coordinates or place this item inside a deep-sky target")?;
    let slew = mount::build_slew_target(&SlewRequest {
        target: Some(target),
        alt_az: None,
        guard: None,
    })
    .map_err(message)?;
    match slew {
        SlewTarget::Equatorial(target) => Ok(target),
        SlewTarget::AltAz(_) => Err("expected equatorial coordinates".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::{
        clock::{Clock, ManualClock},
        coords::Epoch,
    };
    use ferrosky_profile::settings::HorizonPoint;

    fn instant(value: &str) -> Timestamp {
        value.parse().unwrap()
    }

    fn schedule(value: &str, provider: Provider) -> Schedule {
        Schedule::parse(ClockParams {
            time: value.to_owned(),
            provider,
            rollover_time: None,
        })
        .unwrap()
    }

    #[test]
    fn clock_waits_follow_the_observing_night_across_midnight() {
        let clock = ManualClock::new(instant("2026-09-10T23:40:00Z"));
        let next_morning = schedule("00:25", Provider::Utc);
        assert_eq!(
            next_morning.deadline(clock.now(), &clock.zone()).unwrap(),
            instant("2026-09-11T00:25:00Z"),
        );
        clock.advance(Duration::from_hours(2));
        let previous_evening = schedule("22:30:10", Provider::Utc);
        assert_eq!(
            previous_evening
                .deadline(clock.now(), &clock.zone())
                .unwrap(),
            instant("2026-09-10T22:30:10Z"),
        );
    }

    #[test]
    fn clock_validates_input_and_uses_the_selected_zone() {
        for value in ["8:00", "24:00", "08:60", "12:34:60", "12:34Z", "12:34\n"] {
            assert!(clock_time(value, "time").is_err(), "{value:?}");
        }
        let now = instant("2026-07-14T20:20:00Z");
        let berlin = TimeZone::get("Europe/Berlin").unwrap();
        assert_eq!(
            schedule("23:00", Provider::Local)
                .deadline(now, &berlin)
                .unwrap(),
            instant("2026-07-14T21:00:00Z"),
        );
        assert_eq!(
            schedule("23:00", Provider::Utc)
                .deadline(now, &berlin)
                .unwrap(),
            instant("2026-07-14T23:00:00Z"),
        );
    }

    #[test]
    fn horizon_checks_use_the_profile_mask_and_validate_coordinates() {
        let now = instant("2026-09-11T00:25:00Z");
        let polar_target = Equatorial {
            ra: Angle::from_deg(0.0),
            dec: Angle::from_deg(90.0),
            epoch: Epoch::JNow,
        };
        let mut settings = SiteSettings::default();
        assert!(
            TargetGate::Horizon(0.0, Comparison::Gt)
                .check(polar_target, now, &settings, None)
                .unwrap()
        );
        settings.horizon = vec![HorizonPoint {
            azimuth_deg: 0.0,
            altitude_deg: 65.0,
        }];
        assert!(
            !TargetGate::Horizon(0.0, Comparison::Gt)
                .check(polar_target, now, &settings, None)
                .unwrap()
        );
        assert!(equatorial(None).is_err());
        assert!(altitude(91.0).is_err());
        assert!(Comparison::Gte.passes(15.0, 15.0));
        assert!(!Comparison::Gt.passes(15.0, 15.0));
    }

    #[tokio::test]
    async fn cancellation_interrupts_the_poll_interval() {
        let cancel = CancellationToken::new();
        let running = cancel.clone();
        let (entered, observed) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut entered = Some(entered);
            poll_until(&running, Duration::from_secs(60), || {
                if let Some(entered) = entered.take() {
                    let _ = entered.send(());
                }
                Ok(false)
            })
            .await
        });
        observed.await.unwrap();
        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
