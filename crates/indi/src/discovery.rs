// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Device discovery from live INDI driver metadata.

use std::path::Path;

use crate::property::{MemberValue, PropertyStore, VectorDefinition, VectorKind};

const DRIVER_INFO: &str = "DRIVER_INFO";

/// The metadata an advertised device reports about its driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceInfo<'a> {
    /// Device identifier used in messages.
    pub device: &'a str,
    /// Human-readable name if advertised.
    pub name: Option<&'a str>,
    /// Executable identifier advertised by the device.
    pub executable: Option<&'a str>,
    /// Driver version if advertised.
    pub version: Option<&'a str>,
    /// Bit mask of INDI device interfaces if advertised and valid.
    pub interfaces: Option<u32>,
}

/// Iterates the devices advertised in this control session.
pub fn devices(properties: &PropertyStore) -> impl Iterator<Item = DeviceInfo<'_>> {
    properties
        .iter()
        .filter(|vector| vector.key.name == DRIVER_INFO && vector.kind == VectorKind::Text)
        .map(|vector| DeviceInfo {
            device: &vector.key.device,
            name: driver_text(vector, "DRIVER_NAME"),
            executable: driver_text(vector, "DRIVER_EXEC"),
            version: driver_text(vector, "DRIVER_VERSION"),
            interfaces: driver_text(vector, "DRIVER_INTERFACE")
                .and_then(|value| value.parse().ok()),
        })
}

pub(crate) fn device_for_driver<'a>(
    properties: &'a PropertyStore,
    executable: &str,
) -> Option<&'a str> {
    let basename = Path::new(executable)
        .file_name()
        .and_then(|name| name.to_str());
    devices(properties)
        .find(|device| {
            device
                .executable
                .is_some_and(|reported| reported == executable || Some(reported) == basename)
        })
        .map(|device| device.device)
}

fn driver_text<'a>(vector: &'a VectorDefinition, name: &str) -> Option<&'a str> {
    vector
        .members
        .iter()
        .find_map(|member| match &member.value {
            MemberValue::Text(value) if member.name == name && !value.is_empty() => {
                Some(value.as_str())
            }
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerMessage, decode};

    #[test]
    fn discovers_devices_and_observes_updated_interface_masks() {
        let mut properties = PropertyStore::new();
        let definition = decode(br#"<defTextVector device="Mount" name="DRIVER_INFO"><defText name="DRIVER_EXEC">indi_simulator_telescope</defText><defText name="DRIVER_INTERFACE">1</defText></defTextVector>"#, 0).unwrap();
        let ServerMessage::Define(definition) = definition else {
            panic!("expected definition")
        };
        properties.define(definition);
        let update = decode(br#"<setTextVector device="Mount" name="DRIVER_INFO"><oneText name="DRIVER_INTERFACE">17</oneText></setTextVector>"#, 0).unwrap();
        let ServerMessage::Set { update, .. } = update else {
            panic!("expected update")
        };
        assert!(properties.update(update));
        assert_eq!(
            devices(&properties).collect::<Vec<_>>(),
            [DeviceInfo {
                device: "Mount",
                name: None,
                executable: Some("indi_simulator_telescope"),
                version: None,
                interfaces: Some(17)
            }],
        );
        assert!(properties.delete("Mount", None));
        assert!(devices(&properties).next().is_none());
    }
}
