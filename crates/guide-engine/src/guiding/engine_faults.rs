// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Guiding/EngineFaults.cs

//! Port of `Guiding/EngineFaults.cs` (rate-limited engine fault reports) — filled by T55.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use crate::core::Time;
use crate::guiding::events::GuiderEvent;

/// Rate limit of [`GuiderEvent::EngineFault`]: one report per source and
/// [`EngineFaults::INTERVAL`], so that a fault that repeats every frame does not flood the log of
/// the host. Thread-safe.
#[derive(Debug, Default)]
pub struct EngineFaults {
    sources: Mutex<HashMap<String, (Time, i32)>>,
}

impl EngineFaults {
    /// Shortest time between two reports of the same source.
    pub const INTERVAL: Duration = Duration::from_mins(1);

    /// An empty limiter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The event reporting a fault in `source`; `None` while that source waits out
    /// [`Self::INTERVAL`]. `error_type` is the exception type name (C# `ex.GetType().Name`),
    /// `message` its message and `details` the whole error for the log of the host.
    pub fn report(
        &self,
        now: Time,
        source: &str,
        error_type: &str,
        message: &str,
        details: Option<String>,
    ) -> Option<GuiderEvent> {
        let interval = jiff::SignedDuration::from_secs(60);
        let mut sources = self.sources.lock().unwrap_or_else(PoisonError::into_inner);
        let mut suppressed = 0;
        if let Some(last) = sources.get_mut(source) {
            if now >= last.0 && now.duration_since(last.0) < interval {
                last.1 += 1;
                return None;
            }
            suppressed = last.1;
        }

        sources.insert(source.to_owned(), (now, 0));
        Some(GuiderEvent::EngineFault {
            t: now,
            source: source.to_owned(),
            message: format!("{error_type}: {message}"),
            suppressed,
            details,
            fatal: false,
        })
    }

    /// [`Self::report`] for a Rust error: the type name is the last path segment of `E`, the
    /// details hold the error, its `Debug` form and its source chain.
    pub fn report_error<E: std::error::Error>(
        &self,
        now: Time,
        source: &str,
        error: &E,
    ) -> Option<GuiderEvent> {
        let full = std::any::type_name::<E>();
        let name = full.rsplit("::").next().unwrap_or(full);
        let mut details = format!("{full}: {error}\n{error:?}");
        let mut cause = error.source();
        while let Some(c) = cause {
            let _ = write!(details, "\n ---> {c}");
            cause = c.source();
        }
        self.report(now, source, name, &error.to_string(), Some(details))
    }
}
