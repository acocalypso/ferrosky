// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Rig dome card.

use super::{device_card, finish};
use crate::theme::components::{Button, Field, FieldWidth, Readout};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{AzimuthRequest, DomeStateDto, DomeStatusDto, ShutterStateDto};

/// Draft azimuth for manual dome motion.
#[derive(Default)]
pub(super) struct Panel {
    azimuth: Option<f64>,
}

/// An action initiated on the dome card.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Request {
    /// Move to an azimuth.
    Slew(f64),
    /// Assign an azimuth at the current position.
    Sync(f64),
    /// Stop current dome motion.
    Stop,
    /// Find the physical home position.
    Home,
    /// Park the dome.
    Park,
    /// Keep the slit in front of the telescope, or not.
    Follow(bool),
    /// Open the shutter.
    OpenShutter,
    /// Close the shutter.
    CloseShutter,
}

impl Request {
    /// Run the selected dome operation.
    pub(super) async fn execute(self, client: &Client) -> Result<(), String> {
        let job = match self {
            Self::Slew(azimuth_deg) => client.dome_slew(&AzimuthRequest { azimuth_deg }).await,
            Self::Sync(azimuth_deg) => {
                return client
                    .dome_sync(&AzimuthRequest { azimuth_deg })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Stop => {
                return client
                    .dome_stop()
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Follow(enabled) => {
                return client
                    .dome_following(enabled)
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Home => client.dome_home().await,
            Self::Park => client.dome_park().await,
            Self::OpenShutter => client.dome_shutter_open().await,
            Self::CloseShutter => client.dome_shutter_close().await,
        }
        .map_err(|e| crate::i18n::client_error_text(&e))?;
        finish(client, job).await
    }
}

impl Panel {
    /// Draw the dome position and supported shutter and motion controls.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&DomeStateDto>,
        language: Language,
        enabled: bool,
        can_halt: bool,
    ) -> Option<Request> {
        device_card(ui, state, language, |ui, caps, status| {
            readouts(ui, status, language);
            let shutter_moving = matches!(
                status.shutter,
                Some(ShutterStateDto::Opening | ShutterStateDto::Closing)
            );
            let moving = status.slewing || shutter_moving;
            let ready = enabled && !moving;
            let mut action = caps
                .can_slew
                .then(|| follow_switch(ui, status, language, enabled))
                .flatten();
            if caps.can_slew || caps.can_sync {
                let azimuth = self
                    .azimuth
                    .get_or_insert(status.azimuth_deg.unwrap_or_default().rem_euclid(360.0));
                Field::new(language.t("devices-target-azimuth"))
                    .width(FieldWidth::Narrow)
                    .read_only(!ready)
                    .number(ui, azimuth, 0.0..=359.999, Some("°"));
                let turn = ui
                    .horizontal_wrapped(|ui| {
                        controls(
                            ui,
                            ready,
                            [
                                (
                                    caps.can_slew,
                                    !status.following,
                                    language.t("devices-slew-dome"),
                                    Request::Slew(*azimuth),
                                ),
                                (
                                    caps.can_sync,
                                    true,
                                    language.t("devices-sync-azimuth"),
                                    Request::Sync(*azimuth),
                                ),
                            ],
                        )
                    })
                    .inner;
                action = action.or(turn);
            }
            let movement = ui
                .horizontal_wrapped(|ui| {
                    controls(
                        ui,
                        ready,
                        [
                            (
                                caps.can_find_home,
                                status.at_home != Some(true),
                                language.t("devices-dome-find-home"),
                                Request::Home,
                            ),
                            (
                                caps.can_park,
                                status.at_park != Some(true),
                                language.t("devices-park-dome"),
                                Request::Park,
                            ),
                            (
                                caps.can_set_shutter,
                                status.shutter != Some(ShutterStateDto::Open),
                                language.t("devices-open-shutter"),
                                Request::OpenShutter,
                            ),
                            (
                                caps.can_set_shutter,
                                status.shutter != Some(ShutterStateDto::Closed),
                                language.t("devices-close-shutter"),
                                Request::CloseShutter,
                            ),
                        ],
                    )
                })
                .inner;
            let halt = (caps.can_halt
                && ui
                    .add_enabled(
                        can_halt && moving,
                        Button::danger(language.t("devices-stop-dome")),
                    )
                    .clicked())
            .then_some(Request::Stop);
            action = halt.or(action).or(movement);
            action
        })
        .flatten()
    }
}

/// Follow the mount, or not.
fn follow_switch(
    ui: &mut egui::Ui,
    status: &DomeStatusDto,
    language: Language,
    enabled: bool,
) -> Option<Request> {
    let mut follow = status.following;
    let switch = egui::Checkbox::new(&mut follow, language.t("devices-dome-follow"));
    let changed = ui.add_enabled(enabled, switch).changed();
    ui.label(
        egui::RichText::new(language.t("devices-dome-follow-help"))
            .small()
            .color(crate::theme::tokens(ui.ctx()).color.ink_muted),
    );
    changed.then_some(Request::Follow(follow))
}

fn readouts(ui: &mut egui::Ui, status: &DomeStatusDto, language: Language) {
    ui.horizontal_wrapped(|ui| {
        if let Some(azimuth) = status.azimuth_deg {
            ui.add(
                Readout::new(language.t("devices-azimuth"), &language.decimal(azimuth, 1))
                    .unit("°"),
            );
        }
        if let Some(shutter) = status.shutter {
            ui.add(Readout::new(
                language.t("devices-shutter"),
                shutter_label(shutter, language),
            ));
        }
        if status.at_park == Some(true) {
            ui.label(language.t("devices-parked"));
        }
    });
}

fn controls<const N: usize>(
    ui: &mut egui::Ui,
    ready: bool,
    buttons: [(bool, bool, &str, Request); N],
) -> Option<Request> {
    let mut action = None;
    for (supported, available, label, request) in buttons {
        if supported
            && ui
                .add_enabled(ready && available, Button::secondary(label))
                .clicked()
        {
            action = Some(request);
        }
    }
    action
}

fn shutter_label(state: ShutterStateDto, language: Language) -> &'static str {
    match state {
        ShutterStateDto::Open => language.t("devices-open"),
        ShutterStateDto::Closed => language.t("devices-closed"),
        ShutterStateDto::Opening => language.t("devices-opening"),
        ShutterStateDto::Closing => language.t("devices-closing"),
        ShutterStateDto::Error => language.t("devices-fault"),
    }
}
