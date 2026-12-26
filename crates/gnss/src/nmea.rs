// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! NMEA 0183 sentence parsing (GGA, RMC, GNS and GSA) and the accumulator that turns the
//! sentence stream into [`Fix`] values.
//!
//! Every sentence needs a valid `*hh` checksum. Fields the receiver leaves empty are `None`.

use crate::fix::{Fix, FixQuality, NoFix};
use jiff::civil::{Date, DateTime, Time};

/// Why a line is not a usable sentence.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NmeaError {
    /// The line does not start with `$` or `!`, or has no checksum.
    #[error("not an NMEA 0183 sentence")]
    NotNmea,
    /// The checksum does not match the payload.
    #[error("NMEA checksum mismatch")]
    Checksum,
    /// A field cannot be parsed.
    #[error("malformed NMEA field {0}")]
    Malformed(&'static str),
    /// A valid sentence of a type this parser does not read (the three-letter type).
    #[error("unsupported NMEA sentence {0}")]
    Unsupported(String),
}

/// UTC time of day of a sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeOfDay(pub Time);

/// GGA: fix data.
#[derive(Clone, Debug, PartialEq)]
pub struct Gga {
    /// Two-letter talker id (`GP`, `GN`, `GL`, ...).
    pub talker: String,
    /// UTC time of day.
    pub time: Option<TimeOfDay>,
    /// Latitude in degrees, north positive.
    pub latitude_deg: Option<f64>,
    /// Longitude in degrees, east positive.
    pub longitude_deg: Option<f64>,
    /// GPS quality indicator (0 invalid, 1 GPS, 2 DGPS, 3 PPS, 4 RTK, 5 float RTK,
    /// 6 estimated, 7 manual, 8 simulation).
    pub quality: u8,
    /// Satellites in use.
    pub satellites: Option<u32>,
    /// Horizontal dilution of precision.
    pub hdop: Option<f64>,
    /// Altitude above mean sea level in metres.
    pub altitude_m: Option<f64>,
}

/// RMC: recommended minimum data (the only source of the date).
#[derive(Clone, Debug, PartialEq)]
pub struct Rmc {
    /// UTC time of day.
    pub time: Option<TimeOfDay>,
    /// `A` (valid) in the status field.
    pub valid: bool,
    /// UTC date.
    pub date: Option<Date>,
}

/// GNS: multi-constellation fix data.
#[derive(Clone, Debug, PartialEq)]
pub struct Gns {
    /// UTC time of day.
    pub time: Option<TimeOfDay>,
    /// Latitude in degrees, north positive.
    pub latitude_deg: Option<f64>,
    /// Longitude in degrees, east positive.
    pub longitude_deg: Option<f64>,
    /// One mode character per constellation (`N` no fix, `A`, `D`, `P`, `R`, `F`, `E`, `M`, `S`).
    pub mode: String,
    /// Satellites in use.
    pub satellites: Option<u32>,
    /// Horizontal dilution of precision.
    pub hdop: Option<f64>,
    /// Altitude above mean sea level in metres.
    pub altitude_m: Option<f64>,
}

/// GSA: dilution of precision and active satellites.
#[derive(Clone, Debug, PartialEq)]
pub struct Gsa {
    /// Fix type: 1 none, 2 two-dimensional, 3 three-dimensional.
    pub fix_type: u8,
    /// Horizontal dilution of precision.
    pub hdop: Option<f64>,
}

/// A parsed sentence.
#[derive(Clone, Debug, PartialEq)]
pub enum Sentence {
    /// Fix data.
    Gga(Gga),
    /// Recommended minimum data.
    Rmc(Rmc),
    /// Multi-constellation fix data.
    Gns(Gns),
    /// Dilution of precision.
    Gsa(Gsa),
}

/// XOR of the payload bytes between `$` and `*`.
#[must_use]
pub fn checksum(payload: &str) -> u8 {
    payload.bytes().fold(0, |acc, byte| acc ^ byte)
}

/// Parse one NMEA 0183 line (with or without trailing `\r\n`).
pub fn parse_sentence(line: &str) -> Result<Sentence, NmeaError> {
    let line = line.trim();
    let body = line
        .strip_prefix('$')
        .or_else(|| line.strip_prefix('!'))
        .ok_or(NmeaError::NotNmea)?;
    let (payload, sum) = body.rsplit_once('*').ok_or(NmeaError::NotNmea)?;
    let expected = u8::from_str_radix(sum, 16).map_err(|_| NmeaError::Checksum)?;
    if sum.len() != 2 || checksum(payload) != expected {
        return Err(NmeaError::Checksum);
    }
    let fields: Vec<&str> = payload.split(',').collect();
    let address = fields[0];
    if address.len() < 5 || !address.is_ascii() {
        return Err(NmeaError::NotNmea);
    }
    let (talker, kind) = address.split_at(address.len() - 3);
    match kind {
        "GGA" => parse_gga(talker, &fields),
        "RMC" => parse_rmc(&fields),
        "GNS" => parse_gns(&fields),
        "GSA" => parse_gsa(&fields),
        other => Err(NmeaError::Unsupported(other.to_owned())),
    }
}

fn field<'a>(fields: &[&'a str], index: usize) -> &'a str {
    fields.get(index).copied().unwrap_or("")
}

fn number<T: std::str::FromStr>(
    fields: &[&str],
    index: usize,
    name: &'static str,
) -> Result<Option<T>, NmeaError> {
    let text = field(fields, index);
    if text.is_empty() {
        return Ok(None);
    }
    text.parse()
        .map(Some)
        .map_err(|_| NmeaError::Malformed(name))
}

fn finite(value: Option<f64>, name: &'static str) -> Result<Option<f64>, NmeaError> {
    match value {
        Some(v) if !v.is_finite() => Err(NmeaError::Malformed(name)),
        other => Ok(other),
    }
}

/// `hhmmss[.sss]` to a time of day.
fn time_of_day(text: &str) -> Result<Option<TimeOfDay>, NmeaError> {
    if text.is_empty() {
        return Ok(None);
    }
    let bad = NmeaError::Malformed("time");
    if text.len() < 6 || !text.is_char_boundary(6) {
        return Err(bad);
    }
    let (hms, fraction) = text.split_at(6);
    let digits = |range: std::ops::Range<usize>| -> Result<i8, NmeaError> {
        hms[range]
            .parse::<i8>()
            .map_err(|_| NmeaError::Malformed("time"))
    };
    let nanos = if fraction.is_empty() {
        0
    } else {
        let digits_only = fraction
            .strip_prefix('.')
            .ok_or(NmeaError::Malformed("time"))?;
        if digits_only.is_empty() || !digits_only.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad);
        }
        let mut padded: String = digits_only.chars().take(9).collect();
        while padded.len() < 9 {
            padded.push('0');
        }
        padded
            .parse::<i32>()
            .map_err(|_| NmeaError::Malformed("time"))?
    };
    Time::new(digits(0..2)?, digits(2..4)?, digits(4..6)?, nanos)
        .map(|time| Some(TimeOfDay(time)))
        .map_err(|_| NmeaError::Malformed("time"))
}

/// `ddmmyy` to a date (years 80 to 99 are 19xx, the rest 20xx).
fn date(text: &str) -> Result<Option<Date>, NmeaError> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() != 6 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(NmeaError::Malformed("date"));
    }
    let part = |range: std::ops::Range<usize>| -> i16 { text[range].parse().unwrap_or(0) };
    let yy = part(4..6);
    let year = if yy >= 80 { 1900 + yy } else { 2000 + yy };
    let day = i8::try_from(part(0..2)).map_err(|_| NmeaError::Malformed("date"))?;
    let month = i8::try_from(part(2..4)).map_err(|_| NmeaError::Malformed("date"))?;
    Date::new(year, month, day)
        .map(Some)
        .map_err(|_| NmeaError::Malformed("date"))
}

/// `[d]ddmm.mmmm` plus hemisphere to signed degrees.
fn coordinate(
    value: &str,
    hemisphere: &str,
    degree_digits: usize,
    name: &'static str,
) -> Result<Option<f64>, NmeaError> {
    if value.is_empty() {
        return Ok(None);
    }
    let bad = NmeaError::Malformed(name);
    if value.len() <= degree_digits + 2 || !value.is_char_boundary(degree_digits) {
        return Err(bad);
    }
    let (degrees, minutes) = value.split_at(degree_digits);
    let degrees: f64 = degrees.parse().map_err(|_| NmeaError::Malformed(name))?;
    let minutes: f64 = minutes.parse().map_err(|_| NmeaError::Malformed(name))?;
    if !(0.0..60.0).contains(&minutes) {
        return Err(bad);
    }
    let magnitude = degrees + minutes / 60.0;
    match hemisphere {
        "N" | "E" => Ok(Some(magnitude)),
        "S" | "W" => Ok(Some(-magnitude)),
        _ => Err(NmeaError::Malformed(name)),
    }
}

fn position(fields: &[&str], lat: usize) -> Result<(Option<f64>, Option<f64>), NmeaError> {
    let latitude = coordinate(field(fields, lat), field(fields, lat + 1), 2, "latitude")?;
    let longitude = coordinate(
        field(fields, lat + 2),
        field(fields, lat + 3),
        3,
        "longitude",
    )?;
    if latitude.is_some_and(|v| v.abs() > 90.0) {
        return Err(NmeaError::Malformed("latitude"));
    }
    if longitude.is_some_and(|v| v.abs() > 180.0) {
        return Err(NmeaError::Malformed("longitude"));
    }
    Ok((latitude, longitude))
}

fn parse_gga(talker: &str, fields: &[&str]) -> Result<Sentence, NmeaError> {
    let (latitude_deg, longitude_deg) = position(fields, 2)?;
    Ok(Sentence::Gga(Gga {
        talker: talker.to_owned(),
        time: time_of_day(field(fields, 1))?,
        latitude_deg,
        longitude_deg,
        quality: number(fields, 6, "quality")?.unwrap_or(0),
        satellites: number(fields, 7, "satellites")?,
        hdop: finite(number(fields, 8, "hdop")?, "hdop")?,
        altitude_m: finite(number(fields, 9, "altitude")?, "altitude")?,
    }))
}

fn parse_rmc(fields: &[&str]) -> Result<Sentence, NmeaError> {
    Ok(Sentence::Rmc(Rmc {
        time: time_of_day(field(fields, 1))?,
        valid: field(fields, 2) == "A",
        date: date(field(fields, 9))?,
    }))
}

fn parse_gns(fields: &[&str]) -> Result<Sentence, NmeaError> {
    let (latitude_deg, longitude_deg) = position(fields, 2)?;
    Ok(Sentence::Gns(Gns {
        time: time_of_day(field(fields, 1))?,
        latitude_deg,
        longitude_deg,
        mode: field(fields, 6).to_owned(),
        satellites: number(fields, 7, "satellites")?,
        hdop: finite(number(fields, 8, "hdop")?, "hdop")?,
        altitude_m: finite(number(fields, 9, "altitude")?, "altitude")?,
    }))
}

fn parse_gsa(fields: &[&str]) -> Result<Sentence, NmeaError> {
    Ok(Sentence::Gsa(Gsa {
        fix_type: number(fields, 2, "fix type")?.unwrap_or(1),
        hdop: finite(number(fields, 16, "hdop")?, "hdop")?,
    }))
}

/// Maps the GGA quality indicator; `Err` for the values that are never a real fix.
fn quality_of_gga(quality: u8) -> Result<FixQuality, NoFix> {
    match quality {
        0 => Err(NoFix::Invalid),
        1 => Ok(FixQuality::Gps),
        2 => Ok(FixQuality::Dgps),
        3 => Ok(FixQuality::Pps),
        4 => Ok(FixQuality::RtkFixed),
        5 => Ok(FixQuality::RtkFloat),
        6 => Ok(FixQuality::Estimated),
        _ => Err(NoFix::Untrusted),
    }
}

/// Best mode of a GNS mode string: any constellation with a real fix wins.
fn quality_of_gns(mode: &str) -> Result<FixQuality, NoFix> {
    let mut result = if mode.is_empty() || mode.chars().all(|c| c == 'N') {
        Err(NoFix::Invalid)
    } else {
        Err(NoFix::Untrusted)
    };
    for c in mode.chars() {
        let quality = match c {
            'A' => FixQuality::Gps,
            'D' => FixQuality::Dgps,
            'P' => FixQuality::Pps,
            'R' => FixQuality::RtkFixed,
            'F' => FixQuality::RtkFloat,
            'E' => FixQuality::Estimated,
            _ => continue,
        };
        result = Ok(quality);
        if quality != FixQuality::Estimated {
            break;
        }
    }
    result
}

/// What one line contributed.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// A usable position.
    Fix(Fix),
    /// A fix sentence without a usable position.
    NoFix(NoFix),
    /// A valid sentence that carries no position (RMC, GSA).
    Ignored,
}

/// Turns the sentence stream into fixes.
///
/// GGA and GNS sentences produce the position. The date comes from the last RMC; HDOP falls back
/// to the last GSA when the fix sentence leaves it empty.
#[derive(Clone, Debug, Default)]
pub struct NmeaAccumulator {
    rmc: Option<(Date, Time)>,
    gsa_hdop: Option<f64>,
}

impl NmeaAccumulator {
    /// A fresh accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one line received at `received_at`.
    ///
    /// # Errors
    /// Bad checksums, non-NMEA lines, malformed fields and sentence types this parser skips.
    pub fn push_line(
        &mut self,
        line: &str,
        received_at: jiff::Timestamp,
    ) -> Result<Outcome, NmeaError> {
        Ok(self.push(parse_sentence(line)?, received_at))
    }

    /// Feed one parsed sentence.
    pub fn push(&mut self, sentence: Sentence, received_at: jiff::Timestamp) -> Outcome {
        match sentence {
            Sentence::Rmc(rmc) => {
                if rmc.valid
                    && let (Some(date), Some(TimeOfDay(time))) = (rmc.date, rmc.time)
                {
                    self.rmc = Some((date, time));
                }
                Outcome::Ignored
            }
            Sentence::Gsa(gsa) => {
                self.gsa_hdop = gsa.hdop.filter(|_| gsa.fix_type >= 2);
                Outcome::Ignored
            }
            Sentence::Gga(gga) => {
                let quality = match quality_of_gga(gga.quality) {
                    Ok(quality) => quality,
                    Err(reason) => return Outcome::NoFix(reason),
                };
                self.finish(
                    quality,
                    (gga.latitude_deg, gga.longitude_deg),
                    gga.altitude_m,
                    gga.time,
                    gga.satellites,
                    gga.hdop,
                    received_at,
                )
            }
            Sentence::Gns(gns) => {
                let quality = match quality_of_gns(&gns.mode) {
                    Ok(quality) => quality,
                    Err(reason) => return Outcome::NoFix(reason),
                };
                self.finish(
                    quality,
                    (gns.latitude_deg, gns.longitude_deg),
                    gns.altitude_m,
                    gns.time,
                    gns.satellites,
                    gns.hdop,
                    received_at,
                )
            }
        }
    }

    #[allow(clippy::too_many_arguments)] // The fields of one fix sentence.
    fn finish(
        &self,
        quality: FixQuality,
        position: (Option<f64>, Option<f64>),
        altitude_m: Option<f64>,
        time: Option<TimeOfDay>,
        satellites: Option<u32>,
        hdop: Option<f64>,
        received_at: jiff::Timestamp,
    ) -> Outcome {
        let (Some(latitude_deg), Some(longitude_deg)) = position else {
            return Outcome::NoFix(NoFix::Incomplete);
        };
        let Some(elevation_m) = altitude_m else {
            return Outcome::NoFix(NoFix::TwoDimensional);
        };
        Outcome::Fix(Fix {
            latitude_deg,
            longitude_deg,
            elevation_m,
            utc: self.utc_of(time),
            quality,
            satellites,
            hdop: hdop.or(self.gsa_hdop),
            received_at,
        })
    }

    /// Combine a time of day with the date of the last RMC, correcting a midnight rollover
    /// between the two sentences.
    fn utc_of(&self, time: Option<TimeOfDay>) -> Option<jiff::Timestamp> {
        let TimeOfDay(time) = time?;
        let (date, rmc_time) = self.rmc?;
        let reference =
            DateTime::from_parts(date, rmc_time).to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let candidate = DateTime::from_parts(date, time).to_zoned_datetime(jiff::tz::TimeZone::UTC);
        let (reference, candidate) = (reference.ok()?, candidate.ok()?);
        let delta = candidate.timestamp().as_second() - reference.timestamp().as_second();
        let adjusted = if delta > 12 * 3600 {
            candidate
                .timestamp()
                .checked_sub(jiff::SignedDuration::from_hours(24))
        } else if delta < -12 * 3600 {
            candidate
                .timestamp()
                .checked_add(jiff::SignedDuration::from_hours(24))
        } else {
            Ok(candidate.timestamp())
        };
        adjusted.ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wrap `payload` in `$...*hh`.
    fn sentence(payload: &str) -> String {
        format!("${payload}*{:02X}\r\n", checksum(payload))
    }

    const NOW: &str = "2027-03-20T22:00:00Z";

    fn now() -> jiff::Timestamp {
        NOW.parse().unwrap()
    }

    // Recorded from a u-blox NEO-M8N (talker GN, GGA + RMC + GSA).
    const UBLOX: &[&str] = &[
        "$GNRMC,123519.00,A,4807.03800,N,01131.00000,E,0.020,,200327,,,A*67\r\n",
        "$GNGGA,123519.00,4807.03800,N,01131.00000,E,1,09,0.98,545.40,M,47.00,M,,*46\r\n",
        "$GNGSA,A,3,02,05,12,15,19,25,29,,,,,,1.62,0.98,1.29*16\r\n",
    ];

    // Recorded from a SiRF-III receiver (GPGGA/GPRMC with a differential fix).
    const SIRF: &[&str] = &[
        "$GPRMC,081836,A,3751.6500,S,14507.3600,E,000.0,360.0,130998,011.3,E*62\r\n",
        "$GPGGA,081836,3751.6500,S,14507.3600,E,2,07,1.3,102.5,M,-25.0,M,,0000*70\r\n",
    ];

    #[test]
    fn computes_the_documented_example_checksum() {
        assert_eq!(
            checksum("GPGGA,123519,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,"),
            0x47
        );
    }

    #[test]
    fn ublox_log_gives_the_expected_fix() {
        let mut acc = NmeaAccumulator::new();
        let mut fix = None;
        for line in UBLOX {
            if let Outcome::Fix(f) = acc.push_line(line, now()).unwrap_or_else(|e| {
                panic!("{line}: {e}");
            }) {
                fix = Some(f);
            }
        }
        let fix = fix.expect("a fix");
        assert!(
            (fix.latitude_deg - 48.117_3).abs() < 1e-6,
            "{}",
            fix.latitude_deg
        );
        assert!((fix.longitude_deg - 11.516_666_7).abs() < 1e-6);
        assert!((fix.elevation_m - 545.4).abs() < 1e-9);
        assert_eq!(fix.quality, FixQuality::Gps);
        assert_eq!(fix.satellites, Some(9));
        assert_eq!(fix.hdop, Some(0.98));
        assert_eq!(fix.utc, Some("2027-03-20T12:35:19Z".parse().unwrap()));
        assert_eq!(fix.received_at, now());
    }

    #[test]
    fn sirf_log_gives_a_southern_differential_fix() {
        let mut acc = NmeaAccumulator::new();
        let mut fix = None;
        for line in SIRF {
            if let Outcome::Fix(f) = acc.push_line(line, now()).unwrap() {
                fix = Some(f);
            }
        }
        let fix = fix.expect("a fix");
        assert!(
            (fix.latitude_deg + 37.860_833).abs() < 1e-5,
            "{}",
            fix.latitude_deg
        );
        assert!((fix.longitude_deg - 145.122_666_7).abs() < 1e-5);
        assert_eq!(fix.quality, FixQuality::Dgps);
        assert_eq!(fix.utc, Some("1998-09-13T08:18:36Z".parse().unwrap()));
    }

    #[test]
    fn a_bad_checksum_is_rejected() {
        let mut line = UBLOX[1].replace("*46", "*47");
        assert_eq!(parse_sentence(&line), Err(NmeaError::Checksum));
        line = UBLOX[1].replace("545.40", "545.41");
        assert_eq!(parse_sentence(&line), Err(NmeaError::Checksum));
        assert_eq!(parse_sentence("$GPGGA,1,2*ZZ"), Err(NmeaError::Checksum));
        // No checksum at all and no start character.
        assert_eq!(
            parse_sentence("$GPGGA,123519,4807.038,N"),
            Err(NmeaError::NotNmea)
        );
        assert_eq!(parse_sentence("hello"), Err(NmeaError::NotNmea));
    }

    #[test]
    fn no_fix_and_untrusted_sentences_are_rejected() {
        let mut acc = NmeaAccumulator::new();
        let none = sentence("GPGGA,123519,,,,,0,00,99.99,,M,,M,,");
        assert_eq!(
            acc.push_line(&none, now()).unwrap(),
            Outcome::NoFix(NoFix::Invalid)
        );
        let simulated = sentence("GPGGA,123519,4807.038,N,01131.000,E,8,08,0.9,545.4,M,46.9,M,,");
        assert_eq!(
            acc.push_line(&simulated, now()).unwrap(),
            Outcome::NoFix(NoFix::Untrusted)
        );
        let manual = sentence("GPGGA,123519,4807.038,N,01131.000,E,7,08,0.9,545.4,M,46.9,M,,");
        assert_eq!(
            acc.push_line(&manual, now()).unwrap(),
            Outcome::NoFix(NoFix::Untrusted)
        );
        let empty = sentence("GPGGA,123519,,,,,1,08,0.9,545.4,M,46.9,M,,");
        assert_eq!(
            acc.push_line(&empty, now()).unwrap(),
            Outcome::NoFix(NoFix::Incomplete)
        );
        let gns = sentence("GNGNS,123519.00,,,,,NN,00,99.99,,,,");
        assert_eq!(
            acc.push_line(&gns, now()).unwrap(),
            Outcome::NoFix(NoFix::Invalid)
        );
        let void = sentence("GPRMC,123519,V,,,,,,,200327,,");
        assert_eq!(acc.push_line(&void, now()).unwrap(), Outcome::Ignored);
    }

    #[test]
    fn gns_takes_the_best_constellation_and_hdop_falls_back_to_gsa() {
        let mut acc = NmeaAccumulator::new();
        acc.push_line(&sentence("GNGSA,A,3,02,05,,,,,,,,,,,1.6,1.10,1.2"), now())
            .unwrap();
        let gns = sentence("GNGNS,092751.00,5321.6802,N,00630.3371,W,NA,10,,61.7,55.3,,");
        let Outcome::Fix(fix) = acc.push_line(&gns, now()).unwrap() else {
            panic!("expected a fix");
        };
        assert!((fix.latitude_deg - 53.361_336_7).abs() < 1e-6);
        assert!((fix.longitude_deg + 6.505_618_3).abs() < 1e-6);
        assert_eq!(fix.hdop, Some(1.10));
        assert_eq!(fix.utc, None, "no RMC date yet");
    }

    #[test]
    fn midnight_rollover_between_rmc_and_gga_keeps_the_date_consistent() {
        let mut acc = NmeaAccumulator::new();
        acc.push_line(
            &sentence("GPRMC,235959,A,4807.038,N,01131.000,E,0,0,200327,,"),
            now(),
        )
        .unwrap();
        let gga = sentence("GPGGA,000000,4807.038,N,01131.000,E,1,08,0.9,545.4,M,46.9,M,,");
        let Outcome::Fix(fix) = acc.push_line(&gga, now()).unwrap() else {
            panic!("expected a fix");
        };
        assert_eq!(fix.utc, Some("2027-03-21T00:00:00Z".parse().unwrap()));
    }

    #[test]
    fn unsupported_and_garbled_fields_are_errors() {
        assert_eq!(
            parse_sentence(&sentence("GPGSV,1,1,00")),
            Err(NmeaError::Unsupported("GSV".into()))
        );
        assert_eq!(
            parse_sentence(&sentence(
                "GPGGA,12,4807.038,N,01131.000,E,1,08,0.9,5,M,,M,,"
            )),
            Err(NmeaError::Malformed("time"))
        );
        assert_eq!(
            parse_sentence(&sentence(
                "GPGGA,123519,9907.038,N,01131.000,E,1,08,0.9,5,M,,M,,"
            )),
            Err(NmeaError::Malformed("latitude"))
        );
        assert_eq!(
            parse_sentence(&sentence(
                "GPGGA,123519,4807.038,X,01131.000,E,1,08,0.9,5,M,,M,,"
            )),
            Err(NmeaError::Malformed("latitude"))
        );
    }
}
