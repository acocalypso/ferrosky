// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Image and imaging mapping: catalog records, statistics, preview parameters and imaging
//! errors to wire DTOs and problems.

use crate::problem::{ApiProblem, from_kind};
use ferrosky_core::coords::{Epoch, PierSide};
use ferrosky_core::error::HasErrorKind;
use ferrosky_core::frame::SensorType;
use ferrosky_core::meta::ImageType;
use ferrosky_image::stars::StarAnalysis;
use ferrosky_image::tilt::{Place, analyze_field};
use ferrosky_image::{BayerPattern, RenderFormat, Statistics, histogram_bins};
use ferrosky_imaging::{DebayerMode, ImageRecord, ImagingError, ImagingState, PreviewParams};
use ferrosky_profile::FileFormat;
use ferrosky_proto::{
    AnyJson, Coordinates, EpochDto, FieldPlaceDto, FieldZoneDto, FrameTypeDto, HistogramDto, Image,
    ImageExposureMetaDto, ImageFileDto, ImageMetadataDto, ImageMountMetaDto, ImageStarDto,
    ImageStarsDto, ImageStatisticsDto, ImageStatsDto, ImageSummary, ImageTiltDto, ImagingStateDto,
    PierSideDto, ProblemCode, SaveQueueDto, TiltDto, TiltLevelDto, Timestamp, ValidationErrorItem,
};
use serde_json::Value;

/// Wire name of a sensor type: the lowercase variant name (`monochrome`, `rggb`, `cmyg2`, ...).
/// Used in image metadata and the `X-Sensor-Type` pixels header.
#[must_use]
pub fn sensor_type_name(s: SensorType) -> String {
    format!("{s:?}").to_ascii_lowercase()
}

/// Wire frame type of a stored image type (`DarkFlat` is reported as `dark`).
#[must_use]
pub fn frame_type(t: ImageType) -> FrameTypeDto {
    match t {
        ImageType::Light => FrameTypeDto::Light,
        ImageType::Dark | ImageType::DarkFlat => FrameTypeDto::Dark,
        ImageType::Flat => FrameTypeDto::Flat,
        ImageType::Bias => FrameTypeDto::Bias,
        ImageType::Snapshot => FrameTypeDto::Snapshot,
    }
}

/// Domain frame type of a wire frame type.
#[must_use]
pub fn image_type(t: FrameTypeDto) -> ImageType {
    match t {
        FrameTypeDto::Light => ImageType::Light,
        FrameTypeDto::Dark => ImageType::Dark,
        FrameTypeDto::Flat => ImageType::Flat,
        FrameTypeDto::Bias => ImageType::Bias,
        FrameTypeDto::Snapshot => ImageType::Snapshot,
    }
}

/// Basic statistics of a frame.
#[must_use]
pub fn stats_dto(s: &Statistics) -> ImageStatsDto {
    ImageStatsDto {
        mean: s.mean,
        median: s.median,
        stdev: s.stdev,
        mad: s.mad,
        min: f64::from(s.min),
        max: f64::from(s.max),
    }
}

/// Statistics plus the exact histogram re-binned to `bins` equal bins over the full
/// `[0, 2^bitDepth - 1]` range (counts sum to the pixel count).
#[must_use]
pub fn statistics_dto(s: &Statistics, bins: u32) -> ImageStatisticsDto {
    ImageStatisticsDto {
        stats: stats_dto(s),
        histogram: HistogramDto {
            bins,
            min: 0.0,
            max: f64::from((1u32 << u32::from(s.bit_depth.clamp(1, 16))) - 1),
            counts: histogram_bins(s, bins),
        },
    }
}

fn count(stars: usize) -> u32 {
    u32::try_from(stars).unwrap_or(u32::MAX)
}

/// The `limit` brightest stars of an image.
#[must_use]
pub fn stars_dto(r: &ImageRecord, found: &StarAnalysis, limit: usize) -> ImageStarsDto {
    ImageStarsDto {
        width_px: r.width,
        height_px: r.height,
        star_count: count(found.stars.len()),
        hfr_px: found.median_hfr_px(),
        stars: found
            .stars
            .iter()
            .take(limit)
            .map(|star| ImageStarDto {
                x_px: star.x,
                y_px: star.y,
                hfr_px: star.hfr_px,
                fwhm_px: star.fwhm_px,
                eccentricity: star.eccentricity,
            })
            .collect(),
    }
}

fn place(place: Place) -> FieldPlaceDto {
    match place {
        Place::TopLeft => FieldPlaceDto::TopLeft,
        Place::Top => FieldPlaceDto::Top,
        Place::TopRight => FieldPlaceDto::TopRight,
        Place::Right => FieldPlaceDto::Right,
        Place::BottomRight => FieldPlaceDto::BottomRight,
        Place::Bottom => FieldPlaceDto::Bottom,
        Place::BottomLeft => FieldPlaceDto::BottomLeft,
        Place::Left => FieldPlaceDto::Left,
    }
}

fn tilt_level(percent: f64) -> TiltLevelDto {
    match percent {
        p if p < 5.0 => TiltLevelDto::None,
        p if p < 15.0 => TiltLevelDto::Slight,
        p if p < 30.0 => TiltLevelDto::Clear,
        _ => TiltLevelDto::Strong,
    }
}

/// Sharpness over the field and the tilt of an image.
#[must_use]
pub fn tilt_dto(r: &ImageRecord, found: &StarAnalysis) -> ImageTiltDto {
    let field = analyze_field(&found.stars, r.width, r.height);
    ImageTiltDto {
        star_count: count(found.stars.len()),
        hfr_px: found.median_hfr_px(),
        zones: (0_u32..)
            .zip(&field.zones)
            .flat_map(|(row, zones)| {
                (0_u32..)
                    .zip(zones)
                    .map(move |(column, zone)| FieldZoneDto {
                        row,
                        column,
                        star_count: count(zone.stars),
                        hfr_px: zone.hfr_px,
                    })
            })
            .collect(),
        tilt: field.tilt.map(|tilt| TiltDto {
            worse: place(tilt.worse),
            better: place(tilt.better),
            percent: tilt.percent,
            level: tilt_level(tilt.percent),
        }),
        corners_percent: field.corners_percent,
    }
}

/// List entry of a catalog record.
#[must_use]
pub fn summary(r: &ImageRecord) -> ImageSummary {
    ImageSummary {
        id: r.id,
        captured_at: Timestamp(r.captured_at),
        type_: frame_type(r.image_type),
        exposure_s: r.exposure.as_secs_f64(),
        filter: r.filter.clone(),
        target_name: r.target_name.clone(),
        camera_name: Some(r.camera_name.clone()).filter(|n| !n.is_empty()),
        width_px: r.width,
        height_px: r.height,
        binning: u32::from(r.binning),
        gain: r.gain,
        offset: r.offset,
        sensor_temperature_c: r.sensor_temperature_c,
        saved: r.saved,
        file_name: r.file.as_ref().map(|f| f.relative.clone()),
        stats: r.stats.as_ref().map(stats_dto),
        star_count: r.stars.map(|stars| stars.count),
        hfr_px: r.stars.and_then(|stars| stars.hfr_px),
        fwhm_px: r.stars.and_then(|stars| stars.fwhm_px),
        eccentricity: r.stars.and_then(|stars| stars.eccentricity),
        view_rotated: r.meta.image.view_rotated,
        guiding_rms_arcsec: (r.meta.image.guider_rms.as_ref())
            .map(|rms| rms.total_arcsec)
            .filter(|rms| *rms > 0.0),
    }
}

fn camel(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut up = false;
    for c in s.chars() {
        if c == '_' {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    out
}

/// Recursively rename object keys from `snake_case` to `camelCase`.
fn camelize(v: Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .map(|(k, v)| (camel(&k), camelize(v)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(camelize).collect()),
        other => other,
    }
}

fn any<T: serde::Serialize>(v: &T) -> Option<AnyJson> {
    serde_json::to_value(v).ok().map(|v| AnyJson(camelize(v)))
}

fn coordinates(e: &ferrosky_core::coords::Equatorial) -> Option<Coordinates> {
    let epoch = match e.epoch {
        Epoch::J2000 => EpochDto::J2000,
        Epoch::JNow => EpochDto::Jnow,
        Epoch::B1950 | Epoch::J2050 => return None,
    };
    Some(Coordinates {
        ra_deg: e.ra.deg(),
        dec_deg: e.dec.deg(),
        epoch,
    })
}

fn pier_side(p: PierSide) -> PierSideDto {
    match p {
        PierSide::East => PierSideDto::East,
        PierSide::West => PierSideDto::West,
        PierSide::Unknown => PierSideDto::Unknown,
    }
}

/// Full image resource of a catalog record.
#[must_use]
pub fn image(r: &ImageRecord) -> Image {
    let m = &r.meta;
    let t = &m.telescope;
    let has_mount = t.coordinates.is_some()
        || t.alt_az.is_some()
        || t.pier_side.is_some()
        || t.airmass.is_some();
    let mount = has_mount.then(|| ImageMountMetaDto {
        coordinates: t.coordinates.as_ref().and_then(coordinates),
        alt_deg: t.alt_az.map(|a| a.alt.deg()),
        az_deg: t.alt_az.map(|a| a.az.deg()),
        pier_side: t.pier_side.map(pier_side),
        airmass: t.airmass,
    });
    let started = m.image.exposure_start.unwrap_or(r.captured_at);
    let exposure = Some(ImageExposureMetaDto {
        started_at: Timestamp(started),
        mid_at: Timestamp(m.image.exposure_mid.unwrap_or(started)),
        duration_s: m.image.exposure_s,
    });
    let mut camera = any(&m.camera);
    if let Some(AnyJson(Value::Object(o))) = camera.as_mut()
        && let Some(st) = m.camera.sensor_type
    {
        o.insert("sensorType".into(), Value::from(sensor_type_name(st)));
    }
    Image {
        summary: summary(r),
        metadata: ImageMetadataDto {
            camera,
            telescope: any(&m.telescope),
            mount,
            focuser: any(&m.focuser),
            filter_wheel: any(&m.filter_wheel),
            site: m.observer.site.as_ref().and_then(any),
            exposure,
        },
        file: r.file.as_ref().map(|f| ImageFileDto {
            path: f.path.display().to_string(),
            format: file_format_name(f.format).to_owned(),
            size_bytes: f.size_bytes,
        }),
    }
}

/// Lowercase format name of a stored file (`fits`, `xisf`, `tiff`).
#[must_use]
pub fn file_format_name(format: FileFormat) -> &'static str {
    match format {
        FileFormat::Fits => "fits",
        FileFormat::Xisf => "xisf",
        FileFormat::Tiff => "tiff",
    }
}

/// Media type of a stored file format.
#[must_use]
pub fn file_content_type(format: FileFormat) -> &'static str {
    match format {
        FileFormat::Fits => "application/fits",
        FileFormat::Xisf => "application/octet-stream",
        FileFormat::Tiff => "image/tiff",
    }
}

/// `GET /imaging` body.
#[must_use]
pub fn imaging_state(s: &ImagingState) -> ImagingStateDto {
    ImagingStateDto {
        busy: s.busy,
        current_job_id: s.current_job,
        last_image_id: s.last_image,
        save_queue: SaveQueueDto {
            length: u32::try_from(s.save_queue_len).unwrap_or(u32::MAX),
            capacity: u32::try_from(s.save_queue_capacity).unwrap_or(u32::MAX),
        },
    }
}

/// Imaging error to problem: unknown or evicted images are `404 image-not-found`.
#[must_use]
pub fn problem_of(e: &ImagingError) -> ApiProblem {
    match e {
        ImagingError::NotFound(id) => {
            ApiProblem::new(ProblemCode::ImageNotFound, format!("image {id} not found"))
                .with_reason("image-not-found", &[("id", id.to_string())])
        }
        ImagingError::Gone(id) => ApiProblem::new(
            ProblemCode::ImageNotFound,
            format!("image {id} was not saved and has left memory"),
        )
        .with_reason("image-left-memory", &[("id", id.to_string())]),
        other => from_kind(other.kind(), &other.to_string()),
    }
}

/// Raw (string) query of `GET /images/{id}/preview`; every value is validated by
/// [`preview_params`] so bad values are `422`, not `400`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawPreviewQuery {
    /// Width.
    pub width: Option<String>,
    /// `jpeg` or `png`.
    pub format: Option<String>,
    /// JPEG quality.
    pub quality: Option<String>,
    /// `auto` or `none`.
    pub stretch: Option<String>,
    /// Target median.
    pub target_median: Option<String>,
    /// Shadow clip.
    pub shadow_clip_mad: Option<String>,
    /// Linked.
    pub linked: Option<String>,
    /// Debayer.
    pub debayer: Option<String>,
}

fn bad(pointer: &str, message: impl Into<String>) -> ValidationErrorItem {
    ValidationErrorItem {
        pointer: pointer.to_owned(),
        message: message.into(),
    }
}

fn pattern(s: &str) -> Option<BayerPattern> {
    Some(match s {
        "rggb" => BayerPattern::Rggb,
        "bggr" => BayerPattern::Bggr,
        "gbrg" => BayerPattern::Gbrg,
        "grbg" => BayerPattern::Grbg,
        "grgb" => BayerPattern::Grgb,
        "gbgr" => BayerPattern::Gbgr,
        "rgbg" => BayerPattern::Rgbg,
        "bgrg" => BayerPattern::Bgrg,
        _ => return None,
    })
}

/// Validate a preview query on top of the profile defaults. Pointers are `/<parameter>`.
/// `width` is only checked to be positive here; the service clamps it to `[64, native]`.
pub fn preview_params(
    q: &RawPreviewQuery,
    defaults: PreviewParams,
) -> Result<PreviewParams, ApiProblem> {
    let mut p = defaults;
    let mut errs = Vec::new();
    if let Some(w) = &q.width {
        match w.parse::<u32>() {
            Ok(w) if w > 0 => p.width = Some(w),
            _ => errs.push(bad("/width", "width must be a positive integer")),
        }
    }
    let mut quality = match p.format {
        RenderFormat::Jpeg { quality } => quality,
        RenderFormat::Png => 85,
    };
    if let Some(s) = &q.quality {
        match s.parse::<u8>() {
            Ok(v) if (1..=100).contains(&v) => quality = v,
            _ => errs.push(bad("/quality", "quality must be an integer in 1..=100")),
        }
    }
    match q.format.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("jpeg" | "jpg") => p.format = RenderFormat::Jpeg { quality },
        Some("png") => p.format = RenderFormat::Png,
        Some(_) => errs.push(bad("/format", "format must be jpeg or png")),
    }
    let mut st = p.stretch.unwrap_or_default();
    if let Some(s) = &q.target_median {
        match s.parse::<f64>() {
            Ok(v) if v > 0.0 && v < 1.0 => st.target_median = v,
            _ => errs.push(bad("/targetMedian", "targetMedian must be in (0, 1)")),
        }
    }
    if let Some(s) = &q.shadow_clip_mad {
        match s.parse::<f64>() {
            Ok(v) if v.is_finite() && (-30.0..=30.0).contains(&v) => st.shadow_clip_mad = v,
            _ => errs.push(bad("/shadowClipMad", "shadowClipMad must be in -30..=30")),
        }
    }
    if let Some(s) = &q.linked {
        match s.as_str() {
            "true" | "1" => st.linked = true,
            "false" | "0" => st.linked = false,
            _ => errs.push(bad("/linked", "linked must be true or false")),
        }
    }
    match q.stretch.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto") => p.stretch = Some(st),
        Some("none") => p.stretch = None,
        Some(_) => errs.push(bad("/stretch", "stretch must be auto or none")),
    }
    match q.debayer.as_deref().map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto") => {}
        Some("none") => p.debayer = DebayerMode::None,
        Some(s) => match pattern(s) {
            Some(b) => p.debayer = DebayerMode::Pattern(b),
            None => errs.push(bad(
                "/debayer",
                "debayer must be auto, none or a Bayer pattern (rggb, bggr, gbrg, grbg, grgb, gbgr, rgbg, bgrg)",
            )),
        },
    }
    if errs.is_empty() {
        Ok(p)
    } else {
        Err(ApiProblem::validation(errs))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camel_case_keys() {
        let v =
            camelize(serde_json::json!({"set_point_c": 1, "a": {"pixel_size_um": [ {"x_y": 1} ]}}));
        assert_eq!(v["setPointC"], 1);
        assert_eq!(v["a"]["pixelSizeUm"][0]["xY"], 1);
    }

    #[test]
    fn sensor_names() {
        assert_eq!(sensor_type_name(SensorType::Monochrome), "monochrome");
        assert_eq!(sensor_type_name(SensorType::Rggb), "rggb");
    }

    #[test]
    fn preview_validation() {
        let d = PreviewParams::default();
        let q = RawPreviewQuery {
            width: Some("0".into()),
            format: Some("gif".into()),
            quality: Some("101".into()),
            debayer: Some("xx".into()),
            ..RawPreviewQuery::default()
        };
        let e = preview_params(&q, d).unwrap_err();
        assert_eq!(e.status().as_u16(), 422);
        let ok = RawPreviewQuery {
            width: Some("512".into()),
            format: Some("png".into()),
            stretch: Some("none".into()),
            debayer: Some("RGGB".into()),
            ..RawPreviewQuery::default()
        };
        let p = preview_params(&ok, d).unwrap();
        assert_eq!(p.width, Some(512));
        assert_eq!(p.format, RenderFormat::Png);
        assert!(p.stretch.is_none());
        assert_eq!(p.debayer, DebayerMode::Pattern(BayerPattern::Rggb));
    }
}
