// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Interpolation of UT1-UTC from a local IERS `finals2000A` cache.
//!
//! Format: <https://maia.usno.navy.mil/ser7/readme.finals2000A>.

use std::io::{self, BufRead, Read};

use jiff::Timestamp;

use crate::time::{tai_minus_utc, tt_minus_utc};

const MJD_UNIX_EPOCH: i32 = 40_587;
const SECONDS_PER_DAY: i32 = 86_400;
const MAX_TABLE_BYTES: u64 = 16 * 1024 * 1024;

/// Quality of a requested Earth rotation correction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dut1Source {
    /// Final IERS Bulletin B measurements.
    Final,
    /// Measured IERS Bulletin A values.
    Observed,
    /// IERS Bulletin A prediction.
    Predicted,
    /// Derived from a supplied estimate of TT−UT1.
    DeltaTEstimate,
    /// UT1 was approximated by UTC.
    UtcApproximation,
}

/// UTC-to-UT1 correction and the quality of its source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Dut1 {
    /// Seconds to add to UTC to obtain UT1.
    pub seconds: f64,
    /// The least certain source used to obtain the correction.
    pub source: Dut1Source,
}

impl Dut1 {
    /// Obtain a fallback correction from a supplied TT−UT1 estimate, in seconds.
    ///
    /// Estimates outside the current UTC system's 0.9-second tolerance are rejected.
    #[must_use]
    pub fn from_delta_t(at: Timestamp, delta_t_seconds: f64) -> Option<Self> {
        let seconds = tt_minus_utc(at) - delta_t_seconds;
        (at.as_second() >= 63_072_000 && (-0.9..=0.9).contains(&seconds)).then_some(Self {
            seconds,
            source: Dut1Source::DeltaTEstimate,
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    mjd: f64,
    correction: Dut1,
}

/// Immutable in-memory cache of the observed and predicted values in a local IERS bulletin.
///
/// Read a replacement cache before exchanging it with a live cache so that failed reads
/// leave the previous valid measurements available. No network calls are made.
#[derive(Clone, Debug)]
pub struct IersCache {
    samples: Vec<Sample>,
}

impl IersCache {
    /// Parse the USNO/IERS `finals2000A.all`, `.data` or `.daily` format.
    ///
    /// Bulletin B takes precedence over Bulletin A on days where both are available.
    /// Empty lines and dates without data at the end of the prediction table are ignored.
    ///
    /// # Errors
    ///
    /// Returns an I/O error for unreadable input, malformed measurements, duplicate or
    /// unordered dates, an empty table or a file larger than 16 MiB.
    pub fn read(input: impl BufRead) -> io::Result<Self> {
        let mut contents = String::new();
        input
            .take(MAX_TABLE_BYTES + 1)
            .read_to_string(&mut contents)?;
        if contents.len() as u64 > MAX_TABLE_BYTES {
            return Err(invalid("IERS table is too large"));
        }

        let mut samples: Vec<Sample> = Vec::new();
        for (line_index, line) in contents.lines().enumerate() {
            let line_number = line_index + 1;
            if let Some(sample) = parse_line(line)
                .map_err(|detail| invalid(format!("IERS line {line_number}: {detail}")))?
            {
                if samples.last().is_some_and(|last| last.mjd >= sample.mjd) {
                    return Err(invalid(format!(
                        "unordered IERS date on line {line_number}"
                    )));
                }
                samples.push(sample);
            }
        }
        if samples.is_empty() {
            return Err(invalid("IERS table contains no UT1-UTC measurements"));
        }
        Ok(Self { samples })
    }

    /// Interpolate UT1-UTC between adjacent days. Returns none outside the table or in a gap.
    #[must_use]
    pub fn dut1(&self, at: Timestamp) -> Option<Dut1> {
        let utc_day = mjd_utc(at);
        let index = match self
            .samples
            .binary_search_by(|sample| sample.mjd.total_cmp(&utc_day))
        {
            Ok(index) => return Some(self.samples[index].correction),
            Err(index) => index,
        };
        let before = self.samples.get(index.checked_sub(1)?)?;
        let after = self.samples.get(index)?;
        let span = after.mjd - before.mjd;
        if span > 1.0 {
            return None;
        }

        // UT1−TAI is continuous across a positive leap second. Remove TAI−UTC from the
        // endpoints before interpolating, then add the prevailing offset at the query time.
        let before_ut1_tai = before.correction.seconds - leap_offset(before.mjd);
        let after_ut1_tai = after.correction.seconds - leap_offset(after.mjd);
        let fraction = (utc_day - before.mjd) / span;
        let seconds = (after_ut1_tai - before_ut1_tai).mul_add(
            fraction,
            before_ut1_tai + f64::from(tai_minus_utc(at.as_second())),
        );
        Some(Dut1 {
            seconds,
            source: before.correction.source.max(after.correction.source),
        })
    }
}

fn invalid(detail: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, detail.into())
}

fn parse_line(line: &str) -> Result<Option<Sample>, &'static str> {
    if line.trim().is_empty() {
        return Ok(None);
    }
    if !line.is_ascii() || line.len() < 15 {
        return Err("invalid fixed-width line");
    }
    // Column positions follow the USNO readme.finals2000A format documentation.
    let mjd: f64 = line[7..15].trim().parse().map_err(|_| "invalid UTC MJD")?;
    if !(41_000.0..100_000.0).contains(&mjd) {
        return Err("UTC MJD is out of range");
    }
    let a = line.get(58..68).unwrap_or_default().trim();
    let b = line.get(154..165).unwrap_or_default().trim();
    let (field, source) = if !b.is_empty() {
        (b, Dut1Source::Final)
    } else if !a.is_empty() {
        match line.as_bytes()[57] {
            b'I' => (a, Dut1Source::Observed),
            b'P' => (a, Dut1Source::Predicted),
            _ => return Err("invalid IERS observation/prediction flag"),
        }
    } else if line[15..].trim().is_empty() || line.get(57..58).is_none_or(|flag| flag == " ") {
        return Ok(None);
    } else {
        return Err("missing UT1-UTC value");
    };
    let seconds: f64 = field.parse().map_err(|_| "invalid UT1-UTC value")?;
    if !(-1.0..=1.0).contains(&seconds) {
        return Err("UT1-UTC is out of range");
    }
    Ok(Some(Sample {
        mjd,
        correction: Dut1 { seconds, source },
    }))
}

fn mjd_utc(at: Timestamp) -> f64 {
    let seconds = at.as_second();
    let days = seconds.div_euclid(i64::from(SECONDS_PER_DAY)) + i64::from(MJD_UNIX_EPOCH);
    #[allow(clippy::cast_precision_loss)]
    let fraction = (seconds.rem_euclid(i64::from(SECONDS_PER_DAY)) as f64
        + f64::from(at.subsec_nanosecond()) * 1e-9)
        / f64::from(SECONDS_PER_DAY);
    #[allow(clippy::cast_precision_loss)]
    let days = days as f64;
    days + fraction
}

fn leap_offset(mjd: f64) -> f64 {
    // The documented MJD bounds are well inside the range of integral Unix seconds.
    #[allow(clippy::cast_possible_truncation)]
    let unix_seconds =
        ((mjd - f64::from(MJD_UNIX_EPOCH)) * f64::from(SECONDS_PER_DAY)).round() as i64;
    f64::from(tai_minus_utc(unix_seconds))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Astrometry;
    use std::fmt::Write as _;

    fn row(mjd: u32, a_flag: char, a: f64, b: Option<f64>) -> String {
        let mut line = format!("       {:>8.2}{:42}{a_flag}{a:>10.7}", f64::from(mjd), "");
        if let Some(b) = b {
            write!(line, "{:86}{b:>11.7}", "").unwrap();
        }
        line
    }

    #[test]
    fn bulletin_b_precedes_a_and_leap_second_is_not_smeared() {
        // 2016-12-31 and 2017-01-01 straddle a positive leap second.
        let data = [
            row(57_753, 'I', -0.409, Some(-0.4)),
            row(57_754, 'P', 0.59, None),
            "       57755.00".to_owned(),
        ]
        .join("\n");
        let cache = IersCache::read(data.as_bytes()).unwrap();
        let midnight = "2016-12-31T00:00:00Z".parse().unwrap();
        let midday = "2016-12-31T12:00:00Z".parse().unwrap();
        let following = "2017-01-01T00:00:00Z".parse().unwrap();
        let before = cache.dut1(midnight).unwrap();
        assert!((before.seconds + 0.4).abs() < 1e-12);
        assert_eq!(before.source, Dut1Source::Final);
        let during = cache.dut1(midday).unwrap();
        assert!((during.seconds + 0.405).abs() < 1e-12);
        assert_eq!(during.source, Dut1Source::Predicted);
        assert!((cache.dut1(following).unwrap().seconds - 0.59).abs() < 1e-12);
        assert!(
            cache
                .dut1("2017-01-01T12:00:00Z".parse().unwrap())
                .is_none()
        );
    }

    #[test]
    fn gaps_and_invalid_rows_fall_back_or_error() {
        let data = [row(57_755, 'I', 0.59, None), row(57_757, 'I', 0.58, None)].join("\n");
        let cache = IersCache::read(data.as_bytes()).unwrap();
        let gap = "2017-01-03T00:00:00Z".parse().unwrap();
        assert!(cache.dut1(gap).is_none());
        let (_, fallback) = Astrometry::from_iers(gap, Some(&cache), Some(69.0));
        assert_eq!(fallback.source, Dut1Source::DeltaTEstimate);
        assert!((fallback.seconds - 0.184).abs() < 1e-12);
        let (_, fallback) = Astrometry::from_iers(gap, Some(&cache), Some(f64::NAN));
        assert_eq!(fallback.source, Dut1Source::UtcApproximation);
        assert!(IersCache::read(row(57_755, 'X', 0.59, None).as_bytes()).is_err());
        let duplicates = [row(57_755, 'I', 0.59, None), row(57_755, 'I', 0.58, None)].join("\n");
        assert!(IersCache::read(duplicates.as_bytes()).is_err());
    }
}
