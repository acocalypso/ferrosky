// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Profile-local INDI connection and managed driver selection.

use std::{collections::BTreeSet, net::IpAddr};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, push};

/// How the profile reaches its INDI equipment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum IndiMode {
    /// Connect to an independently managed server.
    Remote,
    /// Run a private server on this daemon host.
    Managed,
}

/// A server endpoint and the driver catalogue entries selected by the profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct IndiServerSettings {
    /// Server lifecycle mode.
    pub mode: IndiMode,
    /// DNS host or IP literal. Managed servers always use IPv4 loopback.
    pub host: String,
    /// INDI control port.
    pub port: u16,
    /// Selected driver executable basenames in start order.
    #[serde(default)]
    pub drivers: Vec<String>,
}

impl IndiServerSettings {
    pub(super) fn validate(&self, errors: &mut Vec<Violation>) {
        let host_valid = match self.mode {
            IndiMode::Managed => matches!(self.host.as_str(), "localhost" | "127.0.0.1"),
            IndiMode::Remote => valid_host(&self.host),
        };
        if !host_valid {
            push(
                errors,
                "/indiServer/host",
                "invalid INDI hostname or IP address".to_owned(),
            );
        }
        if self.port == 0 {
            push(
                errors,
                "/indiServer/port",
                "must be between 1 and 65535".to_owned(),
            );
        }
        match self.mode {
            IndiMode::Remote if !self.drivers.is_empty() => {
                push(
                    errors,
                    "/indiServer/drivers",
                    "remote servers manage their own drivers".to_owned(),
                );
            }
            IndiMode::Managed if self.drivers.is_empty() || self.drivers.len() > 64 => {
                push(
                    errors,
                    "/indiServer/drivers",
                    "select between 1 and 64 drivers".to_owned(),
                );
            }
            _ => {}
        }
        let mut seen = BTreeSet::new();
        for (i, driver) in self.drivers.iter().enumerate() {
            if !valid_indi_driver_id(driver) || !seen.insert(driver) {
                push(
                    errors,
                    &format!("/indiServer/drivers/{i}"),
                    "invalid or duplicate driver ID".to_owned(),
                );
            }
        }
    }
}

fn valid_host(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return !ip.is_unspecified();
    }
    !host.is_empty()
        && host.len() <= 253
        && host.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Whether an ID is a safe executable basename for an installed INDI catalogue entry.
#[must_use]
pub fn valid_indi_driver_id(id: &str) -> bool {
    id.len() <= 128
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
