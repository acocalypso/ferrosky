// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! FITS header cards: construction from frame metadata, 80-byte formatting and parsing.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_sign_loss,
    clippy::format_push_string
)]

use super::{BLOCK, CARD_LEN};
use ferrosky_core::coords::{Equatorial, PierSide};
use ferrosky_core::frame::{RawFrame, SensorType};
use ferrosky_core::meta::{HeaderValue, ImageMetadata, ImageType};
use jiff::Timestamp;
use jiff::tz::TimeZone;

/// A header card value.
#[derive(Clone, Debug, PartialEq)]
pub enum CardValue {
    /// Character string.
    Str(String),
    /// Integer.
    Int(i64),
    /// Floating point (finite).
    Float(f64),
    /// Logical.
    Bool(bool),
}

/// One FITS header card (keyword, value, comment).
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    /// Keyword (at most 8 characters).
    pub key: String,
    /// Value.
    pub value: CardValue,
    /// Comment (may be empty).
    pub comment: String,
}

impl Card {
    fn new(key: &str, value: CardValue, comment: &str) -> Self {
        Self {
            key: key.to_owned(),
            value,
            comment: comment.to_owned(),
        }
    }

    /// The card as its exact 80-byte ASCII image.
    #[must_use]
    pub fn to_image(&self) -> [u8; CARD_LEN] {
        let mut v = Vec::with_capacity(CARD_LEN);
        format_card(self, &mut v);
        let mut out = [b' '; CARD_LEN];
        out.copy_from_slice(&v);
        out
    }
}

/// Builder that keeps the first card for each keyword (NINA behaviour).
struct Cards(Vec<Card>);

impl Cards {
    fn push(&mut self, key: &str, value: CardValue, comment: &str) {
        if let CardValue::Float(f) = value
            && !f.is_finite()
        {
            return;
        }
        if !is_commentary(key) && self.0.iter().any(|c| c.key == key) {
            return;
        }
        self.0.push(Card::new(key, value, comment));
    }
    fn s(&mut self, key: &str, v: &str, comment: &str) {
        self.push(key, CardValue::Str(v.to_owned()), comment);
    }
    fn i(&mut self, key: &str, v: i64, comment: &str) {
        self.push(key, CardValue::Int(v), comment);
    }
    fn f(&mut self, key: &str, v: f64, comment: &str) {
        self.push(key, CardValue::Float(v), comment);
    }
    fn b(&mut self, key: &str, v: bool, comment: &str) {
        self.push(key, CardValue::Bool(v), comment);
    }
}

fn is_commentary(key: &str) -> bool {
    matches!(key, "COMMENT" | "HISTORY" | "")
}

const UNIX_MJD: f64 = 40587.0;

fn mjd(t: Timestamp) -> f64 {
    t.as_nanosecond() as f64 / 86_400e9 + UNIX_MJD
}

fn fmt_naive(t: Timestamp, zone: &TimeZone) -> String {
    let dt = zone.to_datetime(t);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}",
        dt.year(),
        dt.month(),
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second(),
        dt.subsec_nanosecond() / 1_000_000
    )
}

/// `HH MM SS.ss` for right ascension given in degrees.
fn ra_hms(deg: f64) -> String {
    let total = (deg.rem_euclid(360.0) / 15.0 * 3600.0 * 100.0).round() as u64 % (24 * 360_000);
    let cs = total % 100;
    let s = total / 100;
    format!("{:02} {:02} {:02}.{:02}", s / 3600, s / 60 % 60, s % 60, cs)
}

/// `+DD MM SS.s` for declination in degrees.
fn dec_dms(deg: f64) -> String {
    let sign = if deg < 0.0 { '-' } else { '+' };
    let total = (deg.abs() * 3600.0 * 10.0).round() as u64;
    let ds = total % 10;
    let s = total / 10;
    format!(
        "{sign}{:02} {:02} {:02}.{ds}",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn put_coords(c: &mut Cards, keys: (&str, &str), e: &Equatorial, hms: bool, cm: (&str, &str)) {
    if hms {
        c.s(keys.0, &ra_hms(e.ra.deg()), cm.0);
        c.s(keys.1, &dec_dms(e.dec.deg()), cm.1);
    } else {
        c.f(keys.0, e.ra.deg(), cm.0);
        c.f(keys.1, e.dec.deg(), cm.1);
    }
}

fn nonblank(s: Option<&String>) -> Option<&str> {
    s.map(String::as_str).filter(|s| !s.trim().is_empty())
}

/// Build the full header (structural cards first, then NINA-common keywords), using the
/// system time zone for `DATE-LOC`. Coordinates are written as stored (J2000 expected).
#[must_use]
pub fn fits_header_cards(frame: &RawFrame, meta: &ImageMetadata) -> Vec<Card> {
    fits_header_cards_in_zone(frame, meta, &TimeZone::system())
}

/// Like [`fits_header_cards`] with an explicit zone for `DATE-LOC` (deterministic output).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn fits_header_cards_in_zone(
    frame: &RawFrame,
    meta: &ImageMetadata,
    zone: &TimeZone,
) -> Vec<Card> {
    let mut c = Cards(Vec::with_capacity(96));
    c.b("SIMPLE", true, "C# FITS");
    c.i("BITPIX", 16, "");
    c.i("NAXIS", 2, "Dimensionality");
    c.i("NAXIS1", i64::from(frame.width), "");
    c.i("NAXIS2", i64::from(frame.height), "");
    c.i("BZERO", 32768, "");
    c.b("EXTEND", true, "Extensions are permitted");

    let im = &meta.image;
    let it = match im.image_type {
        ImageType::Snapshot => "LIGHT",
        t => t.as_str(),
    };
    c.s("IMAGETYP", it, "Type of exposure");
    let exp = if im.exposure_s > 0.0 {
        im.exposure_s
    } else {
        frame.exposure_duration.as_secs_f64()
    };
    c.f("EXPOSURE", exp, "[s] Exposure duration");
    c.f("EXPTIME", exp, "[s] Exposure duration");
    let start = im.exposure_start.unwrap_or(frame.exposure_start);
    c.s(
        "DATE-LOC",
        &fmt_naive(start, zone),
        "Time of observation (local)",
    );
    c.s(
        "DATE-OBS",
        &fmt_naive(start, &TimeZone::UTC),
        "Time of observation (UTC)",
    );
    c.f("MJD-OBS", mjd(start), "Modified Julian Date of observation");
    if let Some(mid) = im.exposure_mid {
        c.s(
            "DATE-AVG",
            &fmt_naive(mid, &TimeZone::UTC),
            "Averaged midpoint time (UTC)",
        );
        c.f(
            "MJD-AVG",
            mjd(mid),
            "Modified Julian Date of averaged midpoint",
        );
    }
    if let Some(rms) = &im.guider_rms {
        c.f("GUIDRMS", rms.total_arcsec, "[arcsec] Total guiding RMS");
        c.f("GUIDRMSR", rms.ra_arcsec, "[arcsec] RA guiding RMS");
        c.f("GUIDRMSD", rms.dec_arcsec, "[arcsec] Dec guiding RMS");
    }

    // Camera
    let (bx, by) = im.binning;
    if bx > 0 {
        c.i("XBINNING", i64::from(bx), "X axis binning factor");
    }
    if by > 0 {
        c.i("YBINNING", i64::from(by), "Y axis binning factor");
    }
    let cam = &meta.camera;
    if let Some(g) = cam.gain.filter(|g| *g >= 0) {
        c.i("GAIN", i64::from(g), "Sensor gain");
    }
    if let Some(o) = cam.offset.filter(|o| *o >= 0) {
        c.i("OFFSET", i64::from(o), "Sensor gain offset");
    }
    if let Some(e) = cam.electrons_per_adu {
        c.f("EGAIN", e, "[e-/ADU] Electrons per A/D unit");
    }
    if let Some(p) = cam.pixel_size_um {
        c.f("XPIXSZ", p * f64::from(bx.max(1)), "[um] Pixel X axis size");
        c.f("YPIXSZ", p * f64::from(by.max(1)), "[um] Pixel Y axis size");
    }
    if let Some(n) = cam.name.as_deref().filter(|s| !s.is_empty()) {
        c.s("INSTRUME", n, "Imaging instrument name");
    }
    if let Some(n) = cam.id.as_deref().filter(|s| !s.is_empty()) {
        c.s("CAMERAID", n, "Imaging instrument identifier");
    }
    if let Some(t) = cam.set_point_c {
        c.f("SET-TEMP", t, "[degC] CCD temperature setpoint");
    }
    if let Some(t) = cam.temperature_c {
        c.f("CCD-TEMP", t, "[degC] CCD temperature");
    }
    if let Some(n) = nonblank(cam.readout_mode.as_ref()) {
        c.s("READOUTM", n, "Sensor readout mode");
    }
    if !matches!(
        frame.sensor_type,
        SensorType::Monochrome | SensorType::Color
    ) {
        let pat = format!("{:?}", frame.sensor_type).to_uppercase();
        c.s("BAYERPAT", &pat, "Sensor Bayer pattern");
        c.i(
            "XBAYROFF",
            i64::from(frame.bayer_offset.0),
            "Bayer pattern X axis offset",
        );
        c.i(
            "YBAYROFF",
            i64::from(frame.bayer_offset.1),
            "Bayer pattern Y axis offset",
        );
    }
    if let Some(u) = cam.usb_limit.filter(|u| *u > -1) {
        c.i("USBLIMIT", i64::from(u), "Camera-specific USB setting");
    }

    // Telescope
    let t = &meta.telescope;
    if let Some(n) = nonblank(t.name.as_ref()) {
        c.s("TELESCOP", n, "Name of telescope");
    }
    if let Some(v) = t.focal_length_mm.filter(|v| *v > 0.0) {
        c.f("FOCALLEN", v, "[mm] Focal length");
    }
    if let Some(v) = t.focal_ratio.filter(|v| *v > 0.0) {
        c.f("FOCRATIO", v, "Focal ratio");
    }
    if let Some(e) = &t.coordinates {
        put_coords(
            &mut c,
            ("RA", "DEC"),
            e,
            false,
            ("[deg] RA of telescope", "[deg] Declination of telescope"),
        );
    }
    if let Some(a) = &t.alt_az {
        c.f("CENTALT", a.alt.deg(), "[deg] Altitude of telescope");
        c.f("CENTAZ", a.az.deg(), "[deg] Azimuth of telescope");
    }
    if let Some(a) = t.airmass {
        c.f("AIRMASS", a, "Airmass at frame center (Gueymard 1993)");
    }
    match t.pier_side {
        Some(PierSide::East) => c.s("PIERSIDE", "East", "Telescope pointing state"),
        Some(PierSide::West) => c.s("PIERSIDE", "West", "Telescope pointing state"),
        _ => {}
    }

    // Observer
    if let Some(s) = &meta.observer.site {
        c.f("SITEELEV", s.elevation_m, "[m] Observation site elevation");
        c.f(
            "SITELAT",
            s.latitude.deg(),
            "[deg] Observation site latitude",
        );
        c.f(
            "SITELONG",
            s.longitude.deg(),
            "[deg] Observation site longitude",
        );
    }
    if let Some(n) = meta.observer.site_name.as_deref().filter(|s| !s.is_empty()) {
        c.s("SITENAME", n, "Observatory site name");
    }
    if let Some(n) = nonblank(meta.observer.observer.as_ref()) {
        c.s("OBSERVER", n, "Observer name");
    }
    if let Some(n) = nonblank(meta.observer.observatory.as_ref()) {
        c.s("OBSERVAT", n, "Observatory name");
    }

    // Filter wheel
    if let Some(n) = nonblank(meta.filter_wheel.name.as_ref()) {
        c.s("FWHEEL", n, "Filter Wheel name");
    }
    if let Some(n) = nonblank(meta.filter_wheel.filter.as_ref()) {
        c.s("FILTER", n, "Active filter name");
    }

    // Target
    if let Some(n) = nonblank(meta.target.name.as_ref()) {
        c.s("OBJECT", n, "Name of the object of interest");
    }
    if let Some(e) = &meta.target.coordinates {
        put_coords(
            &mut c,
            ("OBJCTRA", "OBJCTDEC"),
            e,
            true,
            (
                "[H M S] RA of imaged object",
                "[D M S] Declination of imaged object",
            ),
        );
    }
    if let Some(a) = meta.target.position_angle_deg {
        c.f("OBJCTROT", a, "[deg] planned rotation of imaged object");
    }

    // Focuser
    let f = &meta.focuser;
    if let Some(n) = nonblank(f.name.as_ref()) {
        c.s("FOCNAME", n, "Focusing equipment name");
    }
    if let Some(p) = f.position {
        c.i("FOCPOS", i64::from(p), "[step] Focuser position");
        c.i("FOCUSPOS", i64::from(p), "[step] Focuser position");
    }
    if let Some(s) = f.step_size {
        c.f("FOCUSSZ", s, "[um] Focuser step size");
    }
    if let Some(t) = f.temperature_c {
        c.f("FOCTEMP", t, "[degC] Focuser temperature");
        c.f("FOCUSTEM", t, "[degC] Focuser temperature");
    }

    // Rotator
    let r = &meta.rotator;
    if let Some(n) = r.name.as_deref().filter(|s| !s.is_empty()) {
        c.s("ROTNAME", n, "Rotator equipment name");
    }
    if let Some(a) = r.mechanical_deg {
        c.f("ROTATOR", a, "[deg] Mechanical rotator angle");
        c.f("ROTATANG", a, "[deg] Mechanical rotator angle");
    }
    if let Some(s) = r.step_size {
        c.f("ROTSTPSZ", s, "[deg] Rotator step size");
    }

    // Weather (wind is written in km/h).
    let w = &meta.weather;
    let mut opt = |k: &str, v: Option<f64>, scale: f64, cm: &str| {
        if let Some(v) = v {
            c.f(k, v * scale, cm);
        }
    };
    opt("CLOUDCVR", w.cloud_cover, 1.0, "[percent] Cloud cover");
    opt("DEWPOINT", w.dew_point, 1.0, "[degC] Dew point");
    opt("HUMIDITY", w.humidity, 1.0, "[percent] Relative humidity");
    opt("PRESSURE", w.pressure, 1.0, "[hPa] Air pressure");
    opt("RAINRATE", w.rain_rate, 1.0, "[mm/h] Rain rate");
    opt("SKYBRGHT", w.sky_brightness, 1.0, "[lux] Sky brightness");
    opt("MPSAS", w.sky_quality, 1.0, "[mags/arcsec^2] Sky quality");
    opt("SKYTEMP", w.sky_temperature, 1.0, "[degC] Sky temperature");
    opt("STARFWHM", w.star_fwhm, 1.0, "Star FWHM");
    opt(
        "AMBTEMP",
        w.temperature,
        1.0,
        "[degC] Ambient air temperature",
    );
    opt(
        "WINDDIR",
        w.wind_direction,
        1.0,
        "[deg] Wind direction: 0=N, 180=S, 90=E, 270=W",
    );
    opt("WINDGUST", w.wind_gust, 3.6, "[kph] Wind gust");
    opt("WINDSPD", w.wind_speed, 3.6, "[kph] Wind speed");
    opt(
        "WXAVGHRS",
        w.average_period,
        1.0,
        "[h] Weather averaging period",
    );

    c.s("ROWORDER", "TOP-DOWN", "FITS Image Orientation");
    c.i(
        "BITDEPTH",
        i64::from(frame.bit_depth),
        "Significant bits per pixel",
    );
    c.f("EQUINOX", 2000.0, "Equinox of celestial coordinate system");
    c.s(
        "SWCREATE",
        concat!("Ferrosky ", env!("CARGO_PKG_VERSION")),
        "Software that created this file",
    );

    for g in &meta.extra {
        let key = g.key.trim().to_ascii_uppercase();
        if key.len() > 8
            || !key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            continue;
        }
        let v = match &g.value {
            HeaderValue::Str(s) => CardValue::Str(s.clone()),
            HeaderValue::Int(i) => CardValue::Int(*i),
            HeaderValue::Float(f) => CardValue::Float(*f),
            HeaderValue::Bool(b) => CardValue::Bool(*b),
            HeaderValue::Time(t) => CardValue::Str(fmt_naive(*t, &TimeZone::UTC)),
        };
        c.push(&key, v, g.comment.as_deref().unwrap_or(""));
    }
    c.0
}

fn fmt_float(f: f64) -> String {
    format!("{f:?}").replace('e', "E")
}

fn ascii_or_q(ch: char) -> char {
    if ch.is_ascii() && !ch.is_ascii_control() {
        ch
    } else {
        '?'
    }
}

/// Format one card as exactly 80 ASCII bytes appended to `out`.
pub(crate) fn format_card(card: &Card, out: &mut Vec<u8>) {
    let start = out.len();
    let mut key = card.key.to_ascii_uppercase();
    key.truncate(8);
    if is_commentary(&key) {
        out.extend_from_slice(format!("{key:<8}").as_bytes());
        if let CardValue::Str(s) = &card.value {
            out.extend(s.chars().map(|c| ascii_or_q(c) as u8).take(CARD_LEN - 8));
        }
    } else {
        let mut line = format!("{key:<8}= ");
        match &card.value {
            CardValue::Str(s) => {
                line.push('\'');
                let mut n = 0;
                for ch in s.chars() {
                    let ch = ascii_or_q(ch);
                    let w = if ch == '\'' { 2 } else { 1 };
                    if n + w > 68 {
                        break;
                    }
                    n += w;
                    line.push(ch);
                    if ch == '\'' {
                        line.push('\'');
                    }
                }
                for _ in n..8 {
                    line.push(' ');
                }
                line.push('\'');
            }
            CardValue::Int(i) => line.push_str(&format!("{i:>20}")),
            CardValue::Float(f) => line.push_str(&format!("{:>20}", fmt_float(*f))),
            CardValue::Bool(b) => line.push_str(&format!("{:>20}", if *b { "T" } else { "F" })),
        }
        out.extend_from_slice(line.as_bytes());
        if !card.comment.is_empty() && out.len() - start + 3 < CARD_LEN {
            out.extend_from_slice(b" / ");
            let room = CARD_LEN - (out.len() - start);
            out.extend(card.comment.chars().map(|c| ascii_or_q(c) as u8).take(room));
        }
    }
    out.truncate(start + CARD_LEN);
    out.resize(start + CARD_LEN, b' ');
}

/// Serialise cards plus `END`, padded with spaces to a multiple of 2880 bytes.
pub(crate) fn encode_header(cards: &[Card]) -> Vec<u8> {
    let mut out = Vec::with_capacity((cards.len() + 1) * CARD_LEN + BLOCK);
    for c in cards {
        format_card(c, &mut out);
    }
    out.extend_from_slice(b"END");
    out.resize(out.len() + CARD_LEN - 3, b' ');
    let rem = out.len() % BLOCK;
    if rem != 0 {
        out.resize(out.len() + BLOCK - rem, b' ');
    }
    out
}

/// Parse one 80-byte card image. Returns `None` for blank lines.
pub fn parse_card(line: &[u8]) -> Option<Card> {
    let text = String::from_utf8_lossy(line);
    let key = text.get(..8)?.trim_end().to_owned();
    if key.is_empty() {
        return None;
    }
    if text.get(8..10) != Some("= ") || is_commentary(&key) {
        return Some(Card {
            key,
            value: CardValue::Str(text.get(8..).unwrap_or("").trim_end().to_owned()),
            comment: String::new(),
        });
    }
    let rest = text.get(10..)?.trim_start();
    if let Some(body) = rest.strip_prefix('\'') {
        let mut s = String::new();
        let mut it = body.char_indices().peekable();
        let mut end = body.len();
        while let Some((i, ch)) = it.next() {
            if ch == '\'' {
                if matches!(it.peek(), Some((_, '\''))) {
                    s.push('\'');
                    it.next();
                } else {
                    end = i + 1;
                    break;
                }
            } else {
                s.push(ch);
            }
        }
        let comment = body[end..]
            .trim_start()
            .strip_prefix('/')
            .unwrap_or("")
            .trim();
        return Some(Card {
            key,
            value: CardValue::Str(s.trim_end().to_owned()),
            comment: comment.to_owned(),
        });
    }
    let (tok, comment) = match rest.split_once('/') {
        Some((t, c)) => (t.trim(), c.trim()),
        None => (rest.trim(), ""),
    };
    let value = match tok {
        "T" => CardValue::Bool(true),
        "F" => CardValue::Bool(false),
        _ => tok
            .parse::<i64>()
            .map(CardValue::Int)
            .or_else(|_| {
                tok.replace(['D', 'd'], "E")
                    .parse::<f64>()
                    .map(CardValue::Float)
            })
            .unwrap_or_else(|_| CardValue::Str(tok.to_owned())),
    };
    Some(Card {
        key,
        value,
        comment: comment.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(c: &Card) -> String {
        let mut v = Vec::new();
        format_card(c, &mut v);
        assert_eq!(v.len(), 80);
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn card_formats_and_parses() {
        let cases = [
            Card::new("SIMPLE", CardValue::Bool(true), "C# FITS"),
            Card::new("NAXIS1", CardValue::Int(6248), ""),
            Card::new("EXPTIME", CardValue::Float(300.0), "[s] Exposure"),
            Card::new("TINY", CardValue::Float(1.5e-9), ""),
            Card::new("OBJECT", CardValue::Str("It's M 31".into()), "target"),
        ];
        for c in cases {
            let s = fmt(&c);
            assert_eq!(parse_card(s.as_bytes()).unwrap(), c, "{s}");
        }
        let s = fmt(&Card::new("SIMPLE", CardValue::Bool(true), "C# FITS"));
        assert!(s.starts_with("SIMPLE  =                    T / C# FITS"));
    }

    #[test]
    fn long_strings_truncate_to_80() {
        let c = Card::new("OBJECT", CardValue::Str("x".repeat(200)), "c");
        assert!(fmt(&c).trim_end().ends_with('\''));
    }

    #[test]
    fn ra_dec_formatting() {
        assert_eq!(ra_hms(0.0), "00 00 00.00");
        assert_eq!(ra_hms(359.999_999_9), "00 00 00.00");
        assert_eq!(dec_dms(-5.5), "-05 30 00.0");
        assert_eq!(dec_dms(41.2689), "+41 16 08.0");
    }

    #[test]
    fn header_is_block_padded() {
        let h = encode_header(&[Card::new("SIMPLE", CardValue::Bool(true), "")]);
        assert_eq!(h.len(), 2880);
    }
}
