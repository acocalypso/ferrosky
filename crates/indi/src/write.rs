// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIDevice.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Protocol/INDIProperty.cs

//! Preparation and acknowledgement of control property writes.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use thiserror::Error;

use crate::property::{
    MemberValue, Permission, PropertyKey, PropertyState, SwitchRule, VectorDefinition, VectorKind,
    VectorUpdate,
};
use crate::xml::escape;

/// A requested change could not be encoded for the advertised vector.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PrepareWriteError {
    /// The vector is read-only or has no supported client write operation.
    #[error("INDI vector is not writable")]
    ReadOnly,
    /// A write must request at least one member change.
    #[error("INDI write has no members")]
    Empty,
    /// A named member is absent from the advertised definition.
    #[error("unknown INDI member {0}")]
    UnknownMember(String),
    /// The request repeats a member.
    #[error("duplicate INDI member {0}")]
    DuplicateMember(String),
    /// A member's requested type is wrong for the vector or its number is not finite.
    #[error("invalid INDI value for member {0}")]
    InvalidValue(String),
    /// The requested switches violate the driver's advertised selection rule.
    #[error("INDI switch selection does not satisfy its vector rule")]
    SwitchRule,
    /// A device name, property name, member name or text contains an invalid XML character.
    #[error("invalid XML character in INDI write")]
    InvalidXml,
}

/// The outcome of comparing one driver update to an outstanding write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteReply {
    /// Continue waiting for a correlated update.
    Pending,
    /// The driver accepted the command. An accepted operation may still be in progress.
    Acknowledged,
    /// The driver reported a fresh error for the property.
    Rejected,
}

/// An encoded write and the property state captured before it was sent.
///
/// Give an outstanding write only live updates from its own connection, received after
/// sending it. INDI has no transaction identifier, so serialize writes to the same vector.
#[derive(Debug)]
pub struct PreparedWrite {
    key: PropertyKey,
    kind: VectorKind,
    requested: BTreeMap<String, MemberValue>,
    /// How far the driver's display format may round each requested number.
    rounding: BTreeMap<String, f64>,
    baseline_state: PropertyState,
    baseline_timestamp: Option<String>,
    xml: String,
}

impl PreparedWrite {
    /// Validates and encodes the requested member writes without modifying the property store.
    pub fn new(
        definition: &VectorDefinition,
        members: impl IntoIterator<Item = (String, MemberValue)>,
    ) -> Result<Self, PrepareWriteError> {
        let (vector_tag, member_tag) = match definition.kind {
            VectorKind::Number => ("newNumberVector", "oneNumber"),
            VectorKind::Switch => ("newSwitchVector", "oneSwitch"),
            VectorKind::Text => ("newTextVector", "oneText"),
            VectorKind::Light | VectorKind::Blob => return Err(PrepareWriteError::ReadOnly),
        };
        if definition.permission == Some(Permission::ReadOnly) {
            return Err(PrepareWriteError::ReadOnly);
        }
        let mut requested = BTreeMap::new();
        for (name, value) in members {
            if !definition.members.iter().any(|member| member.name == name) {
                return Err(PrepareWriteError::UnknownMember(name));
            }
            if value.kind() != definition.kind
                || matches!(value, MemberValue::Number(number) if !number.is_finite())
            {
                return Err(PrepareWriteError::InvalidValue(name));
            }
            match requested.entry(name) {
                Entry::Vacant(entry) => {
                    entry.insert(value);
                }
                Entry::Occupied(entry) => {
                    return Err(PrepareWriteError::DuplicateMember(entry.key().clone()));
                }
            }
        }
        if requested.is_empty() {
            return Err(PrepareWriteError::Empty);
        }
        let switch_selection = exclusive_selection(definition, &requested)?;
        let mut xml = format!("<{vector_tag}");
        attribute(&mut xml, "device", &definition.key.device)?;
        attribute(&mut xml, "name", &definition.key.name)?;
        xml.push('>');
        for member in &definition.members {
            if let Some(selected) = switch_selection {
                append_member(
                    &mut xml,
                    member_tag,
                    &member.name,
                    &MemberValue::Switch(member.name == selected),
                )?;
            } else if let Some(value) = requested.get(&member.name) {
                append_member(&mut xml, member_tag, &member.name, value)?;
            }
        }
        xml.push_str("</");
        xml.push_str(vector_tag);
        xml.push('>');
        let rounding = definition
            .members
            .iter()
            .filter(|member| requested.contains_key(&member.name))
            .filter_map(|member| {
                let format = member.number.as_ref()?.format.as_deref()?;
                Some((member.name.clone(), format_rounding(format)?))
            })
            .collect();
        Ok(Self {
            key: definition.key.clone(),
            kind: definition.kind,
            requested,
            rounding,
            baseline_state: definition.state,
            baseline_timestamp: definition.timestamp.clone(),
            xml,
        })
    }

    /// Device and vector addressed by the command.
    #[must_use]
    pub fn key(&self) -> &PropertyKey {
        &self.key
    }

    /// The complete encoded command to send on the control stream.
    #[must_use]
    pub fn xml(&self) -> &str {
        &self.xml
    }

    /// Tests a live driver update for acknowledgement or rejection.
    #[must_use]
    pub fn observe(&self, update: &VectorUpdate) -> WriteReply {
        if update.key != self.key || update.kind != self.kind {
            return WriteReply::Pending;
        }
        let timestamp = update.timestamp.as_deref().filter(|time| !time.is_empty());
        let baseline = self
            .baseline_timestamp
            .as_deref()
            .filter(|time| !time.is_empty());
        let timestamp_order = match (timestamp, baseline) {
            (Some(received), Some(baseline)) => match (wire_time(received), wire_time(baseline)) {
                (Some(received), Some(baseline)) => received.cmp(&baseline),
                _ if received == baseline => Ordering::Equal,
                _ => Ordering::Greater,
            },
            (Some(_), None) => Ordering::Greater,
            (None, _) => Ordering::Equal,
        };
        if timestamp_order == Ordering::Less {
            return WriteReply::Pending;
        }
        let timestamp_changed = timestamp_order == Ordering::Greater;
        let target_echoed = self.requested.iter().all(|(name, value)| {
            update
                .members
                .iter()
                .rev()
                .find(|member| member.name == *name)
                .is_some_and(|member| {
                    let rounding = self.rounding.get(name).copied().unwrap_or(0.0);
                    matches_value(value, &member.value, rounding)
                })
        });
        // The reply to these never echoes the request: a pulse resets once it is accepted, and
        // a temperature reports the sensor. Timestamps only have one-second resolution, so an
        // equal one is still a fresh reply.
        let unechoed = self.kind == VectorKind::Number
            && matches!(
                self.key.name.as_str(),
                "TELESCOPE_TIMED_GUIDE_NS" | "TELESCOPE_TIMED_GUIDE_WE" | "CCD_TEMPERATURE"
            );
        let abort_reset = matches!(
            self.key.name.as_str(),
            "TELESCOPE_ABORT_MOTION"
                | "CCD_ABORT_EXPOSURE"
                | "GUIDER_ABORT_EXPOSURE"
                | "FOCUS_ABORT_MOTION"
                | "CAP_ABORT"
                | "CAP_ABORT_MOTION"
                | "ROTATOR_ABORT_MOTION"
                | "DOME_ABORT_MOTION"
        ) && self.requested.get("ABORT") == Some(&MemberValue::Switch(true))
            && update
                .members
                .iter()
                .any(|member| member.name == "ABORT" && member.value == MemberValue::Switch(false));
        match update.state {
            Some(PropertyState::Busy)
                if timestamp_changed
                    || target_echoed
                    || unechoed
                    || self.baseline_state != PropertyState::Busy =>
            {
                WriteReply::Acknowledged
            }
            Some(PropertyState::Ok)
                if target_echoed
                    || abort_reset
                    || unechoed
                    || (self.kind == VectorKind::Number && timestamp_changed) =>
            {
                WriteReply::Acknowledged
            }
            // Many drivers settle at idle: unparking a mount that is not parked, a cooler or a
            // connection switched off. The requested value shows that the command holds.
            Some(PropertyState::Idle) if target_echoed || abort_reset => WriteReply::Acknowledged,
            Some(PropertyState::Alert)
                if timestamp_changed
                    || (timestamp.is_none() && self.baseline_state != PropertyState::Alert) =>
            {
                WriteReply::Rejected
            }
            _ => WriteReply::Pending,
        }
    }
}

fn wire_time(timestamp: &str) -> Option<(&str, &str)> {
    const SHAPE: &[u8] = b"0000-00-00T00:00:00";
    // Standard INDI UTC timestamps have fixed-width seconds and optional decimal precision.
    let timestamp = timestamp.strip_suffix('Z').unwrap_or(timestamp);
    let (seconds, fraction) = timestamp.split_once('.').unwrap_or((timestamp, ""));
    (seconds.len() == SHAPE.len()
        && seconds.bytes().zip(SHAPE).all(|(byte, &expected)| {
            if expected == b'0' {
                byte.is_ascii_digit()
            } else {
                byte == expected
            }
        })
        && fraction.bytes().all(|byte| byte.is_ascii_digit()))
    .then_some((seconds, fraction.trim_end_matches('0')))
}

fn exclusive_selection<'a>(
    definition: &VectorDefinition,
    requested: &'a BTreeMap<String, MemberValue>,
) -> Result<Option<&'a str>, PrepareWriteError> {
    let Some(rule @ (SwitchRule::OneOfMany | SwitchRule::AtMostOne)) = definition.rule else {
        return Ok(None);
    };
    if definition.kind != VectorKind::Switch {
        return Ok(None);
    }
    let mut selections = requested
        .iter()
        .filter_map(|(name, value)| (*value == MemberValue::Switch(true)).then_some(name.as_str()));
    let selected = selections.next();
    if selections.next().is_some() {
        return Err(PrepareWriteError::SwitchRule);
    }
    if selected.is_none()
        && rule == SwitchRule::OneOfMany
        && definition
            .members
            .iter()
            .filter(|member| {
                requested.get(&member.name).unwrap_or(&member.value) == &MemberValue::Switch(true)
            })
            .count()
            != 1
    {
        return Err(PrepareWriteError::SwitchRule);
    }
    Ok(selected)
}

fn append_member(
    output: &mut String,
    tag: &str,
    name: &str,
    value: &MemberValue,
) -> Result<(), PrepareWriteError> {
    output.push('<');
    output.push_str(tag);
    attribute(output, "name", name)?;
    output.push('>');
    match value {
        MemberValue::Number(number) => output.push_str(&number.to_string()),
        MemberValue::Switch(value) => output.push_str(if *value { "On" } else { "Off" }),
        MemberValue::Text(value) => {
            escape(output, value).map_err(|_| PrepareWriteError::InvalidXml)?;
        }
        MemberValue::Light(_) | MemberValue::Blob(_) => return Err(PrepareWriteError::ReadOnly),
    }
    output.push_str("</");
    output.push_str(tag);
    output.push('>');
    Ok(())
}

fn attribute(output: &mut String, name: &str, value: &str) -> Result<(), PrepareWriteError> {
    output.push(' ');
    output.push_str(name);
    output.push_str("=\"");
    escape(output, value).map_err(|_| PrepareWriteError::InvalidXml)?;
    output.push('"');
    Ok(())
}

/// The largest difference between a number and its text in an INDI display format.
fn format_rounding(format: &str) -> Option<f64> {
    let (_, conversion) = format.split_once('%')?;
    let end = conversion.find(|ch: char| ch.is_ascii_alphabetic())?;
    let (width, kind) = conversion.split_at(end);
    let digits: Option<i32> = width
        .split_once('.')
        .and_then(|(_, digits)| digits.parse().ok());
    let unit = match kind.as_bytes().first()? {
        // printf defaults to six decimals. Whole numbers must match exactly.
        b'f' => match digits.unwrap_or(6).clamp(0, 15) {
            0 => return None,
            digits => 10_f64.powi(-digits),
        },
        // Sexagesimal: the number after the point selects the smallest shown unit.
        b'm' => match digits? {
            3 => 1.0 / 60.0,
            5 => 1.0 / 600.0,
            6 => 1.0 / 3600.0,
            8 => 1.0 / 36_000.0,
            9 => 1.0 / 360_000.0,
            _ => return None,
        },
        _ => return None,
    };
    // Drivers round or truncate, so accept a whole unit.
    Some(unit * 1.000_001)
}

fn matches_value(requested: &MemberValue, actual: &MemberValue, rounding: f64) -> bool {
    match (requested, actual) {
        (MemberValue::Number(left), MemberValue::Number(right)) => (left - right).abs() <= rounding,
        (MemberValue::Text(left), MemberValue::Text(right)) => left
            .trim()
            .chars()
            .filter(|ch| !matches!(ch, '\r' | '\n'))
            .eq(right.chars()),
        _ => requested == actual,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerMessage, decode};

    fn definition(xml: &str) -> VectorDefinition {
        let ServerMessage::Define(property) = decode(xml.as_bytes(), 0).unwrap() else {
            panic!("expected a definition");
        };
        property
    }

    fn update(xml: &str) -> VectorUpdate {
        let ServerMessage::Set { update, .. } = decode(xml.as_bytes(), 0).unwrap() else {
            panic!("expected a vector update");
        };
        update
    }

    #[test]
    fn accepts_an_abort_switch_that_resets_when_the_driver_acknowledges() {
        let abort = definition(
            r#"<defSwitchVector device="Mount" name="TELESCOPE_ABORT_MOTION" perm="rw" timestamp="2026-11-19T12:00:00"><defSwitch name="ABORT">Off</defSwitch></defSwitchVector>"#,
        );
        let pending =
            PreparedWrite::new(&abort, [("ABORT".to_owned(), MemberValue::Switch(true))]).unwrap();
        let stale = update(
            r#"<setSwitchVector device="Mount" name="TELESCOPE_ABORT_MOTION" state="Ok" timestamp="2026-11-19T11:59:59"><oneSwitch name="ABORT">Off</oneSwitch></setSwitchVector>"#,
        );
        assert_eq!(pending.observe(&stale), WriteReply::Pending);
        let reset = update(
            r#"<setSwitchVector device="Mount" name="TELESCOPE_ABORT_MOTION" state="Ok"><oneSwitch name="ABORT">Off</oneSwitch></setSwitchVector>"#,
        );
        assert_eq!(pending.observe(&reset), WriteReply::Acknowledged);
    }

    #[test]
    fn replies_within_the_same_second_acknowledge_aborts_and_guide_pulses() {
        const TIME: &str = "2026-12-20T14:09:19";
        let abort = definition(&format!(
            r#"<defSwitchVector device="Focuser" name="FOCUS_ABORT_MOTION" state="Ok" perm="rw" rule="AtMostOne" timestamp="{TIME}"><defSwitch name="ABORT">Off</defSwitch></defSwitchVector>"#
        ));
        let write =
            PreparedWrite::new(&abort, [("ABORT".into(), MemberValue::Switch(true))]).unwrap();
        let reply = update(&format!(
            r#"<setSwitchVector device="Focuser" name="FOCUS_ABORT_MOTION" state="Ok" timestamp="{TIME}"><oneSwitch name="ABORT">Off</oneSwitch></setSwitchVector>"#
        ));
        assert_eq!(write.observe(&reply), WriteReply::Acknowledged);

        for state in ["Ok", "Busy"] {
            let pulse = definition(&format!(
                r#"<defNumberVector device="Mount" name="TELESCOPE_TIMED_GUIDE_NS" state="{state}" perm="rw" timestamp="{TIME}"><defNumber name="TIMED_GUIDE_N">0</defNumber><defNumber name="TIMED_GUIDE_S">0</defNumber></defNumberVector>"#
            ));
            let write = PreparedWrite::new(
                &pulse,
                [("TIMED_GUIDE_N".into(), MemberValue::Number(300.0))],
            )
            .unwrap();
            let reply = update(&format!(
                r#"<setNumberVector device="Mount" name="TELESCOPE_TIMED_GUIDE_NS" state="{state}" timestamp="{TIME}"><oneNumber name="TIMED_GUIDE_N">0</oneNumber></setNumberVector>"#
            ));
            assert_eq!(write.observe(&reply), WriteReply::Acknowledged);
        }
    }

    #[test]
    fn rounded_and_measured_replies_acknowledge_within_the_same_second() {
        const TIME: &str = "2026-12-20T14:09:19";
        let observe = |property: &str, format: &str, requested: f64, reported: &str| {
            let definition = definition(&format!(
                r#"<defNumberVector device="D" name="{property}" state="Ok" perm="rw" timestamp="{TIME}"><defNumber name="V" format="{format}">1</defNumber></defNumberVector>"#
            ));
            PreparedWrite::new(&definition, [("V".into(), MemberValue::Number(requested))])
                .unwrap()
                .observe(&update(&format!(
                    r#"<setNumberVector device="D" name="{property}" state="Ok" timestamp="{TIME}"><oneNumber name="V">{reported}</oneNumber></setNumberVector>"#
                )))
        };
        for (property, format, requested, reported, reply) in [
            (
                "GAIN",
                "%5.2f",
                19.972_222,
                "19.97",
                WriteReply::Acknowledged,
            ),
            ("GAIN", "%5.2f", 19.972_222, "19.94", WriteReply::Pending),
            ("POSITION", "%6.0f", 25_000.0, "24999", WriteReply::Pending),
            ("POSITION", "%g", 2.5, "2.6", WriteReply::Pending),
            (
                "RA",
                "%010.6m",
                6.512_345,
                "6:30:44",
                WriteReply::Acknowledged,
            ),
            ("RA", "%010.6m", 6.512_345, "6:30:40", WriteReply::Pending),
            // The cooler reports the sensor, not the requested set point.
            (
                "CCD_TEMPERATURE",
                "%5.2f",
                -10.0,
                "20.00",
                WriteReply::Acknowledged,
            ),
        ] {
            assert_eq!(
                observe(property, format, requested, reported),
                reply,
                "{property} {requested} {reported}"
            );
        }
    }

    #[test]
    fn serializes_exclusive_switch_and_accepts_only_matching_idle_disconnect() {
        let connection = definition(concat!(
            r#"<defSwitchVector device="Astro &amp; Co" name="CONNECTION" perm="rw" state="Ok" "#,
            r#"rule="OneOfMany" timestamp="2026-11-20T11:42:41">"#,
            r#"<defSwitch name="CONNECT">On</defSwitch><defSwitch name="DISCONNECT">Off</defSwitch>"#,
            "</defSwitchVector>"
        ));
        let write = PreparedWrite::new(
            &connection,
            [("DISCONNECT".into(), MemberValue::Switch(true))],
        )
        .unwrap();
        assert_eq!(write.key(), &connection.key);
        assert_eq!(
            write.xml(),
            concat!(
                r#"<newSwitchVector device="Astro &amp; Co" name="CONNECTION">"#,
                r#"<oneSwitch name="CONNECT">Off</oneSwitch><oneSwitch name="DISCONNECT">On</oneSwitch>"#,
                "</newSwitchVector>"
            )
        );
        let reply = |state: &str, timestamp: &str, target: &str| {
            update(&format!(
                r#"<setSwitchVector device="Astro &amp; Co" name="CONNECTION" state="{state}" timestamp="{timestamp}"><oneSwitch name="DISCONNECT">{target}</oneSwitch></setSwitchVector>"#,
            ))
        };
        assert_eq!(
            write.observe(&reply("Idle", "2026-11-20T11:42:41", "Off")),
            WriteReply::Pending
        );
        assert_eq!(
            write.observe(&reply("Idle", "2026-11-20T11:42:41", "On")),
            WriteReply::Acknowledged
        );
        assert_eq!(
            write.observe(&reply("Alert", "2026-11-20T11:42:41.000Z", "Off")),
            WriteReply::Pending
        );
        assert_eq!(
            write.observe(&reply("Ok", "2026-11-20T11:42:40.999Z", "On")),
            WriteReply::Pending
        );
        assert_eq!(
            write.observe(&reply("Alert", "2026-11-20T11:42:41.001Z", "Off")),
            WriteReply::Rejected
        );
        assert_eq!(
            PreparedWrite::new(
                &connection,
                [("CONNECT".into(), MemberValue::Switch(false))]
            )
            .unwrap_err(),
            PrepareWriteError::SwitchRule
        );
    }

    #[test]
    fn text_acknowledgement_checks_the_fresh_member_and_escapes_wire_content() {
        let definition = definition(concat!(
            r#"<defTextVector device="Mount" name="DEVICE_PORT" state="Ok" timestamp="same">"#,
            r#"<defText name="PORT">old</defText></defTextVector>"#,
        ));
        let write = PreparedWrite::new(
            &definition,
            [("PORT".into(), MemberValue::Text("<>&\"".into()))],
        )
        .unwrap();
        assert!(write.xml().contains("&lt;&gt;&amp;&quot;"));
        let reply = |timestamp: &str, target: &str| {
            update(&format!(
                r#"<setTextVector device="Mount" name="DEVICE_PORT" state="Ok" timestamp="{timestamp}"><oneText name="PORT">{target}</oneText></setTextVector>"#,
            ))
        };
        assert_eq!(
            write.observe(&reply("different", "old")),
            WriteReply::Pending
        );
        assert_eq!(
            write.observe(&reply("same", "&lt;&gt;&amp;&quot;")),
            WriteReply::Acknowledged
        );
        let wrong_device =
            update(r#"<setTextVector device="Camera" name="DEVICE_PORT" state="Busy"/>"#);
        assert_eq!(write.observe(&wrong_device), WriteReply::Pending);
    }

    #[test]
    fn an_idle_reply_that_shows_the_requested_value_acknowledges() {
        let park = definition(
            r#"<defSwitchVector device="Mount" name="TELESCOPE_PARK" perm="rw" state="Idle" rule="OneOfMany" timestamp="2026-11-20T11:42:41"><defSwitch name="PARK">Off</defSwitch><defSwitch name="UNPARK">On</defSwitch></defSwitchVector>"#,
        );
        let write =
            PreparedWrite::new(&park, [("UNPARK".into(), MemberValue::Switch(true))]).unwrap();
        let reply = |unpark: &str| {
            update(&format!(
                r#"<setSwitchVector device="Mount" name="TELESCOPE_PARK" state="Idle" timestamp="2026-11-20T11:42:42"><oneSwitch name="UNPARK">{unpark}</oneSwitch></setSwitchVector>"#,
            ))
        };
        assert_eq!(write.observe(&reply("On")), WriteReply::Acknowledged);
        assert_eq!(write.observe(&reply("Off")), WriteReply::Pending);
    }
}
