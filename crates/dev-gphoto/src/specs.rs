// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/SDK/CameraSDKs/GPSDK/GPSDK.cs

//! Sensor size and pixel size of known camera models.

/// Sensor data of a model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Specs {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) pixel_size_um: f64,
}

/// `(libgphoto2 model name, width, height, pixel size in micrometres)`
const TABLE: &[(&str, u32, u32, f64)] = &[
    // Canon EOS 5D series
    ("Canon EOS 5D Mark IV", 6720, 4480, 5.36),
    ("Canon EOS 5D Mark III", 5760, 3840, 6.25),
    ("Canon EOS 5DS", 8688, 5792, 4.14),
    ("Canon EOS 5DS R", 8688, 5792, 4.14),
    // Canon EOS R series
    ("Canon EOS R5", 8192, 5464, 4.39),
    ("Canon EOS R6", 5472, 3648, 6.56),
    ("Canon EOS R6 Mark II", 6000, 4000, 6.00),
    ("Canon EOS R6 Mark III", 6960, 4640, 5.16),
    ("Canon EOS R7", 6960, 4640, 3.20),
    ("Canon EOS R8", 6000, 4000, 6.00),
    ("Canon EOS R10", 6000, 4000, 3.72),
    ("Canon EOS R", 6720, 4480, 5.36),
    ("Canon EOS RP", 6240, 4160, 5.75),
    // Canon EOS 6D series
    ("Canon EOS 6D Mark II", 6240, 4160, 5.75),
    ("Canon EOS 6D", 5472, 3648, 6.54),
    // Canon EOS 1D series
    ("Canon EOS-1D X Mark III", 5472, 3648, 6.58),
    ("Canon EOS-1D X Mark II", 5472, 3648, 6.58),
    // Nikon D series
    ("Nikon DSC D750", 6016, 4016, 5.97),
    ("Nikon D750", 6016, 4016, 5.97),
    ("Nikon D850", 8256, 5504, 4.35),
    ("Nikon DSC D5300", 6000, 4000, 3.92),
    ("Nikon D5300", 6000, 4000, 3.92),
    ("Nikon DSC D7500", 5568, 3712, 4.22),
    ("Nikon D7500", 5568, 3712, 4.22),
    // Nikon Z series
    ("Nikon Z7", 8256, 5504, 4.35),
    ("Nikon Z6", 6000, 4000, 5.98),
    // Sony Alpha series
    ("Sony Alpha 7R V", 9504, 6336, 3.76),
    ("Sony Alpha 7R IV", 9504, 6336, 3.76),
    ("Sony Alpha 7R III", 7952, 5304, 4.51),
    ("Sony Alpha 7 III", 6000, 4000, 5.93),
    ("Sony Alpha 7C", 6000, 4000, 5.93),
    // Not in the PI.N.S. table: 22.3 mm wide sensor with 5184 columns (manufacturer data).
    ("Canon EOS 550D", 5184, 3456, 4.30),
    ("Canon EOS Rebel T2i", 5184, 3456, 4.30),
    ("Canon EOS Kiss X4", 5184, 3456, 4.30),
];

/// Look a `libgphoto2` model name up.
pub(crate) fn lookup(model: &str) -> Option<Specs> {
    TABLE
        .iter()
        .find(|(name, ..)| *name == model)
        .map(|&(_, width, height, pixel_size_um)| Specs {
            width,
            height,
            pixel_size_um,
        })
}

/// Whether bulb is a shutter speed in mode M instead of a position of the mode dial: the
/// entry-level Canon bodies with a three- or four-digit number (550D, 1300D), sold as Rebel and
/// Kiss, too.
pub(crate) fn has_bulb_as_speed(model: &str) -> bool {
    let Some(name) = model.strip_prefix("Canon EOS ") else {
        return false;
    };
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    name.starts_with("Rebel ")
        || name.starts_with("Kiss ")
        || (digits >= 3 && name.as_bytes().get(digits) == Some(&b'D'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_exact_model_names_only() {
        assert_eq!(lookup("Canon EOS R6").unwrap().width, 5472);
        assert_eq!(lookup("Canon EOS R6 Mark II").unwrap().width, 6000);
        assert_eq!(lookup("Canon EOS 550D").unwrap().height, 3456);
        assert_eq!(lookup("Canon EOS"), None);
    }

    #[test]
    fn entry_level_canon_bodies_have_no_bulb_on_the_dial() {
        for model in ["Canon EOS 550D", "Canon EOS 1300D", "Canon EOS Rebel T2i"] {
            assert!(has_bulb_as_speed(model), "{model}");
        }
        for model in [
            "Canon EOS 60D",
            "Canon EOS 5D Mark III",
            "Canon EOS R6",
            "Nikon D750",
        ] {
            assert!(!has_bulb_as_speed(model), "{model}");
        }
    }
}
