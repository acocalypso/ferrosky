// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Metadata assembly from device snapshots, settings and the request. O(1): reads only
//! already-published snapshots.

use crate::capture::CaptureRequest;
use ferrosky_astrometry::airmass;
use ferrosky_core::coords::{Horizontal, PierSide, Site};
use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::{
    CameraMeta, FilterWheelMeta, FocuserMeta, ImageMeta, ImageMetadata, ObserverMeta, RmsMeta,
    RotatorMeta, SequenceMeta, TargetMeta, TelescopeMeta, WeatherMeta,
};
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    CameraState, FilterWheelState, FocuserState, MountState, RotatorState, WeatherSensor,
    WeatherState,
};
use ferrosky_profile::Settings;
use uuid::Uuid;

/// Published device snapshots at capture time.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// The exposing camera (taken after read-out).
    pub camera: CameraState,
    /// Mount, when present.
    pub mount: Option<MountState>,
    /// Focuser, when present.
    pub focuser: Option<FocuserState>,
    /// Filter wheel, when present.
    pub filter_wheel: Option<FilterWheelState>,
    /// Rotator, when present.
    pub rotator: Option<RotatorState>,
    /// Weather device, when present.
    pub weather: Option<WeatherState>,
}

/// Everything [`assemble`] needs.
pub struct Inputs<'a> {
    /// Active settings.
    pub settings: &'a Settings,
    /// The request.
    pub req: &'a CaptureRequest,
    /// Device snapshots.
    pub snapshot: &'a Snapshot,
    /// The downloaded frame (for the exposure start).
    pub frame: &'a RawFrame,
    /// New image id.
    pub id: Uuid,
    /// Frame number.
    pub frame_number: u32,
    /// Filter in the beam (resolved name).
    pub filter: Option<&'a str>,
    /// Guider RMS over the exposure.
    pub guider_rms: Option<RmsMeta>,
    /// Pier side on which pictures are shown turned by half a turn.
    pub rotated_side: Option<PierSide>,
}

/// Build the [`ImageMetadata`] of a frame.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn assemble(i: &Inputs<'_>) -> ImageMetadata {
    let start = i.frame.exposure_start;
    let dur = i.req.exposure;
    let mid = start
        .checked_add(jiff::SignedDuration::from_nanos(
            i64::try_from(dur.as_nanos() / 2).unwrap_or(0),
        ))
        .unwrap_or(start);

    let cam = &i.snapshot.camera;
    let status = cam.status.clone().unwrap_or_default();
    let caps = cam.capabilities.clone().unwrap_or_default();
    let bin = status.binning.max(1);

    let camera = CameraMeta {
        id: Some(cam.device.id.clone()),
        name: Some(cam.device.name.clone()),
        pixel_size_um: (caps.pixel_size_um > 0.0).then_some(caps.pixel_size_um),
        temperature_c: status.temperature_c.filter(|v| v.is_finite()),
        set_point_c: status.target_temperature_c.filter(|v| v.is_finite()),
        gain: status.gain.filter(|v| *v >= 0),
        offset: status.offset.filter(|v| *v >= 0),
        electrons_per_adu: Some(caps.electrons_per_adu).filter(|v| v.is_finite() && *v > 0.0),
        readout_mode: status
            .readout_mode
            .and_then(|m| caps.readout_modes.get(m as usize).cloned()),
        sensor_type: Some(i.frame.sensor_type),
        bayer_offset: Some(i.frame.bayer_offset),
        usb_limit: status.usb_limit.filter(|v| *v >= 0),
    };

    let ts = &i.settings.telescope;
    let mut telescope = TelescopeMeta {
        name: Some(ts.name.clone()).filter(|n| !n.is_empty()),
        focal_length_mm: (ts.focal_length_mm > 0.0).then_some(ts.focal_length_mm),
        focal_ratio: ts.focal_ratio.or_else(|| {
            (ts.aperture_mm > 0.0 && ts.focal_length_mm > 0.0)
                .then_some(ts.focal_length_mm / ts.aperture_mm)
        }),
        ..TelescopeMeta::default()
    };
    if let Some(m) = i
        .snapshot
        .mount
        .as_ref()
        .filter(|m| m.connected)
        .and_then(|m| m.status.as_ref())
    {
        telescope.coordinates = m.pointing();
        if m.alt.deg().is_finite() && m.az.deg().is_finite() {
            telescope.alt_az = Some(Horizontal {
                alt: m.alt,
                az: m.az,
            });
            telescope.airmass = airmass(m.alt);
        }
        telescope.pier_side = Some(m.pier_side);
    }

    let focuser = match i.snapshot.focuser.as_ref().filter(|f| f.connected) {
        Some(f) => {
            let st = f.status.clone().unwrap_or_default();
            FocuserMeta {
                name: Some(f.device.name.clone()),
                position: Some(st.position),
                step_size: f.capabilities.as_ref().and_then(|c| c.step_size_um),
                temperature_c: st.temperature_c,
            }
        }
        None => FocuserMeta::default(),
    };

    let filter_wheel = match i.snapshot.filter_wheel.as_ref().filter(|f| f.connected) {
        Some(w) => FilterWheelMeta {
            name: Some(w.device.name.clone()),
            filter: i
                .filter
                .map(str::to_owned)
                .or_else(|| w.status.as_ref().and_then(|s| s.filter_name.clone())),
        },
        None => FilterWheelMeta {
            name: None,
            filter: i.filter.map(str::to_owned),
        },
    };

    let site = &i.settings.site;
    let observer = ObserverMeta {
        site: Some(Site {
            latitude: Angle::from_deg(site.latitude_deg),
            longitude: Angle::from_deg(site.longitude_deg),
            elevation_m: site.elevation_m,
        }),
        site_name: Some(site.name.clone()).filter(|n| !n.is_empty()),
        observer: Some(site.observer.trim().to_owned()).filter(|n| !n.is_empty()),
        observatory: Some(site.observatory.trim().to_owned()).filter(|n| !n.is_empty()),
    };

    ImageMetadata {
        image: ImageMeta {
            id: i.id,
            exposure_start: Some(start),
            exposure_mid: Some(mid),
            exposure_number: i.frame_number,
            image_type: i.req.image_type,
            binning: (bin, bin),
            exposure_s: dur.as_secs_f64(),
            guider_rms: i.guider_rms.clone(),
            view_rotated: i.rotated_side.is_some() && i.rotated_side == telescope.pier_side,
        },
        camera,
        telescope,
        focuser,
        rotator: rotator_metadata(i.snapshot.rotator.as_ref()),
        filter_wheel,
        target: TargetMeta {
            name: i.req.target_name.clone(),
            coordinates: i.req.target_coordinates,
            position_angle_deg: None,
        },
        observer,
        weather: weather_metadata(i.snapshot.weather.as_ref()),
        sequence: SequenceMeta {
            title: i.req.sequence_title.clone(),
        },
        ..ImageMetadata::default()
    }
}

fn rotator_metadata(state: Option<&RotatorState>) -> RotatorMeta {
    let Some(state) = state.filter(|device| device.connected) else {
        return RotatorMeta::default();
    };
    RotatorMeta {
        name: Some(state.device.name.clone()),
        mechanical_deg: state
            .status
            .as_ref()
            .and_then(|s| s.mechanical_position_deg),
        ..RotatorMeta::default()
    }
}

fn weather_metadata(state: Option<&WeatherState>) -> WeatherMeta {
    let mut weather = WeatherMeta::default();
    let Some(status) = state
        .filter(|device| device.connected)
        .and_then(|device| device.status.as_ref())
    else {
        return weather;
    };
    for reading in &status.readings {
        let value = reading.value.filter(|value| value.is_finite());
        match reading.sensor {
            WeatherSensor::CloudCover => weather.cloud_cover = value,
            WeatherSensor::DewPoint => weather.dew_point = value,
            WeatherSensor::Humidity => weather.humidity = value,
            WeatherSensor::Pressure => weather.pressure = value,
            WeatherSensor::RainRate => weather.rain_rate = value,
            WeatherSensor::SkyBrightness => weather.sky_brightness = value,
            WeatherSensor::SkyQuality => weather.sky_quality = value,
            WeatherSensor::SkyTemperature => weather.sky_temperature = value,
            WeatherSensor::StarFwhm => weather.star_fwhm = value,
            WeatherSensor::Temperature => weather.temperature = value,
            WeatherSensor::WindDirection => weather.wind_direction = value,
            WeatherSensor::WindGust => weather.wind_gust = value,
            WeatherSensor::WindSpeed => weather.wind_speed = value,
        }
    }
    weather
}
