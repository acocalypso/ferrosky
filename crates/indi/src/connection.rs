// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIDevice.cs

//! Pre-connect transport configuration using live INDI property definitions.

use std::time::Duration;

use thiserror::Error;

use crate::property::{MemberValue, PropertyStore, VectorDefinition, VectorKind};

const CONNECTION: &str = "CONNECTION";
const MODE: &str = "CONNECTION_MODE";
const PORT: &str = "DEVICE_PORT";
const BAUD: &str = "DEVICE_BAUD_RATE";
const AUTO: &str = "DEVICE_AUTO_SEARCH";
const ADDRESS: &str = "DEVICE_ADDRESS";
const BASE_URL: &str = "DEVICE_BASE_URL";

/// Time allowed for the driver to advertise transport parameters after selecting a mode.
pub const TRANSPORT_PROPERTY_GRACE: Duration = Duration::from_secs(5);

/// Transport advertised by the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// The driver manages the hardware connection itself.
    Direct,
    /// The driver connects through a serial port.
    Serial,
    /// The driver connects to a TCP endpoint.
    Tcp,
    /// The driver connects to an HTTP endpoint.
    Http,
}

impl Transport {
    fn selector(self) -> Option<&'static str> {
        match self {
            Self::Direct => None,
            Self::Serial => Some("CONNECTION_SERIAL"),
            Self::Tcp => Some("CONNECTION_TCP"),
            Self::Http => Some("CONNECTION_HTTP"),
        }
    }
}

/// Optional overrides to apply before connecting a device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TransportSettings {
    /// Keep the driver's existing transport and parameters.
    #[default]
    Current,
    /// Select the serial transport and override its advertised parameters.
    Serial {
        /// Serial port name, or none to retain the driver's port.
        port: Option<String>,
        /// Baud rate, or none to retain the driver's rate.
        baud: Option<u32>,
        /// Prefer driver-side auto-search when the driver exposes it.
        auto_search: bool,
    },
    /// Select the network transport and configure its TCP endpoint.
    Tcp {
        /// Host name or IP address.
        host: String,
        /// TCP port.
        port: u16,
    },
    /// Select HTTP mode and configure its address.
    Http {
        /// Host or HTTP URL.
        address: String,
    },
}

/// One property write to perform through the control connection.
#[derive(Clone, Debug, PartialEq)]
pub struct TransportWrite {
    /// Vector name on the configured device.
    pub property: &'static str,
    /// Requested members and values of that vector.
    pub values: Vec<(String, MemberValue)>,
}

/// Next step after any transport selection is acknowledged.
#[derive(Debug, PartialEq)]
pub enum ParameterAction {
    /// Continue receiving definitions and check again before the grace period expires.
    WaitFor(Vec<&'static str>),
    /// Apply the writes in this order, then connect.
    Ready(Vec<TransportWrite>),
}

/// Failure to plan a configuration against the live driver definitions.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum TransportError {
    /// Discovery has yet to supply a usable connection vector.
    #[error("INDI device has not advertised CONNECTION.CONNECT")]
    MissingConnection,
    /// Neither a compatible fixed transport nor the requested mode is advertised.
    #[error("INDI device does not advertise the requested {0:?} transport")]
    UnsupportedTransport(Transport),
    /// A transport parameter is empty or outside its representable range.
    #[error("invalid INDI {0:?} transport settings")]
    InvalidSettings(Transport),
    /// The driver did not advertise the requested parameters before the grace period expired.
    #[error("INDI transport is missing required definitions: {0:?}")]
    MissingParameters(Vec<&'static str>),
}

/// A transport selection followed by configuration against live definitions.
#[derive(Debug)]
pub struct TransportPlan {
    device: String,
    mode: Option<ModeSelection>,
    settings: TransportSettings,
}

#[derive(Debug)]
struct ModeSelection {
    member: &'static str,
    needs_write: bool,
}

/// Detects the current transport from the device's initial discovery.
///
/// Call after processing the discovery burst containing `CONNECTION` and its companion
/// properties. An undiscovered device or an unrecognised connection mode returns none.
#[must_use]
pub fn detect_transport(store: &PropertyStore, device: &str) -> Option<Transport> {
    switch_value(store, device, CONNECTION, "CONNECT")?;
    let mode = store.get(device, MODE);
    if let Some(mode) = mode {
        let mut active = [Transport::Serial, Transport::Tcp, Transport::Http]
            .into_iter()
            .filter(|transport| {
                transport
                    .selector()
                    .is_some_and(|member| switch_value_in(mode, member) == Some(true))
            });
        if let Some(transport) = active.next() {
            return active.next().is_none().then_some(transport);
        }
    }

    let serial = [
        (PORT, VectorKind::Text),
        (BAUD, VectorKind::Switch),
        (AUTO, VectorKind::Switch),
    ]
    .into_iter()
    .any(|(name, kind)| store.get(device, name).is_some_and(|v| v.kind == kind));
    let tcp = has_members(
        store,
        device,
        ADDRESS,
        VectorKind::Text,
        &["ADDRESS", "PORT"],
    );
    let http = has_members(store, device, BASE_URL, VectorKind::Text, &["BASE_URL"])
        || (has_members(store, device, ADDRESS, VectorKind::Text, &["ADDRESS"]) && !tcp);
    match (serial, tcp, http) {
        (true, false, false) => Some(Transport::Serial),
        (false, true, false) => Some(Transport::Tcp),
        (false, false, true) => Some(Transport::Http),
        _ if [MODE, PORT, BAUD, AUTO, ADDRESS, BASE_URL]
            .into_iter()
            .all(|name| store.get(device, name).is_none()) =>
        {
            Some(Transport::Direct)
        }
        _ => None,
    }
}

/// Plans transport configuration after processing the driver's discovery burst.
///
/// For direct and already connected devices, stale overrides are skipped.
pub fn plan_transport(
    store: &PropertyStore,
    device: &str,
    settings: TransportSettings,
) -> Result<TransportPlan, TransportError> {
    let connected = switch_value(store, device, CONNECTION, "CONNECT")
        .ok_or(TransportError::MissingConnection)?;
    let current = detect_transport(store, device);
    let mut plan = TransportPlan {
        device: device.into(),
        mode: None,
        settings: TransportSettings::Current,
    };
    if connected || current == Some(Transport::Direct) {
        return Ok(plan);
    }
    let target = match &settings {
        TransportSettings::Current => return Ok(plan),
        TransportSettings::Serial { port, baud, .. } => {
            if port.as_ref().is_some_and(|value| value.trim().is_empty()) || *baud == Some(0) {
                return Err(TransportError::InvalidSettings(Transport::Serial));
            }
            Transport::Serial
        }
        TransportSettings::Tcp { host, port } => {
            if host.trim().is_empty() || *port == 0 {
                return Err(TransportError::InvalidSettings(Transport::Tcp));
            }
            Transport::Tcp
        }
        TransportSettings::Http { address } => {
            if address.trim().is_empty() {
                return Err(TransportError::InvalidSettings(Transport::Http));
            }
            Transport::Http
        }
    };

    let selector = target
        .selector()
        .ok_or(TransportError::UnsupportedTransport(target))?;
    if let Some(active) = switch_value(store, device, MODE, selector) {
        plan.mode = Some(ModeSelection {
            member: selector,
            needs_write: !active || current != Some(target),
        });
    } else if current != Some(target) {
        return Err(TransportError::UnsupportedTransport(target));
    }
    plan.settings = settings;
    Ok(plan)
}

impl TransportPlan {
    /// Returns the mode selection to write and acknowledge before checking parameters.
    #[must_use]
    pub fn mode_write(&self) -> Option<TransportWrite> {
        self.mode
            .as_ref()
            .filter(|selection| selection.needs_write)
            .map(|selection| select(MODE, selection.member))
    }

    /// Plans parameter writes once the mode selection has been acknowledged.
    ///
    /// Call again after processing live definitions while waiting. Pass `grace_expired`
    /// once [`TRANSPORT_PROPERTY_GRACE`] has elapsed. Every returned write names a
    /// member present in the live store.
    pub fn parameters(
        &self,
        store: &PropertyStore,
        grace_expired: bool,
    ) -> Result<ParameterAction, TransportError> {
        let connected = switch_value(store, &self.device, CONNECTION, "CONNECT")
            .ok_or(TransportError::MissingConnection)?;
        if connected {
            return Ok(ParameterAction::Ready(Vec::new()));
        }
        if let Some(selection) = &self.mode
            && switch_value(store, &self.device, MODE, selection.member) != Some(true)
        {
            return waiting(vec![MODE], grace_expired);
        }

        match &self.settings {
            TransportSettings::Current => Ok(ParameterAction::Ready(Vec::new())),
            TransportSettings::Serial {
                port,
                baud,
                auto_search,
            } => self.serial(store, grace_expired, port.as_deref(), *baud, *auto_search),
            TransportSettings::Tcp { host, port } => {
                if !has_members(
                    store,
                    &self.device,
                    ADDRESS,
                    VectorKind::Text,
                    &["ADDRESS", "PORT"],
                ) {
                    return waiting(vec![ADDRESS], grace_expired);
                }
                Ok(ParameterAction::Ready(vec![TransportWrite {
                    property: ADDRESS,
                    values: vec![
                        ("ADDRESS".into(), MemberValue::Text(host.clone())),
                        ("PORT".into(), MemberValue::Text(port.to_string())),
                    ],
                }]))
            }
            TransportSettings::Http { address } => self.http(store, grace_expired, address),
        }
    }

    fn serial(
        &self,
        store: &PropertyStore,
        grace_expired: bool,
        port: Option<&str>,
        baud: Option<u32>,
        auto_search: bool,
    ) -> Result<ParameterAction, TransportError> {
        if auto_search {
            if switch_value(store, &self.device, AUTO, "INDI_ENABLED").is_some() {
                return Ok(ParameterAction::Ready(vec![select(AUTO, "INDI_ENABLED")]));
            }
            if !grace_expired || port.is_none() {
                return waiting(vec![AUTO], grace_expired);
            }
        }

        let mut writes = Vec::new();
        let mut missing = Vec::new();
        if switch_value(store, &self.device, AUTO, "INDI_DISABLED").is_some() {
            writes.push(select(AUTO, "INDI_DISABLED"));
        }
        if let Some(port) = port {
            if has_members(store, &self.device, PORT, VectorKind::Text, &["PORT"]) {
                writes.push(text(PORT, "PORT", port.into()));
            } else {
                missing.push(PORT);
            }
        }
        if let Some(baud) = baud {
            let baud = baud.to_string();
            if switch_value(store, &self.device, BAUD, &baud).is_some() {
                writes.push(select(BAUD, &baud));
            } else {
                missing.push(BAUD);
            }
        }
        if missing.is_empty() {
            Ok(ParameterAction::Ready(writes))
        } else {
            waiting(missing, grace_expired)
        }
    }

    fn http(
        &self,
        store: &PropertyStore,
        grace_expired: bool,
        address: &str,
    ) -> Result<ParameterAction, TransportError> {
        let write = if has_members(
            store,
            &self.device,
            BASE_URL,
            VectorKind::Text,
            &["BASE_URL"],
        ) {
            let has_http_scheme = address.split_once("://").is_some_and(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
            });
            let value = if has_http_scheme {
                address.into()
            } else {
                format!("http://{address}")
            };
            text(BASE_URL, "BASE_URL", value)
        } else if has_members(store, &self.device, ADDRESS, VectorKind::Text, &["ADDRESS"]) {
            text(ADDRESS, "ADDRESS", address.into())
        } else {
            return waiting(vec![BASE_URL, ADDRESS], grace_expired);
        };
        Ok(ParameterAction::Ready(vec![write]))
    }
}

fn switch_value(store: &PropertyStore, device: &str, property: &str, member: &str) -> Option<bool> {
    switch_value_in(store.get(device, property)?, member)
}

fn switch_value_in(vector: &VectorDefinition, name: &str) -> Option<bool> {
    if vector.kind != VectorKind::Switch {
        return None;
    }
    let member = vector.members.iter().find(|member| member.name == name)?;
    match member.value {
        MemberValue::Switch(value) => Some(value),
        _ => None,
    }
}

fn has_members(
    store: &PropertyStore,
    device: &str,
    property: &str,
    kind: VectorKind,
    names: &[&str],
) -> bool {
    store.get(device, property).is_some_and(|vector| {
        vector.kind == kind
            && names.iter().all(|name| {
                vector
                    .members
                    .iter()
                    .any(|member| member.name == *name && member.value.kind() == kind)
            })
    })
}

fn select(property: &'static str, member: &str) -> TransportWrite {
    TransportWrite {
        property,
        values: vec![(member.into(), MemberValue::Switch(true))],
    }
}

fn text(property: &'static str, member: &str, value: String) -> TransportWrite {
    TransportWrite {
        property,
        values: vec![(member.into(), MemberValue::Text(value))],
    }
}

fn waiting(
    missing: Vec<&'static str>,
    grace_expired: bool,
) -> Result<ParameterAction, TransportError> {
    if grace_expired {
        Err(TransportError::MissingParameters(missing))
    } else {
        Ok(ParameterAction::WaitFor(missing))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerMessage, decode};

    const DEVICE: &str = "Mount";
    const DISCOVERY: &str = r#"<defSwitchVector device="Mount" name="CONNECTION"><defSwitch name="CONNECT">Off</defSwitch></defSwitchVector>"#;
    const SERIAL_SELECTED: &str = r#"<defSwitchVector device="Mount" name="CONNECTION_MODE">
            <defSwitch name="CONNECTION_SERIAL">On</defSwitch><defSwitch name="CONNECTION_TCP">Off</defSwitch>
        </defSwitchVector>"#;
    const TCP_SELECTED: &str = r#"<setSwitchVector device="Mount" name="CONNECTION_MODE" state="Ok">
            <oneSwitch name="CONNECTION_TCP">On</oneSwitch><oneSwitch name="CONNECTION_SERIAL">Off</oneSwitch>
        </setSwitchVector>"#;
    const SERIAL_PORT: &str = r#"<defTextVector device="Mount" name="DEVICE_PORT"><defText name="PORT">/dev/ttyS0</defText></defTextVector>"#;
    const TCP_ADDRESS: &str = r#"<defTextVector device="Mount" name="DEVICE_ADDRESS">
            <defText name="ADDRESS">127.0.0.1</defText><defText name="PORT">4030</defText>
        </defTextVector>"#;
    const AUTO_SEARCH: &str = r#"<defSwitchVector device="Mount" name="DEVICE_AUTO_SEARCH">
            <defSwitch name="INDI_ENABLED">Off</defSwitch><defSwitch name="INDI_DISABLED">On</defSwitch>
        </defSwitchVector>"#;

    fn apply(store: &mut PropertyStore, frame: &str) {
        match decode(frame.as_bytes(), 0).unwrap() {
            ServerMessage::Define(definition) => store.define(definition),
            ServerMessage::Set { update, .. } => assert!(store.update(update)),
            message => panic!("unexpected test message {message:?}"),
        }
    }

    fn serial_settings() -> TransportSettings {
        TransportSettings::Serial {
            port: Some("COM4".into()),
            baud: None,
            auto_search: true,
        }
    }

    fn tcp_settings() -> TransportSettings {
        TransportSettings::Tcp {
            host: "mount.local".into(),
            port: 4031,
        }
    }

    #[test]
    fn distinguishes_unresponsive_direct_and_already_connected_drivers() {
        let mut store = PropertyStore::new();
        assert_eq!(detect_transport(&store, DEVICE), None);
        assert_eq!(
            plan_transport(&store, DEVICE, tcp_settings()).unwrap_err(),
            TransportError::MissingConnection,
        );
        apply(&mut store, DISCOVERY);
        assert_eq!(detect_transport(&store, DEVICE), Some(Transport::Direct));
        let plan = plan_transport(&store, DEVICE, tcp_settings()).unwrap();
        assert_eq!(plan.mode_write(), None);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::Ready(Vec::new())
        );

        apply(&mut store, SERIAL_PORT);
        apply(
            &mut store,
            r#"<setSwitchVector device="Mount" name="CONNECTION" state="Ok"><oneSwitch name="CONNECT">On</oneSwitch></setSwitchVector>"#,
        );
        assert_eq!(detect_transport(&store, DEVICE), Some(Transport::Serial));
        let plan = plan_transport(&store, DEVICE, tcp_settings()).unwrap();
        assert_eq!(plan.mode_write(), None);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::Ready(Vec::new())
        );
    }

    #[test]
    fn switching_to_tcp_waits_for_ack_and_new_members() {
        let mut store = PropertyStore::new();
        apply(&mut store, DISCOVERY);
        apply(&mut store, SERIAL_SELECTED);
        apply(&mut store, SERIAL_PORT);
        let plan = plan_transport(&store, DEVICE, tcp_settings()).unwrap();
        assert_eq!(plan.mode_write(), Some(select(MODE, "CONNECTION_TCP")));
        apply(&mut store, TCP_ADDRESS);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::WaitFor(vec![MODE])
        );
        store.delete(DEVICE, Some(ADDRESS));
        apply(&mut store, TCP_SELECTED);
        assert_eq!(detect_transport(&store, DEVICE), Some(Transport::Tcp));
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::WaitFor(vec![ADDRESS])
        );
        assert_eq!(
            plan.parameters(&store, true),
            Err(TransportError::MissingParameters(vec![ADDRESS]))
        );

        apply(&mut store, TCP_ADDRESS);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::Ready(vec![TransportWrite {
                property: ADDRESS,
                values: vec![
                    ("ADDRESS".into(), MemberValue::Text("mount.local".into())),
                    ("PORT".into(), MemberValue::Text("4031".into())),
                ]
            },])
        );
    }

    #[test]
    fn waits_for_serial_auto_search_then_uses_an_explicit_port_as_fallback() {
        let mut store = PropertyStore::new();
        apply(&mut store, DISCOVERY);
        apply(&mut store, SERIAL_PORT);
        let plan = plan_transport(&store, DEVICE, serial_settings()).unwrap();
        assert_eq!(plan.mode_write(), None);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::WaitFor(vec![AUTO])
        );
        assert_eq!(
            plan.parameters(&store, true).unwrap(),
            ParameterAction::Ready(vec![text(PORT, "PORT", "COM4".into()),])
        );
        apply(&mut store, AUTO_SEARCH);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::Ready(vec![select(AUTO, "INDI_ENABLED"),])
        );
    }

    #[test]
    fn uses_the_http_definition_advertised_by_the_driver() {
        let mut store = PropertyStore::new();
        apply(&mut store, DISCOVERY);
        apply(
            &mut store,
            r#"<defSwitchVector device="Mount" name="CONNECTION_MODE"><defSwitch name="CONNECTION_HTTP">On</defSwitch></defSwitchVector>"#,
        );
        let plan = plan_transport(
            &store,
            DEVICE,
            TransportSettings::Http {
                address: "mount.local".into(),
            },
        )
        .unwrap();
        assert_eq!(plan.mode_write(), None);
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::WaitFor(vec![BASE_URL, ADDRESS])
        );
        apply(
            &mut store,
            r#"<defTextVector device="Mount" name="DEVICE_ADDRESS"><defText name="ADDRESS">127.0.0.1</defText></defTextVector>"#,
        );
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::Ready(vec![text(ADDRESS, "ADDRESS", "mount.local".into()),])
        );
        apply(
            &mut store,
            r#"<defTextVector device="Mount" name="DEVICE_BASE_URL"><defText name="BASE_URL">http://127.0.0.1</defText></defTextVector>"#,
        );
        assert_eq!(
            plan.parameters(&store, false).unwrap(),
            ParameterAction::Ready(vec![text(
                BASE_URL,
                "BASE_URL",
                "http://mount.local".into()
            ),])
        );
    }
}
