// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Time scales: UTC to TAI/TT through an embedded leap-second table.
//!
//! UT1 is approximated by UTC (|UT1-UTC| < 0.9 s) unless the caller supplies DUT1.

use jiff::Timestamp;

/// Unix time at JD 2451545.0 on the TT-continuous count.
const UNIX_AT_J2000_JD: i64 = 946_728_000;
/// TT - TAI in seconds.
const TT_MINUS_TAI: f64 = 32.184;

/// (Unix time of the change, TAI-UTC in seconds after it). First entry: 1972-01-01.
const LEAP_SECONDS: [(i64, i32); 28] = [
    (63_072_000, 10),
    (78_796_800, 11),
    (94_694_400, 12),
    (126_230_400, 13),
    (157_766_400, 14),
    (189_302_400, 15),
    (220_924_800, 16),
    (252_460_800, 17),
    (283_996_800, 18),
    (315_532_800, 19),
    (362_793_600, 20),
    (394_329_600, 21),
    (425_865_600, 22),
    (489_024_000, 23),
    (567_993_600, 24),
    (631_152_000, 25),
    (662_688_000, 26),
    (709_948_800, 27),
    (741_484_800, 28),
    (773_020_800, 29),
    (820_454_400, 30),
    (867_715_200, 31),
    (915_148_800, 32),
    (1_136_073_600, 33),
    (1_230_768_000, 34),
    (1_341_100_800, 35),
    (1_435_708_800, 36),
    (1_483_228_800, 37),
];

/// TAI-UTC in seconds at the given Unix time (10 s before 1972, 37 s from 2017-01-01 until the table is updated).
#[must_use]
pub fn tai_minus_utc(unix_s: i64) -> i32 {
    LEAP_SECONDS
        .iter()
        .rev()
        .find(|(u, _)| unix_s >= *u)
        .map_or(10, |(_, d)| *d)
}

/// TT−UTC in seconds, using the embedded leap-second table.
#[must_use]
pub fn tt_minus_utc(t: Timestamp) -> f64 {
    f64::from(tai_minus_utc(t.as_second())) + TT_MINUS_TAI
}
/// TT days since J2000.0 (JD 2451545.0 TT).
#[must_use]
pub(crate) fn tt_days_since_j2000(t: Timestamp) -> f64 {
    let sec = t.as_second();
    let whole = sec - UNIX_AT_J2000_JD + i64::from(tai_minus_utc(sec));
    #[allow(clippy::cast_precision_loss)]
    let s = whole as f64 + TT_MINUS_TAI + f64::from(t.subsec_nanosecond()) * 1e-9;
    s / 86_400.0
}

/// UT1 days since J2000.0, taking UT1 = UTC + `dut1_s`.
#[must_use]
pub(crate) fn ut1_days_since_j2000(t: Timestamp, dut1_s: f64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let s = (t.as_second() - UNIX_AT_J2000_JD) as f64
        + f64::from(t.subsec_nanosecond()) * 1e-9
        + dut1_s;
    s / 86_400.0
}

/// Julian Date on the TT scale.
#[must_use]
pub fn julian_date_tt(t: Timestamp) -> f64 {
    2_451_545.0 + tt_days_since_j2000(t)
}

/// Julian centuries of TT since J2000.0.
#[must_use]
pub(crate) fn tt_centuries(t: Timestamp) -> f64 {
    tt_days_since_j2000(t) / 36_525.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leap_table_matches_civil_dates() {
        for (u, _) in LEAP_SECONDS {
            let ts = Timestamp::from_second(u).unwrap();
            let z = ts.to_zoned_datetime(jiff::tz::TimeZone::UTC);
            assert_eq!(z.day(), 1);
            assert!(z.month() == 1 || z.month() == 7);
            assert_eq!((z.hour(), z.minute(), z.second()), (0, 0, 0));
        }
        assert_eq!(tai_minus_utc(1_700_000_000), 37);
        assert_eq!(tai_minus_utc(1_483_228_799), 36);
    }

    #[test]
    fn j2000_epoch() {
        // 2000-01-01 11:58:55.816 UTC is exactly J2000.0 TT.
        let t: Timestamp = "2000-01-01T11:58:55.816Z".parse().unwrap();
        assert!((julian_date_tt(t) - 2_451_545.0).abs() < 1e-9);
    }
}
