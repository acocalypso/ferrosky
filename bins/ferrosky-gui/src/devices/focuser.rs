// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Rig focuser card.

use super::{device_card, finish};
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, Field, FieldWidth, Glyph, Readout, Severity, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{FocuserMoveRequest, FocuserStateDto, TemperatureCompensationRequest};

/// Draft settings for manual focus moves.
#[derive(Default)]
pub(crate) struct Panel {
    /// The Advanced "Move by" override of the small step.
    step: Option<i64>,
    position: Option<i64>,
}

/// What the focuser page did this frame.
#[derive(Default)]
pub(crate) struct Output {
    /// The next command.
    pub(crate) request: Option<Request>,
    /// "Run autofocus": go to the Focus view.
    pub(crate) run_autofocus: bool,
}

/// An action initiated on the focuser card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// Move to an absolute position.
    MoveTo(i64),
    /// Move by a signed number of steps.
    MoveBy(i64),
    /// Stop the active focus motion.
    Halt,
    /// Set driver temperature compensation.
    TemperatureCompensation(bool),
}

impl Request {
    /// Run the focuser action through the daemon.
    pub(crate) async fn execute(self, client: &Client) -> Result<(), String> {
        let move_request = match self {
            Self::MoveTo(position) => FocuserMoveRequest {
                position: Some(position),
                delta: None,
            },
            Self::MoveBy(delta) => FocuserMoveRequest {
                position: None,
                delta: Some(delta),
            },
            Self::Halt => {
                return client
                    .focuser_halt()
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::TemperatureCompensation(enabled) => {
                return client
                    .focuser_temperature_compensation(&TemperatureCompensationRequest { enabled })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
        };
        let job = client
            .focuser_move(&move_request)
            .await
            .map_err(|e| crate::i18n::client_error_text(&e))?;
        finish(client, job).await
    }
}

impl Panel {
    /// Draw the focuser controls for callers that only need the plain request (the Focus page).
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&FocuserStateDto>,
        language: Language,
        enabled: bool,
        can_halt: bool,
    ) -> Option<Request> {
        let controls = super::ControlState {
            online: can_halt,
            enabled,
            guiding: false,
            acquisition: false,
            mount_job: None,
            advanced: false,
            focus_step: 100,
        };
        self.page(ui, state, language, &controls, enabled, false)
            .request
    }

    /// Draw focuser telemetry and supported controls.
    pub(crate) fn show_page(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&FocuserStateDto>,
        language: Language,
        controls: &super::ControlState,
        enabled: bool,
    ) -> Output {
        self.page(ui, state, language, controls, enabled, true)
    }

    /// The controls, with the way to the Focus page unless this is that page.
    fn page(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&FocuserStateDto>,
        language: Language,
        controls: &super::ControlState,
        enabled: bool,
        autofocus: bool,
    ) -> Output {
        let mut output = Output::default();
        let can_halt = controls.online;
        let inner = device_card(ui, state, language, |ui, caps, status| {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    Readout::new(language.t("devices-position"), &status.position.to_string())
                        .unit(language.t("devices-steps")),
                );
                if let Some(temperature) = status.temperature_c {
                    ui.add(
                        Readout::new(
                            language.t("devices-temperature"),
                            &language.decimal(temperature, 1),
                        )
                        .unit("°C"),
                    );
                }
                let motion = if status.moving {
                    language.t("devices-moving")
                } else {
                    language.t("devices-settled")
                };
                ui.add(Readout::new(language.t("devices-state"), motion));
            });
            let ready = enabled && !status.moving;
            let relative = self.relative(ui, language, ready, status.position, caps, controls);
            let absolute = self.absolute(
                ui,
                language,
                ready,
                can_halt && status.moving,
                status.position,
                caps,
            );
            let temperature = caps
                .temp_comp_available
                .then_some(status.temperature_compensation)
                .flatten()
                .and_then(|current| {
                    let label = if current {
                        language.t("devices-disable-temperature-compensation")
                    } else {
                        language.t("devices-enable-temperature-compensation")
                    };
                    ui.add_enabled(ready, Button::secondary(label))
                        .clicked()
                        .then_some(Request::TemperatureCompensation(!current))
                });
            if autofocus
                && ui
                    .add(Button::secondary(language.t("devices-run-autofocus")))
                    .clicked()
            {
                output.run_autofocus = true;
            }
            absolute.or(relative).or(temperature)
        })
        .flatten();
        output.request = inner;
        output
    }

    /// The four relative moves and the step values under them.
    fn relative(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        ready: bool,
        current: i64,
        caps: &ferrosky_proto::FocuserCapabilitiesDto,
        controls: &super::ControlState,
    ) -> Option<Request> {
        let api_limit = i64::from(i32::MAX);
        let max_increment = caps.max_increment.unwrap_or(api_limit).clamp(0, api_limit);
        let max_position = if caps.max_step > 0 {
            caps.max_step.min(api_limit)
        } else {
            api_limit
        };
        if max_increment == 0 {
            return None;
        }
        let profile_step = controls.focus_step.clamp(1, max_increment);
        let mut action = None;
        if controls.advanced {
            let step = self.step.get_or_insert(profile_step);
            *step = (*step).clamp(1, max_increment);
            let mut value = to_f64(*step);
            ui.add_enabled_ui(ready, |ui| {
                Field::new(language.t("devices-move-by"))
                    .width(FieldWidth::Narrow)
                    .number(ui, &mut value, 1.0..=to_f64(max_increment), None);
            });
            *step = from_f64(value).clamp(1, max_increment);
        }
        let small = if controls.advanced {
            self.step.unwrap_or(profile_step)
        } else {
            profile_step
        };
        let large = small.saturating_mul(5).min(max_increment);
        let can_in = |amount: i64| !caps.absolute || current >= amount;
        let can_out =
            |amount: i64| !caps.absolute || current.saturating_add(amount) <= max_position;
        ui.horizontal_wrapped(|ui| {
            for (label, glyph, delta) in [
                (language.t("devices-in-large"), Glyph::ArrowLeft, -large),
                (language.t("devices-in"), Glyph::ArrowLeft, -small),
                (language.t("devices-out"), Glyph::ArrowRight, small),
                (language.t("devices-out-large"), Glyph::ArrowRight, large),
            ] {
                let allowed = if delta < 0 {
                    can_in(-delta)
                } else {
                    can_out(delta)
                };
                if ui
                    .add_enabled(ready && allowed, Button::secondary(label).glyph(glyph))
                    .clicked()
                {
                    action = Some(Request::MoveBy(delta));
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr!(
                    language,
                    "devices-focus-steps",
                    small = small,
                    large = large
                ))
                .color(theme::tokens(ui.ctx()).color.ink_muted),
            );
        });
        if ready && caps.absolute && !can_in(small) {
            ui.weak(language.t("devices-focus-at-start"));
        } else if ready && caps.absolute && !can_out(small) {
            ui.weak(language.t("devices-focus-at-end"));
        }
        action
    }

    /// The absolute move with Halt in a fixed slot to its right.
    fn absolute(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        ready: bool,
        halt_enabled: bool,
        current: i64,
        caps: &ferrosky_proto::FocuserCapabilitiesDto,
    ) -> Option<Request> {
        let api_limit = i64::from(i32::MAX);
        let max_increment = caps.max_increment.unwrap_or(api_limit).clamp(0, api_limit);
        let max_position = if caps.max_step > 0 {
            caps.max_step.min(api_limit)
        } else {
            api_limit
        };
        let mut action = None;
        let mut too_far = false;
        ui.horizontal_wrapped(|ui| {
            if caps.absolute && max_position > 0 {
                let position = self.position.get_or_insert(current);
                *position = (*position).clamp(0, max_position);
                let mut value = to_f64(*position);
                ui.add_enabled_ui(ready, |ui| {
                    Field::new(language.t("devices-target-position"))
                        .width(FieldWidth::Narrow)
                        .number(ui, &mut value, 0.0..=to_f64(max_position), None);
                });
                *position = from_f64(value).clamp(0, max_position);
                too_far = current.abs_diff(*position) > max_increment.unsigned_abs();
                let can_move = *position != current && !too_far;
                if ui
                    .add_enabled(
                        ready && can_move,
                        Button::secondary(language.t("devices-move-to-position")),
                    )
                    .clicked()
                {
                    action = Some(Request::MoveTo(*position));
                }
            }
            if ui
                .add_enabled(
                    halt_enabled,
                    Button::danger(language.t("devices-halt-focuser")),
                )
                .clicked()
            {
                action = Some(Request::Halt);
            }
        });
        if too_far {
            let text = tr!(language, "devices-focus-too-far", max = max_increment);
            status_text(ui, Severity::Info, &text);
        }
        action
    }
}

/// Step counts are far below 2^53, so the conversion is exact.
#[allow(clippy::cast_precision_loss, reason = "encoder steps fit f64 exactly")]
fn to_f64(value: i64) -> f64 {
    value as f64
}

/// Round a field value back to whole steps.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the value was clamped to the focuser range by the caller"
)]
fn from_f64(value: f64) -> i64 {
    value.round() as i64
}
