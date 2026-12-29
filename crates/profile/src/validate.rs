// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Validation helpers and the name-template token list.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// One validation failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Violation {
    /// JSON Pointer (RFC 6901) into the settings document.
    pub pointer: String,
    /// Human-readable message.
    pub message: String,
}

/// Tokens allowed in file name templates.
pub const NAME_TOKENS: &[&str] = &[
    "date",
    "date12",
    "dateUtc",
    "datetime",
    "time",
    "timeUtc",
    "type",
    "filter",
    "exposureS",
    "frame",
    "binning",
    "gain",
    "offset",
    "sensorTempC",
    "targetTempC",
    "camera",
    "telescope",
    "target",
    "profile",
    "mjd",
    "focuserPosition",
    "readoutMode",
    "applicationStartDate",
    "bitDepth",
    "focuserTempC",
    "heightPx",
    "hfrPx",
    "imageId",
    "peakDec",
    "peakDecArcsec",
    "peakRa",
    "peakRaArcsec",
    "rmsArcsec",
    "rmsPx",
    "rotatorAngleDeg",
    "sequenceTitle",
    "skyQuality",
    "starCount",
    "usbLimit",
    "widthPx",
];

/// Largest supported width for zero-padding an integer name token.
pub const MAX_NAME_TOKEN_WIDTH: usize = 64;

pub(crate) fn push(out: &mut Vec<Violation>, pointer: &str, message: String) {
    out.push(Violation {
        pointer: pointer.to_owned(),
        message,
    });
}

/// Require finite `v` within [lo, hi]; reports at `{parent}/{field}`.
pub(crate) fn check_range(
    out: &mut Vec<Violation>,
    parent: &str,
    field: &str,
    v: f64,
    lo: f64,
    hi: f64,
) {
    if !(v.is_finite() && v >= lo && v <= hi) {
        push(
            out,
            &format!("{parent}/{field}"),
            format!("must be between {lo} and {hi}"),
        );
    }
}

/// Longest name of a site, a telescope or a person; it goes into image headers and file names.
pub(crate) const MAX_NAME: usize = 200;
/// Longest host name (RFC 1035).
pub(crate) const MAX_HOST: usize = 253;
/// Longest path or template of a path.
pub(crate) const MAX_PATH: usize = 1024;

/// Require at most `max` characters; reports at `{parent}/{field}`.
pub(crate) fn check_length(
    out: &mut Vec<Violation>,
    parent: &str,
    field: &str,
    text: &str,
    max: usize,
) {
    if text.chars().count() > max {
        push(
            out,
            &format!("{parent}/{field}"),
            format!("must be at most {max} characters"),
        );
    }
}

/// Validate a `{token}` / `{token:0N}` name template.
pub(crate) fn check_template(out: &mut Vec<Violation>, pointer: &str, t: &str) {
    if t.trim().is_empty() {
        push(out, pointer, "must not be empty".into());
        return;
    }
    if t.chars().count() > MAX_PATH {
        push(
            out,
            pointer,
            format!("must be at most {MAX_PATH} characters"),
        );
        return;
    }
    if t.contains('\\') || t.starts_with('/') || t.split('/').any(|s| s == "..") {
        push(
            out,
            pointer,
            "must be a relative path using '/' without '..'".into(),
        );
    }
    let mut rest = t;
    while let Some(i) = rest.find(['{', '}']) {
        if rest.as_bytes()[i] == b'}' {
            push(out, pointer, "unmatched closing brace".into());
            return;
        }
        let after = &rest[i + 1..];
        let Some(j) = after.find('}') else {
            push(out, pointer, "unclosed opening brace".into());
            return;
        };
        let inner = &after[..j];
        let (name, fmt) = inner
            .split_once(':')
            .map_or((inner, None), |(n, f)| (n, Some(f)));
        if !NAME_TOKENS.contains(&name) {
            push(out, pointer, format!("unknown token '{name}'"));
        }
        if let Some(f) = fmt
            && name_token_width(f).is_none()
        {
            push(
                out,
                pointer,
                format!(
                    "bad format '{f}' for token '{name}' (expected 0N, width at most {MAX_NAME_TOKEN_WIDTH})"
                ),
            );
        }
        rest = &after[j + 1..];
    }
}

/// Parse a zero-padding specifier supported by the file-name renderer.
#[must_use]
pub fn name_token_width(format: &str) -> Option<usize> {
    format
        .strip_prefix('0')
        .filter(|width| !width.is_empty() && width.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|width| width.parse().ok())
        .filter(|width| *width <= MAX_NAME_TOKEN_WIDTH)
}
