// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/SDK/CameraSDKs/EDSDK/EDSDKLocal.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/GPSDK/GPSDK.cs

//! Meaning of the EDSDK's codes, and sensor data of known models.

/// Shutter speed code of bulb.
pub(crate) const TV_BULB: u32 = 0x0c;
/// Exposure mode codes.
pub(crate) const AE_MANUAL: u32 = 3;
pub(crate) const AE_BULB: u32 = 4;
/// RAW formats without a JPEG file, the preferred one first.
pub(crate) const RAW_FORMATS: [u32; 2] = [0x0064_ff0f, 0x0063_ff0f];

/// `(ISO, code)`; the code 0 is Auto ISO.
const ISO: &[(i32, u32)] = &[
    (6, 0x28),
    (12, 0x30),
    (50, 0x40),
    (100, 0x48),
    (125, 0x4b),
    (160, 0x4d),
    (200, 0x50),
    (250, 0x53),
    (320, 0x55),
    (400, 0x58),
    (500, 0x5b),
    (640, 0x5d),
    (800, 0x60),
    (1000, 0x63),
    (1250, 0x65),
    (1600, 0x68),
    (2000, 0x6b),
    (2500, 0x6d),
    (3200, 0x70),
    (4000, 0x73),
    (5000, 0x75),
    (6400, 0x78),
    (8000, 0x7b),
    (10000, 0x7d),
    (12800, 0x80),
    (16000, 0x83),
    (20000, 0x85),
    (25600, 0x88),
    (32000, 0x8b),
    (40000, 0x8d),
    (51200, 0x90),
    (64000, 0x93),
    (80000, 0x95),
    (102_400, 0x98),
    (204_800, 0xa0),
    (409_600, 0xa8),
    (819_200, 0xb0),
];

/// `(code, seconds)`
const SHUTTER_SPEEDS: &[(u32, f64)] = &[
    (0x10, 30.0),
    (0x13, 25.0),
    (0x14, 20.0),
    (0x15, 20.0),
    (0x18, 15.0),
    (0x1b, 13.0),
    (0x1c, 10.0),
    (0x1d, 10.0),
    (0x20, 8.0),
    (0x24, 6.0),
    (0x23, 6.0),
    (0x25, 5.0),
    (0x28, 4.0),
    (0x2b, 3.2),
    (0x2c, 3.0),
    (0x2d, 2.5),
    (0x30, 2.0),
    (0x33, 1.6),
    (0x34, 1.5),
    (0x35, 1.3),
    (0x38, 1.0),
    (0x3b, 0.8),
    (0x3c, 0.7),
    (0x3d, 0.6),
    (0x40, 0.5),
    (0x43, 0.4),
    (0x44, 0.3),
    (0x45, 0.3),
    (0x48, 1.0 / 4.0),
    (0x4b, 1.0 / 5.0),
    (0x4c, 1.0 / 6.0),
    (0x4d, 1.0 / 6.0),
    (0x50, 1.0 / 8.0),
    (0x53, 1.0 / 10.0),
    (0x54, 1.0 / 10.0),
    (0x55, 1.0 / 13.0),
    (0x58, 1.0 / 15.0),
    (0x5b, 1.0 / 20.0),
    (0x5c, 1.0 / 20.0),
    (0x5d, 1.0 / 25.0),
    (0x60, 1.0 / 30.0),
    (0x63, 1.0 / 40.0),
    (0x64, 1.0 / 45.0),
    (0x65, 1.0 / 50.0),
    (0x68, 1.0 / 60.0),
    (0x6b, 1.0 / 80.0),
    (0x6c, 1.0 / 90.0),
    (0x6d, 1.0 / 100.0),
    (0x70, 1.0 / 125.0),
    (0x73, 1.0 / 160.0),
    (0x74, 1.0 / 180.0),
    (0x75, 1.0 / 200.0),
    (0x78, 1.0 / 250.0),
    (0x7b, 1.0 / 320.0),
    (0x7c, 1.0 / 350.0),
    (0x7d, 1.0 / 400.0),
    (0x80, 1.0 / 500.0),
    (0x83, 1.0 / 640.0),
    (0x84, 1.0 / 750.0),
    (0x85, 1.0 / 800.0),
    (0x88, 1.0 / 1000.0),
    (0x8b, 1.0 / 1250.0),
    (0x8c, 1.0 / 1500.0),
    (0x8d, 1.0 / 1600.0),
    (0x90, 1.0 / 2000.0),
    (0x93, 1.0 / 2500.0),
    (0x94, 1.0 / 3000.0),
    (0x95, 1.0 / 3200.0),
    (0x98, 1.0 / 4000.0),
    (0x9b, 1.0 / 5000.0),
    (0x9c, 1.0 / 6000.0),
    (0x9d, 1.0 / 6400.0),
    (0xa0, 1.0 / 8000.0),
];

/// `(model name, width, height, pixel size in micrometres)`, the Canon part of the table in
/// `ferrosky-dev-gphoto`.
const SENSORS: &[(&str, u32, u32, f64)] = &[
    ("Canon EOS 5D Mark IV", 6720, 4480, 5.36),
    ("Canon EOS 5D Mark III", 5760, 3840, 6.25),
    ("Canon EOS 5DS", 8688, 5792, 4.14),
    ("Canon EOS 5DS R", 8688, 5792, 4.14),
    ("Canon EOS R5", 8192, 5464, 4.39),
    ("Canon EOS R6", 5472, 3648, 6.56),
    ("Canon EOS R6 Mark II", 6000, 4000, 6.00),
    ("Canon EOS R6 Mark III", 6960, 4640, 5.16),
    ("Canon EOS R7", 6960, 4640, 3.20),
    ("Canon EOS R8", 6000, 4000, 6.00),
    ("Canon EOS R10", 6000, 4000, 3.72),
    ("Canon EOS R", 6720, 4480, 5.36),
    ("Canon EOS RP", 6240, 4160, 5.75),
    ("Canon EOS 6D Mark II", 6240, 4160, 5.75),
    ("Canon EOS 6D", 5472, 3648, 6.54),
    ("Canon EOS-1D X Mark III", 5472, 3648, 6.58),
    ("Canon EOS-1D X Mark II", 5472, 3648, 6.58),
    ("Canon EOS 550D", 5184, 3456, 4.30),
    ("Canon EOS Rebel T2i", 5184, 3456, 4.30),
    ("Canon EOS Kiss X4", 5184, 3456, 4.30),
];

/// The ISO of a code; `None` for Auto and unknown codes.
pub(crate) fn iso(code: u32) -> Option<i32> {
    ISO.iter().find(|(_, c)| *c == code).map(|(iso, _)| *iso)
}

/// Seconds of a shutter speed code; `None` for bulb and unknown codes.
pub(crate) fn shutter_speed(code: u32) -> Option<f64> {
    SHUTTER_SPEEDS
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(_, seconds)| *seconds)
}

/// The `(seconds, code)` nearest to `seconds`.
pub(crate) fn nearest(speeds: &[(f64, u32)], seconds: f64) -> Option<(f64, u32)> {
    speeds
        .iter()
        .copied()
        .min_by(|a, b| (a.0 - seconds).abs().total_cmp(&(b.0 - seconds).abs()))
}

/// Percent of a battery code. The camera reports a special number on mains power.
pub(crate) fn battery(code: u32) -> Option<f64> {
    (code <= 100).then(|| f64::from(code))
}

/// The format writes a RAW file, maybe with a JPEG file.
pub(crate) fn is_raw(quality: u32) -> bool {
    matches!((quality >> 16) & 0xff, 0x63 | 0x64)
}

/// Shown name of an image format.
pub(crate) fn format_name(quality: u32) -> String {
    let base = match quality >> 16 {
        0x0064 => "RAW",
        0x0063 => "C-RAW",
        0x0164 => "M-RAW",
        0x0264 => "S-RAW",
        _ => return format!("0x{quality:08x}"),
    };
    if quality & 0xff0f == 0xff0f {
        base.to_owned()
    } else {
        format!("{base} + JPEG")
    }
}

/// Width, height and pixel size of a model.
pub(crate) fn sensor(model: &str) -> Option<(u32, u32, f64)> {
    SENSORS
        .iter()
        .find(|(name, ..)| *name == model)
        .map(|&(_, width, height, pixel)| (width, height, pixel))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_one_meaning() {
        assert_eq!((iso(0x48), iso(0x68)), (Some(100), Some(1600)));
        assert_eq!((iso(0), iso(0x77)), (None, None));
        assert_eq!(shutter_speed(0x10), Some(30.0));
        assert_eq!(shutter_speed(0xa0), Some(1.0 / 8000.0));
        assert_eq!(shutter_speed(TV_BULB), None);
        for (index, (_, code)) in ISO.iter().enumerate() {
            assert!(ISO[index + 1..].iter().all(|(_, other)| other != code));
        }
        for (index, (code, _)) in SHUTTER_SPEEDS.iter().enumerate() {
            assert!(
                SHUTTER_SPEEDS[index + 1..]
                    .iter()
                    .all(|(other, _)| other != code)
            );
        }
    }

    #[test]
    fn reads_formats_battery_and_sensors() {
        assert!(is_raw(0x0064_ff0f) && is_raw(0x0063_0013) && !is_raw(0x0013_ff0f));
        assert_eq!(format_name(RAW_FORMATS[0]), "RAW");
        assert_eq!(format_name(0x0064_0013), "RAW + JPEG");
        assert_eq!((battery(80), battery(u32::MAX)), (Some(80.0), None));
        assert_eq!(sensor("Canon EOS 550D"), Some((5184, 3456, 4.3)));
        assert_eq!(sensor("Canon EOS"), None);
    }
}
