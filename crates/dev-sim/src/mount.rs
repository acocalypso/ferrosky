// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulated mount: German equatorial, or alt-azimuth when the configuration says so.
//!
//! The model keeps `JNow` coordinates; sidereal time, altitude/azimuth and pier side come from
//! `ferrosky-astrometry`. Without tracking the right ascension drifts at the sidereal rate.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_astrometry as astro;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide, Site};
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    AlignmentMode, AxisRate, DeviceProperty, EquatorialSystem, GuideDirection, MountAxis,
    MountCaps, MountDriver, MountStatus, PropertyType, TrackingMode, TrackingOffset,
};
use jiff::Timestamp;
use serde_json::{Map, Value};

use crate::config::{MAX_POLAR_ERROR_ARCMIN, SimConfig};
use crate::world::SimWorld;

/// Sidereal rate in arcseconds of RA per SI second.
const SIDEREAL_ARCSEC_S: f64 = 15.041_067;
/// Guide rate as a multiple of the sidereal rate.
const GUIDE_RATE: f64 = 0.5;

const POLAR_AZIMUTH: &str = "polarAzimuthErrorArcmin";
const POLAR_ALTITUDE: &str = "polarAltitudeErrorArcmin";
const EAST_LEAN: &str = "eastLeanArcmin";

fn rate_arcsec_s(mode: TrackingMode) -> f64 {
    match mode {
        TrackingMode::Sidereal => SIDEREAL_ARCSEC_S,
        TrackingMode::Lunar => 14.685,
        TrackingMode::Solar => 15.0,
        TrackingMode::King => 15.0369,
        TrackingMode::Stopped => 0.0,
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum SlewKind {
    Plain,
    Park,
    Home,
    Flip,
}

struct Slew {
    ra: f64,
    dec: f64,
    kind: SlewKind,
    /// A flip takes at least this long (the target equals the current position).
    not_before: Instant,
}

/// Physical state of the mount.
pub struct MountModel {
    site: Site,
    slew_rate: f64,
    flip: Duration,
    ra: f64,
    dec: f64,
    tracking_mode: TrackingMode,
    /// Rate on top of sidereal (comets), arcseconds per second in RA and Dec.
    offset: [f64; 2],
    slew: Option<Slew>,
    parked: bool,
    /// False until the first sync of a mount that starts without a position.
    synced: bool,
    at_home: bool,
    pier_override: Option<PierSide>,
    park_hor: Horizontal,
    axis_rate: [f64; 2],
    pulse_until: Option<Instant>,
    last: Instant,
    /// Reported minus nominal optical coordinates (RA, Dec), before applying the polar error.
    pointing_error: [f64; 2],
    polar_error: PolarAxisError,
    alt_azimuth: bool,
    takes_offset: bool,
    takes_pulses: bool,
}

/// The mechanical offsets relative to the perfectly aligned mount base, in arc minutes.
#[derive(Clone, Copy)]
struct PolarAxisError {
    azimuth: f64,
    altitude: f64,
    east: f64,
}

impl PolarAxisError {
    fn is_zero(self) -> bool {
        self.azimuth == 0.0 && self.altitude == 0.0 && self.east == 0.0
    }

    fn rotate(self, field: Horizontal) -> Horizontal {
        // In the north–west–up basis the altitude knob tilts about the west axis.
        // Then the azimuth knob turns about the vertical, carrying that tilt with it.
        let (sa, ca) = field.alt.rad().sin_cos();
        let (sz, cz) = field.az.rad().sin_cos();
        let (sh, ch) = (-Angle::from_arcmin(self.altitude)).rad().sin_cos();
        let (sv, cv) = (-Angle::from_arcmin(self.azimuth)).rad().sin_cos();
        let x = ca * cz;
        let y = -ca * sz;
        let tilted_x = x * ch + sa * sh;
        let tilted_z = sa * ch - x * sh;
        let rotated_x = tilted_x * cv - y * sv;
        let rotated_y = tilted_x * sv + y * cv;
        // Last the whole base leans towards east.
        let (se, ce) = Angle::from_arcmin(self.east).rad().sin_cos();
        let leaned_y = rotated_y * ce - tilted_z * se;
        let leaned_z = rotated_y * se + tilted_z * ce;
        Horizontal {
            alt: Angle::from_rad(leaned_z.atan2(rotated_x.hypot(leaned_y))),
            az: Angle::from_rad((-leaned_y).atan2(rotated_x)).wrap_0_360(),
        }
    }

    fn properties(self) -> Vec<DeviceProperty> {
        [
            (POLAR_AZIMUTH, "Polar axis azimuth error", self.azimuth),
            (POLAR_ALTITUDE, "Polar axis altitude error", self.altitude),
            (EAST_LEAN, "Lean of the base to the east", self.east),
        ]
        .into_iter()
        .map(|(name, label, value)| DeviceProperty {
            name: name.into(),
            label: label.into(),
            ty: PropertyType::Number,
            value: serde_json::json!(value),
            writable: true,
            min: Some(-MAX_POLAR_ERROR_ARCMIN),
            max: Some(MAX_POLAR_ERROR_ARCMIN),
            step: Some(0.1),
            choices: None,
            unit: Some("arcmin".into()),
        })
        .collect()
    }

    fn patched(mut self, values: &Map<String, Value>) -> DeviceResult<Self> {
        for (name, value) in values {
            let slot = match name.as_str() {
                POLAR_AZIMUTH => &mut self.azimuth,
                POLAR_ALTITUDE => &mut self.altitude,
                EAST_LEAN => &mut self.east,
                other => return Err(DeviceError::invalid(format!("unknown property {other}"))),
            };
            let range = -MAX_POLAR_ERROR_ARCMIN..=MAX_POLAR_ERROR_ARCMIN;
            *slot = value
                .as_f64()
                .filter(|arcmin| range.contains(arcmin))
                .ok_or_else(|| {
                    DeviceError::invalid(format!(
                        "{name} must be a number within ±{MAX_POLAR_ERROR_ARCMIN} arcminutes"
                    ))
                })?;
        }
        Ok(self)
    }
}

impl MountModel {
    /// Model pointing at the configured position, tracking.
    #[must_use]
    pub fn new(cfg: &SimConfig) -> Self {
        let site = Site {
            latitude: Angle::from_deg(cfg.site.latitude_deg),
            longitude: Angle::from_deg(cfg.site.longitude_deg),
            elevation_m: cfg.site.elevation_m,
        };
        let now = jiff::Timestamp::now();
        let j2000 = Equatorial {
            ra: Angle::from_deg(cfg.mount.initial_ra_deg),
            dec: Angle::from_deg(cfg.mount.initial_dec_deg),
            epoch: Epoch::J2000,
        };
        let jnow = astro::transform(j2000, Epoch::JNow, now);
        Self {
            site,
            slew_rate: cfg.mount.slew_rate_deg_s.max(0.01),
            flip: Duration::from_secs_f64(cfg.mount.flip_seconds.max(0.0)),
            ra: jnow.ra.deg(),
            dec: jnow.dec.deg(),
            tracking_mode: TrackingMode::Sidereal,
            offset: [0.0; 2],
            slew: None,
            parked: false,
            synced: !cfg.mount.unsynced,
            at_home: false,
            pier_override: None,
            // Pointing at the pole.
            park_hor: Horizontal {
                alt: site.latitude,
                az: Angle::from_deg(0.0),
            },
            axis_rate: [0.0; 2],
            pulse_until: None,
            last: Instant::now(),
            pointing_error: [
                cfg.mount.pointing_error_ra_arcsec / 3600.0,
                cfg.mount.pointing_error_dec_arcsec / 3600.0,
            ],
            polar_error: PolarAxisError {
                azimuth: cfg.mount.polar_azimuth_error_arcmin,
                altitude: cfg.mount.polar_altitude_error_arcmin,
                east: cfg.mount.east_lean_arcmin,
            },
            alt_azimuth: cfg.mount.alt_azimuth,
            takes_offset: cfg.mount.tracking_offset,
            takes_pulses: cfg.mount.pulse_guiding,
        }
    }

    /// The optical pointing the model would have on a perfectly aligned base.
    fn nominal_optical_jnow(&self) -> Equatorial {
        Equatorial {
            ra: Angle::from_deg((self.ra - self.pointing_error[0]).rem_euclid(360.0)),
            dec: Angle::from_deg((self.dec - self.pointing_error[1]).clamp(-90.0, 90.0)),
            epoch: Epoch::JNow,
        }
    }

    fn advance(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        if let Some(s) = &self.slew {
            let step = self.slew_rate * dt;
            let dra = Angle::from_deg(s.ra - self.ra).wrap_pm180().deg();
            let ddec = s.dec - self.dec;
            self.ra = (self.ra + dra.clamp(-step, step)).rem_euclid(360.0);
            self.dec += ddec.clamp(-step, step);
            if dra.abs() <= step && ddec.abs() <= step && now >= s.not_before {
                let kind = s.kind;
                self.slew = None;
                match kind {
                    SlewKind::Park => {
                        self.parked = true;
                        self.tracking_mode = TrackingMode::Stopped;
                    }
                    SlewKind::Home => self.at_home = true,
                    SlewKind::Plain | SlewKind::Flip => {}
                }
            }
            return;
        }
        if self.parked {
            return;
        }
        // Axis moves are in degrees on the sky.
        self.ra = (self.ra + self.axis_rate[0] * dt).rem_euclid(360.0);
        self.dec = (self.dec + self.axis_rate[1] * dt).clamp(-90.0, 90.0);
        // Tracking is relative to the sky: a stopped mount lets RA drift west.
        let lag = SIDEREAL_ARCSEC_S - rate_arcsec_s(self.tracking_mode);
        self.ra = (self.ra - lag / 3600.0 * dt).rem_euclid(360.0);
        if self.tracking_mode == TrackingMode::Sidereal {
            self.ra = (self.ra + self.offset[0] / 3600.0 * dt).rem_euclid(360.0);
            self.dec = (self.dec + self.offset[1] / 3600.0 * dt).clamp(-90.0, 90.0);
        }
    }

    fn lst(&self, t: jiff::Timestamp) -> Angle {
        astro::local_sidereal_time(t, self.site.longitude)
    }

    fn jnow(&self) -> Equatorial {
        Equatorial {
            ra: Angle::from_deg(self.ra),
            dec: Angle::from_deg(self.dec),
            epoch: Epoch::JNow,
        }
    }

    fn pier(&self, t: jiff::Timestamp) -> PierSide {
        if self.alt_azimuth {
            return PierSide::Unknown;
        }
        self.pier_override
            .unwrap_or_else(|| astro::expected_pier_side(Angle::from_deg(self.ra), self.lst(t)))
    }

    /// Turn the mount base under the telescope, as the azimuth and altitude knobs do. The
    /// arguments change the polar error, in arcminutes.
    pub fn turn_base(&mut self, azimuth_arcmin: f64, altitude_arcmin: f64) {
        let turned = |error: f64, by: f64| {
            (error + by).clamp(-MAX_POLAR_ERROR_ARCMIN, MAX_POLAR_ERROR_ARCMIN)
        };
        let error = &mut self.polar_error;
        error.azimuth = turned(error.azimuth, azimuth_arcmin);
        error.altitude = turned(error.altitude, altitude_arcmin);
    }

    /// Polar error left, in arcminutes: azimuth, altitude.
    #[must_use]
    pub fn polar_error_arcmin(&self) -> [f64; 2] {
        [self.polar_error.azimuth, self.polar_error.altitude]
    }

    /// Current true optical pointing in J2000, with both pointing-model and polar-axis error.
    pub fn pointing_j2000(&mut self) -> Equatorial {
        self.advance(Instant::now());
        self.optical_j2000(Timestamp::now())
    }

    fn optical_j2000(&self, at: Timestamp) -> Equatorial {
        self.on_the_sky(self.nominal_optical_jnow(), at)
    }

    /// Turn of the camera on the sky in degrees, without its own angle in the holder: the camera
    /// is fixed to the declination axis, and the north of the mount is not the north of the
    /// catalogue. Next to the pole they differ by any angle.
    pub fn camera_turn_deg(&mut self) -> f64 {
        self.advance(Instant::now());
        let at = Timestamp::now();
        let flip = if self.pier(at) == PierSide::West {
            180.0
        } else {
            0.0
        };
        self.north_angle(at).deg() + flip
    }

    /// Direction of the mount's north in the picture, east of the north of J2000.
    fn north_angle(&self, at: Timestamp) -> Angle {
        if self.alt_azimuth {
            return self.up_angle(at);
        }
        let nominal = self.nominal_optical_jnow();
        // The equator side is there for every declination.
        let side = if nominal.dec.deg() > 0.0 { 180.0 } else { 0.0 };
        let towards = astro::sphere::along(nominal, Angle::from_deg(side), Angle::from_deg(0.1));
        let [center, towards] = [nominal, towards].map(|point| self.on_the_sky(point, at));
        astro::sphere::bearing(center, towards) - Angle::from_deg(side)
    }

    /// Direction of the mount's zenith in the picture, east of the north of J2000: the camera of
    /// an alt-azimuth mount is fixed to the altitude axis, so the picture turns.
    fn up_angle(&self, at: Timestamp) -> Angle {
        let nominal = self.nominal_optical_jnow();
        let sky = astro::Astrometry::new(at, 0.0);
        let mut below = sky.to_horizontal(nominal, &self.site);
        below.alt = below.alt - Angle::from_deg(0.1);
        let lst = sky.local_sidereal_time(self.site.longitude);
        let (ra, dec) = self.hor_to_jnow_at_lst(below, lst);
        let below = Equatorial {
            ra: Angle::from_deg(ra),
            dec: Angle::from_deg(dec),
            epoch: Epoch::JNow,
        };
        let [center, below] = [nominal, below].map(|point| self.on_the_sky(point, at));
        astro::sphere::bearing(center, below) - Angle::from_deg(180.0)
    }

    /// Where a direction of the perfectly aligned mount is on the sky.
    fn on_the_sky(&self, nominal: Equatorial, at: Timestamp) -> Equatorial {
        if self.polar_error.is_zero() {
            return astro::transform(nominal, Epoch::J2000, at);
        }
        let astrometry = astro::Astrometry::new(at, 0.0);
        let geometric = astrometry.to_horizontal(nominal, &self.site);
        let actual = self.polar_error.rotate(geometric);
        let lst = astrometry.local_sidereal_time(self.site.longitude);
        let (ra, dec) = self.hor_to_jnow_at_lst(actual, lst);
        astrometry.transform(
            Equatorial {
                ra: Angle::from_deg(ra),
                dec: Angle::from_deg(dec),
                epoch: Epoch::JNow,
            },
            Epoch::J2000,
        )
    }

    fn require_free(&self) -> DeviceResult<()> {
        if self.parked {
            Err(DeviceError::new(ErrorKind::Conflict, "mount is parked"))
        } else {
            Ok(())
        }
    }

    fn begin(&mut self, ra: f64, dec: f64, kind: SlewKind, hold: Duration) {
        self.axis_rate = [0.0; 2];
        self.at_home = false;
        if kind != SlewKind::Flip {
            self.pier_override = None;
        }
        self.slew = Some(Slew {
            ra,
            dec,
            kind,
            not_before: Instant::now() + hold,
        });
    }

    /// Start a slew to equatorial coordinates of any epoch.
    ///
    /// # Errors
    /// Parked, not synced yet, or coordinates out of range.
    pub fn slew_to(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        if !self.synced {
            return Err(DeviceError::invalid("sync a known position before slewing"));
        }
        if !(-90.0..=90.0).contains(&target.dec.deg()) {
            return Err(DeviceError::invalid("declination outside -90..90"));
        }
        let t = astro::transform(target, Epoch::JNow, jiff::Timestamp::now());
        self.begin(
            t.ra.deg().rem_euclid(360.0),
            t.dec.deg(),
            SlewKind::Plain,
            Duration::ZERO,
        );
        Ok(())
    }

    fn hor_to_jnow(&self, h: Horizontal, t: jiff::Timestamp) -> (f64, f64) {
        self.hor_to_jnow_at_lst(h, self.lst(t))
    }

    fn hor_to_jnow_at_lst(&self, h: Horizontal, lst: Angle) -> (f64, f64) {
        let (sa, ca) = h.alt.rad().sin_cos();
        let (sp, cp) = self.site.latitude.rad().sin_cos();
        let (saz, caz) = h.az.rad().sin_cos();
        let sd = (sa * sp + ca * cp * caz).clamp(-1.0, 1.0);
        let dec = sd.asin();
        let ha = (-saz * ca).atan2(sa * cp - ca * sp * caz);
        let ra = (lst - Angle::from_rad(ha)).wrap_0_360();
        (ra.deg(), dec.to_degrees())
    }

    /// Start a slew to horizontal coordinates.
    ///
    /// # Errors
    /// Parked.
    pub fn slew_to_alt_az(&mut self, target: Horizontal) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        let (ra, dec) = self.hor_to_jnow(target, jiff::Timestamp::now());
        self.begin(ra, dec, SlewKind::Plain, Duration::ZERO);
        Ok(())
    }

    /// Stop slewing and axis moves.
    pub fn abort_slew(&mut self) {
        self.advance(Instant::now());
        self.slew = None;
        self.axis_rate = [0.0; 2];
    }

    /// Declare the current position to be `target`.
    ///
    /// # Errors
    /// Parked.
    pub fn sync(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        let t = astro::transform(target, Epoch::JNow, jiff::Timestamp::now());
        // The optical axis stays put; only the model's idea of where it points changes.
        let truth = self.nominal_optical_jnow();
        self.ra = t.ra.deg().rem_euclid(360.0);
        self.dec = t.dec.deg();
        self.pointing_error = [
            Angle::from_deg(self.ra - truth.ra.deg()).wrap_pm180().deg(),
            self.dec - truth.dec.deg(),
        ];
        self.synced = true;
        Ok(())
    }

    /// Start parking.
    pub fn park(&mut self) {
        self.advance(Instant::now());
        if self.parked {
            return;
        }
        let (ra, dec) = self.hor_to_jnow(self.park_hor, jiff::Timestamp::now());
        self.begin(ra, dec, SlewKind::Park, Duration::ZERO);
    }

    /// Leave the park position (tracking stays off).
    pub fn unpark(&mut self) {
        self.advance(Instant::now());
        self.parked = false;
    }

    /// Store the current alt/az as park position.
    pub fn set_park_position(&mut self) {
        self.advance(Instant::now());
        self.park_hor = astro::to_horizontal(self.jnow(), &self.site, jiff::Timestamp::now());
    }

    /// Start finding home (the pole position).
    ///
    /// # Errors
    /// Parked.
    pub fn find_home(&mut self) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        let h = Horizontal {
            alt: self.site.latitude,
            az: Angle::from_deg(0.0),
        };
        let (ra, dec) = self.hor_to_jnow(h, jiff::Timestamp::now());
        self.begin(ra, dec, SlewKind::Home, Duration::ZERO);
        Ok(())
    }

    /// Select the tracking mode.
    ///
    /// # Errors
    /// Parked.
    pub fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        self.tracking_mode = mode;
        Ok(())
    }

    /// Track at a rate on top of sidereal, in arcseconds per second.
    ///
    /// # Errors
    /// Parked.
    pub fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        if !self.takes_offset {
            return Err(DeviceError::not_supported("a tracking rate offset"));
        }
        self.offset = [ra, dec];
        Ok(())
    }

    /// Flip to the other pier side at the current coordinates.
    ///
    /// # Errors
    /// Parked or unknown side.
    pub fn set_pier_side(&mut self, side: PierSide) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        if side == PierSide::Unknown {
            return Err(DeviceError::invalid("pier side must be East or West"));
        }
        if self.pier(jiff::Timestamp::now()) == side {
            return Ok(());
        }
        self.pier_override = Some(side);
        let (ra, dec) = (self.ra, self.dec);
        self.begin(ra, dec, SlewKind::Flip, self.flip);
        Ok(())
    }

    /// ST4-style pulse: shifts the pointing now; `pulse_guiding` stays set for `duration`.
    ///
    /// # Errors
    /// Parked.
    pub fn pulse(&mut self, dir: GuideDirection, duration: Duration) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        if !self.takes_pulses {
            return Err(DeviceError::not_supported("pulse guiding"));
        }
        let arcsec = GUIDE_RATE * SIDEREAL_ARCSEC_S * duration.as_secs_f64();
        let deg = arcsec / 3600.0;
        match dir {
            GuideDirection::North => self.dec = (self.dec + deg).min(90.0),
            GuideDirection::South => self.dec = (self.dec - deg).max(-90.0),
            GuideDirection::East => {
                self.ra = (self.ra + deg / self.dec.to_radians().cos().max(0.01)).rem_euclid(360.0);
            }
            GuideDirection::West => {
                self.ra = (self.ra - deg / self.dec.to_radians().cos().max(0.01)).rem_euclid(360.0);
            }
        }
        self.pulse_until = Some(Instant::now() + duration);
        Ok(())
    }

    /// Move one axis at a signed rate in degrees per second (0 stops it).
    ///
    /// # Errors
    /// Parked, slewing or rate too high.
    pub fn move_axis(&mut self, axis: MountAxis, rate: f64) -> DeviceResult<()> {
        self.advance(Instant::now());
        self.require_free()?;
        if self.slew.is_some() {
            return Err(DeviceError::busy("mount is slewing"));
        }
        if rate.abs() > self.slew_rate {
            return Err(DeviceError::invalid("rate exceeds the maximum slew rate"));
        }
        if axis == MountAxis::Primary && rate != 0.0 {
            // Only a slew changes the side; the camera turns with the axis past the meridian.
            self.pier_override = Some(self.pier(Timestamp::now()));
        }
        self.axis_rate[usize::from(axis == MountAxis::Secondary)] = rate;
        Ok(())
    }

    /// Capabilities.
    #[must_use]
    pub fn caps(&self) -> MountCaps {
        MountCaps {
            can_slew: true,
            can_slew_alt_az: true,
            can_sync: true,
            can_park: true,
            can_unpark: true,
            can_set_park: true,
            can_find_home: true,
            can_pulse_guide: self.takes_pulses,
            can_set_pier_side: !self.alt_azimuth,
            can_set_tracking: true,
            can_set_tracking_offset: self.takes_offset,
            can_move_primary_axis: true,
            can_move_secondary_axis: true,
            axis_rates: vec![
                AxisRate {
                    min_deg_s: 0.0,
                    max_deg_s: self.slew_rate,
                };
                2
            ],
            tracking_modes: vec![
                TrackingMode::Sidereal,
                TrackingMode::Lunar,
                TrackingMode::Solar,
                TrackingMode::King,
                TrackingMode::Stopped,
            ],
            alignment_mode: if self.alt_azimuth {
                AlignmentMode::AltAz
            } else {
                AlignmentMode::GermanPolar
            },
            equatorial_system: EquatorialSystem::JNow,
        }
    }

    /// Status snapshot (`coordinates_j2000` is filled in by the actor).
    pub fn status(&mut self) -> MountStatus {
        let inst = Instant::now();
        self.advance(inst);
        let t = jiff::Timestamp::now();
        let lst = self.lst(t);
        let jnow = self.jnow();
        let hor = astro::to_horizontal(jnow, &self.site, t);
        let ha = astro::hour_angle(jnow.ra, lst);
        let pier = self.pier(t);
        let ttm = astro::time_to_meridian(jnow.ra, lst).as_secs_f64();
        let pulsing = self.pulse_until.is_some_and(|u| inst < u);
        let slewing = self.slew.is_some();
        MountStatus {
            coordinates: jnow,
            coordinates_j2000: jnow,
            pointing_known: self.synced,
            clock_offset_s: None,
            alt: hor.alt,
            az: hor.az,
            sidereal_time: lst,
            hour_angle: ha,
            pier_side: pier,
            slewing,
            tracking: self.tracking_mode != TrackingMode::Stopped && !self.parked,
            tracking_mode: self.tracking_mode,
            tracking_offset: TrackingOffset::new(self.offset[0], self.offset[1])
                .filter(|_| self.tracking_mode == TrackingMode::Sidereal && !self.parked),
            at_park: self.parked,
            at_home: self.at_home,
            pulse_guiding: pulsing,
            time_to_meridian_s: Some(ttm),
            time_to_flip_s: (pier == PierSide::East).then_some(ttm),
            site: Some(self.site),
            utc: Some(t),
            guide_rate_ra_sidereal: Some(GUIDE_RATE),
            guide_rate_dec_sidereal: Some(GUIDE_RATE),
        }
    }
}

/// Mount driver over the shared world.
pub struct SimMount {
    world: Arc<SimWorld>,
    connected: bool,
}

impl SimMount {
    /// New driver.
    #[must_use]
    pub fn new(world: Arc<SimWorld>) -> Self {
        Self {
            world,
            connected: false,
        }
    }

    fn check(&self) -> DeviceResult<()> {
        if self.connected {
            Ok(())
        } else {
            Err(DeviceError::not_connected())
        }
    }
}

impl MountDriver for SimMount {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.connected = false;
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        Ok(self.world.mount.lock().caps())
    }
    async fn status(&mut self) -> DeviceResult<MountStatus> {
        self.check()?;
        Ok(self.world.mount.lock().status())
    }
    async fn slew_to(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().slew_to(target)
    }
    async fn slew_to_alt_az(&mut self, target: Horizontal) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().slew_to_alt_az(target)
    }
    async fn abort_slew(&mut self) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().abort_slew();
        Ok(())
    }
    async fn sync(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().sync(target)
    }
    async fn park(&mut self) -> DeviceResult<()> {
        self.check()?;
        if self.world.cfg.mount.park_fails {
            return Err(DeviceError::new(
                ErrorKind::Conflict,
                "the simulated mount cannot park",
            ));
        }
        self.world.mount.lock().park();
        Ok(())
    }
    async fn unpark(&mut self) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().unpark();
        Ok(())
    }
    async fn set_park_position(&mut self) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().set_park_position();
        Ok(())
    }
    async fn find_home(&mut self) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().find_home()
    }
    async fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().set_tracking(mode)
    }
    async fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().set_tracking_offset(ra, dec)
    }
    async fn set_pier_side(&mut self, side: PierSide) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().set_pier_side(side)
    }
    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().pulse(direction, duration)?;
        tokio::time::sleep(duration).await;
        Ok(())
    }
    async fn move_axis(&mut self, axis: MountAxis, rate_deg_s: f64) -> DeviceResult<()> {
        self.check()?;
        self.world.mount.lock().move_axis(axis, rate_deg_s)
    }
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.check()?;
        Ok(self.world.mount.lock().polar_error.properties())
    }
    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.check()?;
        let mut mount = self.world.mount.lock();
        mount.polar_error = mount.polar_error.patched(&values)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn separation_arcsec(a: Equatorial, b: Equatorial) -> f64 {
        let (sa, ca) = a.dec.rad().sin_cos();
        let (sb, cb) = b.dec.rad().sin_cos();
        let cos = sa * sb + ca * cb * (a.ra - b.ra).rad().cos();
        cos.clamp(-1.0, 1.0).acos().to_degrees() * 3600.0
    }

    #[test]
    fn pointing_error_offsets_the_optical_axis_until_a_sync() {
        let mut cfg = SimConfig::default();
        cfg.mount.pointing_error_ra_arcsec = 0.0;
        cfg.mount.pointing_error_dec_arcsec = 600.0;
        let mut model = MountModel::new(&cfg);
        let reported = astro::transform(model.jnow(), Epoch::J2000, jiff::Timestamp::now());
        let truth = model.pointing_j2000();
        let error = separation_arcsec(reported, truth);
        assert!((error - 600.0).abs() < 1.0, "{error}");
        model.sync(truth).unwrap();
        let reported = astro::transform(model.jnow(), Epoch::J2000, jiff::Timestamp::now());
        assert!(separation_arcsec(reported, model.pointing_j2000()) < 0.5);
        assert!(separation_arcsec(truth, model.pointing_j2000()) < 0.5);
    }

    fn horizon_vector(horizontal: Horizontal) -> [f64; 3] {
        let (sa, ca) = horizontal.alt.rad().sin_cos();
        let (sz, cz) = horizontal.az.rad().sin_cos();
        [ca * cz, -ca * sz, sa]
    }

    #[test]
    fn slewing_in_ra_rotates_about_the_configured_physical_axis_in_both_hemispheres() {
        let at = "2026-11-26T05:00:00Z".parse::<Timestamp>().unwrap();
        let astro = astro::Astrometry::new(at, 0.0);
        for latitude in [49.8_f64, -35.0] {
            let mut config = SimConfig::default();
            config.site.latitude_deg = latitude;
            config.mount.polar_azimuth_error_arcmin = 30.0;
            config.mount.polar_altitude_error_arcmin = -18.0;
            let mut model = MountModel::new(&config);
            model.dec = latitude.signum() * 40.0;
            let [first, second, third] = [16.0, 46.0, 76.0].map(|ra| {
                model.ra = ra;
                horizon_vector(astro.to_horizontal(model.optical_j2000(at), &model.site))
            });
            let lhs = std::array::from_fn::<_, 3, _>(|i| second[i] - first[i]);
            let rhs = std::array::from_fn::<_, 3, _>(|i| third[i] - second[i]);
            let normal = [
                lhs[1] * rhs[2] - lhs[2] * rhs[1],
                lhs[2] * rhs[0] - lhs[0] * rhs[2],
                lhs[0] * rhs[1] - lhs[1] * rhs[0],
            ];
            let [x, y, z] = normal.map(|v| v * normal[2].signum());
            let azimuth = Angle::from_rad((-y).atan2(x));
            let altitude = Angle::from_rad(z.atan2(x.hypot(y)));
            let expected_azimuth = if latitude > 0.0 { 0.5 } else { 180.5 };
            let expected_altitude = latitude.abs() - 0.3 * latitude.signum();
            assert!(
                (azimuth - Angle::from_deg(expected_azimuth))
                    .wrap_pm180()
                    .arcsec()
                    .abs()
                    < 0.001,
                "{latitude}: {azimuth:?}",
            );
            assert!(
                (altitude - Angle::from_deg(expected_altitude))
                    .arcsec()
                    .abs()
                    < 0.001,
                "{latitude}: {altitude:?}",
            );
        }
    }

    #[test]
    fn the_camera_turns_with_the_axis_next_to_the_pole() {
        let at = "2026-11-26T05:00:00Z".parse::<Timestamp>().unwrap();
        let mut config = SimConfig::default();
        config.mount.polar_azimuth_error_arcmin = 30.0;
        let mut model = MountModel::new(&config);
        model.ra = 10.0;
        model.dec = 40.0;
        // Far from the pole both norths agree but for precession and the polar error.
        assert!(model.north_angle(at).wrap_pm180().deg().abs() < 1.0);
        // The camera axis is the mount axis: the picture turns about its centre.
        model.dec = 90.0;
        let first = model.north_angle(at);
        let center = model.optical_j2000(at);
        model.ra = 100.0;
        assert!(separation_arcsec(center, model.optical_j2000(at)) < 0.01);
        let turn = (model.north_angle(at) - first).wrap_pm180().deg().abs();
        assert!((turn - 90.0).abs() < 1e-6, "{turn}");
    }

    #[tokio::test]
    async fn polar_knob_properties_are_atomic_and_move_only_the_optical_pointing() {
        let at = "2026-11-26T05:00:00Z".parse::<Timestamp>().unwrap();
        let mut config = SimConfig::default();
        config.mount.polar_azimuth_error_arcmin = 30.0;
        config.mount.polar_altitude_error_arcmin = -18.0;
        let world = Arc::new(SimWorld::new(config));
        let mut mount = SimMount::new(world.clone());
        mount.connect().await.unwrap();

        let properties = mount.properties().await.unwrap();
        assert_eq!(properties[0].name, POLAR_AZIMUTH);
        assert_eq!(properties[1].name, POLAR_ALTITUDE);
        assert!(
            properties
                .iter()
                .all(|p| p.writable && p.unit.as_deref() == Some("arcmin"))
        );

        let (reported, optical) = {
            let model = world.mount.lock();
            (model.jnow(), model.optical_j2000(at))
        };
        let aligned = astro::transform(reported, Epoch::J2000, at);
        assert!(separation_arcsec(optical, aligned) > 720.0);

        let invalid = Map::from_iter([
            (POLAR_AZIMUTH.into(), serde_json::json!(0.0)),
            (POLAR_ALTITUDE.into(), serde_json::json!(601.0)),
        ]);
        assert!(mount.set_properties(invalid).await.is_err());
        assert_eq!(mount.properties().await.unwrap(), properties);

        mount
            .set_properties(Map::from_iter([
                (POLAR_AZIMUTH.into(), serde_json::json!(0.0)),
                (POLAR_ALTITUDE.into(), serde_json::json!(0.0)),
            ]))
            .await
            .unwrap();
        let model = world.mount.lock();
        assert_eq!(model.jnow(), reported);
        assert_eq!(model.optical_j2000(at), aligned);
    }

    #[test]
    fn syncing_a_misaligned_mount_preserves_the_actual_field() {
        let at = "2026-11-26T05:00:00Z".parse::<Timestamp>().unwrap();
        let mut config = SimConfig::default();
        config.mount.polar_azimuth_error_arcmin = 30.0;
        config.mount.polar_altitude_error_arcmin = -18.0;
        let mut model = MountModel::new(&config);
        let before = model.optical_j2000(at);
        model
            .sync(Equatorial {
                ra: Angle::from_deg(19.0),
                dec: Angle::from_deg(42.0),
                epoch: Epoch::JNow,
            })
            .unwrap();
        assert!(separation_arcsec(before, model.optical_j2000(at)) < 0.01);
    }

    #[test]
    fn an_alt_azimuth_mount_turns_the_picture_and_leans_to_the_east() {
        let at = "2026-11-26T20:00:00Z".parse::<Timestamp>().unwrap();
        let mut config = SimConfig::default();
        config.mount.alt_azimuth = true;
        let model = MountModel::new(&config);
        let turn = |minutes: i64| {
            let later = at + jiff::SignedDuration::from_mins(minutes);
            model.north_angle(later).wrap_pm180().deg()
        };
        assert!((turn(60) - turn(0)).abs() > 1.0, "{} {}", turn(0), turn(60));
        assert_eq!(model.pier(at), PierSide::Unknown);

        config.mount.east_lean_arcmin = 60.0;
        let model = MountModel::new(&config);
        let up = Horizontal {
            alt: Angle::from_deg(90.0),
            az: Angle::from_deg(0.0),
        };
        let leaned = model.polar_error.rotate(up);
        assert!((leaned.alt.deg() - 89.0).abs() < 1e-9, "{leaned:?}");
        assert!((leaned.az.deg() - 90.0).abs() < 1e-6, "{leaned:?}");
    }

    #[test]
    fn configured_polar_errors_are_optional_and_range_checked() {
        let empty = SimConfig::from_value(&serde_json::json!({ "mount": {} })).unwrap();
        assert!(MountModel::new(&empty).polar_error.is_zero());
        let errors = SimConfig::from_value(&serde_json::json!({
            "mount": { "polarAzimuthErrorArcmin": 20.5, "polarAltitudeErrorArcmin": -40.0 },
        }))
        .unwrap();
        let properties = MountModel::new(&errors).polar_error.properties();
        assert_eq!(properties[0].value, serde_json::json!(20.5));
        assert_eq!(properties[1].value, serde_json::json!(-40.0));
        assert!(
            SimConfig::from_value(&serde_json::json!({
                "mount": { "polarAzimuthErrorArcmin": 601.0 },
            }))
            .is_err()
        );
    }
}
