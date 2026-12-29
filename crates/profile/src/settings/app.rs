// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Application section.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range, push};

/// Log levels accepted by `app.logLevel`.
pub const LOG_LEVELS: &[&str] = &["error", "warn", "info", "debug", "trace"];

/// General application settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AppSettings {
    /// Device status polling interval in seconds (0.1 to 60).
    #[schema(minimum = 0.1, maximum = 60.0)]
    pub polling_interval_s: f64,
    /// Log level: error, warn, info, debug or trace.
    pub log_level: String,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            polling_interval_s: 1.0,
            log_level: "info".into(),
        }
    }
}

impl AppSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        check_range(
            out,
            p,
            "pollingIntervalS",
            self.polling_interval_s,
            0.1,
            60.0,
        );
        if !LOG_LEVELS.contains(&self.log_level.as_str()) {
            push(
                out,
                &format!("{p}/logLevel"),
                format!("must be one of {LOG_LEVELS:?}"),
            );
        }
    }
}
