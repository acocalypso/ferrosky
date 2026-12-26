// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Rig rotator card.

use super::{device_card, finish};
use crate::theme::components::{Button, Field, FieldWidth, Readout};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{AngleRequest, ReverseRequest, RotatorStateDto, RotatorStatusDto};

/// Draft angle for manual rotation.
#[derive(Default)]
pub(super) struct Panel {
    angle: Option<f64>,
}

/// A rotator action requested in Rig.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Request {
    /// Rotate to a logical angle.
    Move(f64),
    /// Rotate to a mechanical angle.
    MoveMechanical(f64),
    /// Assign a logical angle at the current position.
    Sync(f64),
    /// Stop rotation.
    Halt,
    /// Set rotation direction.
    Reverse(bool),
}

impl Request {
    /// Run the selected operation through the daemon.
    pub(super) async fn execute(self, client: &Client) -> Result<(), String> {
        let job = match self {
            Self::Move(angle_deg) => client.rotator_move(&AngleRequest { angle_deg }).await,
            Self::MoveMechanical(angle_deg) => {
                client
                    .rotator_move_mechanical(&AngleRequest { angle_deg })
                    .await
            }
            Self::Sync(angle_deg) => {
                return client
                    .rotator_sync(&AngleRequest { angle_deg })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Halt => {
                return client
                    .rotator_halt()
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Reverse(reversed) => {
                return client
                    .rotator_reverse(&ReverseRequest { reversed })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
        }
        .map_err(|e| crate::i18n::client_error_text(&e))?;
        finish(client, job).await
    }
}

impl Panel {
    /// Draw rotation telemetry and the actions advertised by the driver.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&RotatorStateDto>,
        language: Language,
        enabled: bool,
        can_halt: bool,
    ) -> Option<Request> {
        device_card(ui, state, language, |ui, caps, status| {
            readouts(ui, status, language);
            let ready = enabled && !status.moving;
            let mut action = None;
            if caps.can_move || caps.can_move_mechanical || caps.can_sync {
                let angle = self
                    .angle
                    .get_or_insert(status.position_deg.rem_euclid(360.0));
                Field::new(language.t("devices-target-angle"))
                    .width(FieldWidth::Narrow)
                    .read_only(!ready)
                    .number(ui, angle, 0.0..=359.999, Some("°"));
                action = ui
                    .horizontal_wrapped(|ui| {
                        let mut action = None;
                        for (supported, label, request) in [
                            (
                                caps.can_move,
                                language.t("devices-rotate"),
                                Request::Move(*angle),
                            ),
                            (
                                caps.can_move_mechanical,
                                language.t("devices-rotate-mechanically"),
                                Request::MoveMechanical(*angle),
                            ),
                            (
                                caps.can_sync,
                                language.t("devices-sync-angle"),
                                Request::Sync(*angle),
                            ),
                        ] {
                            if supported
                                && ui.add_enabled(ready, Button::secondary(label)).clicked()
                            {
                                action = Some(request);
                            }
                        }
                        action
                    })
                    .inner;
            }
            if caps.can_reverse
                && let Some(reversed) = status.reversed
            {
                let label = if reversed {
                    language.t("devices-restore-normal-direction")
                } else {
                    language.t("devices-reverse-rotation")
                };
                if ui.add_enabled(ready, Button::secondary(label)).clicked() {
                    action = Some(Request::Reverse(!reversed));
                }
            }
            if caps.can_halt
                && ui
                    .add_enabled(
                        can_halt && status.moving,
                        Button::danger(language.t("devices-halt-rotator")),
                    )
                    .clicked()
            {
                action = Some(Request::Halt);
            }
            action
        })
        .flatten()
    }
}

fn readouts(ui: &mut egui::Ui, status: &RotatorStatusDto, language: Language) {
    ui.horizontal_wrapped(|ui| {
        ui.add(
            Readout::new(
                language.t("devices-logical-angle"),
                &language.decimal(status.position_deg, 1),
            )
            .unit("°"),
        );
        if let Some(angle) = status.mechanical_position_deg {
            ui.add(
                Readout::new(
                    language.t("devices-mechanical-angle"),
                    &language.decimal(angle, 1),
                )
                .unit("°"),
            );
        }
        if status.moving
            && let Some(target) = status.target_position_deg
        {
            ui.add(
                Readout::new(
                    language.t("devices-moving-to"),
                    &language.decimal(target, 1),
                )
                .unit("°"),
            );
        }
    });
}
