// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Pure parts of MCP notifications: the severity of an event, and the rate limiter for progress.

use serde_json::Value;
use std::time::{Duration, Instant};

/// Severity of a log notification, in the order of the MCP (syslog) levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Debug.
    Debug,
    /// Info.
    Info,
    /// Notice.
    Notice,
    /// Warning.
    Warning,
    /// Error.
    Error,
    /// Critical.
    Critical,
    /// Alert.
    Alert,
    /// Emergency.
    Emergency,
}

fn state_of(data: &Value) -> &str {
    data.get("state")
        .or_else(|| data.get("status"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

/// The log notification an event produces, if any: its severity and a one-line message.
///
/// The map: failed jobs, save failures and failed sequences are `error`; cancelled jobs, guider
/// alerts and failed deliveries are `warning`; a tripped safety monitor is `alert`; prompts and a
/// recovered safety monitor are `notice`; other state changes of note are `info`.
#[must_use]
pub fn log_for(topic: &str, data: &Value) -> Option<(Severity, String)> {
    let text = |key: &str| data.get(key).and_then(Value::as_str).unwrap_or_default();
    match topic {
        "job.finished" => {
            let kind = text("kind");
            match state_of(data) {
                "failed" => {
                    let detail = data
                        .pointer("/error/detail")
                        .and_then(Value::as_str)
                        .unwrap_or("no detail");
                    Some((Severity::Error, format!("job {kind} failed: {detail}")))
                }
                "cancelled" => Some((Severity::Warning, format!("job {kind} was cancelled"))),
                _ => None,
            }
        }
        "image.saveFailed" => Some((
            Severity::Error,
            format!("saving an image failed: {}", text("message")),
        )),
        "guider.alert" => Some((
            Severity::Warning,
            format!("guider alert: {}", text("message")),
        )),
        "notification.failed" => Some((
            Severity::Warning,
            "a notification could not be delivered".to_owned(),
        )),
        "safety.changed" => {
            let safe = data.get("isSafe").or_else(|| data.get("safe"));
            if safe.and_then(Value::as_bool) == Some(false) {
                Some((
                    Severity::Alert,
                    "the safety monitor reports UNSAFE".to_owned(),
                ))
            } else {
                Some((
                    Severity::Notice,
                    "the safety monitor reports safe".to_owned(),
                ))
            }
        }
        "sequence.state" => {
            let state = state_of(data);
            let severity = if state.contains("fail") {
                Severity::Error
            } else {
                Severity::Info
            };
            Some((severity, format!("sequence {state}")))
        }
        "prompt.opened" => Some((Severity::Notice, "a prompt waits for an answer".to_owned())),
        "mount.parked" | "mount.unparked" | "mount.homed" => {
            Some((Severity::Info, topic.replace('.', " ")))
        }
        _ => None,
    }
}

/// At most one release per interval, latest value wins: the progress of a job at 4 Hz.
#[derive(Debug)]
pub struct Throttle<T> {
    every: Duration,
    last: Option<Instant>,
    pending: Option<T>,
}

impl<T> Throttle<T> {
    /// A throttle that releases at most once per `every`.
    #[must_use]
    pub fn new(every: Duration) -> Self {
        Self {
            every,
            last: None,
            pending: None,
        }
    }

    /// Offer a value at `now`. It is returned when the interval has passed, else kept (replacing
    /// an older kept value).
    pub fn offer(&mut self, value: T, now: Instant) -> Option<T> {
        if self
            .last
            .is_none_or(|last| now.duration_since(last) >= self.every)
        {
            self.last = Some(now);
            self.pending = None;
            Some(value)
        } else {
            self.pending = Some(value);
            None
        }
    }

    /// The kept value, when the interval has passed at `now`.
    pub fn release(&mut self, now: Instant) -> Option<T> {
        let due = self
            .last
            .is_none_or(|last| now.duration_since(last) >= self.every);
        if due && self.pending.is_some() {
            self.last = Some(now);
            self.pending.take()
        } else {
            None
        }
    }

    /// When the kept value becomes due, if one is kept.
    #[must_use]
    pub fn due_at(&self) -> Option<Instant> {
        self.pending
            .as_ref()
            .and_then(|_| self.last.map(|last| last + self.every))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn severities_follow_the_map() {
        let failed = json!({"kind": "mount.slew", "state": "failed", "error": {"detail": "limit"}});
        assert_eq!(
            log_for("job.finished", &failed).map(|l| l.0),
            Some(Severity::Error)
        );
        let cancelled = json!({"kind": "mount.slew", "state": "cancelled"});
        assert_eq!(
            log_for("job.finished", &cancelled).map(|l| l.0),
            Some(Severity::Warning)
        );
        assert_eq!(
            log_for("job.finished", &json!({"state": "succeeded"})),
            None
        );
        assert_eq!(
            log_for("safety.changed", &json!({"isSafe": false})).map(|l| l.0),
            Some(Severity::Alert)
        );
        assert_eq!(log_for("device.state", &json!({})), None);
        assert!(Severity::Alert > Severity::Warning);
    }

    #[test]
    fn the_throttle_releases_four_times_a_second_with_the_latest_value() {
        let mut throttle = Throttle::new(Duration::from_millis(250));
        let t0 = Instant::now();
        assert_eq!(throttle.offer(1, t0), Some(1));
        assert_eq!(throttle.offer(2, t0 + Duration::from_millis(50)), None);
        assert_eq!(throttle.offer(3, t0 + Duration::from_millis(100)), None);
        assert_eq!(throttle.release(t0 + Duration::from_millis(200)), None);
        assert_eq!(throttle.due_at(), Some(t0 + Duration::from_millis(250)));
        assert_eq!(throttle.release(t0 + Duration::from_millis(260)), Some(3));
        assert_eq!(throttle.release(t0 + Duration::from_millis(600)), None);
    }
}
