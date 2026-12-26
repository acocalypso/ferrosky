// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca telescope control and pointing.

use crate::{device::Device, transport::lost_reply};
use ferrosky_core::{
    clock::Clock,
    coords::{Epoch, Equatorial, Horizontal, PierSide, Site},
    error::{DeviceError, DeviceResult, ErrorKind},
    units::Angle,
};
use ferrosky_equipment::{
    ASCOM_RA_RATE_ARCSEC, AlignmentMode, AxisRate, EquatorialSystem, GuideDirection, MountAxis,
    MountCaps, MountDriver, MountStatus, MountStopper, TrackingMode, TrackingOffset,
    properties::DeviceProperty,
};
use futures::FutureExt;
use jiff::Timestamp;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{sync::Arc, time::Duration};

pub(crate) struct Mount {
    device: Device,
    clock: Arc<dyn Clock>,
    epoch: Epoch,
    can_move: [bool; 2],
    /// Both rate offsets can be set.
    can_offset: bool,
}

impl Mount {
    pub(crate) fn new(device: Device, clock: Arc<dyn Clock>) -> Self {
        Self {
            device,
            clock,
            epoch: Epoch::JNow,
            can_move: [false; 2],
            can_offset: false,
        }
    }

    async fn point(&self, member: &str, target: Equatorial) -> DeviceResult<()> {
        if !target.ra.hours().is_finite() || !(-90.0..=90.0).contains(&target.dec.deg()) {
            return Err(DeviceError::invalid(
                "invalid equatorial pointing coordinates",
            ));
        }
        let target =
            ferrosky_astrometry::transform::transform(target, self.epoch, self.clock.now());
        self.device
            .write(
                member,
                &[
                    (
                        "RightAscension",
                        &target.ra.wrap_0_360().hours().to_string(),
                    ),
                    ("Declination", &target.dec.deg().to_string()),
                ],
            )
            .await
    }

    async fn axis_caps(&mut self) -> DeviceResult<Vec<AxisRate>> {
        for (index, axis) in ["0", "1"].into_iter().enumerate() {
            self.can_move[index] = self
                .device
                .read_with("canmoveaxis", &[("Axis", axis)])
                .await?;
        }
        if !self.can_move[0] {
            return Ok(Vec::new());
        }
        let rates: Vec<Rate> = self.device.read_with("axisrates", &[("Axis", "0")]).await?;
        Ok(rates
            .into_iter()
            .map(|rate| AxisRate {
                min_deg_s: rate.minimum,
                max_deg_s: rate.maximum,
            })
            .collect())
    }

    async fn site(&self) -> DeviceResult<Option<Site>> {
        let Some(latitude) = self.device.known("sitelatitude").await? else {
            return Ok(None);
        };
        let Some(longitude) = self.device.known("sitelongitude").await? else {
            return Ok(None);
        };
        let elevation_m = self.device.known("siteelevation").await?.unwrap_or(0.0);
        Ok(Some(Site {
            latitude: Angle::from_deg(latitude),
            longitude: Angle::from_deg(longitude),
            elevation_m,
        }))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Rate {
    minimum: f64,
    maximum: f64,
}

impl MountDriver for Mount {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.connect(false).await
    }

    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        let (equatorial_system, epoch) =
            equatorial_system(self.device.read("equatorialsystem").await?)?;
        self.epoch = epoch;
        let axis_rates = self.axis_caps().await?;
        let mut tracking_modes = Vec::new();
        let can_set_tracking = self.device.read("cansettracking").await?;
        if can_set_tracking {
            let rates: Vec<u8> = self.device.read("trackingrates").await?;
            for rate in rates {
                tracking_modes.push(tracking_mode(rate)?);
            }
            tracking_modes.push(TrackingMode::Stopped);
        }
        self.can_offset = self
            .device
            .optional("cansetrightascensionrate")
            .await?
            .unwrap_or(false)
            && self
                .device
                .optional("cansetdeclinationrate")
                .await?
                .unwrap_or(false);
        Ok(MountCaps {
            can_slew: self.device.read("canslewasync").await?,
            can_slew_alt_az: self.device.read("canslewaltazasync").await?,
            can_sync: self.device.read("cansync").await?,
            can_park: self.device.read("canpark").await?,
            can_unpark: self.device.read("canunpark").await?,
            can_set_park: self.device.read("cansetpark").await?,
            can_find_home: self.device.read("canfindhome").await?,
            can_pulse_guide: self.device.read("canpulseguide").await?,
            can_set_pier_side: self.device.read("cansetpierside").await?,
            can_set_tracking,
            can_set_tracking_offset: self.can_offset,
            can_move_primary_axis: self.can_move[0],
            can_move_secondary_axis: self.can_move[1],
            axis_rates,
            tracking_modes,
            // AlignmentMode may be unimplemented (ITelescopeV3, e.g. the Sky Simulator); like
            // N.I.N.A., assume a German equatorial mount then.
            alignment_mode: match self.device.optional("alignmentmode").await? {
                Some(value) => alignment(value)?,
                None => AlignmentMode::GermanPolar,
            },
            equatorial_system,
        })
    }

    async fn status(&mut self) -> DeviceResult<MountStatus> {
        // A mount without a reference answers "invalid operation" until the first sync. It must
        // connect all the same, or nobody could sync it.
        let ra: Option<f64> = self.device.known("rightascension").await?;
        let dec: Option<f64> = self.device.known("declination").await?;
        let position = ra.zip(dec);
        let (ra, dec) = position.unwrap_or((f64::NAN, f64::NAN));
        let coordinates = Equatorial {
            ra: Angle::from_hours(ra),
            dec: Angle::from_deg(dec),
            epoch: self.epoch,
        };
        let angle = |value: Option<f64>| Angle::from_deg(value.unwrap_or(f64::NAN));
        let sidereal_time =
            Angle::from_hours(self.device.known("siderealtime").await?.unwrap_or(f64::NAN));
        let apparent =
            ferrosky_astrometry::transform::transform(coordinates, Epoch::JNow, self.clock.now());
        let hour_angle = ferrosky_astrometry::meridian::hour_angle(apparent.ra, sidereal_time);
        let tracking = self.device.read("tracking").await?;
        let tracking_mode = if tracking {
            self.device
                .optional("trackingrate")
                .await?
                .map(tracking_mode)
                .transpose()?
                .unwrap_or(TrackingMode::Sidereal)
        } else {
            TrackingMode::Stopped
        };
        let tracking_offset = if self.can_offset && tracking_mode == TrackingMode::Sidereal {
            // A driver that cannot read them back must not lose its whole status.
            let ra_rate: DeviceResult<f64> = self.device.read("rightascensionrate").await;
            let dec_rate: DeviceResult<f64> = self.device.read("declinationrate").await;
            let (ra_rate, dec_rate) = (ra_rate.unwrap_or(0.0), dec_rate.unwrap_or(0.0));
            TrackingOffset::new(ra_rate * ASCOM_RA_RATE_ARCSEC, dec_rate)
        } else {
            None
        };
        let utc = self
            .device
            .known::<String>("utcdate")
            .await?
            .map(|utc| utc.parse().map_err(|_| bad_value("UTC date")))
            .transpose()?;
        let pier_side = match self.device.known("sideofpier").await? {
            Some(0_i8) => PierSide::East,
            Some(1) => PierSide::West,
            // Sky Simulator for ALPACA reports 99 before it has a side.
            // Keep the pointing available without guessing a flip direction.
            None | Some(-1 | 99) => PierSide::Unknown,
            Some(_) => return Err(bad_value("pier side")),
        };
        let speed = |rate: Option<f64>| rate.map(|rate| rate * (86_400.0 / 360.985_647_366_29));
        let status = MountStatus {
            pointing_known: position.is_some(),
            coordinates,
            coordinates_j2000: coordinates,
            alt: angle(self.device.known("altitude").await?),
            az: angle(self.device.known("azimuth").await?),
            sidereal_time,
            hour_angle,
            pier_side,
            slewing: self.device.read("slewing").await?,
            tracking,
            tracking_mode,
            tracking_offset,
            at_park: self.device.optional("atpark").await?.unwrap_or(false),
            at_home: self.device.optional("athome").await?.unwrap_or(false),
            pulse_guiding: self
                .device
                .optional("ispulseguiding")
                .await?
                .unwrap_or(false),
            time_to_meridian_s: (position.is_some() && sidereal_time.rad().is_finite()).then(
                || {
                    ferrosky_astrometry::meridian::time_to_meridian(apparent.ra, sidereal_time)
                        .as_secs_f64()
                },
            ),
            time_to_flip_s: None,
            site: self.site().await?,
            utc,
            clock_offset_s: None,
            guide_rate_ra_sidereal: speed(self.device.optional("guideraterightascension").await?),
            guide_rate_dec_sidereal: speed(self.device.optional("guideratedeclination").await?),
        };
        Ok(if status.pointing_known {
            status
        } else {
            status.without_pointing()
        })
    }

    async fn slew_to(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.point("slewtocoordinatesasync", target).await
    }

    async fn slew_to_alt_az(&mut self, target: Horizontal) -> DeviceResult<()> {
        self.device
            .write(
                "slewtoaltazasync",
                &[
                    ("Azimuth", &target.az.wrap_0_360().deg().to_string()),
                    ("Altitude", &target.alt.deg().to_string()),
                ],
            )
            .await
    }

    fn stopper(&self) -> Option<MountStopper> {
        let device = Arc::new(self.device.twin());
        Some(Arc::new(move || {
            let device = device.clone();
            async move { device.finish("abortslew", &[]).await }.boxed()
        }))
    }

    async fn abort_slew(&mut self) -> DeviceResult<()> {
        self.device.finish("abortslew", &[]).await
    }

    async fn sync(&mut self, target: Equatorial) -> DeviceResult<()> {
        self.point("synctocoordinates", target).await
    }

    async fn set_utc(&mut self, utc: Timestamp) -> DeviceResult<()> {
        // ISO 8601 with a trailing Z; more than milliseconds upsets some servers.
        self.device
            .write("utcdate", &[("UTCDate", &format!("{utc:.3}"))])
            .await
    }

    async fn set_site(&mut self, site: Site) -> DeviceResult<()> {
        for (member, name, value) in [
            ("sitelatitude", "SiteLatitude", site.latitude.deg()),
            (
                "sitelongitude",
                "SiteLongitude",
                site.longitude.wrap_pm180().deg(),
            ),
            ("siteelevation", "SiteElevation", site.elevation_m),
        ] {
            self.device
                .write(member, &[(name, &value.to_string())])
                .await?;
        }
        Ok(())
    }

    async fn park(&mut self) -> DeviceResult<()> {
        self.device.write("park", &[]).await
    }

    async fn unpark(&mut self) -> DeviceResult<()> {
        self.device.write("unpark", &[]).await
    }

    async fn set_park_position(&mut self) -> DeviceResult<()> {
        self.device.write("setpark", &[]).await
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        self.device.write("findhome", &[]).await
    }

    async fn set_tracking_offset(&mut self, ra: f64, dec: f64) -> DeviceResult<()> {
        let ra = (ra / ASCOM_RA_RATE_ARCSEC).to_string();
        self.device
            .write("rightascensionrate", &[("RightAscensionRate", &ra)])
            .await?;
        self.device
            .write("declinationrate", &[("DeclinationRate", &dec.to_string())])
            .await
    }

    async fn set_tracking(&mut self, mode: TrackingMode) -> DeviceResult<()> {
        let rate = match mode {
            TrackingMode::Sidereal => "0",
            TrackingMode::Lunar => "1",
            TrackingMode::Solar => "2",
            TrackingMode::King => "3",
            TrackingMode::Stopped => {
                return self
                    .device
                    .write("tracking", &[("Tracking", "false")])
                    .await;
            }
        };
        self.device
            .write("trackingrate", &[("TrackingRate", rate)])
            .await?;
        self.device.write("tracking", &[("Tracking", "true")]).await
    }

    async fn set_pier_side(&mut self, side: PierSide) -> DeviceResult<()> {
        let value = match side {
            PierSide::East => "0",
            PierSide::West => "1",
            PierSide::Unknown => {
                return Err(DeviceError::invalid("cannot slew to an unknown pier side"));
            }
        };
        self.device
            .write("sideofpier", &[("SideOfPier", value)])
            .await
    }

    async fn pulse_guide(
        &mut self,
        direction: GuideDirection,
        duration: Duration,
    ) -> DeviceResult<()> {
        let direction = match direction {
            GuideDirection::North => "0",
            GuideDirection::South => "1",
            GuideDirection::East => "2",
            GuideDirection::West => "3",
        };
        let millis = i32::try_from(duration.as_millis())
            .map_err(|_| DeviceError::invalid("Alpaca guide pulse duration is too long"))?;
        match self
            .device
            .write_once(
                "pulseguide",
                &[("Direction", direction), ("Duration", &millis.to_string())],
            )
            .await
        {
            // The pulse may run; a second one would double the correction.
            Err(error) if lost_reply(&error) => {}
            result => result?,
        }
        tokio::time::timeout(duration + Duration::from_secs(3), async {
            while self.device.read::<bool>("ispulseguiding").await? {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            Ok(())
        })
        .await
        .map_err(|_| DeviceError::new(ErrorKind::Timeout, "Alpaca guide pulse did not finish"))?
    }

    async fn move_axis(&mut self, axis: MountAxis, rate_deg_s: f64) -> DeviceResult<()> {
        let (index, axis) = match axis {
            MountAxis::Primary => (0, "0"),
            MountAxis::Secondary => (1, "1"),
        };
        if !self.can_move[index] {
            return Err(DeviceError::not_supported("Alpaca mount axis motion"));
        }
        let params = [("Axis", axis), ("Rate", &rate_deg_s.to_string())];
        if rate_deg_s == 0.0 {
            self.device.finish("moveaxis", &params).await
        } else {
            self.device.write("moveaxis", &params).await
        }
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}

fn bad_value(member: &str) -> DeviceError {
    DeviceError::new(
        ErrorKind::Io,
        format!("Alpaca returned an invalid {member}"),
    )
}

fn equatorial_system(value: u8) -> DeviceResult<(EquatorialSystem, Epoch)> {
    match value {
        0 => Ok((EquatorialSystem::Other, Epoch::JNow)),
        1 => Ok((EquatorialSystem::JNow, Epoch::JNow)),
        2 => Ok((EquatorialSystem::J2000, Epoch::J2000)),
        3 => Ok((EquatorialSystem::J2050, Epoch::J2050)),
        4 => Ok((EquatorialSystem::B1950, Epoch::B1950)),
        _ => Err(bad_value("equatorial system")),
    }
}

fn alignment(value: u8) -> DeviceResult<AlignmentMode> {
    match value {
        0 => Ok(AlignmentMode::AltAz),
        1 => Ok(AlignmentMode::Polar),
        2 => Ok(AlignmentMode::GermanPolar),
        _ => Err(bad_value("alignment mode")),
    }
}

fn tracking_mode(value: u8) -> DeviceResult<TrackingMode> {
    match value {
        0 => Ok(TrackingMode::Sidereal),
        1 => Ok(TrackingMode::Lunar),
        2 => Ok(TrackingMode::Solar),
        3 => Ok(TrackingMode::King),
        _ => Err(bad_value("tracking rate")),
    }
}
