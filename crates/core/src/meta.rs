// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plain image metadata used for FITS/XISF headers. Fields are `Option` where NINA may omit them.

use crate::coords::{Equatorial, Horizontal, PierSide, Site};
use crate::frame::SensorType;
use serde::{Deserialize, Serialize};

/// All metadata attached to a captured image.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageMetadata {
    /// Image/exposure info.
    pub image: ImageMeta,
    /// Camera info.
    pub camera: CameraMeta,
    /// Telescope info.
    pub telescope: TelescopeMeta,
    /// Focuser info.
    pub focuser: FocuserMeta,
    /// Rotator info.
    pub rotator: RotatorMeta,
    /// Filter wheel info.
    pub filter_wheel: FilterWheelMeta,
    /// Target info.
    pub target: TargetMeta,
    /// Observer info.
    pub observer: ObserverMeta,
    /// Weather info.
    pub weather: WeatherMeta,
    /// Sequence info.
    pub sequence: SequenceMeta,
    /// Additional free-form header cards.
    pub extra: Vec<GenericHeader>,
}

/// Frame type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ImageType {
    /// Light frame.
    #[default]
    Light,
    /// Dark frame.
    Dark,
    /// Flat frame.
    Flat,
    /// Bias frame.
    Bias,
    /// Snapshot.
    Snapshot,
    /// Dark flat.
    DarkFlat,
}

impl ImageType {
    /// FITS `IMAGETYP` style string.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "LIGHT",
            Self::Dark => "DARK",
            Self::Flat => "FLAT",
            Self::Bias => "BIAS",
            Self::Snapshot => "SNAPSHOT",
            Self::DarkFlat => "DARKFLAT",
        }
    }
}

/// Guiding RMS statistics.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RmsMeta {
    /// RA RMS in pixels.
    pub ra_px: f64,
    /// Dec RMS in pixels.
    pub dec_px: f64,
    /// Total RMS in pixels.
    pub total_px: f64,
    /// RA RMS in arcseconds.
    pub ra_arcsec: f64,
    /// Dec RMS in arcseconds.
    pub dec_arcsec: f64,
    /// Total RMS in arcseconds.
    pub total_arcsec: f64,
    /// Peak RA error.
    pub peak_ra: f64,
    /// Peak Dec error.
    pub peak_dec: f64,
}

/// Exposure/image info.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ImageMeta {
    /// Unique image id.
    pub id: uuid::Uuid,
    /// Exposure start.
    pub exposure_start: Option<jiff::Timestamp>,
    /// Exposure midpoint.
    pub exposure_mid: Option<jiff::Timestamp>,
    /// Exposure number within the sequence.
    pub exposure_number: u32,
    /// Frame type.
    pub image_type: ImageType,
    /// Binning (x, y).
    pub binning: (u8, u8),
    /// Exposure time in seconds.
    pub exposure_s: f64,
    /// Guider RMS at capture.
    pub guider_rms: Option<RmsMeta>,
    /// The picture is upside down after a meridian flip and is shown turned by half a turn.
    #[serde(default)]
    pub view_rotated: bool,
}

impl Default for ImageMeta {
    fn default() -> Self {
        Self {
            id: uuid::Uuid::nil(),
            exposure_start: None,
            exposure_mid: None,
            exposure_number: 0,
            image_type: ImageType::Light,
            binning: (1, 1),
            exposure_s: 0.0,
            guider_rms: None,
            view_rotated: false,
        }
    }
}

/// Camera info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CameraMeta {
    /// Device id.
    pub id: Option<String>,
    /// Name.
    pub name: Option<String>,
    /// Pixel size in micrometres.
    pub pixel_size_um: Option<f64>,
    /// Sensor temperature (C).
    pub temperature_c: Option<f64>,
    /// Cooler set point (C).
    pub set_point_c: Option<f64>,
    /// Gain.
    pub gain: Option<i32>,
    /// Offset.
    pub offset: Option<i32>,
    /// Electrons per ADU.
    pub electrons_per_adu: Option<f64>,
    /// Readout mode name.
    pub readout_mode: Option<String>,
    /// Sensor type.
    pub sensor_type: Option<SensorType>,
    /// Bayer offset.
    pub bayer_offset: Option<(u8, u8)>,
    /// USB limit.
    pub usb_limit: Option<i32>,
}

/// Telescope/mount info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TelescopeMeta {
    /// Name.
    pub name: Option<String>,
    /// Focal length (mm).
    pub focal_length_mm: Option<f64>,
    /// Focal ratio.
    pub focal_ratio: Option<f64>,
    /// Pointing coordinates.
    pub coordinates: Option<Equatorial>,
    /// Alt/az pointing.
    pub alt_az: Option<Horizontal>,
    /// Airmass.
    pub airmass: Option<f64>,
    /// Pier side.
    pub pier_side: Option<PierSide>,
}

/// Focuser info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FocuserMeta {
    /// Name.
    pub name: Option<String>,
    /// Position.
    pub position: Option<i32>,
    /// Step size (um).
    pub step_size: Option<f64>,
    /// Temperature (C).
    pub temperature_c: Option<f64>,
}

/// Rotator info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RotatorMeta {
    /// Name.
    pub name: Option<String>,
    /// Mechanical angle (deg).
    pub mechanical_deg: Option<f64>,
    /// Sky angle (deg).
    pub sky_deg: Option<f64>,
    /// Step size (deg).
    pub step_size: Option<f64>,
}

/// Filter wheel info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FilterWheelMeta {
    /// Name.
    pub name: Option<String>,
    /// Current filter name.
    pub filter: Option<String>,
}

/// Target info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TargetMeta {
    /// Target name.
    pub name: Option<String>,
    /// Target coordinates.
    pub coordinates: Option<Equatorial>,
    /// Position angle (deg).
    pub position_angle_deg: Option<f64>,
}

/// Observer info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ObserverMeta {
    /// Observing site.
    pub site: Option<Site>,
    /// Site name.
    pub site_name: Option<String>,
    /// Observer (person) name, FITS `OBSERVER`.
    pub observer: Option<String>,
    /// Observatory name, FITS `OBSERVAT`.
    pub observatory: Option<String>,
}

/// Weather info (NINA weather data fields).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct WeatherMeta {
    /// Cloud cover (%).
    pub cloud_cover: Option<f64>,
    /// Dew point (C).
    pub dew_point: Option<f64>,
    /// Humidity (%).
    pub humidity: Option<f64>,
    /// Pressure (hPa).
    pub pressure: Option<f64>,
    /// Rain rate (mm/h).
    pub rain_rate: Option<f64>,
    /// Sky brightness (lux).
    pub sky_brightness: Option<f64>,
    /// Sky quality (mag/arcsec^2).
    pub sky_quality: Option<f64>,
    /// Sky temperature (C).
    pub sky_temperature: Option<f64>,
    /// Star FWHM.
    pub star_fwhm: Option<f64>,
    /// Ambient temperature (C).
    pub temperature: Option<f64>,
    /// Wind direction (deg).
    pub wind_direction: Option<f64>,
    /// Wind gust (m/s).
    pub wind_gust: Option<f64>,
    /// Wind speed (m/s).
    pub wind_speed: Option<f64>,
    /// Averaging period (h).
    pub average_period: Option<f64>,
}

/// Sequence info.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SequenceMeta {
    /// Sequence title.
    pub title: Option<String>,
}

/// Value of a free-form header card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HeaderValue {
    /// String.
    Str(String),
    /// Integer.
    Int(i64),
    /// Float.
    Float(f64),
    /// Boolean.
    Bool(bool),
    /// Timestamp.
    Time(jiff::Timestamp),
}

/// Free-form header card.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GenericHeader {
    /// Keyword.
    pub key: String,
    /// Value.
    pub value: HeaderValue,
    /// Optional comment.
    pub comment: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_type_strings() {
        assert_eq!(ImageType::DarkFlat.as_str(), "DARKFLAT");
        assert_eq!(ImageType::default(), ImageType::Light);
    }

    #[test]
    fn metadata_serde_round_trip() {
        let mut m = ImageMetadata::default();
        m.camera.gain = Some(100);
        m.extra.push(GenericHeader {
            key: "FOO".into(),
            value: HeaderValue::Float(1.5),
            comment: None,
        });
        let json = serde_json::to_string(&m).unwrap();
        let back: ImageMetadata = serde_json::from_str(&json).unwrap();
        assert_eq!(back.camera.gain, Some(100));
        assert_eq!(back.extra.len(), 1);
        assert_eq!(back.image.binning, (1, 1));
    }
}
