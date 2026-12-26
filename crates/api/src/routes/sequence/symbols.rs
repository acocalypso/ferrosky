// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image and sky measurements exposed to native sequence expressions.

use std::{cell::OnceCell, sync::Arc};

use ferrosky_app::CoreHandle;
use ferrosky_astrometry::{
    Astrometry, IersCache,
    ephem::{Body, BodyPosition, position},
};
use ferrosky_core::coords::{Horizontal, Site};
use ferrosky_expr::{Arguments, Context, EvalError, Value};
use ferrosky_imaging::ImageRecord;
use jiff::{Timestamp, tz::TimeZone};

use super::timing::configured_site;

/// Lazy scene snapshot for one expression, sharing image and sky data across symbol references.
pub(super) struct Scene<'a> {
    core: &'a CoreHandle,
    base: &'a dyn Context,
    at: Timestamp,
    image: OnceCell<Option<Arc<ImageRecord>>>,
    sky: OnceCell<Sky<'a>>,
}

impl<'a> Scene<'a> {
    /// Begin sampling against the daemon clock and current expression context.
    pub(super) fn new(core: &'a CoreHandle, base: &'a dyn Context) -> Self {
        Self {
            core,
            base,
            at: core.clock().now(),
            image: OnceCell::new(),
            sky: OnceCell::new(),
        }
    }

    fn image(&self) -> Option<&ImageRecord> {
        self.image
            .get_or_init(|| {
                let imaging = self.core.imaging();
                let id = imaging.state().borrow().last_image?;
                imaging.catalog().get(id)
            })
            .as_deref()
    }

    fn sky(&self) -> &Sky<'_> {
        self.sky.get_or_init(|| {
            let profile = self.core.profiles().active();
            Sky::new(
                configured_site(&profile.settings.site),
                self.at,
                self.core.iers().map(AsRef::as_ref),
            )
        })
    }
}

impl Context for Scene<'_> {
    fn symbol(&self, name: &str) -> Option<Value> {
        if let Some(name) = name.strip_prefix("image.") {
            return image_symbol(self.image()?, name);
        }
        if name.starts_with("astro.") || name.starts_with("site.") {
            return self.sky().symbol(name);
        }
        self.base.symbol(name)
    }

    fn now(&self) -> Timestamp {
        self.at
    }

    fn time_zone(&self) -> TimeZone {
        self.base.time_zone()
    }

    fn function(&self, name: &str, args: &mut Arguments<'_>) -> Result<Option<Value>, EvalError> {
        self.base.function(name, args)
    }

    fn random(&self) -> f64 {
        self.base.random()
    }
}

fn image_symbol(record: &ImageRecord, name: &str) -> Option<Value> {
    let metric = match name {
        "mean" => record.stats.as_ref()?.mean,
        "median" => record.stats.as_ref()?.median,
        "stdev" => record.stats.as_ref()?.stdev,
        "mad" => record.stats.as_ref()?.mad,
        "min" => return Some(Value::Int(i32::from(record.stats.as_ref()?.min))),
        "max" => return Some(Value::Int(i32::from(record.stats.as_ref()?.max))),
        "starCount" => return Some(Value::Long(i64::from(record.stars?.count))),
        "hfrPx" => record.stars?.hfr_px?,
        "fwhmPx" => record.stars?.fwhm_px?,
        "eccentricity" => record.stars?.eccentricity?,
        _ => return None,
    };
    finite(metric)
}

struct Sky<'a> {
    site: Site,
    at: Timestamp,
    iers: Option<&'a IersCache>,
    orientation: OnceCell<Astrometry>,
    sun: OnceCell<Option<(BodyPosition, Horizontal)>>,
    moon: OnceCell<Option<(BodyPosition, Horizontal)>>,
}

impl<'a> Sky<'a> {
    fn new(site: Site, at: Timestamp, iers: Option<&'a IersCache>) -> Self {
        Self {
            site,
            at,
            iers,
            orientation: OnceCell::new(),
            sun: OnceCell::new(),
            moon: OnceCell::new(),
        }
    }

    fn orientation(&self) -> &Astrometry {
        self.orientation
            .get_or_init(|| Astrometry::from_iers(self.at, self.iers, None).0)
    }

    fn body(&self, body: Body) -> Option<(BodyPosition, Horizontal)> {
        let cached = match body {
            Body::Sun => &self.sun,
            Body::Moon => &self.moon,
            _ => return None,
        };
        *cached.get_or_init(|| {
            let position = position(body, self.at, Some(&self.site))?;
            let horizontal = self
                .orientation()
                .to_horizontal(position.equatorial, &self.site);
            Some((position, horizontal))
        })
    }

    fn symbol(&self, name: &str) -> Option<Value> {
        let metric = match name {
            "astro.sunAltDeg" => self.body(Body::Sun)?.1.alt.deg(),
            "astro.sunAzDeg" => self.body(Body::Sun)?.1.az.deg(),
            "astro.moonAltDeg" => self.body(Body::Moon)?.1.alt.deg(),
            "astro.moonAzDeg" => self.body(Body::Moon)?.1.az.deg(),
            "astro.moonIlluminationFraction" => self.body(Body::Moon)?.0.phase_fraction?,
            "astro.localSiderealTimeDeg" => self
                .orientation()
                .local_sidereal_time(self.site.longitude)
                .deg(),
            "site.latitudeDeg" => self.site.latitude.deg(),
            "site.longitudeDeg" => self.site.longitude.deg(),
            "site.elevationM" => self.site.elevation_m,
            _ => return None,
        };
        finite(metric)
    }
}

fn finite(value: f64) -> Option<Value> {
    value.is_finite().then_some(Value::Float(value))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use ferrosky_core::{
        meta::{ImageMetadata, ImageType},
        units::Angle,
    };
    use ferrosky_imaging::history::ImageStarMetrics;
    use uuid::Uuid;

    use super::*;

    #[test]
    fn image_symbols_reflect_measured_data_and_preserve_missing_values() {
        let mut record = ImageRecord {
            id: Uuid::nil(),
            captured_at: Timestamp::UNIX_EPOCH,
            image_type: ImageType::Light,
            exposure: Duration::from_secs(1),
            filter: None,
            target_name: None,
            camera_name: String::new(),
            width: 2,
            height: 2,
            binning: 1,
            gain: None,
            offset: None,
            sensor_temperature_c: None,
            stats: None,
            stars: None,
            saved: false,
            file: None,
            meta: Arc::new(ImageMetadata::default()),
        };
        assert_eq!(image_symbol(&record, "mean"), None);
        assert_eq!(image_symbol(&record, "starCount"), None);

        record.stats = Some(ferrosky_image::statistics(&[2, 4, 6, 8], 2, 2, 16));
        record.stars = Some(ImageStarMetrics {
            count: 7,
            hfr_px: Some(1.75),
            fwhm_px: None,
            eccentricity: Some(f64::NAN),
        });
        assert_eq!(image_symbol(&record, "mean"), Some(Value::Float(5.0)));
        assert_eq!(image_symbol(&record, "median"), Some(Value::Float(5.0)));
        assert_eq!(image_symbol(&record, "mad"), Some(Value::Float(2.0)));
        assert_eq!(image_symbol(&record, "min"), Some(Value::Int(2)));
        assert_eq!(image_symbol(&record, "max"), Some(Value::Int(8)));
        assert_eq!(image_symbol(&record, "starCount"), Some(Value::Long(7)));
        assert_eq!(image_symbol(&record, "hfrPx"), Some(Value::Float(1.75)));
        assert_eq!(image_symbol(&record, "fwhmPx"), None);
        assert_eq!(image_symbol(&record, "eccentricity"), None);
        assert_eq!(image_symbol(&record, "unknown"), None);
    }

    fn equatorial_site(longitude_deg: f64) -> Site {
        Site {
            latitude: Angle::from_deg(0.0),
            longitude: Angle::from_deg(longitude_deg),
            elevation_m: 150.0,
        }
    }

    #[test]
    fn sky_symbols_follow_time_and_site() {
        let at: Timestamp = "2026-03-20T12:00:00Z".parse().unwrap();
        let site = equatorial_site(0.0);
        let sky = Sky::new(site, at, None);
        let number = |name| sky.symbol(name).unwrap().to_number().unwrap();
        assert!((85.0..90.0).contains(&number("astro.sunAltDeg")));
        assert!((0.0..360.0).contains(&number("astro.sunAzDeg")));
        assert!((-90.0..=90.0).contains(&number("astro.moonAltDeg")));
        assert!((0.0..360.0).contains(&number("astro.moonAzDeg")));
        assert!((0.0..=1.0).contains(&number("astro.moonIlluminationFraction")));
        assert_eq!(sky.symbol("site.elevationM"), Some(Value::Float(150.0)));
        assert_eq!(sky.symbol("astro.unknown"), None);

        let eastern = Sky::new(equatorial_site(15.0), at, None);
        let east_lst = eastern
            .symbol("astro.localSiderealTimeDeg")
            .unwrap()
            .to_number()
            .unwrap();
        let offset = (east_lst - number("astro.localSiderealTimeDeg")).rem_euclid(360.0);
        assert!((offset - 15.0).abs() < 1e-8);
        let night = Sky::new(
            site,
            at.checked_add(Duration::from_hours(12)).unwrap(),
            None,
        );
        let night_sun = night
            .symbol("astro.sunAltDeg")
            .unwrap()
            .to_number()
            .unwrap();
        assert!(night_sun < -85.0);
    }
}
