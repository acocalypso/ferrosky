// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Protocol/INDIProtocolParser.cs

//! Decoding of the device definitions, updates, and messages sent by an INDI server.

use std::io::{self, Read};

use base64::{engine::general_purpose::STANDARD, read::DecoderReader};
use bytes::Bytes;
use flate2::{Decompress, FlushDecompress, Status};
use thiserror::Error;

use crate::framing::is_xml_space;
use crate::property::{
    BlobMetadata, MemberDefinition, MemberUpdate, MemberValue, NumberMetadata, Permission,
    PropertyKey, PropertyState, SwitchRule, VectorDefinition, VectorKind, VectorUpdate,
};
use crate::xml::{InvalidXml, Reader, Tag};

/// Failure to parse a framed server message.
#[derive(Debug, Error)]
pub enum DecodeError {
    /// XML or INDI element structure is invalid.
    #[error("invalid INDI XML or element structure")]
    Invalid,
    /// A well-framed element is outside the supported server vocabulary.
    #[error("unsupported INDI element {0}")]
    Unsupported(String),
}

impl From<InvalidXml> for DecodeError {
    fn from(_: InvalidXml) -> Self {
        Self::Invalid
    }
}

/// An INDI server message, in wire order.
#[derive(Debug, PartialEq)]
pub enum ServerMessage {
    /// A new or replacement vector definition.
    Define(VectorDefinition),
    /// A vector update with any binary payloads held separately from the property values.
    Set {
        /// Vector state and member changes.
        update: VectorUpdate,
        /// BLOB members in wire order. Empty members and decoding failures are explicit.
        blobs: Vec<Blob>,
    },
    /// Removal of one property or every property belonging to the device.
    Delete {
        /// Device to remove properties from.
        device: String,
        /// The property to remove, or none to remove the device.
        name: Option<String>,
    },
    /// A driver or server notice.
    Message {
        /// Originating device, when present.
        device: Option<String>,
        /// Server-provided timestamp, when present.
        timestamp: Option<String>,
        /// Message text.
        text: String,
    },
}

/// One binary payload from a BLOB vector update.
#[derive(Debug, PartialEq, Eq)]
pub struct Blob {
    /// BLOB member name within the vector.
    pub name: String,
    /// Decoded data, an explicit empty update, or a decoding failure.
    pub data: Result<Option<Bytes>, BlobError>,
}

/// Failure isolated to a single BLOB member.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum BlobError {
    /// Base64 or zlib decoding failed.
    #[error("invalid INDI BLOB data")]
    Invalid,
    /// The decoded payload exceeded the vector's remaining byte budget.
    #[error("INDI BLOB exceeds the decoded byte limit")]
    TooLarge,
}

/// Decodes one complete frame and bounds the total decoded BLOB bytes per vector.
///
/// Call before acquiring a property-store write lock. Empty BLOBs are represented explicitly,
/// allowing consumers to discard stale image data even when a driver sends a payload-free update.
pub fn decode(frame: &[u8], max_blob_bytes: usize) -> Result<ServerMessage, DecodeError> {
    decode_frame(frame, Some(max_blob_bytes))
}

pub(crate) fn decode_control(frame: &[u8]) -> Result<ServerMessage, DecodeError> {
    decode_frame(frame, None)
}

fn decode_frame(frame: &[u8], max_blob_bytes: Option<usize>) -> Result<ServerMessage, DecodeError> {
    let mut reader = Reader::new(frame)?;
    let root = reader.start()?;
    let message = match root.name {
        "delProperty" => ServerMessage::Delete {
            device: required(&root, "device")?,
            name: owned(&root, "name").filter(|name| !name.is_empty()),
        },
        "message" => ServerMessage::Message {
            device: owned(&root, "device"),
            timestamp: owned(&root, "timestamp"),
            text: owned(&root, "message").unwrap_or_default(),
        },
        name => {
            let (suffix, definition) = name
                .strip_prefix("def")
                .map(|suffix| (suffix, true))
                .or_else(|| name.strip_prefix("set").map(|suffix| (suffix, false)))
                .ok_or_else(|| DecodeError::Unsupported(name.to_owned()))?;
            let (kind, def_tag, set_tag) = match suffix {
                "NumberVector" => (VectorKind::Number, "defNumber", "oneNumber"),
                "SwitchVector" => (VectorKind::Switch, "defSwitch", "oneSwitch"),
                "TextVector" => (VectorKind::Text, "defText", "oneText"),
                "LightVector" => (VectorKind::Light, "defLight", "oneLight"),
                "BLOBVector" => (VectorKind::Blob, "defBLOB", "oneBLOB"),
                _ => return Err(DecodeError::Unsupported(name.to_owned())),
            };
            if definition {
                define(&mut reader, &root, kind, def_tag)?
            } else {
                if kind == VectorKind::Blob && max_blob_bytes.is_none() {
                    return Err(DecodeError::Unsupported(name.to_owned()));
                }
                update(
                    &mut reader,
                    &root,
                    kind,
                    set_tag,
                    max_blob_bytes.unwrap_or_default(),
                )?
            }
        }
    };
    if !root.empty {
        if reader.next_child()? {
            return Err(DecodeError::Invalid);
        }
        reader.end(root.name)?;
    }
    reader.finish()?;
    Ok(message)
}

fn define(
    reader: &mut Reader<'_>,
    root: &Tag<'_>,
    kind: VectorKind,
    expected: &str,
) -> Result<ServerMessage, DecodeError> {
    let mut definition = VectorDefinition {
        key: key(root)?,
        kind,
        label: owned(root, "label"),
        group: owned(root, "group"),
        state: root.get("state").map_or(PropertyState::Idle, state),
        permission: root.get("perm").map(permission),
        rule: root.get("rule").map(switch_rule),
        timeout: root
            .get("timeout")
            .map(number)
            .filter(|seconds| seconds.is_finite()),
        timestamp: owned(root, "timestamp"),
        members: Vec::new(),
    };
    while !root.empty && reader.next_child()? {
        let tag = member(reader, expected)?;
        let text = member_text(reader, &tag)?;
        definition.members.push(MemberDefinition {
            name: required(&tag, "name")?,
            label: owned(&tag, "label"),
            value: value(kind, &tag, &text),
            number: number_metadata(kind, &tag),
        });
    }
    Ok(ServerMessage::Define(definition))
}

fn update(
    reader: &mut Reader<'_>,
    root: &Tag<'_>,
    kind: VectorKind,
    expected: &str,
    mut remaining: usize,
) -> Result<ServerMessage, DecodeError> {
    let mut update = VectorUpdate {
        key: key(root)?,
        kind,
        state: root.get("state").map(state),
        timeout: root
            .get("timeout")
            .map(number)
            .filter(|seconds| seconds.is_finite()),
        timestamp: owned(root, "timestamp"),
        members: Vec::new(),
    };
    let mut blobs = Vec::new();
    while !root.empty && reader.next_child()? {
        let tag = member(reader, expected)?;
        let text = member_text(reader, &tag)?;
        let name = required(&tag, "name")?;
        let mut value = value(kind, &tag, &text);
        if let MemberValue::Blob(metadata) = &mut value {
            let compressed = metadata.format.as_deref().is_some_and(|format| {
                format
                    .as_bytes()
                    .last_chunk::<2>()
                    .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".z"))
            });
            let data = decode_blob(&text, compressed, remaining);
            if let Ok(Some(bytes)) = &data {
                remaining -= bytes.len();
                if compressed && let Some(format) = &mut metadata.format {
                    format.truncate(format.len() - 2);
                }
            }
            blobs.push(Blob {
                name: name.clone(),
                data,
            });
        }
        update.members.push(MemberUpdate {
            name,
            value,
            number: number_metadata(kind, &tag),
        });
    }
    Ok(ServerMessage::Set { update, blobs })
}

fn member<'a>(reader: &mut Reader<'a>, expected: &str) -> Result<Tag<'a>, DecodeError> {
    let tag = reader.start()?;
    if tag.name != expected {
        return Err(DecodeError::Invalid);
    }
    Ok(tag)
}

fn member_text<'a>(
    reader: &mut Reader<'a>,
    tag: &Tag<'_>,
) -> Result<std::borrow::Cow<'a, str>, DecodeError> {
    if tag.empty {
        return Ok("".into());
    }
    let text = reader.text()?;
    reader.end(tag.name)?;
    Ok(text)
}

fn key(tag: &Tag<'_>) -> Result<PropertyKey, DecodeError> {
    Ok(PropertyKey {
        device: required(tag, "device")?,
        name: required(tag, "name")?,
    })
}

fn required(tag: &Tag<'_>, attribute: &str) -> Result<String, DecodeError> {
    owned(tag, attribute)
        .filter(|value| !value.is_empty())
        .ok_or(DecodeError::Invalid)
}

fn owned(tag: &Tag<'_>, attribute: &str) -> Option<String> {
    tag.get(attribute).map(str::to_owned)
}

fn value(kind: VectorKind, tag: &Tag<'_>, text: &str) -> MemberValue {
    match kind {
        VectorKind::Number => MemberValue::Number(number(text)),
        VectorKind::Switch => MemberValue::Switch(text.trim().eq_ignore_ascii_case("on")),
        VectorKind::Text => MemberValue::Text(text.replace(['\r', '\n'], "").trim().to_owned()),
        VectorKind::Light => MemberValue::Light(state(text.trim())),
        VectorKind::Blob => MemberValue::Blob(BlobMetadata {
            format: owned(tag, "format"),
            size: tag.get("size").and_then(|size| size.parse().ok()),
        }),
    }
}

fn number_metadata(kind: VectorKind, tag: &Tag<'_>) -> Option<NumberMetadata> {
    (kind == VectorKind::Number)
        .then(|| NumberMetadata {
            format: owned(tag, "format"),
            min: tag.get("min").map(number),
            max: tag.get("max").map(number),
            step: tag.get("step").map(number),
        })
        .filter(|metadata| {
            metadata.format.is_some()
                || metadata.min.is_some()
                || metadata.max.is_some()
                || metadata.step.is_some()
        })
}

fn state(value: &str) -> PropertyState {
    match value.to_ascii_lowercase().as_str() {
        "ok" => PropertyState::Ok,
        "busy" => PropertyState::Busy,
        "alert" => PropertyState::Alert,
        _ => PropertyState::Idle,
    }
}

fn permission(value: &str) -> Permission {
    match value.to_ascii_lowercase().as_str() {
        "rw" => Permission::ReadWrite,
        "wo" => Permission::WriteOnly,
        _ => Permission::ReadOnly,
    }
}

fn switch_rule(value: &str) -> SwitchRule {
    match value.to_ascii_lowercase().as_str() {
        "atmostone" => SwitchRule::AtMostOne,
        "anyofmany" => SwitchRule::AnyOfMany,
        _ => SwitchRule::OneOfMany,
    }
}

/// Reads a decimal or sexagesimal number. Unreadable text gives NaN, which no reading accepts.
fn number(text: &str) -> f64 {
    let text = text.trim();
    text.parse()
        .ok()
        .or_else(|| sexagesimal(text))
        .unwrap_or(f64::NAN)
}

/// Reads two or three fields separated by spaces, colons or semicolons.
fn sexagesimal(text: &str) -> Option<f64> {
    let (sign, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let mut fields = Vec::with_capacity(3);
    for part in unsigned.split([':', ';']) {
        let before = fields.len();
        for field in part.split_whitespace() {
            if !field.starts_with(|ch: char| ch.is_ascii_digit() || ch == '.') {
                return None;
            }
            fields.push(field.parse::<f64>().ok()?);
        }
        if fields.len() == before {
            return None;
        }
    }
    match fields[..] {
        [whole, minutes] => Some(sign * (whole + minutes / 60.0)),
        [whole, minutes, seconds] => Some(sign * (whole + minutes / 60.0 + seconds / 3600.0)),
        _ => None,
    }
}

struct WithoutXmlSpace<'a>(&'a [u8]);

impl Read for WithoutXmlSpace<'_> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let mut written = 0;
        while written < output.len() {
            let Some((&byte, remaining)) = self.0.split_first() else {
                break;
            };
            self.0 = remaining;
            if !is_xml_space(byte) {
                output[written] = byte;
                written += 1;
            }
        }
        Ok(written)
    }
}

fn decode_blob(text: &str, compressed: bool, limit: usize) -> Result<Option<Bytes>, BlobError> {
    if text.bytes().all(is_xml_space) {
        return Ok(None);
    }
    let mut base64 = DecoderReader::new(WithoutXmlSpace(text.as_bytes()), &STANDARD);
    if compressed {
        let mut compressed = Vec::new();
        base64
            .read_to_end(&mut compressed)
            .map_err(|_| BlobError::Invalid)?;
        inflate(&compressed, limit).map(Some)
    } else {
        read_bounded(base64, limit).map(Some)
    }
}

fn inflate(mut input: &[u8], limit: usize) -> Result<Bytes, BlobError> {
    let mut inflater = Decompress::new(true);
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        let (previous_in, previous_out) = (inflater.total_in(), inflater.total_out());
        let status = inflater
            .decompress(input, &mut buffer, FlushDecompress::None)
            .map_err(|_| BlobError::Invalid)?;
        let consumed = (inflater.total_in() - previous_in) as usize;
        let written = (inflater.total_out() - previous_out) as usize;
        if written > limit - output.len() {
            return Err(BlobError::TooLarge);
        }
        output.extend_from_slice(&buffer[..written]);
        input = &input[consumed..];
        if status == Status::StreamEnd && input.is_empty() {
            return Ok(Bytes::from(output));
        }
        if status == Status::StreamEnd || (consumed == 0 && written == 0) {
            return Err(BlobError::Invalid);
        }
    }
}

fn read_bounded(reader: impl Read, limit: usize) -> Result<Bytes, BlobError> {
    let mut decoded = Vec::new();
    reader
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut decoded)
        .map_err(|_| BlobError::Invalid)?;
    if decoded.len() > limit {
        return Err(BlobError::TooLarge);
    }
    Ok(Bytes::from(decoded))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sexagesimal_numbers_accept_every_separator_and_reject_garbage() {
        for (text, expected) in [
            ("12 30 36", 12.51),
            ("12:30:36", 12.51),
            ("12;30;36", 12.51),
            ("12: 30: 36", 12.51),
            ("-10 30.3", -10.505),
            ("-0:30", -0.5),
            ("+1:30", 1.5),
            (" 7.25 ", 7.25),
        ] {
            assert!((number(text) - expected).abs() < 1e-9, "{text}");
        }
        for text in ["", "abc", "12:x", "12::30", "12:-30", "1 2 3 4", "12:30:"] {
            assert!(number(text).is_nan(), "{text}");
        }
    }
}
