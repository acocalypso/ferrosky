// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Site sync (job `site.sync`) and time sync (M14, T138 and T139).
//!
//! A site sync writes the site through the same path as `PUT /site`
//! ([`CoreHandle::replace_site`]). A sequence that is already running keeps the site it cached
//! when it started its current target; it picks up the new site at its next target.

use super::{CoreHandle, Preemption};
use crate::gnss::fix_dto;
use crate::jobs::{JobError, JobOutcome, JobSnapshot, ResourceId};
use crate::planetarium::PlanetariumFailure;
use crate::timesync::TimeSyncError;
use ferrosky_core::error::ErrorKind;
use ferrosky_profile::settings::SiteSettings;
use ferrosky_profile::{Profile, ProfileError, Violation};
use ferrosky_proto::{
    SiteSyncRequest, SiteSyncResult, SiteSyncSource, TimeSyncRequest, TimeSyncResult,
    TimeSyncSource,
};
use serde_json::{Map, json};
use std::sync::Arc;
use std::time::Duration;

/// Default wait of a GNSS site sync for a fix.
pub const DEFAULT_GNSS_TIMEOUT_S: f64 = 30.0;
/// Longest accepted wait for a fix.
pub const MAX_GNSS_TIMEOUT_S: f64 = 300.0;

const EARTH_RADIUS_KM: f64 = 6371.0088;

/// Why a site sync was refused before or while it ran.
#[derive(Debug, thiserror::Error)]
pub enum SiteSyncError {
    /// The request is not valid (pointers relative to the request body).
    #[error("the sync request is invalid")]
    Invalid(Vec<Violation>),
    /// The move exceeds `[site] confirmDistanceKm` and `confirm` is not set.
    #[error("the new site is {distance_km:.1} km away; confirm the move")]
    FarMove {
        /// Distance of the move.
        distance_km: f64,
        /// The configured limit.
        limit_km: f64,
    },
    /// Source `gnss` was requested without a configured receiver.
    #[error("no GNSS receiver is configured")]
    GnssNotConfigured,
    /// Source `planetarium` found no program to ask (no `planetarium` argument and no preferred
    /// program in the profile).
    #[error("no planetarium program is configured")]
    PlanetariumNotConfigured,
    /// Source `mount` was requested and no connected mount reports a site.
    #[error("no connected mount knows its site")]
    MountNoSite,
    /// The profile store refused the new site.
    #[error(transparent)]
    Profile(#[from] ProfileError),
    /// The job manager refused the job.
    #[error(transparent)]
    Job(#[from] JobError),
}

/// Why a time sync was refused.
#[derive(Debug, thiserror::Error)]
pub enum TimeSyncFailure {
    /// The request is not valid.
    #[error("{1}")]
    Invalid(&'static str, String),
    /// An exposure or a sequence is running and `force` is not set.
    #[error("an exposure or a sequence is running")]
    Busy,
    /// Source `gnss` was requested without a configured receiver.
    #[error("no GNSS receiver is configured")]
    GnssNotConfigured,
    /// Source `gnss` has no current fix.
    #[error("the GNSS receiver has no current fix")]
    GnssNoFix,
    /// The newest fix carries no satellite date.
    #[error("the GNSS fix carries no date")]
    GnssNoTime,
    /// Source `mount` was requested and no connected mount reports a time.
    #[error("no connected mount reports a time")]
    MountNoTime,
    /// Mode `host` was requested and the host clock cannot be set (the word says why).
    #[error("the host clock cannot be set ({0})")]
    NotPermitted(&'static str),
}

/// Great-circle distance in kilometres between two points given in degrees.
#[must_use]
pub fn distance_km(lat_a: f64, lon_a: f64, lat_b: f64, lon_b: f64) -> f64 {
    let (phi_a, phi_b) = (lat_a.to_radians(), lat_b.to_radians());
    let d_phi = phi_b - phi_a;
    let d_lambda = (lon_b - lon_a).to_radians();
    let a =
        (d_phi / 2.0).sin().powi(2) + phi_a.cos() * phi_b.cos() * (d_lambda / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_KM * a.sqrt().asin()
}

fn violation(pointer: &str, message: &str) -> Violation {
    Violation {
        pointer: pointer.to_owned(),
        message: message.to_owned(),
    }
}

/// The position of a `device` request, validated.
fn device_position(request: &SiteSyncRequest) -> Result<(f64, f64, Option<f64>), SiteSyncError> {
    let mut problems = Vec::new();
    if request.latitude_deg.is_none() {
        problems.push(violation("/latitudeDeg", "is required for source device"));
    }
    if request.longitude_deg.is_none() {
        problems.push(violation("/longitudeDeg", "is required for source device"));
    }
    let probe = SiteSettings {
        latitude_deg: request.latitude_deg.unwrap_or(0.0),
        longitude_deg: request.longitude_deg.unwrap_or(0.0),
        elevation_m: request.elevation_m.unwrap_or(0.0),
        ..SiteSettings::default()
    };
    problems.extend(probe.violations());
    if let (Some(lat), Some(lon)) = (request.latitude_deg, request.longitude_deg)
        && problems.is_empty()
    {
        return Ok((lat, lon, request.elevation_m));
    }
    Err(SiteSyncError::Invalid(problems))
}

fn gnss_timeout(request: &SiteSyncRequest) -> Result<Duration, SiteSyncError> {
    let seconds = request.timeout_s.unwrap_or(DEFAULT_GNSS_TIMEOUT_S);
    if seconds.is_finite() && seconds > 0.0 && seconds <= MAX_GNSS_TIMEOUT_S {
        Ok(Duration::from_secs_f64(seconds))
    } else {
        Err(SiteSyncError::Invalid(vec![violation(
            "/timeoutS",
            "must be greater than 0 and at most 300",
        )]))
    }
}

fn failed_conflict(message: String, reason: &str, args: Vec<(String, String)>) -> JobOutcome {
    JobOutcome::Failed {
        kind: ErrorKind::Conflict,
        message,
        extra: Map::new(),
    }
    .with_reason(reason, args)
}

impl CoreHandle {
    /// Replace the active profile's site and announce the change; the path of `PUT /site` and of
    /// the site sync.
    ///
    /// # Errors
    /// Validation, `If-Match` and storage errors of the profile store.
    pub fn replace_site(
        &self,
        site: SiteSettings,
        if_match: Option<&str>,
    ) -> Result<Arc<Profile>, ProfileError> {
        let (profile, pointers) = self.profiles().replace_active_site(site, if_match)?;
        if !pointers.is_empty() {
            self.emit_profile(crate::events::ProfileEvent::SettingsChanged {
                id: profile.id,
                pointers,
            });
        }
        Ok(profile)
    }

    /// Take the site of the connected mount into the active profile.
    pub(crate) fn take_mount_site(&self) -> Result<(), SiteSyncError> {
        let (lat, lon, elevation) = self.mount_position().ok_or(SiteSyncError::MountNoSite)?;
        self.check_far_move(lat, lon, false)?;
        let mut site = self.profiles().active().settings.site.clone();
        (site.latitude_deg, site.longitude_deg, site.elevation_m) = (lat, lon, elevation);
        self.replace_site(site, None)?;
        Ok(())
    }

    fn check_far_move(&self, lat: f64, lon: f64, confirm: bool) -> Result<f64, SiteSyncError> {
        let site = self.profiles().active().settings.site.clone();
        let distance = distance_km(site.latitude_deg, site.longitude_deg, lat, lon);
        let limit = self.config().site.confirm_distance_km;
        if distance > limit && !confirm {
            return Err(SiteSyncError::FarMove {
                distance_km: distance,
                limit_km: limit,
            });
        }
        Ok(distance)
    }

    /// Validate a site sync request and refuse a far move at once when the position is already
    /// known (source `device`, or source `gnss` with a fresh fix).
    ///
    /// # Errors
    /// [`SiteSyncError::Invalid`], [`SiteSyncError::GnssNotConfigured`] and
    /// [`SiteSyncError::FarMove`].
    pub fn site_sync_precheck(&self, request: &SiteSyncRequest) -> Result<(), SiteSyncError> {
        match request.source {
            SiteSyncSource::Device => {
                let (lat, lon, _) = device_position(request)?;
                self.check_far_move(lat, lon, request.confirm)?;
            }
            SiteSyncSource::Gnss => {
                gnss_timeout(request)?;
                if !self.gnss().configured() {
                    return Err(SiteSyncError::GnssNotConfigured);
                }
                if let Some(fix) = self.gnss().fresh_fix() {
                    self.check_far_move(fix.latitude_deg, fix.longitude_deg, request.confirm)?;
                }
            }
            SiteSyncSource::Planetarium => {
                self.planetarium_config(request.planetarium)
                    .map_err(|_| SiteSyncError::PlanetariumNotConfigured)?;
            }
            SiteSyncSource::Mount => {
                let (lat, lon, _) = self.mount_position().ok_or(SiteSyncError::MountNoSite)?;
                self.check_far_move(lat, lon, request.confirm)?;
            }
        }
        Ok(())
    }

    /// Start the job `site.sync`.
    ///
    /// # Errors
    /// Everything [`CoreHandle::site_sync_precheck`] refuses, and job manager errors.
    pub fn site_sync_job(&self, request: SiteSyncRequest) -> Result<JobSnapshot, SiteSyncError> {
        self.site_sync_precheck(&request)?;
        Ok(self.run_job(
            "site.sync",
            Vec::new(),
            Preemption::Never,
            move |core, _ctx| async move { core.run_site_sync(&request).await },
        )?)
    }

    async fn run_site_sync(
        &self,
        request: &SiteSyncRequest,
    ) -> Result<serde_json::Value, JobOutcome> {
        let mut planetarium = None;
        let (lat, lon, elevation, fix) = match request.source {
            SiteSyncSource::Device => {
                let (lat, lon, elevation) =
                    device_position(request).map_err(|e| sync_outcome(&e))?;
                (lat, lon, elevation, None)
            }
            SiteSyncSource::Planetarium => {
                let site = self
                    .planetarium_site(request.planetarium)
                    .await
                    .map_err(|e| planetarium_outcome(&e))?;
                planetarium = Some(site.source);
                // A program without an elevation reports 0; keep the site's elevation then.
                let elevation = (site.elevation_m != 0.0).then_some(site.elevation_m);
                (site.latitude_deg, site.longitude_deg, elevation, None)
            }
            SiteSyncSource::Mount => {
                let (lat, lon, elevation) = self
                    .mount_position()
                    .ok_or_else(|| sync_outcome(&SiteSyncError::MountNoSite))?;
                (lat, lon, Some(elevation), None)
            }
            SiteSyncSource::Gnss => {
                let timeout = gnss_timeout(request).map_err(|e| sync_outcome(&e))?;
                let Some(fix) = self.gnss().wait_for_fix(timeout).await else {
                    return Err(failed_conflict(
                        format!(
                            "the GNSS receiver delivered no fix within {} s",
                            timeout.as_secs_f64()
                        ),
                        "gnss-no-fix",
                        vec![("timeoutS".to_owned(), timeout.as_secs_f64().to_string())],
                    ));
                };
                (
                    fix.latitude_deg,
                    fix.longitude_deg,
                    Some(fix.elevation_m),
                    Some(fix_dto(&fix)),
                )
            }
        };
        let distance = self
            .check_far_move(lat, lon, request.confirm)
            .map_err(|e| sync_outcome(&e))?;
        let mut site = self.profiles().active().settings.site.clone();
        let before = site.clone();
        site.latitude_deg = lat;
        site.longitude_deg = lon;
        if let Some(elevation) = elevation {
            site.elevation_m = elevation;
        }
        let new = site.clone();
        let profile = self
            .replace_site(site, None)
            .map_err(|e| sync_outcome(&SiteSyncError::Profile(e)))?;
        if request.source != SiteSyncSource::Mount {
            self.pass_on_site().await;
        }
        let result = SiteSyncResult {
            source: request.source,
            distance_km: distance,
            latitude_deg: new.latitude_deg,
            longitude_deg: new.longitude_deg,
            elevation_m: new.elevation_m,
            etag: profile.site_etag(),
            changed: before != new,
            fix,
            planetarium,
        };
        Ok(serde_json::to_value(result).unwrap_or_else(|_| json!({})))
    }

    /// Whether an exposure or a sequence is running, which makes a clock change unsafe.
    #[must_use]
    pub fn time_sync_busy(&self) -> bool {
        self.jobs().holder(&ResourceId("sequencer")).is_some()
            || self.imaging().state().borrow().busy
    }

    /// Run a time sync.
    ///
    /// # Errors
    /// [`TimeSyncFailure`]: invalid request, busy, no GNSS time, or the host clock not settable.
    pub async fn sync_time(
        &self,
        request: &TimeSyncRequest,
    ) -> Result<TimeSyncResult, TimeSyncFailure> {
        let service = self.time();
        let target = match request.source {
            TimeSyncSource::Client => {
                let Some(utc) = request.utc else {
                    return Err(TimeSyncFailure::Invalid(
                        "/utc",
                        "is required for source client".into(),
                    ));
                };
                let year = utc.0.to_zoned_datetime(jiff::tz::TimeZone::UTC).year();
                if !(2020..=2100).contains(&year) {
                    return Err(TimeSyncFailure::Invalid(
                        "/utc",
                        "must be a year between 2020 and 2100".into(),
                    ));
                }
                utc.0
            }
            TimeSyncSource::Gnss => {
                if !self.gnss().configured() {
                    return Err(TimeSyncFailure::GnssNotConfigured);
                }
                let fix = self.gnss().fresh_fix().ok_or(TimeSyncFailure::GnssNoFix)?;
                let utc = fix.utc.ok_or(TimeSyncFailure::GnssNoTime)?;
                // Advance the satellite time by the time the fix has been waiting, measured on the
                // unadjusted clock that stamped it.
                let waited = service.clock().base_now().duration_since(fix.received_at);
                utc.checked_add(waited).unwrap_or(utc)
            }
            TimeSyncSource::Mount => {
                let offset = self
                    .mount_clock_offset()
                    .ok_or(TimeSyncFailure::MountNoTime)?;
                let now = self.clock().now();
                now.checked_add(offset).unwrap_or(now)
            }
        };
        if !request.force && self.time_sync_busy() {
            return Err(TimeSyncFailure::Busy);
        }
        let result = service
            .sync(target, request.source, request.mode)
            .await
            .map_err(|error| match error {
                TimeSyncError::ClockSetNotPermitted(word) => TimeSyncFailure::NotPermitted(word),
            })?;
        if request.source != TimeSyncSource::Mount {
            self.pass_on_time().await;
        }
        Ok(result)
    }
}

/// The failed job outcome of a planetarium error; the reason is the same as the route's.
fn planetarium_outcome(error: &PlanetariumFailure) -> JobOutcome {
    let kind = match error {
        PlanetariumFailure::Unreachable { .. } | PlanetariumFailure::BadAnswer(_) => {
            ErrorKind::Driver
        }
        PlanetariumFailure::Timeout { .. } => ErrorKind::Timeout,
        PlanetariumFailure::NotConfigured | PlanetariumFailure::NoSelection => ErrorKind::Conflict,
        PlanetariumFailure::Catalog(_) => ErrorKind::Internal,
    };
    JobOutcome::Failed {
        kind,
        message: error.to_string(),
        extra: Map::new(),
    }
    .with_reason(error.reason(), error.reason_args())
}

fn sync_outcome(error: &SiteSyncError) -> JobOutcome {
    match error {
        SiteSyncError::FarMove {
            distance_km,
            limit_km,
        } => {
            let mut outcome = failed_conflict(
                error.to_string(),
                "site-far-move-unconfirmed",
                vec![
                    ("distanceKm".to_owned(), format!("{distance_km:.1}")),
                    ("limitKm".to_owned(), format!("{limit_km:.1}")),
                ],
            );
            if let JobOutcome::Failed { extra, .. } = &mut outcome {
                extra.insert("distanceKm".into(), json!(distance_km));
                extra.insert("confirmDistanceKm".into(), json!(limit_km));
            }
            outcome
        }
        SiteSyncError::GnssNotConfigured => {
            failed_conflict(error.to_string(), "gnss-not-configured", Vec::new())
        }
        SiteSyncError::PlanetariumNotConfigured => {
            failed_conflict(error.to_string(), "planetarium-not-configured", Vec::new())
        }
        SiteSyncError::MountNoSite => {
            failed_conflict(error.to_string(), "mount-no-site", Vec::new())
        }
        SiteSyncError::Invalid(_) | SiteSyncError::Profile(ProfileError::Validation(_)) => {
            JobOutcome::Failed {
                kind: ErrorKind::InvalidArgument,
                message: error.to_string(),
                extra: Map::new(),
            }
        }
        other => JobOutcome::Failed {
            kind: ErrorKind::Internal,
            message: other.to_string(),
            extra: Map::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haversine_matches_known_distances() {
        // Munich to Berlin is about 504 km.
        let d = distance_km(48.137, 11.575, 52.52, 13.405);
        assert!((d - 504.0).abs() < 3.0, "{d}");
        assert!(distance_km(10.0, 20.0, 10.0, 20.0) < 1e-9);
        // One degree of latitude is about 111.2 km.
        assert!((distance_km(0.0, 0.0, 1.0, 0.0) - 111.2).abs() < 0.2);
    }
}
