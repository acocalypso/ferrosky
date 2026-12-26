// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/Guider.Faults.cs

//! Engine faults (port of `Guider.Faults.cs`): errors of optional components that the guider
//! swallows so the guide loop carries on, reported to the host as `GuiderEvent::EngineFault`.
//! The rate limiter (`EngineFaults`) is shared with the event delivery, which reports a panicking
//! subscriber.

use super::GuiderInner;

impl GuiderInner {
    /// Reports a swallowed error (rate-limited per source); never fails. `error_type` is the C#
    /// exception type name.
    pub(super) fn report_fault(&mut self, source: &str, error_type: &str, message: &str) {
        let now = self.clock.utc_now();
        if let Some(e) = self.faults.report(
            now,
            source,
            error_type,
            message,
            Some(format!("{error_type}: {message}")),
        ) {
            self.publish_event(e);
        }
    }
}
