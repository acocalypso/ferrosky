// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! File name templates: `{token}` / `{token:0N}` placeholders, `/` creates subfolders.

use ferrosky_core::frame::RawFrame;
use ferrosky_core::meta::ImageMetadata;
use ferrosky_profile::{NAME_TOKENS, validate::name_token_width};
use jiff::Timestamp;
use jiff::tz::TimeZone;

/// Values available to a template.
#[derive(Clone, Debug)]
pub struct NameContext<'a> {
    /// Local zone for the local-time tokens.
    pub zone: TimeZone,
    /// Start of the imaging service.
    pub application_started_at: Timestamp,
    /// Sensor dimensions, bit depth and fallback exposure start.
    pub frame: &'a RawFrame,
    /// Metadata collected for the exposure.
    pub meta: &'a ImageMetadata,
    /// Profile name.
    pub profile: &'a str,
    /// Number of detected stars, if analyzed.
    pub star_count: Option<u32>,
    /// Median half-flux radius in pixels, if stars were detected.
    pub hfr_px: Option<f64>,
}

/// Template rendering failure.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NamingError {
    /// `{name}` is not in [`NAME_TOKENS`].
    #[error("unknown token '{0}'")]
    UnknownToken(String),
    /// Unbalanced brace.
    #[error("unbalanced brace in template")]
    Unbalanced,
    /// Format is unsupported.
    #[error(
        "bad format '{0}' (expected 0N, width at most {max})",
        max = ferrosky_profile::validate::MAX_NAME_TOKEN_WIDTH
    )]
    BadFormat(String),
}

fn opt_num(v: Option<f64>) -> String {
    v.filter(|v| v.is_finite())
        .map_or_else(|| "NA".to_owned(), |v| format!("{v:.2}"))
}

fn opt_int(v: Option<impl ToString>) -> (String, bool) {
    v.map_or_else(|| ("NA".to_owned(), false), |v| (v.to_string(), true))
}

fn pad_int(v: &str, width: usize) -> String {
    if let Some(digits) = v.strip_prefix('-') {
        let width = width.saturating_sub(1);
        format!("-{digits:0>width$}")
    } else {
        format!("{v:0>width$}")
    }
}

/// Modified Julian Date (UTC) of `t`.
#[must_use]
pub fn mjd(t: Timestamp) -> f64 {
    t.as_second() as f64 / 86400.0 + f64::from(t.subsec_nanosecond()) / 8.64e13 + 40587.0
}

impl NameContext<'_> {
    /// `(value, is_integer)` of a token.
    fn value(&self, name: &str) -> Option<(String, bool)> {
        let m = self.meta;
        let when = m.image.exposure_start.unwrap_or(self.frame.exposure_start);
        let local = || when.to_zoned_datetime(self.zone.clone());
        let utc = || when.to_zoned_datetime(TimeZone::UTC);
        let rms = m.image.guider_rms.as_ref();
        let guide_scale = rms
            .filter(|r| r.total_px > 0.0 && r.total_arcsec > 0.0)
            .map(|r| r.total_arcsec / r.total_px);
        let optional_str = |v: Option<&str>| v.unwrap_or("NA").to_owned();
        let text = |s: String| Some((s, false));
        match name {
            "date" => text(local().strftime("%Y-%m-%d").to_string()),
            "date12" => {
                let local = local();
                let date = local.date();
                let date = if local.hour() < 12 {
                    date.yesterday().unwrap_or(date)
                } else {
                    date
                };
                text(date.strftime("%Y-%m-%d").to_string())
            }
            "dateUtc" => text(utc().strftime("%Y-%m-%d").to_string()),
            "datetime" => text(local().strftime("%Y-%m-%d_%H-%M-%S").to_string()),
            "time" => text(local().strftime("%H-%M-%S").to_string()),
            "timeUtc" => text(utc().strftime("%H-%M-%S").to_string()),
            "type" => text(m.image.image_type.as_str().to_owned()),
            "filter" => text(
                m.filter_wheel
                    .filter
                    .as_deref()
                    .unwrap_or("NoFilter")
                    .to_owned(),
            ),
            "exposureS" => text(opt_num(Some(m.image.exposure_s))),
            "frame" => Some(opt_int(Some(m.image.exposure_number))),
            "binning" => text(format!("{}x{}", m.image.binning.0, m.image.binning.1)),
            "gain" => Some(opt_int(m.camera.gain)),
            "offset" => Some(opt_int(m.camera.offset)),
            "sensorTempC" => text(opt_num(m.camera.temperature_c)),
            "targetTempC" => text(opt_num(m.camera.set_point_c)),
            "camera" => text(m.camera.name.as_deref().unwrap_or("camera").to_owned()),
            "telescope" => text(
                m.telescope
                    .name
                    .as_deref()
                    .unwrap_or("telescope")
                    .to_owned(),
            ),
            "target" => text(m.target.name.as_deref().unwrap_or("NoTarget").to_owned()),
            "profile" => text(self.profile.to_owned()),
            "mjd" => text(format!("{:.8}", mjd(when))),
            "focuserPosition" => Some(opt_int(m.focuser.position)),
            "readoutMode" => text(optional_str(m.camera.readout_mode.as_deref())),
            "applicationStartDate" => text(
                self.application_started_at
                    .to_zoned_datetime(self.zone.clone())
                    .strftime("%Y-%m-%d")
                    .to_string(),
            ),
            "bitDepth" => Some(opt_int(Some(self.frame.bit_depth))),
            "focuserTempC" => text(opt_num(m.focuser.temperature_c)),
            "heightPx" => Some(opt_int(Some(self.frame.height))),
            "hfrPx" => text(opt_num(self.hfr_px)),
            "imageId" => text(m.image.id.to_string()),
            "peakDec" => text(opt_num(rms.map(|r| r.peak_dec))),
            "peakDecArcsec" => text(opt_num(
                rms.zip(guide_scale).map(|(r, scale)| r.peak_dec * scale),
            )),
            "peakRa" => text(opt_num(rms.map(|r| r.peak_ra))),
            "peakRaArcsec" => text(opt_num(
                rms.zip(guide_scale).map(|(r, scale)| r.peak_ra * scale),
            )),
            "rmsArcsec" => text(opt_num(rms.map(|r| r.total_arcsec))),
            "rmsPx" => text(opt_num(rms.map(|r| r.total_px))),
            "rotatorAngleDeg" => text(opt_num(m.rotator.mechanical_deg)),
            "sequenceTitle" => text(optional_str(m.sequence.title.as_deref())),
            "skyQuality" => text(opt_num(m.weather.sky_quality)),
            "starCount" => Some(opt_int(self.star_count)),
            "usbLimit" => Some(opt_int(m.camera.usb_limit)),
            "widthPx" => Some(opt_int(Some(self.frame.width))),
            _ => None,
        }
    }
}

/// Replace characters that are invalid in file names on any supported OS.
fn clean(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '\\' | '/') {
                '_'
            } else {
                c
            }
        })
        .collect()
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

fn clean_segment(seg: &str) -> Option<String> {
    let mut s = seg.trim().trim_end_matches('.').trim().to_owned();
    if s.is_empty() {
        return None;
    }
    if s.chars().all(|c| c == '.') {
        return None;
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    if RESERVED.contains(&stem.as_str()) {
        s.insert(0, '_');
    }
    Some(s)
}

/// Render `template` into a relative `/`-separated path without extension.
pub fn render(template: &str, ctx: &NameContext<'_>) -> Result<String, NamingError> {
    let mut out = String::new();
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        if rest.as_bytes()[i] == b'}' {
            return Err(NamingError::Unbalanced);
        }
        let after = &rest[i + 1..];
        let j = after.find('}').ok_or(NamingError::Unbalanced)?;
        let inner = &after[..j];
        let (name, fmt) = inner
            .split_once(':')
            .map_or((inner, None), |(n, f)| (n, Some(f)));
        if !NAME_TOKENS.contains(&name) {
            return Err(NamingError::UnknownToken(name.to_owned()));
        }
        let (val, is_int) = ctx
            .value(name)
            .ok_or_else(|| NamingError::UnknownToken(name.to_owned()))?;
        let val = clean(&val);
        match fmt {
            None => out.push_str(&val),
            Some(f) => {
                let width =
                    name_token_width(f).ok_or_else(|| NamingError::BadFormat(f.to_owned()))?;
                if is_int {
                    out.push_str(&pad_int(&val, width));
                } else {
                    out.push_str(&val);
                }
            }
        }
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    let segs: Vec<String> = out
        .split(['/', '\\'])
        .map(clean)
        .filter_map(|s| clean_segment(&s))
        .collect();
    Ok(segs.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_core::frame::{FramePool, SensorType};

    fn fixture() -> (RawFrame, ImageMetadata) {
        let frame = RawFrame {
            width: 3000,
            height: 2000,
            bit_depth: 16,
            pixels: FramePool::new(1).acquire(1).freeze(),
            sensor_type: SensorType::Monochrome,
            bayer_offset: (0, 0),
            exposure_start: "2026-11-19T21:31:07Z".parse().unwrap(),
            exposure_duration: std::time::Duration::from_secs(10),
        };
        let mut meta = ImageMetadata::default();
        meta.image.exposure_s = 10.0;
        meta.image.exposure_number = 1;
        meta.image.binning = (2, 2);
        meta.camera.name = Some("Sim Cam".into());
        meta.camera.gain = Some(100);
        meta.camera.temperature_c = Some(-9.9);
        meta.telescope.name = Some("Scope".into());
        meta.focuser.position = Some(1234);
        meta.target.name = Some("NGC/7000".into());
        meta.filter_wheel.filter = Some("Ha".into());
        (frame, meta)
    }

    fn ctx<'a>(frame: &'a RawFrame, meta: &'a ImageMetadata) -> NameContext<'a> {
        NameContext {
            application_started_at: "2026-11-18T23:00:00Z".parse().unwrap(),
            zone: TimeZone::UTC,
            frame,
            meta,
            profile: "Default",
            star_count: Some(21),
            hfr_px: Some(1.75),
        }
    }

    #[test]
    fn default_light_template() {
        let t = ferrosky_profile::NameTemplates::default().light;
        let (frame, meta) = fixture();
        assert_eq!(
            render(&t, &ctx(&frame, &meta)).unwrap(),
            "2026-11-19/LIGHT/2026-11-19_21-31-07_Ha_-9.90_10.00s_0001"
        );
    }

    #[test]
    fn date12_rolls_back_before_noon() {
        let (mut frame, meta) = fixture();
        frame.exposure_start = "2026-03-29T10:30:00Z".parse().unwrap();
        let mut ctx = ctx(&frame, &meta);
        ctx.zone = jiff::tz::db().get("Europe/Berlin").unwrap();
        assert_eq!(
            render("{date12}_{time}_{timeUtc}", &ctx).unwrap(),
            "2026-03-29_12-30-00_10-30-00"
        );
    }

    #[test]
    fn every_token_renders() {
        let (frame, meta) = fixture();
        let ctx = ctx(&frame, &meta);
        for t in NAME_TOKENS {
            assert!(render(&format!("{{{t}}}"), &ctx).is_ok(), "{t}");
        }
    }

    #[test]
    fn errors_and_sanitising() {
        let (frame, mut meta) = fixture();
        meta.camera.offset = Some(-12);
        let ctx = ctx(&frame, &meta);
        assert_eq!(
            render("{nope}", &ctx),
            Err(NamingError::UnknownToken("nope".into()))
        );
        assert_eq!(render("a{frame", &ctx), Err(NamingError::Unbalanced));
        assert!(matches!(
            render("{frame:4}", &ctx),
            Err(NamingError::BadFormat(_))
        ));
        // slash in a value does not create a folder; reserved names are escaped
        assert_eq!(
            render("{target}/CON/../x?.", &ctx).unwrap(),
            "NGC_7000/_CON/x_"
        );
        assert_eq!(
            render("{binning}_{gain:06}_{offset:05}_{usbLimit:03}", &ctx).unwrap(),
            "2x2_000100_-0012_NA"
        );
        assert!(matches!(
            render("{frame:065}", &ctx),
            Err(NamingError::BadFormat(_))
        ));
        assert_eq!(
            render(
                "{applicationStartDate}_{widthPx}x{heightPx}_{bitDepth}_{starCount:04}_{hfrPx}",
                &ctx
            )
            .unwrap(),
            "2026-11-18_3000x2000_16_0021_1.75"
        );
    }

    /// NINA's `ImagePatternKeys` (reference/nina NINA.Core/Model/ImagePattern.cs) and the
    /// Ferrosky token that replaces each one.
    const NINA_TOKENS: &[(&str, &str)] = &[
        ("FILTER", "filter"),
        ("DATE", "date"),
        ("DATEUTC", "dateUtc"),
        ("DATEMINUS12", "date12"),
        ("DATETIME", "datetime"),
        ("TIME", "time"),
        ("TIMEUTC", "timeUtc"),
        ("MJD", "mjd"),
        ("FRAMENR", "frame"),
        ("IMAGETYPE", "type"),
        ("BINNING", "binning"),
        ("SENSORTEMP", "sensorTempC"),
        ("TEMPERATURESETPOINT", "targetTempC"),
        ("EXPOSURETIME", "exposureS"),
        ("TARGETNAME", "target"),
        ("GAIN", "gain"),
        ("OFFSET", "offset"),
        ("RMS", "rmsPx"),
        ("RMSARCSEC", "rmsArcsec"),
        ("PEAKRA", "peakRa"),
        ("PEAKRAARCSEC", "peakRaArcsec"),
        ("PEAKDEC", "peakDec"),
        ("PEAKDECARCSEC", "peakDecArcsec"),
        ("FOCUSERPOSITION", "focuserPosition"),
        ("FOCUSERTEMP", "focuserTempC"),
        ("APPLICATIONSTARTDATE", "applicationStartDate"),
        ("HFR", "hfrPx"),
        ("SQM", "skyQuality"),
        ("READOUTMODE", "readoutMode"),
        ("USBLIMIT", "usbLimit"),
        ("CAMERA", "camera"),
        ("TELESCOPE", "telescope"),
        ("ROTATORANGLE", "rotatorAngleDeg"),
        ("STARCOUNT", "starCount"),
        ("SEQUENCETITLE", "sequenceTitle"),
    ];

    #[test]
    fn every_nina_pattern_has_a_ferrosky_token() {
        assert_eq!(NINA_TOKENS.len(), 35);
        for (nina, ours) in NINA_TOKENS {
            assert!(NAME_TOKENS.contains(ours), "{nina} -> {ours}");
        }
    }

    #[test]
    fn unavailable_values_render_as_na_and_never_as_sentinels() {
        let (frame, _) = fixture();
        let meta = ImageMetadata::default();
        let mut ctx = ctx(&frame, &meta);
        ctx.star_count = None;
        ctx.hfr_px = None;
        for (token, want) in [
            ("sensorTempC", "NA"),
            ("targetTempC", "NA"),
            ("gain", "NA"),
            ("offset", "NA"),
            ("usbLimit", "NA"),
            ("hfrPx", "NA"),
            ("starCount", "NA"),
            ("rmsPx", "NA"),
            ("peakRaArcsec", "NA"),
            ("focuserPosition", "NA"),
            ("focuserTempC", "NA"),
            ("rotatorAngleDeg", "NA"),
            ("skyQuality", "NA"),
            ("readoutMode", "NA"),
            ("sequenceTitle", "NA"),
            ("filter", "NoFilter"),
            ("target", "NoTarget"),
            ("binning", "1x1"),
        ] {
            assert_eq!(
                render(&format!("{{{token}}}"), &ctx).unwrap(),
                want,
                "{token}"
            );
        }
        // Padding applies to present integers only.
        assert_eq!(render("{gain:05}_{frame:04}", &ctx).unwrap(), "NA_0000");
    }

    #[test]
    fn mjd_has_nina_precision() {
        let (frame, meta) = fixture();
        // 2026-11-19T21:31:07Z
        assert_eq!(
            render("{mjd}", &ctx(&frame, &meta)).unwrap(),
            "61363.89660880"
        );
    }

    #[test]
    fn mjd_epoch() {
        assert!((mjd(Timestamp::UNIX_EPOCH) - 40587.0).abs() < 1e-9);
    }
}
