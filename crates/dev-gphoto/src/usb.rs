// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Names for USB cameras that survive replugging. The device number in a `libgphoto2` port
//! (`usb:001,005`) changes with every attachment.

use std::fs;
use std::path::Path;

const SYSFS: &str = "/sys/bus/usb/devices";
const SERIAL: &str = "sn-";

/// The best name of the device on `port`: its USB serial number, else the socket it is plugged
/// into, else the port itself. Reads sysfs only; the camera is not opened.
pub(crate) fn stable_key(port: &str) -> String {
    key_in(Path::new(SYSFS), port).unwrap_or_else(|| port.to_owned())
}

/// Whether `key` names one physical camera rather than a place.
pub(crate) fn is_serial(key: &str) -> bool {
    key.starts_with(SERIAL)
}

fn key_in(root: &Path, port: &str) -> Option<String> {
    let (bus, device) = port.strip_prefix("usb:")?.split_once(',')?;
    let (bus, device): (u32, u32) = (bus.parse().ok()?, device.parse().ok()?);
    let entry = fs::read_dir(root)
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| {
            let number = |name| read(&entry.path(), name)?.parse::<u32>().ok();
            number("busnum") == Some(bus) && number("devnum") == Some(device)
        })?;
    match read(&entry.path(), "serial") {
        // Some makers store only zeros.
        Some(serial) if serial.chars().any(|c| c.is_alphanumeric() && c != '0') => {
            Some(format!("{SERIAL}{serial}"))
        }
        _ => Some(format!("usb-{}", entry.file_name().to_str()?)),
    }
}

fn read(device: &Path, name: &str) -> Option<String> {
    let text = fs::read_to_string(device.join(name)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_the_serial_number_over_the_socket() {
        let root = tempfile::tempdir().unwrap();
        for (name, number, serial) in [
            ("1-1.2", "5", Some("0123AB\n")),
            ("1-1.3", "6", Some("0000\n")),
            ("1-1.4", "7", None),
        ] {
            let dir = root.path().join(name);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("busnum"), "1\n").unwrap();
            fs::write(dir.join("devnum"), format!("{number}\n")).unwrap();
            if let Some(serial) = serial {
                fs::write(dir.join("serial"), serial).unwrap();
            }
        }
        let key = |port| key_in(root.path(), port);
        assert_eq!(key("usb:001,005").as_deref(), Some("sn-0123AB"));
        assert_eq!(key("usb:001,006").as_deref(), Some("usb-1-1.3"));
        assert_eq!(key("usb:001,007").as_deref(), Some("usb-1-1.4"));
        assert_eq!(key("usb:002,005"), None);
        assert_eq!(key("ptpip:192.168.1.2"), None);
        assert!(is_serial("sn-0123AB") && !is_serial("usb-1-1.3"));
    }
}
