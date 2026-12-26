// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Serial interface enumeration for equipment setup.

use ferrosky_proto::{
    Timestamp,
    platform::{SerialPortDto, SerialPortKind, SerialPortsDto},
};
use serialport::{SerialPortInfo, SerialPortType};

/// Whether serial interfaces can be enumerated on this platform.
pub const SUPPORTED: bool = cfg!(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd",
    target_os = "illumos",
));

pub(crate) fn sample() -> SerialPortsDto {
    // The upstream no-libudev Linux scanner expects this directory to be readable.
    if cfg!(target_os = "linux") && std::fs::read_dir("/sys/class/tty").is_err() {
        return SerialPortsDto::default();
    }
    scan(serialport::available_ports())
}

fn scan(ports: serialport::Result<Vec<SerialPortInfo>>) -> SerialPortsDto {
    let Ok(ports) = ports else {
        return SerialPortsDto::default();
    };
    let mut items: Vec<_> = ports.into_iter().map(port_dto).collect();
    items.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    SerialPortsDto {
        sampled_at: Some(Timestamp(jiff::Timestamp::now())),
        items: Some(items),
    }
}

fn port_dto(port: SerialPortInfo) -> SerialPortDto {
    let (kind, usb) = match port.port_type {
        SerialPortType::UsbPort(usb) => (SerialPortKind::Usb, Some(usb)),
        SerialPortType::BluetoothPort => (SerialPortKind::Bluetooth, None),
        SerialPortType::PciPort => (SerialPortKind::Pci, None),
        SerialPortType::Unknown => (SerialPortKind::Unknown, None),
    };
    let mut dto = SerialPortDto {
        name: port.port_name,
        kind,
        vendor_id: None,
        product_id: None,
        manufacturer: None,
        product: None,
        serial_number: None,
    };
    if let Some(usb) = usb {
        dto.vendor_id = Some(usb.vid);
        dto.product_id = Some(usb.pid);
        dto.manufacturer = usb.manufacturer;
        dto.product = usb.product;
        dto.serial_number = usb.serial_number;
    }
    dto
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unavailable_empty_and_populated_scans_are_distinct() {
        let failure = serialport::Error::new(serialport::ErrorKind::Unknown, "test failure");
        assert_eq!(
            serde_json::to_value(scan(Err(failure))).unwrap(),
            serde_json::json!({})
        );
        assert_eq!(scan(Ok(Vec::new())).items, Some(Vec::new()));
        let sample = scan(Ok(vec![
            SerialPortInfo {
                port_name: "port-b".to_owned(),
                port_type: SerialPortType::BluetoothPort,
            },
            SerialPortInfo {
                port_name: "port-a".to_owned(),
                port_type: SerialPortType::PciPort,
            },
        ]));
        let json = serde_json::to_value(sample).unwrap();
        assert!(json["sampledAt"].is_string());
        assert_eq!(
            json["items"],
            serde_json::json!([
                {"name": "port-a", "kind": "pci"},
                {"name": "port-b", "kind": "bluetooth"}
            ]),
        );
    }
}
