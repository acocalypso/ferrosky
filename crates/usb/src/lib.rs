// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Read-only inventory of attached USB devices. Enumeration never opens the devices.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "windows.rs"]
mod platform;

/// Identifiers and descriptive strings reported by the USB host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsbDevice {
    /// Stable for the current physical attachment.
    pub id: String,
    /// USB vendor identifier.
    pub vendor_id: u16,
    /// USB product identifier.
    pub product_id: u16,
    /// Manufacturer reported by the operating system.
    pub manufacturer: Option<String>,
    /// Product reported by the operating system.
    pub product: Option<String>,
    /// Serial number when available.
    pub serial_number: Option<String>,
}

/// Read the attached USB devices. Call from a blocking context.
pub fn scan() -> std::io::Result<Vec<UsbDevice>> {
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        let mut devices = platform::scan()?;
        devices.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        devices.dedup_by(|a, b| a.id == b.id);
        Ok(devices)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        Ok(Vec::new())
    }
}

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
fn label(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
