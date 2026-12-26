// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! USB inventory and INDI server controls for the equipment panel.

use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::usb::{UsbDeviceDto, UsbDriverBackend};
use ferrosky_proto::{IndiDriverDto, IndiServerConfigDto, IndiServerDto, IndiServerMode};

use crate::alpaca_hosts;
use crate::i18n::tr;
use crate::ui_preferences::Language;

#[derive(Default)]
pub(super) struct Panel {
    usb: Option<Vec<UsbDeviceDto>>,
    usb_dirty: bool,
    usb_error: Option<String>,
    indi: IndiPanel,
    alpaca: alpaca_hosts::Panel,
    pending: bool,
    profile_generation: u64,
}

#[derive(Default)]
struct IndiPanel {
    status: Option<IndiServerDto>,
    draft: Option<IndiServerConfigDto>,
    drivers: Vec<IndiDriverDto>,
    error: Option<String>,
}

enum Command {
    Usb,
    Indi,
    SaveIndi(IndiServerConfigDto),
    StartIndi,
    StopIndi,
    RestartIndi,
    Alpaca(alpaca_hosts::Request),
}

enum Response {
    Usb(Result<Vec<UsbDeviceDto>, String>),
    Indi(Result<(IndiServerDto, Vec<IndiDriverDto>), String>),
    ConfigureIndi(Result<IndiServerDto, String>, bool),
    Alpaca(alpaca_hosts::Update),
}

pub(super) struct Request {
    profile_generation: u64,
    command: Command,
}

pub(super) struct Update {
    profile_generation: u64,
    response: Response,
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        let response = self.command.execute(client).await;
        Update {
            profile_generation: self.profile_generation,
            response,
        }
    }
}

impl Command {
    async fn execute(self, client: &Client) -> Response {
        match self {
            Self::Usb => Response::Usb(
                client
                    .usb_devices()
                    .await
                    .map(|page| page.items)
                    .map_err(|e| crate::i18n::client_error_text(&e)),
            ),
            Self::Indi => {
                let result = tokio::try_join!(client.indi_server(), client.indi_drivers())
                    .map(|(state, page)| (state, page.items))
                    .map_err(|e| crate::i18n::client_error_text(&e));
                Response::Indi(result)
            }
            Self::SaveIndi(config) => Response::ConfigureIndi(
                client
                    .configure_indi_server(&config)
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
                false,
            ),
            Self::StartIndi => Response::ConfigureIndi(
                client
                    .start_indi_server()
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
                true,
            ),
            Self::StopIndi => Response::ConfigureIndi(
                client
                    .stop_indi_server()
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
                true,
            ),
            Self::RestartIndi => Response::ConfigureIndi(
                client
                    .restart_indi_server()
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
                true,
            ),
            Self::Alpaca(request) => Response::Alpaca(request.execute(client).await),
        }
    }
}

impl Panel {
    pub(super) fn busy(&self) -> bool {
        self.pending
    }

    pub(super) fn usb_changed(&mut self) {
        self.usb_dirty = true;
    }

    pub(super) fn profile_changed(&mut self) {
        self.profile_generation = self.profile_generation.wrapping_add(1);
        self.indi = IndiPanel::default();
        self.alpaca.reset();
    }

    pub(super) fn apply(&mut self, update: Update) -> bool {
        self.pending = false;
        if update.profile_generation != self.profile_generation
            && !matches!(update.response, Response::Usb(_))
        {
            return false;
        }
        match update.response {
            Response::Usb(result) => match result {
                Ok(devices) => self.usb = Some(devices),
                Err(error) => self.usb_error = Some(error),
            },
            Response::Indi(result) => match result {
                Ok((status, drivers)) => {
                    self.indi.drivers = drivers;
                    self.indi.set_status(status);
                }
                Err(error) => self.indi.error = Some(error),
            },
            Response::ConfigureIndi(result, rescan) => match result {
                Ok(status) => {
                    let running = status.running;
                    self.indi.set_status(status);
                    return rescan && running;
                }
                Err(error) => self.indi.error = Some(error),
            },
            Response::Alpaca(update) => self.alpaca.apply(update),
        }
        false
    }

    /// `alpaca_found` names the Alpaca devices found automatically in the last scan.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        alpaca_found: &[String],
        language: Language,
    ) -> Option<Request> {
        let enabled = enabled && !self.pending;
        let usb = egui::CollapsingHeader::new(language.t("equipment-usb-hardware"))
            .show(ui, |ui| self.usb_ui(ui, enabled, language))
            .body_returned
            .flatten();
        let indi = egui::CollapsingHeader::new(language.t("equipment-indi-server"))
            .show(ui, |ui| {
                self.indi.show(ui, enabled && usb.is_none(), language)
            })
            .body_returned
            .flatten();
        let alpaca = self
            .alpaca
            .show(
                ui,
                enabled && usb.is_none() && indi.is_none(),
                alpaca_found,
                language,
            )
            .map(Command::Alpaca);
        let request = usb.or(indi).or(alpaca);
        self.pending |= request.is_some();
        request.map(|command| Request {
            profile_generation: self.profile_generation,
            command,
        })
    }

    fn usb_ui(&mut self, ui: &mut egui::Ui, enabled: bool, language: Language) -> Option<Command> {
        if let Some(error) = &self.usb_error {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Danger,
                error.as_str(),
            );
        }
        let refresh = ui
            .add_enabled(
                enabled,
                egui::Button::new(language.t("equipment-refresh-usb")),
            )
            .clicked();
        if enabled
            && (refresh || self.usb_dirty || (self.usb.is_none() && self.usb_error.is_none()))
        {
            self.usb_dirty = false;
            self.usb_error = None;
            return Some(Command::Usb);
        }
        if let Some(devices) = &self.usb {
            if devices.is_empty() {
                ui.label(language.t("equipment-no-usb-hardware"));
            }
            for device in devices {
                ui.strong(
                    device
                        .product
                        .as_deref()
                        .or(device.manufacturer.as_deref())
                        .unwrap_or(language.t("equipment-usb-device")),
                );
                ui.weak(format!(
                    "{:04X}:{:04X}",
                    device.vendor_id, device.product_id
                ));
                for candidate in &device.candidates {
                    let backend = match candidate.backend {
                        UsbDriverBackend::Native => language.t("equipment-backend-native"),
                        UsbDriverBackend::Indi => "INDI",
                        UsbDriverBackend::Ascom => "ASCOM",
                    };
                    ui.label(if candidate.installed {
                        tr!(
                            language,
                            "equipment-usb-driver-installed",
                            backend = backend,
                            name = candidate.name.as_str()
                        )
                    } else {
                        tr!(
                            language,
                            "equipment-usb-driver-suggested",
                            backend = backend,
                            name = candidate.name.as_str()
                        )
                    });
                    if !candidate.installed {
                        ui.weak(&candidate.install);
                    }
                }
                ui.separator();
            }
        }
        None
    }
}

impl IndiPanel {
    fn set_status(&mut self, status: IndiServerDto) {
        self.draft = Some(
            status
                .configured
                .clone()
                .unwrap_or_else(|| IndiServerConfigDto {
                    mode: IndiServerMode::Remote,
                    host: "127.0.0.1".into(),
                    port: 7624,
                    drivers: Vec::new(),
                }),
        );
        self.status = Some(status);
        self.error = None;
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one INDI server panel: status, drivers and the start form"
    )]
    fn show(&mut self, ui: &mut egui::Ui, enabled: bool, language: Language) -> Option<Command> {
        if let Some(error) = &self.error {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Danger,
                error.as_str(),
            );
        }
        if enabled
            && (ui.button(language.t("equipment-refresh-indi")).clicked()
                || (self.status.is_none() && self.error.is_none()))
        {
            return Some(Command::Indi);
        }
        let status = self.status.as_ref()?;
        let draft = self.draft.as_mut()?;
        if let Some(active) = &status.active
            && status.running
        {
            ui.label(tr!(
                language,
                "equipment-indi-running-at",
                host = active.host.as_str(),
                port = active.port
            ));
        } else {
            ui.label(if status.running {
                language.t("equipment-indi-running")
            } else {
                language.t("equipment-indi-stopped")
            });
        }
        ui.add_enabled_ui(enabled, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(
                    &mut draft.mode,
                    IndiServerMode::Remote,
                    language.t("equipment-indi-remote"),
                );
                ui.add_enabled_ui(status.managed_supported, |ui| {
                    ui.selectable_value(
                        &mut draft.mode,
                        IndiServerMode::Managed,
                        language.t("equipment-indi-managed"),
                    );
                });
            });
            if draft.mode == IndiServerMode::Remote {
                ui.add(crate::theme::components::input(
                    ui,
                    &mut draft.host,
                    crate::theme::components::FieldWidth::Default,
                    language.t("equipment-indi-server-host"),
                ));
            } else {
                drivers_ui(ui, &self.drivers, &mut draft.drivers, language);
            }
            ui.horizontal(|ui| {
                ui.label(language.t("equipment-indi-port"));
                ui.add(crate::theme::components::number_drag(&mut draft.port).range(1..=u16::MAX));
            });

            let config = IndiServerConfigDto {
                host: if draft.mode == IndiServerMode::Managed {
                    "127.0.0.1".into()
                } else {
                    draft.host.trim().into()
                },
                drivers: if draft.mode == IndiServerMode::Managed {
                    draft.drivers.clone()
                } else {
                    Vec::new()
                },
                ..draft.clone()
            };
            let changed = status.configured.as_ref() != Some(&config);
            let valid = !config.host.is_empty()
                && (config.mode == IndiServerMode::Remote
                    || (status.managed_supported && !config.drivers.is_empty()));
            let mut request = None;
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        changed && valid,
                        egui::Button::new(language.t("equipment-save")),
                    )
                    .clicked()
                {
                    request = Some(Command::SaveIndi(config));
                }
                if ui
                    .add_enabled(
                        !changed && status.configured.is_some(),
                        egui::Button::new(if status.running {
                            language.t("equipment-indi-restart")
                        } else {
                            language.t("equipment-indi-start")
                        }),
                    )
                    .clicked()
                {
                    request = Some(if status.running {
                        Command::RestartIndi
                    } else {
                        Command::StartIndi
                    });
                }
                if ui
                    .add_enabled(
                        status.running,
                        egui::Button::new(language.t("equipment-indi-stop")),
                    )
                    .clicked()
                {
                    request = Some(Command::StopIndi);
                }
            });
            request
        })
        .inner
    }
}

fn drivers_ui(
    ui: &mut egui::Ui,
    drivers: &[IndiDriverDto],
    selected: &mut Vec<String>,
    language: Language,
) {
    if drivers.is_empty() {
        ui.weak(language.t("equipment-no-indi-catalogue"));
        return;
    }
    egui::ScrollArea::vertical()
        .max_height(170.0)
        .id_salt("indi-driver-list")
        .show(ui, |ui| {
            let mut family = None;
            for driver in drivers {
                if family != Some(driver.family.as_str()) {
                    family = Some(driver.family.as_str());
                    ui.strong(&driver.family);
                }
                let mut checked = selected.contains(&driver.id);
                let name = match &driver.manufacturer {
                    Some(manufacturer) => format!("{}, {manufacturer}", driver.name),
                    None => driver.name.clone(),
                };
                if ui
                    .add_enabled(
                        driver.installed || checked,
                        egui::Checkbox::new(&mut checked, name),
                    )
                    .changed()
                {
                    if checked {
                        selected.push(driver.id.clone());
                    } else {
                        selected.retain(|id| *id != driver.id);
                    }
                }
            }
        });
}
