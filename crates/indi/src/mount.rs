// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDITelescope.cs

//! Telescope status and command planning against a shared INDI control connection.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_astrometry::{
    hour_angle, local_sidereal_time, time_to_meridian, to_horizontal, transform,
};
use ferrosky_core::clock::Clock;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide, Site};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    AlignmentMode, DeviceProperty, EquatorialSystem, GuideDirection, MountCaps, MountDriver,
    MountStatus, TrackingMode, TrackingOffset,
};
use jiff::Timestamp;
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::time::sleep;

use crate::client::{ClientError, ControlClient, DeviceUse, Snapshot};
use crate::connection::TransportSettings;
use crate::equipment_properties::{VectorWrite, plan_writes, properties};
use crate::property::{
    MemberValue, Permission, PropertyKey, PropertyState, PropertyStore, VectorDefinition,
    VectorKind,
};
use crate::recovery::{Generation, OperationError};
use crate::session::WriteError;

const EQUATORIAL: [(&str, Epoch, EquatorialSystem); 2] = [
    ("EQUATORIAL_EOD_COORD", Epoch::JNow, EquatorialSystem::JNow),
    ("EQUATORIAL_COORD", Epoch::J2000, EquatorialSystem::J2000),
];
const HORIZONTAL: &str = "HORIZONTAL_COORD";
const COORD_MODE: &str = "ON_COORD_SET";
const PARK: &str = "TELESCOPE_PARK";
const PARK_OPTION: &str = "TELESCOPE_PARK_OPTION";
const ABORT: &str = "TELESCOPE_ABORT_MOTION";
const HOME: &str = "TELESCOPE_HOME";
const TRACK_STATE: &str = "TELESCOPE_TRACK_STATE";
const TRACK_MODE: &str = "TELESCOPE_TRACK_MODE";
const TRACK_RATE: &str = "TELESCOPE_TRACK_RATE";
const TRACK_CUSTOM: &str = "TRACK_CUSTOM";
/// `TRACK_RATE_RA` of sidereal and King tracking, arcseconds per second of the RA axis.
const SIDEREAL_AXIS_RATE: f64 = 15.041_067;
const KING_AXIS_RATE: f64 = 15.0369;
/// Drivers that send the track rates as `OnStep` guide rates, so a custom rate would move the
/// mount wrongly. PI.N.S. does not offer custom rates over INDI for this reason.
const NO_CUSTOM_RATE: [&str; 3] = [
    "indi_lx200_OnStep",
    "indi_lx200_OnStepX",
    "indi_lx200_proxisky",
];
const GUIDE_NS: &str = "TELESCOPE_TIMED_GUIDE_NS";
const GUIDE_WE: &str = "TELESCOPE_TIMED_GUIDE_WE";
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const MOTION_START_LIMIT: Duration = Duration::from_secs(10);
const MOTION_LIMIT: Duration = Duration::from_secs(300);
const POSITION_SETTLE: Duration = Duration::from_secs(2);
/// How long a mount may stand still away from its target before the motion has failed.
const STOPPED_SHORT_LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);

const TRACKING_MODES: [(TrackingMode, &str); 4] = [
    (TrackingMode::Sidereal, "TRACK_SIDEREAL"),
    (TrackingMode::Lunar, "TRACK_LUNAR"),
    (TrackingMode::Solar, "TRACK_SOLAR"),
    (TrackingMode::King, "TRACK_CUSTOM"),
];

const SITE: &str = "GEOGRAPHIC_COORD";
const TIME: &str = "TIME_UTC";

/// A telescope command to plan against its live driver definitions.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MountCommand {
    /// Connect the device at its configured transport.
    Connect,
    /// Disconnect the device.
    Disconnect,
    /// Start an equatorial slew.
    Slew(Equatorial),
    /// Start a horizontal slew.
    SlewAltAz(Horizontal),
    /// Set the mount model to the given position.
    Sync(Equatorial),
    /// Set the mount's clock.
    SetUtc(Timestamp),
    /// Tell the mount where it stands.
    SetSite(Site),
    /// Stop the mount's active motion.
    Abort,
    /// Start parking.
    Park,
    /// Leave the parked state.
    Unpark,
    /// Record the current position as the park target.
    SetParkPosition,
    /// Move to the driver-defined home position.
    FindHome,
    /// Select or stop tracking.
    Track(TrackingMode),
    /// Track at a rate on top of sidereal: RA and Dec in arcseconds per second.
    TrackingOffset(f64, f64),
    /// Start one timed guide correction.
    Guide(GuideDirection, Duration),
}

/// One validated target vector and its requested member values.
pub type MountWrite = VectorWrite;

/// A requested telescope state or operation is unavailable.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum MountError {
    /// No readable equatorial vector contains a valid right ascension and declination.
    #[error("the mount has not reported valid equatorial coordinates")]
    MissingCoordinates,
    /// The driver did not advertise a writable vector and members for the operation.
    #[error("the mount does not support writing {0}")]
    Unsupported(&'static str),
    /// A coordinate is nonfinite or has declination or altitude outside its physical range.
    #[error("invalid target coordinates")]
    InvalidCoordinates,
    /// The mount is currently parked.
    #[error("the mount is parked")]
    Parked,
    /// A guide duration is below one millisecond or exceeds the driver's limit.
    #[error("invalid mount guide duration")]
    InvalidGuideDuration,
}

/// Telescope properties for one device in the shared live store.
#[derive(Clone, Copy)]
pub struct MountView<'a> {
    properties: &'a PropertyStore,
    device: &'a str,
}

impl<'a> MountView<'a> {
    /// Selects a telescope by its INDI device name.
    #[must_use]
    pub const fn new(properties: &'a PropertyStore, device: &'a str) -> Self {
        Self { properties, device }
    }

    /// Reads equatorial position, preferring the driver's epoch-of-date vector.
    #[must_use]
    pub fn coordinates(&self) -> Option<Equatorial> {
        EQUATORIAL.iter().find_map(|&(name, epoch, _)| {
            let ra = self.number(name, "RA")?;
            let dec = self.number(name, "DEC")?;
            latitude(dec).then(|| Equatorial {
                ra: Angle::from_hours(ra.rem_euclid(24.0)),
                dec: Angle::from_deg(dec),
                epoch,
            })
        })
    }

    /// Reads altitude and azimuth from the horizontal position vector, when reported.
    #[must_use]
    pub fn horizontal(&self) -> Option<Horizontal> {
        let alt = self.number(HORIZONTAL, "ALT")?;
        let az = self.number(HORIZONTAL, "AZ")?;
        latitude(alt).then(|| Horizontal {
            alt: Angle::from_deg(alt),
            az: Angle::from_deg(az.rem_euclid(360.0)),
        })
    }

    /// Reports supported operations using the driver-advertised write permissions.
    #[must_use]
    pub fn capabilities(&self) -> MountCaps {
        let equatorial_write = self.equatorial_write().is_some();
        let coordinate_slew = self
            .writable(COORD_MODE, VectorKind::Switch, &["SLEW"])
            .or_else(|| self.writable(COORD_MODE, VectorKind::Switch, &["TRACK"]))
            .is_some();
        let tracking = self
            .writable(TRACK_STATE, VectorKind::Switch, &["TRACK_ON", "TRACK_OFF"])
            .is_some();
        let mut tracking_modes = Vec::new();
        if tracking {
            tracking_modes.extend(TRACKING_MODES.iter().filter_map(|&(mode, name)| {
                self.tracking_mode_writable(mode, name).then_some(mode)
            }));
            tracking_modes.push(TrackingMode::Stopped);
        }
        MountCaps {
            can_slew: equatorial_write && coordinate_slew,
            can_slew_alt_az: coordinate_slew
                && self
                    .writable(HORIZONTAL, VectorKind::Number, &["ALT", "AZ"])
                    .is_some(),
            can_sync: equatorial_write
                && self
                    .writable(COORD_MODE, VectorKind::Switch, &["SYNC"])
                    .is_some(),
            can_park: self.writable(PARK, VectorKind::Switch, &["PARK"]).is_some(),
            can_unpark: self
                .writable(PARK, VectorKind::Switch, &["UNPARK"])
                .is_some(),
            can_set_park: self
                .writable(PARK_OPTION, VectorKind::Switch, &["PARK_CURRENT"])
                .is_some(),
            can_find_home: self.home_action().is_some(),
            can_pulse_guide: self
                .writable(
                    GUIDE_NS,
                    VectorKind::Number,
                    &["TIMED_GUIDE_N", "TIMED_GUIDE_S"],
                )
                .is_some()
                && self
                    .writable(
                        GUIDE_WE,
                        VectorKind::Number,
                        &["TIMED_GUIDE_W", "TIMED_GUIDE_E"],
                    )
                    .is_some(),
            can_set_pier_side: false,
            can_set_tracking: tracking,
            can_set_tracking_offset: tracking && self.custom_rate_writable(),
            can_move_primary_axis: false,
            can_move_secondary_axis: false,
            axis_rates: Vec::new(),
            tracking_modes,
            alignment_mode: if self.is_on("TELESCOPE_MOUNT_TYPE", "ALTAZ") {
                AlignmentMode::AltAz
            } else if self.is_on("TELESCOPE_MOUNT_TYPE", "EQ_FORK") {
                AlignmentMode::Polar
            } else {
                AlignmentMode::GermanPolar
            },
            equatorial_system: EQUATORIAL
                .iter()
                .find(|&&(name, _, _)| {
                    self.vector(name, VectorKind::Number, &["RA", "DEC"])
                        .is_some_and(|vector| vector.permission != Some(Permission::WriteOnly))
                })
                .map_or(EquatorialSystem::Other, |&(_, _, system)| system),
        }
    }

    /// Reads current mount state, including recent coordinate motion detected by the caller.
    ///
    /// Horizontal and sidereal coordinates are computed from the site when absent from the
    /// driver. Missing angles without a site are represented by NaN.
    pub fn status(
        &self,
        now: Timestamp,
        coordinate_motion: bool,
    ) -> Result<MountStatus, MountError> {
        let position = self.coordinates();
        if position.is_none() && !self.has_equatorial() {
            return Err(MountError::MissingCoordinates);
        }
        // A driver may define the vector before it has a position (no sync yet, no alignment).
        let coordinates = position.unwrap_or(Equatorial {
            ra: Angle::from_rad(f64::NAN),
            dec: Angle::from_rad(f64::NAN),
            epoch: Epoch::JNow,
        });
        let apparent = transform(coordinates, Epoch::JNow, now);
        let site = self.site();
        let unavailable = Angle::from_rad(f64::NAN);
        let horizontal = self
            .horizontal()
            .or_else(|| site.as_ref().map(|site| to_horizontal(apparent, site, now)))
            .unwrap_or(Horizontal {
                alt: unavailable,
                az: unavailable,
            });
        let sidereal_time = self
            .number("TIME_LST", "LST")
            .map(Angle::from_hours)
            .or_else(|| site.map(|site| local_sidereal_time(now, site.longitude)));
        let tracking = self.is_on(TRACK_STATE, "TRACK_ON");
        let slewing = self.slewing(coordinate_motion);
        let tracking_offset = self.tracking_offset().filter(|_| tracking);
        let status = MountStatus {
            pointing_known: position.is_some(),
            coordinates,
            coordinates_j2000: transform(coordinates, Epoch::J2000, now),
            alt: horizontal.alt,
            az: horizontal.az,
            sidereal_time: sidereal_time.unwrap_or(unavailable),
            hour_angle: sidereal_time.map_or(unavailable, |lst| hour_angle(apparent.ra, lst)),
            pier_side: match (
                self.is_on("TELESCOPE_PIER_SIDE", "PIER_EAST"),
                self.is_on("TELESCOPE_PIER_SIDE", "PIER_WEST"),
            ) {
                (true, false) => PierSide::East,
                (false, true) => PierSide::West,
                _ => PierSide::Unknown,
            },
            slewing,
            tracking,
            tracking_offset,
            tracking_mode: if tracking_offset.is_some() {
                TrackingMode::Sidereal
            } else if tracking {
                TRACKING_MODES
                    .iter()
                    .find_map(|&(mode, name)| self.is_on(TRACK_MODE, name).then_some(mode))
                    .unwrap_or(TrackingMode::Sidereal)
            } else {
                TrackingMode::Stopped
            },
            at_park: self.is_parked(slewing),
            at_home: false,
            pulse_guiding: self.busy(GUIDE_NS) || self.busy(GUIDE_WE),
            time_to_meridian_s: sidereal_time
                .map(|lst| time_to_meridian(apparent.ra, lst).as_secs_f64()),
            time_to_flip_s: None,
            site,
            utc: self.utc(),
            clock_offset_s: None,
            guide_rate_ra_sidereal: self.number("GUIDE_RATE", "GUIDE_RATE_WE"),
            guide_rate_dec_sidereal: self.number("GUIDE_RATE", "GUIDE_RATE_NS"),
        };
        Ok(if status.pointing_known {
            status
        } else {
            status.without_pointing()
        })
    }

    /// Plans an operation in control-wire order without changing the live cache.
    pub fn plan(
        &self,
        command: MountCommand,
        now: Timestamp,
    ) -> Result<Vec<MountWrite>, MountError> {
        let write = match command {
            MountCommand::Connect => self.switch("CONNECTION", "CONNECT")?,
            MountCommand::Disconnect => self.switch("CONNECTION", "DISCONNECT")?,
            MountCommand::Slew(target) => {
                self.check_not_parked()?;
                // `TRACK` follows the target after the slew. With `SLEW` several drivers stop
                // there when the mount was not tracking before, for example after unparking.
                let mode = if self
                    .writable(COORD_MODE, VectorKind::Switch, &["TRACK"])
                    .is_some()
                {
                    "TRACK"
                } else {
                    "SLEW"
                };
                return self.point(target, mode, now);
            }
            MountCommand::SlewAltAz(target) => {
                self.check_not_parked()?;
                if !latitude(target.alt.deg()) || !target.az.deg().is_finite() {
                    return Err(MountError::InvalidCoordinates);
                }
                return Ok(vec![
                    self.switch(COORD_MODE, "SLEW")?,
                    self.numbers(
                        HORIZONTAL,
                        [
                            ("ALT", target.alt.deg()),
                            ("AZ", target.az.wrap_0_360().deg()),
                        ],
                    )?,
                ]);
            }
            MountCommand::Sync(target) => return self.point(target, "SYNC", now),
            MountCommand::SetUtc(utc) => self.set_utc(utc)?,
            MountCommand::SetSite(site) => self.numbers(
                SITE,
                [
                    ("LAT", site.latitude.deg()),
                    // INDI counts the longitude eastwards from 0 to 360 degrees.
                    ("LONG", site.longitude.wrap_0_360().deg()),
                    ("ELEV", site.elevation_m),
                ],
            )?,
            MountCommand::Abort => self.switch(ABORT, "ABORT")?,
            MountCommand::Park => self.switch(PARK, "PARK")?,
            MountCommand::Unpark => self.switch(PARK, "UNPARK")?,
            MountCommand::SetParkPosition => self.switch(PARK_OPTION, "PARK_CURRENT")?,
            MountCommand::FindHome => {
                let action = self.home_action().ok_or(MountError::Unsupported(HOME))?;
                self.switch(HOME, action)?
            }
            MountCommand::Track(mode) => return self.track(mode),
            MountCommand::TrackingOffset(ra, dec) => return self.offset(ra, dec),
            MountCommand::Guide(direction, duration) => self.guide(direction, duration)?,
        };
        Ok(vec![write])
    }

    /// The time and the local offset belong together: drivers act on both at once.
    fn set_utc(&self, utc: Timestamp) -> Result<MountWrite, MountError> {
        self.writable(TIME, VectorKind::Text, &["UTC", "OFFSET"])
            .ok_or(MountError::Unsupported(TIME))?;
        let local = jiff::tz::TimeZone::system().to_offset(utc);
        let offset = f64::from(local.seconds()) / 3600.0;
        Ok(self.write(
            TIME,
            [
                (
                    "UTC",
                    MemberValue::Text(utc.strftime("%Y-%m-%dT%H:%M:%S").to_string()),
                ),
                ("OFFSET", MemberValue::Text(format!("{offset:.2}"))),
            ],
        ))
    }

    fn has_equatorial(&self) -> bool {
        EQUATORIAL.iter().any(|&(name, _, _)| {
            self.vector(name, VectorKind::Number, &["RA", "DEC"])
                .is_some()
        })
    }

    fn point(
        &self,
        target: Equatorial,
        mode: &str,
        now: Timestamp,
    ) -> Result<Vec<MountWrite>, MountError> {
        if !latitude(target.dec.deg()) || !target.ra.deg().is_finite() {
            return Err(MountError::InvalidCoordinates);
        }
        let (name, epoch) = self
            .equatorial_write()
            .ok_or(MountError::Unsupported("equatorial coordinates"))?;
        let target = transform(
            Equatorial {
                ra: target.ra.wrap_0_360(),
                ..target
            },
            epoch,
            now,
        );
        Ok(vec![
            self.switch(COORD_MODE, mode)?,
            self.numbers(
                name,
                [
                    ("RA", target.ra.wrap_0_360().hours()),
                    ("DEC", target.dec.deg()),
                ],
            )?,
        ])
    }

    fn track(&self, mode: TrackingMode) -> Result<Vec<MountWrite>, MountError> {
        if mode == TrackingMode::Stopped {
            return Ok(vec![self.switch(TRACK_STATE, "TRACK_OFF")?]);
        }
        let enabled = self.switch(TRACK_STATE, "TRACK_ON")?;
        let setting = TRACKING_MODES
            .iter()
            .find_map(|&(kind, name)| (mode == kind).then_some(name))
            .ok_or(MountError::Unsupported(TRACK_MODE))?;
        if self.properties.get(self.device, TRACK_MODE).is_none() && mode == TrackingMode::Sidereal
        {
            return Ok(vec![enabled]);
        }
        let mut writes = vec![self.switch(TRACK_MODE, setting)?, enabled];
        // The custom rate is what a comet left there.
        if mode == TrackingMode::King && self.custom_rate_writable() {
            writes.insert(0, self.axis_rate(KING_AXIS_RATE, 0.0)?);
        }
        Ok(writes)
    }

    fn custom_rate_writable(&self) -> bool {
        let driver = match self.value("DRIVER_INFO", "DRIVER_EXEC") {
            Some(MemberValue::Text(driver)) => driver.as_str(),
            _ => "",
        };
        !NO_CUSTOM_RATE.contains(&driver)
            && self
                .writable(TRACK_MODE, VectorKind::Switch, &[TRACK_CUSTOM])
                .is_some()
            && self
                .writable(
                    TRACK_RATE,
                    VectorKind::Number,
                    &["TRACK_RATE_RA", "TRACK_RATE_DE"],
                )
                .is_some()
    }

    fn axis_rate(&self, ra: f64, dec: f64) -> Result<MountWrite, MountError> {
        self.numbers(TRACK_RATE, [("TRACK_RATE_RA", ra), ("TRACK_RATE_DE", dec)])
    }

    /// The custom rate as an offset from sidereal, unless it is the sidereal or King rate. The
    /// RA axis turns west, so a target moving to larger RA needs a slower axis.
    fn tracking_offset(&self) -> Option<TrackingOffset> {
        if !self.custom_rate_writable() || !self.is_on(TRACK_MODE, TRACK_CUSTOM) {
            return None;
        }
        let ra = self.number(TRACK_RATE, "TRACK_RATE_RA")?;
        let dec = self.number(TRACK_RATE, "TRACK_RATE_DE")?;
        let standard = [SIDEREAL_AXIS_RATE, KING_AXIS_RATE];
        if dec.abs() < 1e-6 && standard.iter().any(|rate| (ra - rate).abs() < 1e-4) {
            return None;
        }
        TrackingOffset::new(SIDEREAL_AXIS_RATE - ra, dec)
    }

    fn offset(&self, ra: f64, dec: f64) -> Result<Vec<MountWrite>, MountError> {
        if TrackingOffset::new(ra, dec).is_none() {
            if !self.is_on(TRACK_MODE, TRACK_CUSTOM) {
                return Ok(Vec::new());
            }
            return Ok(vec![
                self.axis_rate(SIDEREAL_AXIS_RATE, 0.0)?,
                self.switch(TRACK_MODE, "TRACK_SIDEREAL")?,
            ]);
        }
        if !self.custom_rate_writable() {
            return Err(MountError::Unsupported(TRACK_RATE));
        }
        Ok(vec![
            self.axis_rate(SIDEREAL_AXIS_RATE - ra, dec)?,
            self.switch(TRACK_MODE, TRACK_CUSTOM)?,
            self.switch(TRACK_STATE, "TRACK_ON")?,
        ])
    }

    fn guide(
        &self,
        direction: GuideDirection,
        duration: Duration,
    ) -> Result<MountWrite, MountError> {
        let (name, active, opposite) = match direction {
            GuideDirection::North => (GUIDE_NS, "TIMED_GUIDE_N", "TIMED_GUIDE_S"),
            GuideDirection::South => (GUIDE_NS, "TIMED_GUIDE_S", "TIMED_GUIDE_N"),
            GuideDirection::West => (GUIDE_WE, "TIMED_GUIDE_W", "TIMED_GUIDE_E"),
            GuideDirection::East => (GUIDE_WE, "TIMED_GUIDE_E", "TIMED_GUIDE_W"),
        };
        let millis =
            u32::try_from(duration.as_millis()).map_err(|_| MountError::InvalidGuideDuration)?;
        let millis = f64::from(millis);
        let vector = self
            .writable(name, VectorKind::Number, &[active, opposite])
            .ok_or(MountError::Unsupported(name))?;
        let limits = vector
            .members
            .iter()
            .find(|member| member.name == active)
            .and_then(|member| member.number.as_ref());
        if millis < 1.0
            || limits.is_some_and(|limits| {
                limits.min.is_some_and(|min| millis < min)
                    || limits.max.is_some_and(|max| millis > max)
            })
        {
            return Err(MountError::InvalidGuideDuration);
        }
        Ok(self.write(
            name,
            [
                (active, MemberValue::Number(millis)),
                (opposite, MemberValue::Number(0.0)),
            ],
        ))
    }

    fn check_not_parked(&self) -> Result<(), MountError> {
        if self.is_parked(self.slewing(false)) {
            return Err(MountError::Parked);
        }
        Ok(())
    }

    fn equatorial_write(&self) -> Option<(&'static str, Epoch)> {
        EQUATORIAL.iter().find_map(|&(name, epoch, _)| {
            self.writable(name, VectorKind::Number, &["RA", "DEC"])
                .map(|_| (name, epoch))
        })
    }

    fn home_action(&self) -> Option<&str> {
        let vector = self.writable(HOME, VectorKind::Switch, &[])?;
        ["GO", "GoHome", "HOME", "SLEW", "FIND", "FindHome"]
            .iter()
            .find_map(|action| {
                vector
                    .members
                    .iter()
                    .find(|member| member.name.eq_ignore_ascii_case(action))
                    .map(|member| member.name.as_str())
            })
    }

    fn tracking_mode_writable(&self, mode: TrackingMode, name: &str) -> bool {
        (mode == TrackingMode::Sidereal && self.properties.get(self.device, TRACK_MODE).is_none())
            || self
                .writable(TRACK_MODE, VectorKind::Switch, &[name])
                .is_some()
    }

    fn slewing(&self, coordinate_motion: bool) -> bool {
        coordinate_motion
            || EQUATORIAL.iter().any(|&(name, _, _)| self.busy(name))
            || [
                ("TELESCOPE_MOTION_WE", "MOTION_WEST"),
                ("TELESCOPE_MOTION_WE", "MOTION_EAST"),
                ("TELESCOPE_MOTION_NS", "MOTION_NORTH"),
                ("TELESCOPE_MOTION_NS", "MOTION_SOUTH"),
            ]
            .iter()
            .any(|&(name, member)| self.is_on(name, member))
        // Horizontal Busy can indicate ordinary tracking on an alt-az mount.
    }

    fn is_parked(&self, slewing: bool) -> bool {
        self.is_on(PARK, "PARK") && !self.busy(PARK) && !slewing
    }

    fn site(&self) -> Option<Site> {
        let lat = self.number(SITE, "LAT")?;
        let lon = self.number(SITE, "LONG")?;
        // Drivers define the vector with zeros and leave it idle until somebody sets it.
        let state = self.properties.get(self.device, SITE)?.state;
        if state == PropertyState::Idle && lat == 0.0 && lon == 0.0 {
            return None;
        }
        latitude(lat).then(|| Site {
            latitude: Angle::from_deg(lat),
            longitude: Angle::from_deg(lon.rem_euclid(360.0)).wrap_pm180(),
            elevation_m: self.number(SITE, "ELEV").unwrap_or_default(),
        })
    }

    fn utc(&self) -> Option<Timestamp> {
        let MemberValue::Text(utc) = self.value(TIME, "UTC")? else {
            return None;
        };
        utc.parse().ok().or_else(|| format!("{utc}Z").parse().ok())
    }

    fn busy(&self, name: &str) -> bool {
        self.properties
            .get(self.device, name)
            .is_some_and(|vector| vector.state == PropertyState::Busy)
    }

    fn is_on(&self, name: &str, member: &str) -> bool {
        self.value(name, member) == Some(&MemberValue::Switch(true))
    }

    fn number(&self, name: &str, member: &str) -> Option<f64> {
        match self.value(name, member)? {
            MemberValue::Number(value) if value.is_finite() => Some(*value),
            _ => None,
        }
    }

    fn value(&self, name: &str, member: &str) -> Option<&MemberValue> {
        let vector = self.properties.get(self.device, name)?;
        if vector.permission == Some(Permission::WriteOnly) {
            return None;
        }
        vector
            .members
            .iter()
            .find(|entry| entry.name == member)
            .map(|entry| &entry.value)
    }

    fn vector(&self, name: &str, kind: VectorKind, members: &[&str]) -> Option<&VectorDefinition> {
        let vector = self.properties.get(self.device, name)?;
        (vector.kind == kind
            && members.iter().all(|name| {
                vector
                    .members
                    .iter()
                    .any(|member| member.name == *name && member.value.kind() == kind)
            }))
        .then_some(vector)
    }

    fn writable(
        &self,
        name: &str,
        kind: VectorKind,
        members: &[&str],
    ) -> Option<&VectorDefinition> {
        self.vector(name, kind, members)
            .filter(|vector| vector.permission != Some(Permission::ReadOnly))
    }

    fn switch(&self, name: &'static str, member: &str) -> Result<MountWrite, MountError> {
        self.writable(name, VectorKind::Switch, &[member])
            .ok_or(MountError::Unsupported(name))?;
        Ok(self.write(name, [(member, MemberValue::Switch(true))]))
    }

    fn numbers<const N: usize>(
        &self,
        name: &'static str,
        values: [(&str, f64); N],
    ) -> Result<MountWrite, MountError> {
        self.writable(name, VectorKind::Number, &values.map(|(name, _)| name))
            .ok_or(MountError::Unsupported(name))?;
        Ok(self.write(
            name,
            values.map(|(member, value)| (member, MemberValue::Number(value))),
        ))
    }

    fn write<'value>(
        &self,
        name: &str,
        values: impl IntoIterator<Item = (&'value str, MemberValue)>,
    ) -> MountWrite {
        MountWrite {
            key: PropertyKey {
                device: self.device.to_owned(),
                name: name.to_owned(),
            },
            values: values
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        }
    }
}

fn latitude(value: f64) -> bool {
    (-90.0..=90.0).contains(&value)
}

/// Detects physical motion when a driver updates coordinates without setting a Busy flag.
#[derive(Debug, Default)]
pub struct CoordinateMotion {
    previous: Option<(Equatorial, Instant)>,
    last_motion: Option<Instant>,
    suppress_until: Option<Instant>,
}

impl CoordinateMotion {
    /// Records one new coordinate report using its local monotonic receipt time.
    pub fn observe(&mut self, position: Equatorial, received: Instant) {
        if let Some((previous, previous_at)) = self.previous
            && previous.epoch == position.epoch
            && self.suppress_until.is_none_or(|until| received >= until)
        {
            let seconds = received
                .saturating_duration_since(previous_at)
                .as_secs_f64();
            let ra = (position.ra - previous.ra).wrap_pm180().deg().abs();
            let dec = (position.dec - previous.dec).deg().abs();
            if seconds > 0.05 && ra.max(dec) / seconds > 0.05 {
                self.last_motion = Some(received);
            }
        }
        self.previous = Some((position, received));
    }

    /// Suppresses the coordinate jump caused by a model sync.
    pub fn suppress_after_sync(&mut self, now: Instant) {
        self.suppress_until = now.checked_add(Duration::from_secs(3));
        self.previous = None;
    }

    /// Reports whether motion was observed during the last three seconds.
    #[must_use]
    pub fn is_moving(&self, now: Instant) -> bool {
        self.last_motion
            .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(3))
    }
}

/// A telescope driver using the shared, generation-scoped INDI control connection.
pub struct IndiMount {
    client: ControlClient,
    device: String,
    clock: Arc<dyn Clock>,
    transport: TransportSettings,
    connected: Option<Generation>,
    motion: CoordinateMotion,
    pending: Option<PendingMotion>,
    guide_deadlines: [Option<Instant>; 2],
    at_home: bool,
    used: Option<DeviceUse>,
}

impl IndiMount {
    /// Constructs a mount driver without connecting the hardware.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: String,
        clock: Arc<dyn Clock>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            client,
            device,
            clock,
            transport,
            connected: None,
            motion: CoordinateMotion::default(),
            pending: None,
            guide_deadlines: [None; 2],
            at_home: false,
            used: None,
        }
    }

    async fn snapshot(&self) -> DeviceResult<Snapshot> {
        self.client
            .snapshot(Some(&self.device))
            .await
            .map_err(client_error)?
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::Disconnected,
                    "INDI control connection recovering",
                )
            })
    }

    async fn snapshot_connected(&self) -> DeviceResult<Snapshot> {
        let generation = self.connected.ok_or_else(DeviceError::not_connected)?;
        let snapshot = self.snapshot().await?;
        if snapshot.generation != generation {
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "INDI mount connection changed",
            ));
        }
        if !MountView::new(&snapshot.properties, &self.device).is_on("CONNECTION", "CONNECT") {
            return Err(DeviceError::new(
                ErrorKind::Disconnected,
                "INDI mount is disconnected",
            ));
        }
        Ok(snapshot)
    }

    async fn send(&self, snapshot: &Snapshot, writes: Vec<VectorWrite>) -> DeviceResult<()> {
        for write in writes {
            self.client
                .write_property(snapshot.generation, write.key, write.values, WRITE_TIMEOUT)
                .await
                .map_err(client_error)?;
        }
        Ok(())
    }

    async fn send_command(&self, snapshot: &Snapshot, command: MountCommand) -> DeviceResult<()> {
        let writes = MountView::new(&snapshot.properties, &self.device)
            .plan(command, self.clock.now())
            .map_err(mount_error)?;
        self.send(snapshot, writes).await
    }

    async fn execute(&self, command: MountCommand) -> DeviceResult<()> {
        let snapshot = self.snapshot_connected().await?;
        self.send_command(&snapshot, command).await
    }

    async fn start_motion(&mut self, kind: Motion) -> DeviceResult<()> {
        self.execute(kind.command()).await?;
        self.pending = Some(PendingMotion::new(kind, Instant::now()));
        self.at_home = false;
        Ok(())
    }

    async fn wait_for_definition(&self) -> DeviceResult<Snapshot> {
        let start = Instant::now();
        loop {
            let snapshot = self.snapshot().await?;
            if snapshot
                .properties
                .get(&self.device, "CONNECTION")
                .is_some()
            {
                return Ok(snapshot);
            }
            if start.elapsed() >= WRITE_TIMEOUT {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "INDI mount discovery timed out",
                ));
            }
            sleep(POLL).await;
        }
    }

    async fn wait_ready(&self, generation: Generation) -> DeviceResult<()> {
        let start = Instant::now();
        loop {
            let snapshot = self.snapshot().await?;
            if snapshot.generation != generation {
                return Err(DeviceError::new(
                    ErrorKind::Disconnected,
                    "INDI mount connection changed",
                ));
            }
            let mount = MountView::new(&snapshot.properties, &self.device);
            if mount.is_on("CONNECTION", "CONNECT") && mount.has_equatorial() {
                return Ok(());
            }
            if start.elapsed() >= WRITE_TIMEOUT {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "INDI mount did not report coordinates after connecting",
                ));
            }
            sleep(POLL).await;
        }
    }
}

impl MountDriver for IndiMount {
    async fn connect(&mut self) -> DeviceResult<()> {
        let mut snapshot = self.wait_for_definition().await?;
        let generation = snapshot.generation;
        self.used = Some(self.client.use_device(&self.device));
        let connecting =
            !MountView::new(&snapshot.properties, &self.device).is_on("CONNECTION", "CONNECT");
        if connecting {
            if self.transport != TransportSettings::Current {
                self.client
                    .configure_transport(
                        generation,
                        self.device.clone(),
                        self.transport.clone(),
                        WRITE_TIMEOUT,
                    )
                    .await
                    .map_err(client_error)?;
                snapshot = self.snapshot().await?;
                if snapshot.generation != generation {
                    return Err(DeviceError::new(
                        ErrorKind::Disconnected,
                        "INDI mount connection changed",
                    ));
                }
            }
            self.send_command(&snapshot, MountCommand::Connect).await?;
        }
        let ready = match self.wait_ready(generation).await {
            Ok(()) => self
                .client
                .settle(generation, &self.device)
                .await
                .map_err(client_error),
            error => error,
        };
        if let Err(error) = ready {
            let last = self.used.take().is_none_or(DeviceUse::release);
            if connecting && last && error.kind != ErrorKind::Disconnected {
                let _ = self.send_command(&snapshot, MountCommand::Disconnect).await;
            }
            return Err(error);
        }
        self.connected = Some(generation);
        self.motion = CoordinateMotion::default();
        self.pending = None;
        self.guide_deadlines = [None; 2];
        self.at_home = false;
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.at_home = false;
        if !self.used.take().is_none_or(DeviceUse::release) {
            self.connected = None;
            return Ok(());
        }
        let snapshot = match self.snapshot_connected().await {
            Ok(snapshot) => snapshot,
            Err(error)
                if matches!(
                    error.kind,
                    ErrorKind::Disconnected | ErrorKind::NotConnected
                ) =>
            {
                self.connected = None;
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        self.send_command(&snapshot, MountCommand::Disconnect)
            .await?;
        self.connected = None;
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        let snapshot = self.snapshot_connected().await?;
        Ok(MountView::new(&snapshot.properties, &self.device).capabilities())
    }

    async fn status(&mut self) -> DeviceResult<MountStatus> {
        let snapshot = self.snapshot_connected().await?;
        let mount = MountView::new(&snapshot.properties, &self.device);
        let now = Instant::now();
        let utc = self.clock.now();
        if let Some(position) = mount.coordinates()
            && self
                .motion
                .previous
                .is_none_or(|(previous, _)| position != previous)
        {
            self.motion.observe(position, now);
        }
        let mut status = mount
            .status(utc, self.motion.is_moving(now))
            .map_err(mount_error)?;
        status.pulse_guiding = false;
        for (property, deadline) in [GUIDE_NS, GUIDE_WE]
            .into_iter()
            .zip(&mut self.guide_deadlines)
        {
            if mount.busy(property) {
                status.pulse_guiding |= deadline.is_none_or(|deadline| now < deadline);
            } else {
                *deadline = None;
            }
        }
        if status.slewing {
            self.at_home = false;
        }
        if let Some(pending) = &mut self.pending {
            match pending.complete(mount, &status, now, utc) {
                Ok(false) => {
                    status.slewing = true;
                    status.at_park = false;
                }
                Ok(true) => {
                    self.at_home = matches!(pending.kind, Motion::Home);
                    self.pending = None;
                }
                Err(error) => {
                    self.pending = None;
                    return Err(error);
                }
            }
        }
        status.at_home = self.at_home;
        Ok(status)
    }

    async fn slew_to(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.start_motion(Motion::Equatorial(target)).await
    }

    async fn slew_to_alt_az(&mut self, target: Horizontal) -> DeviceResult<()> {
        self.start_motion(Motion::Horizontal(target)).await
    }

    async fn abort_slew(&mut self) -> DeviceResult<()> {
        self.execute(MountCommand::Abort).await?;
        self.pending = None;
        Ok(())
    }

    async fn sync(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.execute(MountCommand::Sync(target)).await?;
        self.motion.suppress_after_sync(Instant::now());
        Ok(())
    }

    async fn set_utc(&mut self, utc: Timestamp) -> DeviceResult<()> {
        self.execute(MountCommand::SetUtc(utc)).await
    }

    async fn set_site(&mut self, site: Site) -> DeviceResult<()> {
        self.execute(MountCommand::SetSite(site)).await
    }

    async fn park(&mut self) -> DeviceResult<()> {
        self.start_motion(Motion::Park).await
    }

    async fn unpark(&mut self) -> DeviceResult<()> {
        self.execute(MountCommand::Unpark).await?;
        let start = Instant::now();
        loop {
            let snapshot = self.snapshot_connected().await?;
            let mount = MountView::new(&snapshot.properties, &self.device);
            if !mount.is_on(PARK, "PARK") && !mount.busy(PARK) {
                self.pending = None;
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(60) {
                return Err(DeviceError::new(
                    ErrorKind::Timeout,
                    "INDI mount did not unpark",
                ));
            }
            sleep(POLL).await;
        }
    }

    async fn set_park_position(&mut self) -> DeviceResult<()> {
        self.execute(MountCommand::SetParkPosition).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.start_motion(Motion::Home).await
    }

    async fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        self.execute(MountCommand::Track(mode)).await
    }

    async fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        self.execute(MountCommand::TrackingOffset(ra, dec)).await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        let snapshot = self.snapshot_connected().await?;
        let writes = MountView::new(&snapshot.properties, &self.device)
            .plan(MountCommand::Guide(direction, duration), self.clock.now())
            .map_err(mount_error)?;
        let key = writes
            .first()
            .ok_or_else(|| DeviceError::new(ErrorKind::Internal, "missing INDI guide write"))?
            .key
            .clone();
        let started = Instant::now();
        self.send(&snapshot, writes).await?;
        let deadline = duration.saturating_add(Duration::from_millis(500));
        let axis = usize::from(matches!(
            direction,
            GuideDirection::West | GuideDirection::East
        ));
        self.guide_deadlines[axis] = started.checked_add(deadline);
        loop {
            let snapshot = self.snapshot_connected().await?;
            let state = snapshot
                .properties
                .get(&key.device, &key.name)
                .map(|vector| vector.state);
            match state {
                Some(PropertyState::Alert) => {
                    return Err(DeviceError::new(
                        ErrorKind::Driver,
                        "INDI mount rejected the guide pulse",
                    ));
                }
                Some(PropertyState::Busy) if started.elapsed() < deadline => {}
                Some(_) if started.elapsed() >= duration => return Ok(()),
                Some(_) => {}
                None => {
                    return Err(DeviceError::new(
                        ErrorKind::Disconnected,
                        "INDI guide vector disappeared",
                    ));
                }
            }
            sleep(POLL).await;
        }
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let snapshot = self.snapshot_connected().await?;
        Ok(properties(&snapshot.properties, &self.device))
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        let snapshot = self.snapshot_connected().await?;
        let writes = plan_writes(&snapshot.properties, &self.device, &values)
            .map_err(|error| DeviceError::invalid(error.to_string()).with_source(error))?;
        self.send(&snapshot, writes).await
    }
}

#[derive(Clone, Copy)]
enum Motion {
    Equatorial(Equatorial),
    Horizontal(Horizontal),
    Park,
    Home,
}

impl Motion {
    fn command(self) -> MountCommand {
        match self {
            Self::Equatorial(target) => MountCommand::Slew(target),
            Self::Horizontal(target) => MountCommand::SlewAltAz(target),
            Self::Park => MountCommand::Park,
            Self::Home => MountCommand::FindHome,
        }
    }
}

struct PendingMotion {
    kind: Motion,
    started: Instant,
    saw_motion: bool,
    stationary_since: Option<Instant>,
    stopped_short_since: Option<Instant>,
}

impl PendingMotion {
    fn new(kind: Motion, started: Instant) -> Self {
        Self {
            kind,
            started,
            saw_motion: false,
            stationary_since: None,
            stopped_short_since: None,
        }
    }

    fn complete(
        &mut self,
        mount: MountView<'_>,
        status: &MountStatus,
        now: Instant,
        utc: Timestamp,
    ) -> DeviceResult<bool> {
        let tolerance = if self.saw_motion { 0.5 } else { 0.01 };
        let (property, arrived) = match self.kind {
            Motion::Equatorial(target) => {
                let target = transform(target, status.coordinates.epoch, utc);
                let current = status.coordinates;
                (
                    mount
                        .equatorial_write()
                        .map_or(EQUATORIAL[0].0, |(name, _)| name),
                    near(target.ra, target.dec, current.ra, current.dec, tolerance),
                )
            }
            Motion::Horizontal(target) => (
                HORIZONTAL,
                near(target.az, target.alt, status.az, status.alt, tolerance),
            ),
            Motion::Park => (PARK, status.at_park),
            Motion::Home => (HOME, true),
        };
        let state = mount
            .properties
            .get(mount.device, property)
            .map(|vector| vector.state);
        if state == Some(PropertyState::Alert) {
            return Err(DeviceError::new(
                ErrorKind::Driver,
                format!("INDI mount reported {property} in Alert"),
            ));
        }
        let age = now.saturating_duration_since(self.started);
        if age >= MOTION_LIMIT {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                "INDI mount did not reach the requested position",
            ));
        }
        let property_moving = state == Some(PropertyState::Busy)
            && match self.kind {
                Motion::Home => false,
                Motion::Horizontal(_) => !status.tracking,
                Motion::Equatorial(_) | Motion::Park => true,
            };
        if status.slewing || property_moving {
            self.saw_motion = true;
            self.stationary_since = None;
            self.stopped_short_since = None;
            return Ok(false);
        }
        if !self.saw_motion && !arrived && age >= MOTION_START_LIMIT {
            return Err(DeviceError::new(
                ErrorKind::Timeout,
                "INDI mount did not start moving",
            ));
        }
        if arrived {
            self.stopped_short_since = None;
        } else if self.saw_motion {
            let stopped = *self.stopped_short_since.get_or_insert(now);
            if now.saturating_duration_since(stopped) >= STOPPED_SHORT_LIMIT {
                return Err(DeviceError::new(
                    ErrorKind::Driver,
                    "INDI mount stopped away from the requested position",
                ));
            }
        }
        if !arrived
            || (!self.saw_motion
                && matches!(self.kind, Motion::Park | Motion::Home)
                && age < MOTION_START_LIMIT)
        {
            self.stationary_since = None;
            return Ok(false);
        }
        let settled = self.stationary_since.get_or_insert(now);
        Ok(now.saturating_duration_since(*settled) >= POSITION_SETTLE)
    }
}

fn near(a_long: Angle, a_lat: Angle, b_long: Angle, b_lat: Angle, tolerance_deg: f64) -> bool {
    let haversine = ((a_lat - b_lat).rad() / 2.0).sin().powi(2)
        + a_lat.rad().cos() * b_lat.rad().cos() * ((a_long - b_long).rad() / 2.0).sin().powi(2);
    haversine <= (Angle::from_deg(tolerance_deg).rad() / 2.0).sin().powi(2)
}

fn mount_error(error: MountError) -> DeviceError {
    let kind = match &error {
        MountError::MissingCoordinates => ErrorKind::Driver,
        MountError::Unsupported(_) => ErrorKind::NotSupported,
        MountError::InvalidCoordinates | MountError::InvalidGuideDuration => {
            ErrorKind::InvalidArgument
        }
        MountError::Parked => ErrorKind::Conflict,
    };
    DeviceError::new(kind, error.to_string()).with_source(error)
}

fn client_error(error: ClientError) -> DeviceError {
    let kind = match &error {
        ClientError::Stopped
        | ClientError::Operation(
            OperationError::Disconnected
            | OperationError::StaleGeneration
            | OperationError::Write(WriteError::Disconnected | WriteError::Receive(_)),
        ) => ErrorKind::Disconnected,
        ClientError::Operation(OperationError::Write(WriteError::Timeout)) => ErrorKind::Timeout,
        ClientError::Operation(OperationError::Write(WriteError::Io(_))) => ErrorKind::Io,
        ClientError::Operation(OperationError::Write(WriteError::Unavailable)) => {
            ErrorKind::NotSupported
        }
        ClientError::Operation(_) => ErrorKind::Driver,
    };
    DeviceError::new(kind, error.to_string()).with_source(error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerMessage, decode};
    use crate::write::PreparedWrite;

    fn store(wires: &[&str]) -> PropertyStore {
        let mut properties = PropertyStore::new();
        for wire in wires {
            let ServerMessage::Define(definition) = decode(wire.as_bytes(), 0).unwrap() else {
                panic!("mount fixture must define a vector");
            };
            properties.define(definition);
        }
        properties
    }

    fn equatorial(ra: f64, dec: f64, epoch: Epoch) -> Equatorial {
        Equatorial {
            ra: Angle::from_hours(ra),
            dec: Angle::from_deg(dec),
            epoch,
        }
    }

    #[test]
    fn a_custom_rate_is_written_as_the_axis_rate_and_read_back_as_an_offset() {
        let wires = |driver: &str, mode: &str, ra: &str| {
            [
                format!(r#"<defTextVector device="mount" name="DRIVER_INFO" perm="ro" state="Ok"><defText name="DRIVER_EXEC">{driver}</defText></defTextVector>"#),
                r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="rw" state="Ok"><defNumber name="RA">1</defNumber><defNumber name="DEC">2</defNumber></defNumberVector>"#.to_owned(),
                r#"<defSwitchVector device="mount" name="TELESCOPE_TRACK_STATE" perm="rw" state="Ok"><defSwitch name="TRACK_ON">On</defSwitch><defSwitch name="TRACK_OFF">Off</defSwitch></defSwitchVector>"#.to_owned(),
                format!(r#"<defSwitchVector device="mount" name="TELESCOPE_TRACK_MODE" perm="rw" state="Ok"><defSwitch name="TRACK_SIDEREAL">{}</defSwitch><defSwitch name="TRACK_CUSTOM">{}</defSwitch></defSwitchVector>"#,
                    if mode == "custom" { "Off" } else { "On" }, if mode == "custom" { "On" } else { "Off" }),
                format!(r#"<defNumberVector device="mount" name="TELESCOPE_TRACK_RATE" perm="rw" state="Ok"><defNumber name="TRACK_RATE_RA">{ra}</defNumber><defNumber name="TRACK_RATE_DE">0.5</defNumber></defNumberVector>"#),
            ]
        };
        let view =
            |wires: &[String; 5]| store(&wires.iter().map(String::as_str).collect::<Vec<_>>());
        let now: Timestamp = "2026-11-19T20:00:00Z".parse().unwrap();

        let properties = view(&wires("indi_eqmod_telescope", "sidereal", "15.041067"));
        let mount = MountView::new(&properties, "mount");
        assert!(mount.capabilities().can_set_tracking_offset);
        assert_eq!(mount.status(now, false).unwrap().tracking_offset, None);
        // A target moving east needs a slower RA axis.
        let writes = mount
            .plan(MountCommand::TrackingOffset(1.0, 0.5), now)
            .unwrap();
        assert_eq!(writes[0].values[0].1, MemberValue::Number(14.041_067));
        assert_eq!(writes.len(), 3);
        assert_eq!(
            mount.plan(MountCommand::TrackingOffset(0.0, 0.0), now),
            Ok(Vec::new())
        );

        let properties = view(&wires("indi_eqmod_telescope", "custom", "14.041067"));
        let status = MountView::new(&properties, "mount")
            .status(now, false)
            .unwrap();
        let offset = status.tracking_offset.unwrap();
        assert!((offset.ra_arcsec_per_s - 1.0).abs() < 1e-9);
        assert!((offset.dec_arcsec_per_s - 0.5).abs() < 1e-9);
        assert_eq!(status.tracking_mode, TrackingMode::Sidereal);

        let properties = view(&wires("indi_lx200_OnStep", "sidereal", "15.041067"));
        assert!(
            !MountView::new(&properties, "mount")
                .capabilities()
                .can_set_tracking_offset
        );
    }

    #[test]
    fn status_keeps_device_epoch_and_does_not_treat_horizontal_tracking_as_slew() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="rw" state="Ok"><defNumber name="RA">23:30:00</defNumber><defNumber name="DEC">-26</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="mount" name="EQUATORIAL_COORD" perm="rw" state="Ok"><defNumber name="RA">1</defNumber><defNumber name="DEC">2</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="mount" name="HORIZONTAL_COORD" perm="ro" state="Busy"><defNumber name="ALT">-8</defNumber><defNumber name="AZ">-10</defNumber></defNumberVector>"#,
            r#"<defSwitchVector device="mount" name="TELESCOPE_PARK" perm="rw" state="Ok"><defSwitch name="PARK">On</defSwitch></defSwitchVector>"#,
            r#"<defSwitchVector device="mount" name="TELESCOPE_TRACK_STATE" perm="rw" state="Ok"><defSwitch name="TRACK_ON">On</defSwitch></defSwitchVector>"#,
            r#"<defSwitchVector device="mount" name="TELESCOPE_TRACK_MODE" perm="rw" state="Ok"><defSwitch name="TRACK_LUNAR">On</defSwitch></defSwitchVector>"#,
            r#"<defSwitchVector device="mount" name="TELESCOPE_PIER_SIDE" perm="ro" state="Ok"><defSwitch name="PIER_EAST">Off</defSwitch><defSwitch name="PIER_WEST">Off</defSwitch></defSwitchVector>"#,
            r#"<defNumberVector device="mount" name="GEOGRAPHIC_COORD" perm="rw" state="Ok"><defNumber name="LAT">50</defNumber><defNumber name="LONG">359</defNumber><defNumber name="ELEV">150</defNumber></defNumberVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let now: Timestamp = "2026-11-19T20:00:00Z".parse().unwrap();
        let status = mount.status(now, false).unwrap();
        assert_eq!(status.coordinates.epoch, Epoch::JNow);
        assert!((status.coordinates.ra.hours() - 23.5).abs() < 1e-8);
        assert_eq!(status.coordinates_j2000.epoch, Epoch::J2000);
        assert!((status.az.deg() - 350.0).abs() < 1e-8);
        assert!((status.site.unwrap().longitude.deg() + 1.0).abs() < 1e-8);
        assert!(status.time_to_meridian_s.is_some());
        assert_eq!(status.tracking_mode, TrackingMode::Lunar);
        assert_eq!(status.pier_side, PierSide::Unknown);
        assert!(!status.slewing);
        assert!(status.at_park);
        assert!(!mount.status(now, true).unwrap().at_park);
        assert!(!mount.capabilities().can_slew_alt_az);
        assert_eq!(
            mount.plan(MountCommand::Slew(status.coordinates), now),
            Err(MountError::Parked)
        );
    }

    #[test]
    fn a_mount_without_a_site_or_position_can_be_set_up() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="rw" state="Idle"><defNumber name="RA">0</defNumber><defNumber name="DEC">-200</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="mount" name="GEOGRAPHIC_COORD" perm="rw" state="Idle"><defNumber name="LAT">0</defNumber><defNumber name="LONG">0</defNumber><defNumber name="ELEV">0</defNumber></defNumberVector>"#,
            r#"<defTextVector device="mount" name="TIME_UTC" perm="rw" state="Idle"><defText name="UTC"></defText><defText name="OFFSET"></defText></defTextVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let now: Timestamp = "2026-11-19T20:00:00.75Z".parse().unwrap();
        let status = mount.status(now, false).unwrap();
        assert!(!status.pointing_known);
        assert_eq!(status.pointing(), None);
        assert!(status.site.is_none() && status.utc.is_none());

        let site = Site {
            latitude: Angle::from_deg(49.5),
            longitude: Angle::from_deg(-11.0),
            elevation_m: 350.0,
        };
        let write = &mount.plan(MountCommand::SetSite(site), now).unwrap()[0];
        assert_eq!(write.key.name, "GEOGRAPHIC_COORD");
        let MemberValue::Number(longitude) = write.values[1].1 else {
            panic!("the longitude must be a number")
        };
        assert!((longitude - 349.0).abs() < 1e-9, "0 to 360 degrees east");
        // Both elements in one vector: drivers act on them together.
        let write = &mount.plan(MountCommand::SetUtc(now), now).unwrap()[0];
        assert_eq!(write.key.name, "TIME_UTC");
        assert_eq!(
            write.values[0],
            (
                "UTC".into(),
                MemberValue::Text("2026-11-19T20:00:00".into())
            )
        );
        assert_eq!(write.values[1].0, "OFFSET");
    }

    #[test]
    fn slew_plan_writes_mode_before_converted_coordinate_vector() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="ro" state="Ok"><defNumber name="RA">23</defNumber><defNumber name="DEC">-26</defNumber></defNumberVector>"#,
            r#"<defNumberVector device="mount" name="EQUATORIAL_COORD" perm="rw" state="Ok"><defNumber name="RA">1</defNumber><defNumber name="DEC">2</defNumber></defNumberVector>"#,
            r#"<defSwitchVector device="mount" name="ON_COORD_SET" perm="rw" rule="OneOfMany"><defSwitch name="TRACK">On</defSwitch><defSwitch name="SLEW">Off</defSwitch><defSwitch name="SYNC">Off</defSwitch></defSwitchVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let now: Timestamp = "2026-11-19T20:00:00Z".parse().unwrap();
        let target = equatorial(5.75, 27.0, Epoch::JNow);
        let writes = mount.plan(MountCommand::Slew(target), now).unwrap();
        assert_eq!(writes[0].key.name, COORD_MODE);
        assert_eq!(
            writes[0].values,
            [("TRACK".into(), MemberValue::Switch(true))]
        );
        assert_eq!(writes[1].key.name, "EQUATORIAL_COORD");
        let expected = transform(target, Epoch::J2000, now);
        for ((_, actual), expected) in writes[1]
            .values
            .iter()
            .zip([expected.ra.hours(), expected.dec.deg()])
        {
            let MemberValue::Number(actual) = actual else {
                panic!("coordinate must be a number")
            };
            assert!((actual - expected).abs() < 1e-8);
        }
        for write in writes {
            let definition = properties.get(&write.key.device, &write.key.name).unwrap();
            assert!(PreparedWrite::new(definition, write.values).is_ok());
        }
        assert!(mount.capabilities().can_sync);
        assert_eq!(
            mount.plan(MountCommand::Sync(target), now).unwrap()[0].values,
            [("SYNC".into(), MemberValue::Switch(true))]
        );
    }

    #[test]
    fn sends_both_hardware_guide_directions_and_enforces_driver_duration() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="TELESCOPE_TIMED_GUIDE_NS" perm="rw"><defNumber name="TIMED_GUIDE_N" max="1000">320</defNumber><defNumber name="TIMED_GUIDE_S" max="1000">450</defNumber></defNumberVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let now = Timestamp::UNIX_EPOCH;
        let writes = mount
            .plan(
                MountCommand::Guide(GuideDirection::South, Duration::from_millis(50)),
                now,
            )
            .unwrap();
        assert_eq!(writes[0].key.name, GUIDE_NS);
        assert_eq!(
            writes[0].values,
            [
                ("TIMED_GUIDE_S".into(), MemberValue::Number(50.0)),
                ("TIMED_GUIDE_N".into(), MemberValue::Number(0.0)),
            ],
        );
        assert_eq!(
            mount.plan(
                MountCommand::Guide(GuideDirection::North, Duration::from_secs(2)),
                now
            ),
            Err(MountError::InvalidGuideDuration),
        );
    }

    #[test]
    fn motion_wraps_at_zero_right_ascension_and_expires_after_motion_stops() {
        let start = Instant::now();
        let mut motion = CoordinateMotion::default();
        motion.observe(equatorial(23.999, 10.0, Epoch::JNow), start);
        motion.observe(
            equatorial(0.001, 10.0, Epoch::JNow),
            start + Duration::from_secs(1),
        );
        assert!(!motion.is_moving(start + Duration::from_secs(1)));
        motion.observe(
            equatorial(0.1, 10.0, Epoch::JNow),
            start + Duration::from_secs(2),
        );
        assert!(motion.is_moving(start + Duration::from_secs(4)));
        assert!(!motion.is_moving(start + Duration::from_secs(5)));
        motion.suppress_after_sync(start + Duration::from_secs(5));
        motion.observe(
            equatorial(12.0, 10.0, Epoch::JNow),
            start + Duration::from_secs(6),
        );
        motion.observe(
            equatorial(12.4, 10.0, Epoch::JNow),
            start + Duration::from_secs(7),
        );
        assert!(!motion.is_moving(start + Duration::from_secs(7)));
    }

    #[test]
    fn position_poll_before_motion_does_not_complete_a_goto() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="rw" state="Ok"><defNumber name="RA">5</defNumber><defNumber name="DEC">5</defNumber></defNumberVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let utc = Timestamp::UNIX_EPOCH;
        let start = Instant::now();
        let target = equatorial(5.01, 5.0, Epoch::JNow);
        let mut pending = PendingMotion::new(Motion::Equatorial(target), start);
        let mut status = mount.status(utc, false).unwrap();

        assert!(
            !pending
                .complete(mount, &status, start + Duration::from_secs(3), utc)
                .unwrap()
        );
        status.slewing = true;
        assert!(
            !pending
                .complete(mount, &status, start + MOTION_START_LIMIT, utc)
                .unwrap()
        );
        status.slewing = false;
        status.coordinates = target;
        assert!(
            !pending
                .complete(mount, &status, start + Duration::from_secs(12), utc)
                .unwrap()
        );
        assert!(
            pending
                .complete(mount, &status, start + Duration::from_secs(14), utc)
                .unwrap()
        );
    }

    #[test]
    fn stopping_away_from_the_target_fails_without_waiting_for_the_motion_limit() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="rw" state="Ok"><defNumber name="RA">24</defNumber><defNumber name="DEC">0</defNumber></defNumberVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let utc = Timestamp::UNIX_EPOCH;
        let start = Instant::now();
        let target = equatorial(97.5, 30.5, Epoch::JNow);
        let mut pending = PendingMotion::new(Motion::Equatorial(target), start);
        let mut status = mount.status(utc, false).unwrap();
        let mut at = |seconds, slewing| {
            status.slewing = slewing;
            pending.complete(mount, &status, start + Duration::from_secs(seconds), utc)
        };

        assert!(!at(1, true).unwrap());
        assert!(!at(5, false).unwrap());
        // A second leg of the same slew restarts the limit.
        assert!(!at(12, true).unwrap());
        assert!(!at(13, false).unwrap());
        assert!(!at(22, false).unwrap());
        assert_eq!(at(23, false).unwrap_err().kind, ErrorKind::Driver);
    }

    #[test]
    fn park_switch_early_echo_does_not_finish_before_motion_grace() {
        let properties = store(&[
            r#"<defNumberVector device="mount" name="EQUATORIAL_EOD_COORD" perm="rw" state="Ok"><defNumber name="RA">5</defNumber><defNumber name="DEC">5</defNumber></defNumberVector>"#,
            r#"<defSwitchVector device="mount" name="TELESCOPE_PARK" perm="rw" state="Ok"><defSwitch name="PARK">On</defSwitch></defSwitchVector>"#,
        ]);
        let mount = MountView::new(&properties, "mount");
        let utc = Timestamp::UNIX_EPOCH;
        let start = Instant::now();
        let mut pending = PendingMotion::new(Motion::Park, start);
        let status = mount.status(utc, false).unwrap();
        assert!(status.at_park);
        assert!(
            !pending
                .complete(mount, &status, start + Duration::from_secs(5), utc)
                .unwrap()
        );
        assert!(
            !pending
                .complete(mount, &status, start + MOTION_START_LIMIT, utc)
                .unwrap()
        );
        assert!(
            pending
                .complete(
                    mount,
                    &status,
                    start + MOTION_START_LIMIT + POSITION_SETTLE,
                    utc
                )
                .unwrap()
        );
    }
}
