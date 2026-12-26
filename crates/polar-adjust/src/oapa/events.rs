// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/OapaBoardEvents.cs

//! The controller's own event log, read one event per `$G=`.

use super::Fields;

/// As many as the board keeps.
pub(crate) const MAX_PER_DRAIN: usize = 100;

/// Where reading the log goes on.
#[derive(Debug, Default)]
pub(crate) struct BoardEvents {
    copied_up_to: u32,
    unsupported: bool,
}

/// What one reply means.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Line(String),
    /// The board restarted and counts from 1 again; ask once more.
    Restarted,
    End,
}

impl BoardEvents {
    /// The next question; `None` for firmware without the log.
    pub(crate) fn question(&self) -> Option<String> {
        (!self.unsupported).then(|| format!("$G={}", self.copied_up_to))
    }

    pub(crate) fn answer(&mut self, reply: &str) -> Event {
        let fields = Fields::parse(reply, 'G');
        let Some(last) = fields.number("last") else {
            self.unsupported = true;
            return Event::End;
        };
        if last < self.copied_up_to {
            self.copied_up_to = 0;
            return Event::Restarted;
        }
        let Some(sequence) = fields.number("seq") else {
            return Event::End;
        };
        self.copied_up_to = sequence;
        let at = fields.number("ms").map_or_else(
            || "?".to_owned(),
            |ms| format!("{:.1}", f64::from(ms) / 1000.0),
        );
        let text = |key| fields.get(key).unwrap_or_default();
        Event::Line(format!("{at} s {}: {}", text("code"), text("text")))
    }
}

#[cfg(test)]
mod tests {
    //! Port of `OapaBoardEventsTest`.

    use super::*;

    fn drain(events: &mut BoardEvents, log: &[&str]) -> Vec<String> {
        let mut lines = Vec::new();
        while let Some(question) = events.question() {
            let after: usize = question.strip_prefix("$G=").unwrap().parse().unwrap();
            let last = log.len();
            let reply = log.get(after).map_or_else(
                || format!("<G|seq:-|last:{last}|>"),
                |text| {
                    let (seq, ms) = (after + 1, 1500 * (after + 1));
                    format!("<G|seq:{seq}|last:{last}|ms:{ms}|code:leg|text:{text}|>")
                },
            );
            match events.answer(&reply) {
                Event::Line(line) => lines.push(line),
                Event::Restarted => {}
                Event::End => break,
            }
        }
        lines
    }

    #[test]
    fn every_event_is_copied_once_in_order() {
        let mut events = BoardEvents::default();
        let mut log = vec!["ALT (Y) +2.21' (+298 steps)", "ALT (Y) -2.14' (-289 steps)"];
        assert_eq!(
            drain(&mut events, &log),
            [
                "1.5 s leg: ALT (Y) +2.21' (+298 steps)",
                "3.0 s leg: ALT (Y) -2.14' (-289 steps)"
            ]
        );
        assert_eq!(drain(&mut events, &log), [""; 0]);
        log.push("AZ (X) +0.28' (+4 steps)");
        assert_eq!(
            drain(&mut events, &log),
            ["4.5 s leg: AZ (X) +0.28' (+4 steps)"]
        );
    }

    #[test]
    fn a_board_that_restarted_is_read_from_its_first_event() {
        let mut events = BoardEvents::default();
        assert_eq!(drain(&mut events, &["a", "b", "c"]).len(), 3);
        assert_eq!(drain(&mut events, &["boot"]), ["1.5 s leg: boot"]);
    }

    #[test]
    fn firmware_without_the_log_is_asked_only_once() {
        let mut events = BoardEvents::default();
        assert_eq!(events.answer("ok"), Event::End);
        assert_eq!(events.question(), None);
    }
}
