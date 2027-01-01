// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! USB inventory and INDI server controls for the equipment panel.

use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::usb::{UsbDeviceDto, UsbDriverBackend};
use ferrosky_proto::{DeviceKindDto, IndiServerConfigDto, IndiServerDto};

use crate::alpaca_hosts;
use crate::i18n::tr;
use crate::theme::components::{Severity, status_text};
use crate::ui_preferences::Language;

mod indi;
mod practice;
#[cfg(test)]
mod visual;

use indi::{IndiPanel, Loaded};

#[derive(Default)]
pub(super) struct Panel {
    usb: Option<Vec<UsbDeviceDto>>,
    usb_dirty: bool,
    usb_loading: bool,
    usb_error: Option<String>,
    indi: IndiPanel,
    alpaca: alpaca_hosts::Panel,
    practice: practice::Panel,
    pending: bool,
    profile_generation: u64,
}

enum Command {
    Usb,
    Indi,
    /// Save the settings and start INDI with them.
    ApplyIndi(IndiServerConfigDto),
    StopIndi,
    Alpaca(alpaca_hosts::Request),
    /// Read whether devices are simulated, or change it.
    Practice(Option<bool>),
}

enum Response {
    Usb(Result<Vec<UsbDeviceDto>, String>),
    Indi(Result<Box<Loaded>, String>),
    ConfigureIndi(Result<Box<IndiServerDto>, String>, bool),
    Alpaca(alpaca_hosts::Update),
    Practice(Result<practice::State, String>),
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
                // Without the list of ports the drivers still search by themselves.
                let ports = async { Ok(client.serial_ports().await.unwrap_or_default()) };
                let result = tokio::try_join!(client.indi_server(), client.indi_drivers(), ports)
                    .map(|(status, drivers, ports)| {
                        Box::new(Loaded {
                            status,
                            drivers: drivers.items,
                            ports: ports.items.unwrap_or_default(),
                        })
                    })
                    .map_err(|e| crate::i18n::client_error_text(&e));
                Response::Indi(result)
            }
            Self::ApplyIndi(config) => {
                let result = match client.configure_indi_server(&config).await {
                    Ok(_) => client.restart_indi_server().await,
                    Err(error) => Err(error),
                };
                Response::ConfigureIndi(
                    result
                        .map(Box::new)
                        .map_err(|e| crate::i18n::client_error_text(&e)),
                    true,
                )
            }
            Self::StopIndi => Response::ConfigureIndi(
                client
                    .stop_indi_server()
                    .await
                    .map(Box::new)
                    .map_err(|e| crate::i18n::client_error_text(&e)),
                true,
            ),
            Self::Alpaca(request) => Response::Alpaca(request.execute(client).await),
            Self::Practice(change) => Response::Practice(practice::execute(client, change).await),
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

    /// Returns whether the devices have to be searched for again.
    pub(super) fn apply(&mut self, update: Update) -> bool {
        if let Response::Practice(result) = update.response {
            self.practice.apply(result);
            // The restart changed which devices there are.
            self.usb_dirty = true;
            return false;
        }
        if matches!(update.response, Response::Usb(_)) {
            self.usb_loading = false;
        } else {
            self.pending = false;
        }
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
                Ok(loaded) => self.indi.load(*loaded),
                Err(error) => self.indi.error = Some(error),
            },
            Response::ConfigureIndi(result, rescan) => match result {
                Ok(status) => {
                    let running = status.running;
                    self.indi.set_status(*status);
                    return rescan && running;
                }
                Err(error) => self.indi.error = Some(error),
            },
            Response::Alpaca(update) => return self.alpaca.apply(update),
            Response::Practice(_) => {}
        }
        false
    }

    /// The next read of the attached USB devices, when it is due.
    pub(super) fn refresh_usb(&mut self) -> Option<Request> {
        let due = self.usb_dirty || (self.usb.is_none() && self.usb_error.is_none());
        if self.usb_loading || !due {
            return None;
        }
        self.usb_dirty = false;
        self.usb_loading = true;
        self.usb_error = None;
        Some(Request {
            profile_generation: self.profile_generation,
            command: Command::Usb,
        })
    }

    /// Show the practice switch as on a service with real devices, or while practising.
    #[cfg(test)]
    pub(crate) fn show_practice(&mut self, own: bool) {
        self.practice.state = Some(practice::State {
            simulated: own,
            own,
        });
    }

    /// The first read of whether devices are simulated.
    pub(super) fn refresh_practice(&mut self) -> Option<Request> {
        let panel = &mut self.practice;
        if panel.loading || panel.state.is_some() || panel.error.is_some() {
            return None;
        }
        panel.loading = true;
        Some(self.request(Command::Practice(None)))
    }

    /// Whether the simulated devices were switched on here.
    pub(super) fn practising(&self) -> bool {
        self.practice.state.is_some_and(|state| state.own)
    }

    /// The switch for practising without a telescope. `why` says what blocks it.
    pub(super) fn practice(
        &mut self,
        ui: &mut egui::Ui,
        why: Option<&str>,
        language: Language,
    ) -> Option<Request> {
        let change = self.practice.show(ui, why, language)?;
        Some(self.request(Command::Practice(Some(change))))
    }

    fn request(&self, command: Command) -> Request {
        Request {
            profile_generation: self.profile_generation,
            command,
        }
    }

    /// Name the attached devices that no installed driver can use.
    pub(super) fn notices(&self, ui: &mut egui::Ui, language: Language) {
        self.practice.notice(ui, language);
        for device in self.usb.iter().flatten() {
            if !device.candidates.is_empty() && !device.candidates.iter().any(|c| c.installed) {
                status_text(
                    ui,
                    Severity::Warning,
                    tr!(
                        language,
                        "equipment-usb-notice",
                        device = usb_name(device, language)
                    ),
                );
            }
        }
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
        egui::CollapsingHeader::new(language.t("equipment-setup-title"))
            .default_open(true)
            .show(ui, |ui| self.usb_ui(ui, enabled, language));
        let indi = egui::CollapsingHeader::new(language.t("equipment-indi-title"))
            .default_open(true)
            .show(ui, |ui| self.indi.show(ui, enabled, language))
            .body_returned
            .flatten();
        let alpaca = self
            .alpaca
            .show(ui, enabled && indi.is_none(), alpaca_found, language)
            .map(Command::Alpaca);
        let request = indi.or(alpaca);
        self.pending |= request.is_some();
        request.map(|command| Request {
            profile_generation: self.profile_generation,
            command,
        })
    }

    /// The Alpaca servers on the page of a device that the search does not find.
    pub(super) fn show_alpaca(
        &mut self,
        ui: &mut egui::Ui,
        enabled: bool,
        kind: DeviceKindDto,
        language: Language,
    ) -> Option<Request> {
        let request = self
            .alpaca
            .show_on_device(ui, enabled && !self.pending, kind, language)?;
        self.pending = true;
        Some(Request {
            profile_generation: self.profile_generation,
            command: Command::Alpaca(request),
        })
    }

    fn usb_ui(&mut self, ui: &mut egui::Ui, enabled: bool, language: Language) {
        if let Some(error) = &self.usb_error {
            status_text(ui, Severity::Danger, error.as_str());
        }
        ui.weak(language.t("equipment-setup-hint"));
        let button = egui::Button::new(language.t("equipment-search-again"));
        self.usb_dirty |= ui
            .push_id("usb", |ui| ui.add_enabled(enabled, button))
            .inner
            .clicked();
        let Some(devices) = &self.usb else { return };
        let mut known = devices
            .iter()
            .filter(|device| !device.candidates.is_empty())
            .peekable();
        if known.peek().is_none() {
            ui.label(language.t("equipment-setup-usb-none"));
        }
        for device in known {
            ui.strong(usb_name(device, language));
            let installed = |indi: bool| {
                device
                    .candidates
                    .iter()
                    .find(|c| c.installed && (c.backend == UsbDriverBackend::Indi) == indi)
            };
            if let Some(driver) = installed(false) {
                ui.label(tr!(
                    language,
                    "equipment-setup-usb-ready",
                    name = driver.name.as_str()
                ));
            } else if let Some(indi) = installed(true) {
                ui.label(tr!(
                    language,
                    "equipment-setup-usb-indi",
                    driver = indi.driver.as_deref().unwrap_or(&indi.name)
                ));
            } else {
                status_text(
                    ui,
                    Severity::Warning,
                    language.t("equipment-setup-usb-missing"),
                );
                for candidate in &device.candidates {
                    let advice = candidate
                        .install_reason
                        .as_deref()
                        .and_then(|reason| language.error_text(reason, &candidate.install_args));
                    let advice = advice.as_deref().unwrap_or(&candidate.install);
                    ui.label(format!("{}: {advice}", candidate.name));
                }
            }
            ui.separator();
        }
    }
}

fn usb_name(device: &UsbDeviceDto, language: Language) -> &str {
    device
        .product
        .as_deref()
        .or(device.manufacturer.as_deref())
        .unwrap_or(language.t("equipment-usb-device"))
}
