// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A safety monitor driver trait.

use crate::state::{SafetyMonitorCaps, SafetyMonitorStatus};

/// Driver for a safety monitor.
pub trait SafetyMonitorDriver: Send + 'static {
    crate::traits::device_methods!(SafetyMonitorCaps, SafetyMonitorStatus);
}

crate::traits::common_driver!(
    SafetyMonitorDriver,
    SafetyMonitorWrap,
    SafetyMonitorCaps,
    SafetyMonitorStatus,
    true
);
