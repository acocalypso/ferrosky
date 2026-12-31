// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Learn Ferrosky without a telescope: simulated devices in the empty slots.

use crate::theme::{
    self,
    components::{Button, Severity, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use std::time::Duration;

/// Longest wait for the service to come back with the change.
const RESTART: Duration = Duration::from_mins(1);

/// What the service says about its simulated devices.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct State {
    /// It offers simulated devices.
    pub(super) simulated: bool,
    /// They were switched on here, not when the service was started.
    pub(super) own: bool,
}

/// Read the state, or change it and wait until the service runs again.
pub(super) async fn execute(client: &Client, change: Option<bool>) -> Result<State, String> {
    let text = |error| crate::i18n::client_error_text(&error);
    let read = || async {
        let caps = client.system_capabilities().await?;
        Ok(State {
            simulated: caps.simulator_enabled,
            own: caps.practice,
        })
    };
    let Some(on) = change else {
        return read().await.map_err(text);
    };
    client.set_practice(on).await.map_err(text)?;
    let deadline = tokio::time::Instant::now() + RESTART;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        match read().await {
            Ok(state) if state.own == on => return Ok(state),
            Err(error) if tokio::time::Instant::now() > deadline => return Err(text(error)),
            _ if tokio::time::Instant::now() > deadline => {
                return Err(crate::i18n::error_language()
                    .t("equipment-practice-timeout")
                    .to_owned());
            }
            _ => {}
        }
    }
}

#[derive(Default)]
pub(super) struct Panel {
    pub(super) state: Option<State>,
    pub(super) error: Option<String>,
    pub(super) loading: bool,
    /// The service restarts with the change.
    changing: bool,
    confirm: bool,
}

impl Panel {
    pub(super) fn apply(&mut self, result: Result<State, String>) {
        self.loading = false;
        self.changing = false;
        match result {
            Ok(state) => {
                self.state = Some(state);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    /// The line on every page of the Rig while devices are simulated.
    pub(super) fn notice(&self, ui: &mut egui::Ui, language: Language) {
        if let Some(state) = self.state.filter(|state| state.simulated) {
            let text = if state.own {
                "equipment-practice-on"
            } else {
                "equipment-practice-on-by-file"
            };
            status_text(ui, Severity::Info, language.t(text));
        }
    }

    /// `why` says what keeps the service from restarting now.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        why: Option<&str>,
        language: Language,
    ) -> Option<bool> {
        let state = self.state?;
        if state.simulated && !state.own {
            return None;
        }
        let on = state.own;
        let (action, detail) = if on {
            ("equipment-practice-stop", "equipment-practice-stop-detail")
        } else {
            (
                "equipment-practice-start",
                "equipment-practice-start-detail",
            )
        };
        let mut change = None;
        ui.strong(language.t("equipment-practice-title"));
        if !on {
            ui.label(language.t("equipment-practice-about"));
        }
        if self.changing {
            crate::platform::busy(ui, language.t("equipment-practice-working"));
        } else if self.confirm && why.is_none() {
            ui.label(language.t(detail));
            ui.horizontal_wrapped(|ui| {
                if ui.add(Button::primary(language.t(action))).clicked() {
                    change = Some(!on);
                }
                if ui
                    .add(Button::secondary(language.t("equipment-practice-cancel")))
                    .clicked()
                {
                    self.confirm = false;
                }
            });
        } else {
            self.confirm = ui
                .add_enabled(why.is_none(), Button::secondary(language.t(action)))
                .clicked();
            if let Some(why) = why {
                ui.label(why);
            }
        }
        if let Some(error) = &self.error {
            status_text(ui, Severity::Danger, error.as_str());
        }
        ui.add_space(theme::space(ui).stack);
        if change.is_some() {
            self.changing = true;
            self.confirm = false;
            self.error = None;
        }
        change
    }
}
