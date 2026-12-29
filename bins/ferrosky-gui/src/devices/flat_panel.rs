// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Rig flat panel and cover card.

use super::{device_card, finish};
use crate::theme::components::{Button, Field, FieldWidth, Readout};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{
    BrightnessRequest, CalibratorStateDto, CoverStateDto, FlatDeviceStateDto, LightRequest,
};

/// Draft brightness on the driver's integer scale.
#[derive(Default)]
pub(super) struct Panel {
    brightness: Option<u32>,
}

/// An action initiated on the flat panel card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    /// Open the cover.
    OpenCover,
    /// Close the cover.
    CloseCover,
    /// Stop the moving cover.
    HaltCover,
    /// Turn the panel light on or off.
    Light(bool),
    /// Set brightness on the advertised scale.
    Brightness(u32),
}

impl Request {
    /// Run the selected cover or panel operation.
    pub(super) async fn execute(self, client: &Client) -> Result<(), String> {
        let job = match self {
            Self::OpenCover => client.flat_cover_open().await,
            Self::CloseCover => client.flat_cover_close().await,
            Self::HaltCover => {
                return client
                    .flat_cover_halt()
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Light(enabled) => {
                return client
                    .flat_light(&LightRequest { enabled })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e));
            }
            Self::Brightness(brightness) => {
                return client
                    .flat_brightness(&BrightnessRequest { brightness })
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
    /// Draw cover position, illumination and the driver's supported controls.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&FlatDeviceStateDto>,
        language: Language,
        enabled: bool,
        can_halt: bool,
    ) -> Option<Request> {
        device_card(ui, state, language, |ui, caps, status| {
            ui.horizontal_wrapped(|ui| {
                if let Some(cover) = status.cover {
                    ui.add(Readout::new(
                        language.t("devices-cover"),
                        cover_label(cover, language),
                    ));
                }
                if let Some(calibrator) = status.calibrator {
                    ui.add(Readout::new(
                        language.t("devices-light"),
                        light_label(calibrator, language),
                    ));
                }
                if let Some(brightness) = status.brightness {
                    ui.add(Readout::new(
                        language.t("devices-brightness"),
                        &brightness.to_string(),
                    ));
                }
            });
            let moving = status.cover == Some(CoverStateDto::Moving);
            let ready = enabled && !moving;
            let cover = if caps.can_set_cover || caps.can_halt_cover {
                ui.horizontal_wrapped(|ui| {
                    cover_controls(ui, language, status.cover, caps, ready, can_halt && moving)
                })
                .inner
            } else {
                None
            };
            let light = if caps.can_set_light {
                ui.horizontal_wrapped(|ui| light_controls(ui, language, status.calibrator, ready))
                    .inner
            } else {
                None
            };
            let brightness = caps.max_brightness.filter(|max| *max > 0).and_then(|max| {
                self.brightness_control(ui, language, status.brightness, max, ready)
            });
            cover.or(light).or(brightness)
        })
        .flatten()
    }

    fn brightness_control(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        current: Option<u32>,
        maximum: u32,
        ready: bool,
    ) -> Option<Request> {
        // Only what the user typed is a draft; otherwise the field shows the device.
        let shown = current.unwrap_or_default().min(maximum);
        let mut brightness = self.brightness.unwrap_or(shown).min(maximum);
        ui.add_enabled_ui(ready, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut value = f64::from(brightness);
                let field = Field::new(language.t("devices-target-brightness"))
                    .width(FieldWidth::Narrow)
                    .number(ui, &mut value, 0.0..=f64::from(maximum), None);
                if field.changed() {
                    brightness = brightness_from(value, maximum);
                    self.brightness = (current != Some(brightness)).then_some(brightness);
                }
                ui.add_enabled(
                    current != Some(brightness),
                    Button::secondary(language.t("devices-set-brightness")),
                )
                .clicked()
                .then(|| {
                    self.brightness = None;
                    Request::Brightness(brightness)
                })
            })
            .inner
        })
        .inner
    }
}

fn cover_controls(
    ui: &mut egui::Ui,
    language: Language,
    state: Option<CoverStateDto>,
    caps: &ferrosky_proto::FlatDeviceCapabilitiesDto,
    ready: bool,
    can_halt: bool,
) -> Option<Request> {
    let mut action = None;
    if caps.can_set_cover {
        if ui
            .add_enabled(
                ready && state != Some(CoverStateDto::Open),
                Button::secondary(language.t("devices-open-cover")),
            )
            .clicked()
        {
            action = Some(Request::OpenCover);
        }
        if ui
            .add_enabled(
                ready && state != Some(CoverStateDto::Closed),
                Button::secondary(language.t("devices-close-cover")),
            )
            .clicked()
        {
            action = Some(Request::CloseCover);
        }
    }
    if caps.can_halt_cover
        && ui
            .add_enabled(can_halt, Button::danger(language.t("devices-halt-cover")))
            .clicked()
    {
        action = Some(Request::HaltCover);
    }
    action
}

fn light_controls(
    ui: &mut egui::Ui,
    language: Language,
    state: Option<CalibratorStateDto>,
    ready: bool,
) -> Option<Request> {
    let on = ui
        .add_enabled(
            ready && state != Some(CalibratorStateDto::Ready),
            Button::secondary(language.t("devices-light-on")),
        )
        .clicked();
    let off = ui
        .add_enabled(
            ready && state != Some(CalibratorStateDto::Off),
            Button::secondary(language.t("devices-light-off")),
        )
        .clicked();
    if on {
        Some(Request::Light(true))
    } else {
        off.then_some(Request::Light(false))
    }
}

fn cover_label(cover: CoverStateDto, language: Language) -> &'static str {
    match cover {
        CoverStateDto::Open => language.t("devices-open"),
        CoverStateDto::Closed => language.t("devices-closed"),
        CoverStateDto::Moving => language.t("devices-moving"),
        CoverStateDto::Unknown => language.t("devices-unknown"),
        CoverStateDto::Error => language.t("devices-fault"),
    }
}

fn light_label(light: CalibratorStateDto, language: Language) -> &'static str {
    match light {
        CalibratorStateDto::Off => language.t("devices-off"),
        CalibratorStateDto::Ready => language.t("devices-ready"),
        CalibratorStateDto::NotReady => language.t("devices-changing"),
        CalibratorStateDto::Unknown => language.t("devices-unknown"),
        CalibratorStateDto::Error => language.t("devices-fault"),
    }
}

/// Round a field value to a whole brightness step within the device range.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to 0..=maximum first"
)]
fn brightness_from(value: f64, maximum: u32) -> u32 {
    value.round().clamp(0.0, f64::from(maximum)) as u32
}
