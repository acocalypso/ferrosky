// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyCamera/GPCamera.cs

//! Meaning of the setting names and labels, which differ between makers and models.

/// Settings that can hold the shutter speed.
pub(crate) const SHUTTER_SPEED: [&str; 2] = ["shutterspeed", "shutterspeed2"];
/// Settings that can hold the ISO.
pub(crate) const ISO: [&str; 3] = ["iso", "iso2", "isospeed"];
/// Settings that can hold the exposure mode.
pub(crate) const MODE: [&str; 4] = [
    "exposuremode",
    "autoexposuremode",
    "expprogram",
    "capturemode",
];
/// Settings that can select the file format.
pub(crate) const FORMAT: [&str; 3] = ["imageformat", "imagequality", "imgquality"];
/// Settings that can hold the sensor temperature. PI.N.S. also reads `cameracontrolmode`, which
/// is no temperature.
pub(crate) const TEMPERATURE: [&str; 4] = [
    "sensortemperature",
    "sensor-temperature",
    "temp",
    "temperature",
];
/// Settings that can hold the serial number.
pub(crate) const SERIAL: [&str; 2] = ["serialnumber", "eosserialnumber"];
/// RAW format names, the preferred one first.
pub(crate) const RAW_TOKENS: [&str; 12] = [
    "RAW", "NEF", "NRW", "CR3", "CR2", "ARW", "RAF", "ORF", "RW2", "PEF", "SRF", "SR2",
];

/// Seconds of a shutter speed label: `1/2000`, `0.5`, `2s`, `0,2s`.
pub(crate) fn parse_shutter_speed(label: &str) -> Option<f64> {
    let text = label.trim().trim_matches('"').replace(',', ".");
    let text = text.strip_suffix(['s', 'S']).unwrap_or(&text).trim();
    let seconds = match text.split_once('/') {
        Some((numerator, denominator)) => {
            numerator.trim().parse::<f64>().ok()? / denominator.trim().parse::<f64>().ok()?
        }
        None => text.parse().ok()?,
    };
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

/// The label of the speed nearest to `seconds`.
pub(crate) fn nearest_speed(speeds: &[(String, f64)], seconds: f64) -> Option<&(String, f64)> {
    speeds
        .iter()
        .min_by(|a, b| (a.1 - seconds).abs().total_cmp(&(b.1 - seconds).abs()))
}

/// The first whole number in an ISO label; `Auto` has none.
pub(crate) fn parse_iso(label: &str) -> Option<i32> {
    label
        .split(|c: char| !c.is_ascii_digit())
        .find(|digits| !digits.is_empty())?
        .parse()
        .ok()
        .filter(|&iso| iso > 0)
}

/// Percent of a battery label such as `90%`.
pub(crate) fn parse_battery(label: &str) -> Option<f64> {
    label
        .replace('%', "")
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|level| (0.0..=100.0).contains(level))
}

/// Width and height of an image size label such as `6000x4000`.
pub(crate) fn parse_image_size(label: &str) -> Option<(u32, u32)> {
    let (width, height) = label.split_once(['x', 'X', '×'])?;
    let size = (width.trim().parse().ok()?, height.trim().parse().ok()?);
    (size.0 > 0 && size.1 > 0).then_some(size)
}

/// Image size in the focus information of Canon EOS cameras: `...,size2=5184x3456,...`.
pub(crate) fn parse_focus_size(text: &str) -> Option<(u32, u32)> {
    text.split(',')
        .find_map(|item| item.trim().strip_prefix("size2="))
        .and_then(parse_image_size)
}

/// The value of an on/off setting. A camera reports 2 when it does not tell the state.
pub(crate) fn parse_toggle(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

pub(crate) fn is_manual_mode(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    value == "m" || value.starts_with("m ") || value.contains("manual")
}

pub(crate) fn is_bulb_mode(value: &str) -> bool {
    value.to_ascii_lowercase().contains("bulb")
}

pub(crate) fn is_bulb_speed(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("b") || is_bulb_mode(value)
}

fn is_raw_format(label: &str) -> bool {
    let label = label.to_ascii_uppercase();
    RAW_TOKENS.iter().any(|token| label.contains(token))
}

/// The camera also writes a JPEG file: `RAW + Large Fine JPEG`, `NEF+Fine`.
pub(crate) fn has_jpeg(label: &str) -> bool {
    let label = label.to_ascii_lowercase();
    label.contains("jpg") || label.contains("jpeg") || label.contains('+')
}

/// The best RAW entry of the camera's own format list.
pub(crate) fn select_raw_format(formats: &[String]) -> Option<&String> {
    RAW_TOKENS
        .iter()
        .find_map(|token| {
            formats
                .iter()
                .find(|format| format.trim().eq_ignore_ascii_case(token))
        })
        .or_else(|| formats.iter().find(|f| is_raw_format(f) && !has_jpeg(f)))
        .or_else(|| formats.iter().find(|f| is_raw_format(f)))
}

/// The camera's own memory as the place for new images, not the card.
pub(crate) fn is_memory_target(label: &str) -> bool {
    let label = label.to_ascii_lowercase();
    label.contains("ram") || (label.contains("memory") && !label.contains("card"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn reads_shutter_speed_labels() {
        for (label, seconds) in [
            ("1/2000", 0.0005),
            ("0.5", 0.5),
            ("2s", 2.0),
            ("0,2s", 0.2),
            ("\"30\"", 30.0),
            ("10/13", 10.0 / 13.0),
        ] {
            assert!((parse_shutter_speed(label).unwrap() - seconds).abs() < 1e-12);
        }
        for label in ["bulb", "", "1/0", "0", "Time", "1/2/3", "-1"] {
            assert_eq!(parse_shutter_speed(label), None, "{label}");
        }
    }

    #[test]
    fn picks_the_nearest_speed() {
        let speeds = vec![("1/4".to_owned(), 0.25), ("1".to_owned(), 1.0)];
        assert_eq!(nearest_speed(&speeds, 0.0).unwrap().0, "1/4");
        assert_eq!(nearest_speed(&speeds, 0.8).unwrap().0, "1");
        assert_eq!(nearest_speed(&[], 0.8), None);
    }

    #[test]
    fn reads_iso_battery_size_and_toggle_labels() {
        assert_eq!(parse_iso("Auto"), None);
        assert_eq!(parse_iso("ISO 800"), Some(800));
        assert_eq!(parse_iso("0"), None);
        assert_eq!(parse_battery(" 75% "), Some(75.0));
        assert_eq!(parse_battery("Low"), None);
        assert_eq!(parse_image_size("6000x4000"), Some((6000, 4000)));
        assert_eq!(parse_image_size("Large"), None);
        assert_eq!(parse_toggle("2"), None);
        assert_eq!(parse_toggle("1"), Some(true));
        assert_eq!(
            parse_focus_size("eosversion=4,size=4752x3168,size2=5184x3456,points={{0,0,1,1}}"),
            Some((5184, 3456))
        );
        assert_eq!(parse_toggle("Off"), Some(false));
        assert_eq!(parse_toggle("maybe"), None);
    }

    #[test]
    fn reads_modes_and_targets() {
        assert!(is_manual_mode("M") && is_manual_mode("Manual") && !is_manual_mode("Movie"));
        assert!(is_bulb_speed("Bulb") && is_bulb_speed("b") && !is_bulb_speed("1/8"));
        assert!(is_memory_target("Internal RAM") && !is_memory_target("Memory card"));
    }

    #[test]
    fn prefers_raw_without_jpeg() {
        let canon = list(&["Large Fine JPEG", "RAW + Large Fine JPEG", "RAW"]);
        assert_eq!(select_raw_format(&canon).unwrap(), "RAW");
        let nikon = list(&["JPEG Fine", "NEF+Fine", "NEF (Raw)"]);
        assert_eq!(select_raw_format(&nikon).unwrap(), "NEF (Raw)");
        let both = list(&["JPEG", "NEF+Fine"]);
        assert_eq!(select_raw_format(&both).unwrap(), "NEF+Fine");
        assert_eq!(select_raw_format(&list(&["JPEG Fine"])), None);
    }
}
