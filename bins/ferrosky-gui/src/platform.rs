// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Panels for the platform features of milestone 14: notifications and session reports, site and
//! time sync with GNSS, the planetarium target, live stacking, the MCP address and the switch of the web interface.
//!
//! Every panel keeps its state as plain data, answers `show` with the requests to run and takes
//! the results back in `apply`, so each state can be drawn and tested without a daemon.

pub(crate) mod instances;
pub(crate) mod livestack;
pub(crate) mod mcp;
pub(crate) mod notifications;
pub(crate) mod planetarium;
pub(crate) mod power;
pub(crate) mod site_sync;
pub(crate) mod update;
pub(crate) mod web;

use crate::theme;
use eframe::egui::{self, RichText};
use ferrosky_proto::{Timestamp, platform::SystemCapabilitiesDto};
use std::time::Duration;

/// How long a worker follows a daemon job before it gives up.
pub(crate) const JOB_WAIT: Duration = Duration::from_secs(90);

/// What the connected daemon offers, read once per connection. Missing until it answers; a
/// daemon that predates a feature leaves its flag at the default (false or empty).
#[derive(Clone, Debug, Default)]
pub(crate) struct Features {
    caps: Option<SystemCapabilitiesDto>,
}

impl Features {
    /// Keep the answer of `GET /system/capabilities`.
    pub(crate) fn set(&mut self, caps: SystemCapabilitiesDto) {
        self.caps = Some(caps);
    }

    /// Forget the answer (a new connection).
    pub(crate) fn clear(&mut self) {
        self.caps = None;
    }

    /// Whether the daemon has been asked yet.
    pub(crate) fn known(&self) -> bool {
        self.caps.is_some()
    }

    /// Live stacking exists on this daemon. False for a daemon that predates it and before the
    /// daemon has answered, so the panel never flashes in and out.
    pub(crate) fn livestack(&self) -> bool {
        self.caps
            .as_ref()
            .is_some_and(|caps| caps.livestack_available)
    }

    /// The daemon runs plugins.
    pub(crate) fn plugins(&self) -> bool {
        self.caps
            .as_ref()
            .is_some_and(|caps| caps.plugins_available)
    }

    /// The daemon may shut down and restart its computer.
    pub(crate) fn host_power(&self) -> bool {
        self.caps.as_ref().is_some_and(|caps| caps.host_power)
    }

    /// Notification channel kinds the daemon can send to. Empty on an older daemon.
    pub(crate) fn notification_kinds(&self) -> &[String] {
        self.caps
            .as_ref()
            .map_or(&[], |caps| caps.notification_channels.as_slice())
    }

    /// Planetarium programs the daemon can read, as API names.
    pub(crate) fn planetariums(&self) -> &[String] {
        self.caps
            .as_ref()
            .map_or(&[], |caps| caps.planetarium_sources.as_slice())
    }
}

/// Secondary text in the muted ink of the theme.
pub(crate) fn muted(ui: &mut egui::Ui, text: impl Into<String>) -> egui::Response {
    let color = theme::tokens(ui.ctx()).color.ink_muted;
    ui.add(egui::Label::new(RichText::new(text.into()).color(color)).wrap())
}

/// Gap between two cards of a settings page.
pub(crate) fn card_gap(ui: &mut egui::Ui) {
    let gap = theme::space(ui).inline;
    ui.add_space(gap);
}

/// A spinner with the words of what is happening.
pub(crate) fn busy(ui: &mut egui::Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(text);
    });
}

/// `2026-12-21 05:12` in the time zone of this computer, like every time of the program.
pub(crate) fn when(timestamp: Timestamp) -> String {
    local_time(timestamp.0, "%Y-%m-%d %H:%M")
}

/// A time in the time zone of this computer.
pub(crate) fn local_time(at: jiff::Timestamp, format: &str) -> String {
    time_in(at, jiff::tz::TimeZone::system(), format)
}

fn time_in(at: jiff::Timestamp, zone: jiff::tz::TimeZone, format: &str) -> String {
    at.to_zoned_datetime(zone).strftime(format).to_string()
}

/// `3 h 05 min`, `12 min 30 s` or `42 s`.
pub(crate) fn duration_text(seconds: f64) -> String {
    // Display rounding of a non-negative duration.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let total = seconds.max(0.0).round() as u64;
    let (hours, minutes, rest) = (total / 3600, total % 3600 / 60, total % 60);
    if hours > 0 {
        format!("{hours} h {minutes:02} min")
    } else if minutes > 0 {
        format!("{minutes} min {rest:02} s")
    } else {
        format!("{rest} s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_preferences::Language;

    #[test]
    fn duration_and_size_text() {
        assert_eq!(duration_text(42.4), "42 s");
        assert_eq!(duration_text(750.0), "12 min 30 s");
        assert_eq!(duration_text(11_100.0), "3 h 05 min");
        assert_eq!(Language::German.size(66_425_900_000), "66,4 GB");
        assert_eq!(Language::English.size(850_400_000), "850 MB");
        assert_eq!(Language::English.size(5_140_000), "5.1 MB");
        assert_eq!(Language::English.size(0), "0 MB");
        assert_eq!(Language::English.size(2048), "2 KB");
        assert_eq!(Language::German.size(412_300_000_000), "412 GB");
    }

    #[test]
    fn times_follow_the_zone() {
        let at: Timestamp = serde_json::from_str("\"2026-12-21T05:12:33.250Z\"").unwrap();
        let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(1));
        assert_eq!(time_in(at.0, zone, "%Y-%m-%d %H:%M"), "2026-12-21 06:12");
        assert_eq!(when(at).len(), 16);
    }

    #[test]
    fn features_default_to_nothing() {
        let features = Features::default();
        assert!(!features.known() && !features.livestack());
        assert!(features.notification_kinds().is_empty() && features.planetariums().is_empty());
    }
}

#[cfg(test)]
pub(crate) mod view_tests;
