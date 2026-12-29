// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! System DTOs.

use crate::{AnyJson, Timestamp};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Role of an instance in a multi-instance group.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum InstanceRole {
    /// Not part of a group.
    #[default]
    Standalone,
    /// Group leader.
    Leader,
    /// Group follower.
    Follower,
}

impl InstanceRole {
    /// Wire name (`standalone`, `leader`, `follower`), also used in the mDNS TXT record.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::Leader => "leader",
            Self::Follower => "follower",
        }
    }
}

/// Identity of this daemon instance.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceInfo {
    /// Instance name (`default`, `rig-a`, ...).
    pub name: String,
    /// Persistent instance id.
    pub id: Uuid,
    /// Listen port.
    pub port: u16,
    /// Role.
    pub role: InstanceRole,
}

/// Build information.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BuildInfo {
    /// Git commit.
    pub commit: Option<String>,
    /// Build date.
    pub date: Option<String>,
    /// Cargo profile.
    pub profile: String,
}

/// Body of `GET /system/info`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemInfo {
    /// Always `Ferrosky`.
    pub product: String,
    /// Daemon version.
    pub version: String,
    /// REST API version.
    pub api_version: String,
    /// Build.
    pub build: BuildInfo,
    /// OS.
    pub os: String,
    /// CPU architecture.
    pub arch: String,
    /// Hostname.
    pub hostname: Option<String>,
    /// Start time.
    pub started_at: Timestamp,
    /// Uptime, seconds.
    pub uptime_s: f64,
    /// Compiled features.
    pub features: Vec<String>,
    /// Data directory.
    pub data_dir: String,
    /// Active profile.
    pub active_profile_id: Option<Uuid>,
    /// Instance identity.
    pub instance: InstanceInfo,
}

/// Body of `GET /system/health`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HealthDto {
    /// `ok`.
    pub status: String,
    /// Persistent instance id, also advertised over mDNS. Pairing clients compare it with
    /// the identity bound to a pairing code before they send the code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<Uuid>,
}

/// Body of `GET /system/time`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SystemTimeDto {
    /// UTC now.
    pub utc: Timestamp,
    /// IANA zone.
    pub timezone: Option<String>,
    /// UTC offset, seconds.
    pub utc_offset_s: i32,
    /// Where the daemon clock comes from (`system`, or `offset` after a time sync).
    #[serde(default)]
    pub clock_source: crate::gnss::TimeClockSource,
    /// Daemon clock offset against the host clock in seconds (0 for `system`).
    #[serde(default)]
    pub offset_s: f64,
    /// When the last time sync succeeded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_at: Option<Timestamp>,
    /// Source of the last time sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync_source: Option<crate::gnss::TimeSyncSource>,
    /// Whether `POST /system/time/sync` may set the host clock
    /// (`[security] allowHostClock` on Linux with timedate1).
    #[serde(default)]
    pub can_set_host_clock: bool,
}

/// Log level.
#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub enum LogLevelDto {
    /// Trace.
    Trace,
    /// Debug.
    Debug,
    /// Info.
    Info,
    /// Warn.
    Warn,
    /// Error.
    Error,
}

/// A log record.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LogEntryDto {
    /// Sequence.
    pub seq: u64,
    /// Time.
    pub at: Timestamp,
    /// Level.
    pub level: LogLevelDto,
    /// Target module.
    pub target: String,
    /// Message.
    pub message: String,
    /// Structured fields.
    pub fields: AnyJson,
}

/// Query of `GET /system/logs`.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct LogQuery {
    /// Minimum level.
    pub level: Option<LogLevelDto>,
    /// Only entries with `seq` below this.
    pub after: Option<u64>,
    /// Limit.
    pub limit: Option<u32>,
}
