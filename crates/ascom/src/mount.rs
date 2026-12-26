// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use ferrosky_astrometry::transform::transform;
use ferrosky_core::clock::Clock;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide, Site};
use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    ASCOM_RA_RATE_ARCSEC, AlignmentMode, EquatorialSystem, GuideDirection, MountAxis, MountCaps,
    MountDriver, MountStatus, TrackingMode, TrackingOffset,
};
use jiff::Timestamp;

use ferrosky_equipment::DeviceProperty;
use serde_json::{Map, Value};

use crate::ComValue;
use crate::driver::{Device, guide_command, known, supported, wrong_type};

const SIDEREAL_DEG_PER_SECOND: f64 = 360.0 / 86_164.090_5;

pub(super) struct Mount {
    device: Device,
    clock: Arc<dyn Clock>,
    equatorial: EquatorialSystem,
    /// Both rate offsets can be set.
    can_offset: bool,
}

impl Mount {
    pub(super) fn new(device: Device, clock: Arc<dyn Clock>) -> Self {
        Self {
            device,
            clock,
            equatorial: EquatorialSystem::Other,
            can_offset: false,
        }
    }

    fn epoch(&self) -> Epoch {
        match self.equatorial {
            EquatorialSystem::Other | EquatorialSystem::JNow => Epoch::JNow,
            EquatorialSystem::J2000 => Epoch::J2000,
            EquatorialSystem::J2050 => Epoch::J2050,
            EquatorialSystem::B1950 => Epoch::B1950,
        }
    }

    async fn site(&self) -> DeviceResult<Option<Site>> {
        let lat = known(self.device.read_float("SiteLatitude").await)?;
        let lon = known(self.device.read_float("SiteLongitude").await)?;
        let elevation_m = known(self.device.read_float("SiteElevation").await)?.unwrap_or(0.0);
        Ok(lat.zip(lon).map(|(latitude, longitude)| Site {
            latitude: Angle::from_deg(latitude),
            longitude: Angle::from_deg(longitude),
            elevation_m,
        }))
    }

    async fn utc(&self) -> DeviceResult<Option<Timestamp>> {
        let value = known(self.device.com.get("UTCDate", Vec::new()).await)?;
        let Some(value) = value else {
            return Ok(None);
        };
        let ComValue::Date(days) = value else {
            return Err(wrong_type("UTCDate", "Automation date"));
        };
        // Conversion between COM's 1899-12-30 epoch and 1970-01-01.
        let seconds = (days - 25_569.0) * 86_400.0;
        let delta = Duration::try_from_secs_f64(seconds.abs())
            .map_err(|_| wrong_type("UTCDate", "valid timestamp"))?;
        let time = if seconds.is_sign_negative() {
            UNIX_EPOCH.checked_sub(delta)
        } else {
            UNIX_EPOCH.checked_add(delta)
        };
        time.and_then(|time| Timestamp::try_from(time).ok())
            .map(Some)
            .ok_or_else(|| wrong_type("UTCDate", "valid timestamp"))
    }

    fn coordinates_args(&self, target: Equatorial) -> Vec<ComValue> {
        let target = transform(target, self.epoch(), self.clock.now());
        vec![
            ComValue::Float(target.ra.wrap_0_360().hours()),
            ComValue::Float(target.dec.deg()),
        ]
    }

    async fn optional_flag(&self, member: &'static str) -> DeviceResult<bool> {
        Ok(supported(self.device.read_bool(member).await)?.unwrap_or(false))
    }
}

impl MountDriver for Mount {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        self.equatorial =
            match supported(self.device.read_int("EquatorialSystem").await)?.unwrap_or(0) {
                0 => EquatorialSystem::Other,
                1 => EquatorialSystem::JNow,
                2 => EquatorialSystem::J2000,
                3 => EquatorialSystem::J2050,
                4 => EquatorialSystem::B1950,
                _ => return Err(wrong_type("EquatorialSystem", "known coordinate system")),
            };
        // AlignmentMode may throw PropertyNotImplementedException (ITelescopeV3); like
        // N.I.N.A., assume a German equatorial mount when the driver does not report it.
        let alignment_mode = match supported(self.device.read_int("AlignmentMode").await)? {
            None | Some(2) => AlignmentMode::GermanPolar,
            Some(0) => AlignmentMode::AltAz,
            Some(1) => AlignmentMode::Polar,
            Some(_) => return Err(wrong_type("AlignmentMode", "known alignment mode")),
        };
        let can_move_primary_axis = supported(
            self.device
                .call_bool("CanMoveAxis", vec![ComValue::Int(0)])
                .await,
        )?
        .unwrap_or(false);
        let can_move_secondary_axis = supported(
            self.device
                .call_bool("CanMoveAxis", vec![ComValue::Int(1)])
                .await,
        )?
        .unwrap_or(false);
        let can_set_tracking = self.optional_flag("CanSetTracking").await?;
        self.can_offset = self.optional_flag("CanSetRightAscensionRate").await?
            && self.optional_flag("CanSetDeclinationRate").await?;
        let mut tracking_modes = vec![TrackingMode::Stopped];
        if let Some(rates) = supported(self.device.com.tracking_rates().await)? {
            for rate in rates {
                if let Some(mode) = tracking_mode(rate)
                    && !tracking_modes.contains(&mode)
                {
                    tracking_modes.push(mode);
                }
            }
        } else {
            tracking_modes.push(TrackingMode::Sidereal);
        }
        let mut axis_rates = Vec::new();
        if can_move_primary_axis {
            axis_rates = supported(self.device.com.axis_rates(0).await)?.unwrap_or_default();
        }
        Ok(MountCaps {
            can_slew: self.optional_flag("CanSlewAsync").await?,
            can_slew_alt_az: self.optional_flag("CanSlewAltAzAsync").await?,
            can_sync: self.optional_flag("CanSync").await?,
            can_park: self.optional_flag("CanPark").await?,
            can_unpark: self.optional_flag("CanUnpark").await?,
            can_set_park: self.optional_flag("CanSetPark").await?,
            can_find_home: self.optional_flag("CanFindHome").await?,
            can_pulse_guide: self.optional_flag("CanPulseGuide").await?,
            can_set_pier_side: self.optional_flag("CanSetPierSide").await?,
            can_set_tracking,
            can_set_tracking_offset: self.can_offset,
            can_move_primary_axis,
            can_move_secondary_axis,
            axis_rates,
            tracking_modes,
            alignment_mode,
            equatorial_system: self.equatorial,
        })
    }

    async fn status(&mut self) -> DeviceResult<MountStatus> {
        // Without a reference the mount has no position until the first sync; it stays usable.
        let position = known(self.device.read_float("RightAscension").await)?
            .zip(known(self.device.read_float("Declination").await)?);
        let (ra, dec) = position.unwrap_or((f64::NAN, f64::NAN));
        let (ra, dec) = (Angle::from_hours(ra), Angle::from_deg(dec));
        let angle = |value: Option<f64>| Angle::from_deg(value.unwrap_or(f64::NAN));
        let coordinates = Equatorial {
            ra,
            dec,
            epoch: self.epoch(),
        };
        let sidereal_time = Angle::from_hours(
            known(self.device.read_float("SiderealTime").await)?.unwrap_or(f64::NAN),
        );
        let pier_side = match known(self.device.read_int("SideOfPier").await)?.unwrap_or(-1) {
            0 => PierSide::East,
            1 => PierSide::West,
            _ => PierSide::Unknown,
        };
        let tracking = self.device.read_bool("Tracking").await?;
        let tracking_mode = if tracking {
            supported(self.device.read_int("TrackingRate").await)?
                .and_then(tracking_mode)
                .unwrap_or(TrackingMode::Sidereal)
        } else {
            TrackingMode::Stopped
        };
        // Rates of zero mean no offset, and only the sidereal rate takes one.
        let tracking_offset = if self.can_offset && tracking_mode == TrackingMode::Sidereal {
            // A driver that cannot read them back must not lose its whole status.
            let ra_rate = self.device.read_float("RightAscensionRate").await;
            let dec_rate = self.device.read_float("DeclinationRate").await;
            let (ra_rate, dec_rate) = (ra_rate.unwrap_or(0.0), dec_rate.unwrap_or(0.0));
            TrackingOffset::new(ra_rate * ASCOM_RA_RATE_ARCSEC, dec_rate)
        } else {
            None
        };
        let hour_angle = (sidereal_time - ra).wrap_pm180();
        let time_to_meridian_s = hour_angle
            .deg()
            .is_finite()
            .then(|| -hour_angle.deg() / SIDEREAL_DEG_PER_SECOND);
        let status = MountStatus {
            pointing_known: position.is_some(),
            coordinates,
            coordinates_j2000: transform(coordinates, Epoch::J2000, self.clock.now()),
            alt: angle(known(self.device.read_float("Altitude").await)?),
            az: angle(known(self.device.read_float("Azimuth").await)?),
            sidereal_time,
            hour_angle,
            pier_side,
            slewing: self.device.read_bool("Slewing").await?,
            tracking,
            tracking_mode,
            tracking_offset,
            at_park: self.optional_flag("AtPark").await?,
            at_home: self.optional_flag("AtHome").await?,
            pulse_guiding: self.optional_flag("IsPulseGuiding").await?,
            time_to_meridian_s,
            time_to_flip_s: None,
            site: self.site().await?,
            utc: self.utc().await?,
            clock_offset_s: None,
            guide_rate_ra_sidereal: supported(
                self.device.read_float("GuideRateRightAscension").await,
            )?
            .map(|rate| rate / SIDEREAL_DEG_PER_SECOND),
            guide_rate_dec_sidereal: supported(
                self.device.read_float("GuideRateDeclination").await,
            )?
            .map(|rate| rate / SIDEREAL_DEG_PER_SECOND),
        };
        Ok(if status.pointing_known {
            status
        } else {
            status.without_pointing()
        })
    }

    async fn slew_to(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.device
            .command("SlewToCoordinatesAsync", self.coordinates_args(target))
            .await
    }

    async fn slew_to_alt_az(&mut self, target: Horizontal) -> DeviceResult<()> {
        self.device
            .command(
                "SlewToAltAzAsync",
                vec![
                    ComValue::Float(target.az.wrap_0_360().deg()),
                    ComValue::Float(target.alt.deg()),
                ],
            )
            .await
    }

    async fn abort_slew(&mut self) -> DeviceResult<()> {
        self.device.command("AbortSlew", Vec::new()).await
    }

    async fn sync(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.device
            .command("SyncToCoordinates", self.coordinates_args(target))
            .await
    }

    async fn set_utc(&mut self, utc: Timestamp) -> DeviceResult<()> {
        // The inverse of `utc`: days since 1899-12-30.
        let days = utc.duration_since(Timestamp::UNIX_EPOCH).as_secs_f64() / 86_400.0 + 25_569.0;
        self.device.com.set("UTCDate", ComValue::Date(days)).await
    }

    async fn set_site(&mut self, site: Site) -> DeviceResult<()> {
        for (member, value) in [
            ("SiteLatitude", site.latitude.deg()),
            ("SiteLongitude", site.longitude.wrap_pm180().deg()),
            ("SiteElevation", site.elevation_m),
        ] {
            self.device.com.set(member, ComValue::Float(value)).await?;
        }
        Ok(())
    }

    async fn park(&mut self) -> DeviceResult<()> {
        self.device.command("Park", Vec::new()).await
    }

    async fn unpark(&mut self) -> DeviceResult<()> {
        self.device.command("Unpark", Vec::new()).await
    }

    async fn set_park_position(&mut self) -> DeviceResult<()> {
        self.device.command("SetPark", Vec::new()).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.device.command("FindHome", Vec::new()).await
    }

    async fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        for (member, value) in [
            ("RightAscensionRate", ra / ASCOM_RA_RATE_ARCSEC),
            ("DeclinationRate", dec),
        ] {
            self.device.com.set(member, ComValue::Float(value)).await?;
        }
        Ok(())
    }

    async fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        let rate = match mode {
            TrackingMode::Sidereal => 0,
            TrackingMode::Lunar => 1,
            TrackingMode::Solar => 2,
            TrackingMode::King => 3,
            TrackingMode::Stopped => {
                return self.device.com.set("Tracking", ComValue::Bool(false)).await;
            }
        };
        // Drivers with a single sidereal-only rate may omit the tracking-rate setter.
        let change = self
            .device
            .com
            .set("TrackingRate", ComValue::Int(rate))
            .await;
        if rate == 0 {
            supported(change)?;
        } else {
            change?;
        }
        self.device.com.set("Tracking", ComValue::Bool(true)).await
    }

    async fn set_pier_side(&mut self, side: PierSide) -> DeviceResult<()> {
        let side = match side {
            PierSide::East => 0,
            PierSide::West => 1,
            PierSide::Unknown => {
                return Err(DeviceError::invalid("ASCOM pier side must be east or west"));
            }
        };
        self.device.com.set("SideOfPier", ComValue::Int(side)).await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        guide_command(&self.device, direction, duration).await
    }

    async fn move_axis(&mut self, axis: MountAxis, rate_deg_s: f64) -> DeviceResult<()> {
        let axis = match axis {
            MountAxis::Primary => 0,
            MountAxis::Secondary => 1,
        };
        self.device
            .command(
                "MoveAxis",
                vec![ComValue::Int(axis), ComValue::Float(rate_deg_s)],
            )
            .await
    }
}

fn tracking_mode(rate: i32) -> Option<TrackingMode> {
    match rate {
        0 => Some(TrackingMode::Sidereal),
        1 => Some(TrackingMode::Lunar),
        2 => Some(TrackingMode::Solar),
        3 => Some(TrackingMode::King),
        _ => None,
    }
}
