// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXDevice.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/TelescopeSDKs/OnStepXSDK/OnStepXDevice.Commands.cs

//! Numbers on the wire.

/// `HH:MM:SS`, `sDD*MM:SS` and the short `HH:MM.T` and `sDD*MM`, each field after the first a
/// 60th of the one before. The LX200 degree sign 0xDF arrives as `ß`.
pub(crate) fn parse_sexagesimal(text: &str) -> Option<f64> {
    let text = text.trim();
    let negative = text.starts_with('-');
    let text = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut value = 0.0;
    let mut unit = 1.0;
    let mut fields = 0;
    for field in text.split([':', '*', '\'', '"', ' ', '°', 'ß']) {
        if field.is_empty() {
            continue;
        }
        fields += 1;
        if fields > 3 || !field.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return None;
        }
        value += field.parse::<f64>().ok()? / unit;
        unit *= 60.0;
    }
    (fields > 0).then_some(if negative { -value } else { value })
}

/// Whole degrees and minutes of `|value|` and the seconds rounded to `decimals`, with carry.
#[expect(clippy::cast_sign_loss, reason = "the value is not negative")]
fn split(value: f64, decimals: i32) -> (u32, u32, f64) {
    let value = value.abs();
    let mut degrees = value as u32;
    let mut minutes = ((value - f64::from(degrees)) * 60.0) as u32;
    let scale = 10_f64.powi(decimals);
    let seconds = ((value - f64::from(degrees)) * 60.0 - f64::from(minutes)) * 60.0;
    let mut seconds = (seconds * scale).round() / scale;
    if seconds >= 60.0 {
        seconds = 0.0;
        minutes += 1;
    }
    if minutes == 60 {
        minutes = 0;
        degrees += 1;
    }
    (degrees, minutes, seconds)
}

fn sign(value: f64) -> char {
    if value < 0.0 { '-' } else { '+' }
}

/// `HH:MM:SS.SSSS`, the finest form `:Sr` takes.
pub(crate) fn right_ascension(hours: f64) -> String {
    let (h, m, s) = split(hours.rem_euclid(24.0), 4);
    format!("{:02}:{m:02}:{s:07.4}", h % 24)
}

/// `sDD*MM:SS.SSS` for `:Sd`, also `-00*30:00.000`.
pub(crate) fn declination(degrees: f64) -> String {
    let (d, m, s) = split(degrees, 3);
    format!("{}{d:02}*{m:02}:{s:06.3}", sign(degrees))
}

/// `sDD:MM:S.SS` for `:St`.
pub(crate) fn site_latitude(degrees: f64) -> String {
    let (d, m, s) = split(degrees, 2);
    format!("{}{d:02}:{m:02}:{s:.2}", sign(degrees))
}

/// `DDD:MM:S.SS` for `:Sg`, 0 to 360 counted west.
pub(crate) fn site_longitude(west: f64) -> String {
    let (d, m, s) = split(west, 2);
    format!("{d:03}:{m:02}:{s:.2}")
}

/// The offset for `:SG`: what to add to local time for UTC, so the negated zone offset. Hours
/// take three characters including the sign, the controller knows 0, 30 and 45 minutes.
pub(crate) fn utc_offset(zone_seconds: i32) -> String {
    let to_utc = -zone_seconds;
    let hours = to_utc.unsigned_abs() / 3600;
    let mut minutes = to_utc.unsigned_abs() % 3600 / 60;
    if minutes > 30 {
        minutes = 45;
    }
    let lead = if to_utc < 0 { '-' } else { '0' };
    format!("{lead}{hours:02}:{minutes:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sexagesimal() {
        for (text, expected) in [
            ("04:00:15", 4.0 + 15.0 / 3600.0),
            ("+90*00:00", 90.0),
            ("-05*30:36", -(5.0 + 30.0 / 60.0 + 36.0 / 3600.0)),
            ("-00*30:00", -0.5),
            ("12:30.5", 12.0 + 30.5 / 60.0),
            ("+45*30", 45.5),
            ("+45ß30:00", 45.5),
        ] {
            assert!((parse_sexagesimal(text).unwrap() - expected).abs() < 1e-9);
        }
        for text in ["", "ab:cd", "1:2:3:4", "--5"] {
            assert_eq!(parse_sexagesimal(text), None);
        }
    }

    #[test]
    fn right_ascensions() {
        for (hours, expected) in [
            (4.0 + 15.0 / 3600.0, "04:00:15.0000"),
            (0.0, "00:00:00.0000"),
            (23.999_999_9, "23:59:59.9996"),
            (23.999_999_99, "00:00:00.0000"),
            (-1.0, "23:00:00.0000"),
            (12.5 + 29.6 / 3600.0, "12:30:29.6000"),
            (5.0 + 59.0 / 60.0 + 59.99996 / 3600.0, "06:00:00.0000"),
        ] {
            assert_eq!(right_ascension(hours), expected);
        }
    }

    #[test]
    fn declinations() {
        for (degrees, expected) in [
            (90.0, "+90*00:00.000"),
            (0.0, "+00*00:00.000"),
            (-(5.0 + 30.0 / 60.0 + 36.0 / 3600.0), "-05*30:36.000"),
            (-0.5, "-00*30:00.000"),
            (12.0 + 34.0 / 60.0 + 56.789 / 3600.0, "+12*34:56.789"),
            (-(9.0 + 59.0 / 60.0 + 59.9996 / 3600.0), "-10*00:00.000"),
        ] {
            assert_eq!(declination(degrees), expected);
        }
    }

    #[test]
    fn sites() {
        assert_eq!(site_latitude(48.0 + 40.0 / 60.0), "+48:40:0.00");
        assert_eq!(
            site_latitude(-(33.0 + 52.0 / 60.0 + 4.5 / 3600.0)),
            "-33:52:4.50"
        );
        assert_eq!(site_latitude(-0.5), "-00:30:0.00");
        assert_eq!(site_longitude(360.0 - (8.0 + 14.0 / 60.0)), "351:46:0.00");
        assert_eq!(site_longitude(70.5), "070:30:0.00");
    }

    #[test]
    fn utc_offsets() {
        for (hours, expected) in [
            (2.0, "-02:00"),
            (-5.0, "005:00"),
            (0.0, "000:00"),
            (5.5, "-05:30"),
            (5.75, "-05:45"),
            (0.5, "-00:30"),
            (-0.5, "000:30"),
            (-9.5, "009:30"),
        ] {
            assert_eq!(utc_offset((hours * 3600.0) as i32), expected);
        }
    }
}
