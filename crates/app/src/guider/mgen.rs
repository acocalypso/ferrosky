// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyGuider/MGENGuider.cs

//! The MGEN knows nothing about the mount, so the service compares where the mount stood when
//! the MGEN calibrated and chose its star with where it stands now.

use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Equatorial, PierSide};
use ferrosky_dev_mgen::{Mgen2Port, MgenConfig, MgenGuider, Moved, mgen2_ports};
use ferrosky_guiding::{GuiderError, GuiderSource, SettleReport, SettleSpec};
use ferrosky_profile::Profile;

use super::{GuiderService, GuiderServiceDeps, invalid, unsupported};

/// The guide rate changes with the cosine of the declination; more than this factor needs a new
/// calibration.
const MAX_RATE_CHANGE: f64 = 1.2;
/// A mount this close to where the star was chosen still has it (the centring tolerance).
const STAR_TOLERANCE_ARCMIN: f64 = 1.0;

/// Where a mount points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    position: Equatorial,
    pier_side: PierSide,
}

impl Place {
    fn same_side(self, other: Self) -> bool {
        self.pier_side == other.pier_side
            || self.pier_side == PierSide::Unknown
            || other.pier_side == PierSide::Unknown
    }

    fn arcmin_to(self, other: Self) -> f64 {
        let (a, b) = (self.position, other.position);
        let half = |x: f64| (x / 2.0).sin().powi(2);
        let h = half(a.dec.rad() - b.dec.rad())
            + a.dec.rad().cos() * b.dec.rad().cos() * half(a.ra.rad() - b.ra.rad());
        2.0 * h.sqrt().min(1.0).asin().to_degrees() * 60.0
    }
}

/// Where the mount stood when the MGEN last calibrated and chose its star.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Places {
    calibrated: Option<Place>,
    star: Option<Place>,
}

impl Places {
    /// Whether the calibration does not fit `now`.
    fn needs_calibration(&self, now: Place) -> bool {
        self.calibrated.is_none_or(|then| {
            let rate = |place: Place| place.position.dec.rad().cos().abs().max(1e-3);
            let (a, b) = (rate(then), rate(now));
            !then.same_side(now) || a.max(b) / a.min(b) > MAX_RATE_CHANGE
        })
    }

    fn moved(&self, now: Place) -> Moved {
        Moved {
            arcmin: self
                .star
                .filter(|then| then.same_side(now))
                .map_or(f64::INFINITY, |then| then.arcmin_to(now)),
            tolerance_arcmin: STAR_TOLERANCE_ARCMIN,
        }
    }
}

/// The port the MGEN-2 is on: the configured one, or the only one that names itself an MGEN.
fn choose_port(configured: Option<&str>, ports: &[Mgen2Port]) -> Result<String, GuiderError> {
    if let Some(port) = configured.map(str::trim).filter(|port| !port.is_empty()) {
        return Ok(port.to_owned());
    }
    let named: Vec<&Mgen2Port> = ports.iter().filter(|port| port.identified).collect();
    if let [port] = named.as_slice() {
        return Ok(port.port.clone());
    }
    // Writing to a port that may belong to a mount is not an option.
    let candidates: Vec<&str> = ports.iter().map(|port| port.port.as_str()).collect();
    Err(invalid(if candidates.is_empty() {
        "no serial port of an MGEN-2 was found; connect it by USB and switch it on".to_owned()
    } else {
        format!(
            "set the serial port of the MGEN-2 in the guiding settings; possible ports: {}",
            candidates.join(", ")
        )
    }))
}

pub(super) async fn create(
    deps: &GuiderServiceDeps,
    profile: &Profile,
    source: GuiderSource,
) -> Result<MgenGuider, GuiderError> {
    let settings = &profile.settings.guiding.mgen;
    let config = MgenConfig {
        focal_length_mm: if settings.focal_length_mm > 0.0 {
            settings.focal_length_mm
        } else {
            profile.settings.telescope.focal_length_mm
        },
        pixel_margin: settings.pixel_margin,
        ..MgenConfig::default()
    };
    if source == GuiderSource::Mgen3 {
        let library = deps.mgen3_library.as_ref().ok_or_else(|| {
            unsupported(
                "the MGEN-3 without Lacerta's MG3lib library; install it and set `sdk.mgen3` in \
                 ferroskyd.toml",
            )
        })?;
        return Ok(MgenGuider::mgen3(library.clone(), config));
    }
    let configured = settings.port.clone();
    let port = tokio::task::spawn_blocking(move || {
        let ports = if configured.is_some() {
            Vec::new()
        } else {
            mgen2_ports().map_err(|error| GuiderError::Failed(error.message))?
        };
        choose_port(configured.as_deref(), &ports)
    })
    .await
    .map_err(|error| GuiderError::Failed(error.to_string()))??;
    Ok(MgenGuider::mgen2(&port, config))
}

impl GuiderService {
    fn mount_place(&self) -> Option<Place> {
        let status = self.deps.as_ref()?.equipment.mount()?.state().status?;
        Some(Place {
            position: status.pointing()?,
            pier_side: status.pier_side,
        })
    }

    pub(super) async fn start_mgen(
        &self,
        guider: &MgenGuider,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &CancellationToken,
    ) -> Result<SettleReport, GuiderError> {
        let now = self.mount_place();
        let places = *self.inner.mgen_places.lock();
        let calibrate = force_calibration || now.is_some_and(|now| places.needs_calibration(now));
        let moved = now.map(|now| places.moved(now));
        let report = guider
            .start_guiding_at(calibrate, moved, settle, ct)
            .await?;
        let mut places = self.inner.mgen_places.lock();
        if calibrate {
            places.calibrated = now;
        }
        if moved.is_none_or(|moved| moved.arcmin > moved.tolerance_arcmin) {
            places.star = now;
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::coords::Epoch;
    use ferrosky_core::units::Angle;

    use super::*;

    fn place(ra_deg: f64, dec_deg: f64, pier_side: PierSide) -> Place {
        Place {
            position: Equatorial {
                ra: Angle::from_deg(ra_deg),
                dec: Angle::from_deg(dec_deg),
                epoch: Epoch::J2000,
            },
            pier_side,
        }
    }

    fn port(name: &str, identified: bool) -> Mgen2Port {
        Mgen2Port {
            port: name.into(),
            serial_number: None,
            description: None,
            identified,
        }
    }

    #[test]
    fn a_flip_or_another_declination_needs_a_calibration() {
        let then = place(10.0, 20.0, PierSide::East);
        let places = Places {
            calibrated: Some(then),
            star: Some(then),
        };
        assert!(Places::default().needs_calibration(then));
        assert!(!places.needs_calibration(place(90.0, 25.0, PierSide::East)));
        assert!(!places.needs_calibration(place(10.0, 20.0, PierSide::Unknown)));
        assert!(places.needs_calibration(place(10.0, 20.0, PierSide::West)));
        assert!(places.needs_calibration(place(10.0, 60.0, PierSide::East)));
        assert!(places.needs_calibration(place(10.0, 90.0, PierSide::East)));
    }

    #[test]
    fn the_star_is_kept_only_near_its_place() {
        let then = place(359.99, 60.0, PierSide::East);
        let places = Places {
            calibrated: None,
            star: Some(then),
        };
        let moved = |now| places.moved(now).arcmin;
        assert!(moved(then) < 1e-6);
        // 0.02 degrees of right ascension at 60 degrees declination.
        assert!((moved(place(0.01, 60.0, PierSide::East)) - 0.6).abs() < 1e-3);
        assert!(moved(place(359.99, 60.0, PierSide::West)).is_infinite());
        assert!(Places::default().moved(then).arcmin.is_infinite());
    }

    #[test]
    fn only_a_port_that_names_itself_is_chosen_alone() {
        let ports = [port("COM3", false), port("COM5", true)];
        assert_eq!(choose_port(None, &ports).unwrap(), "COM5");
        assert_eq!(choose_port(Some(" COM9 "), &ports).unwrap(), "COM9");
        let error = choose_port(None, &ports[..1]).unwrap_err().to_string();
        assert!(error.contains("COM3"), "{error}");
        assert!(choose_port(None, &[port("A", true), port("B", true)]).is_err());
        assert!(choose_port(Some(""), &[]).is_err());
    }
}
