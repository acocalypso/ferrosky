// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Web interface: switch the daemon's web server on and off, let other devices on the
//! network in, and open it, on this computer with one click or on a phone with a QR code of the
//! address. The access password has to be set before the web server goes on.

use super::{busy, card_gap, muted};
use crate::access_password::{self, NewPassword, Secret};
use crate::i18n::tr;
use crate::theme::components::{
    Banner, Button, Card, Check, Dialog, DialogSize, Field, FieldWidth, Severity, dialog_actions,
};
use crate::theme::{self, components::status_text};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText, Sense, Vec2, emath::GuiRounding as _};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{WebInterfaceDto, WebInterfaceRequest};
use qrcodegen::{QrCode, QrCodeEcc};
use std::time::{Duration, Instant};

/// How often the open page asks for the addresses again; the network of a laptop changes.
const REFRESH: Duration = Duration::from_secs(10);
/// Empty modules around a QR code, as the standard asks for.
const QUIET_ZONE: i32 = 4;

/// Why the page has no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The daemon predates the switch.
    Unsupported,
    /// Readable text.
    Text(String),
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        let unknown_route = error
            .problem()
            .is_some_and(|p| p.status == 404 && p.reason.is_none());
        if unknown_route {
            Self::Unsupported
        } else {
            Self::Text(crate::i18n::client_error_text(&error))
        }
    }
}

/// A request to run against the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Read the switch and whether the access password is set.
    Load,
    /// Change the switch.
    Set(WebInterfaceRequest),
    /// Set the access password.
    Password(Secret),
    /// Open the web interface in the browser of this computer.
    Open,
}

/// The switch, and whether the access password is set. A daemon without passwords says `None`.
pub(crate) type Reading = (WebInterfaceDto, Option<bool>);

/// The answer of the daemon.
pub(crate) enum Update {
    /// The state after a [`Action::Load`].
    Loaded(Result<Reading, Failure>),
    /// The switch after a [`Action::Set`].
    Set(Result<WebInterfaceDto, Failure>),
    /// The answer to a [`Action::Password`].
    Password(Result<(), Failure>),
    /// The address to open.
    Open(String),
}

async fn load(client: &Client) -> Result<Reading, Failure> {
    let web = client.web_interface().await?;
    match client.access_status().await.map_err(Failure::from) {
        Ok(access) => Ok((web, Some(access.password_set))),
        Err(Failure::Unsupported) => Ok((web, None)),
        Err(error) => Err(error),
    }
}

impl Action {
    /// Run the request.
    pub(crate) async fn execute(self, client: Client) -> Update {
        match self {
            Self::Load => Update::Loaded(load(&client).await),
            Self::Set(request) => {
                Update::Set(client.set_web_interface(&request).await.map_err(Into::into))
            }
            Self::Password(password) => Update::Password(
                access_password::set(&client, password)
                    .await
                    .map_err(Into::into),
            ),
            Self::Open => Update::Open(client.base_url().to_string()),
        }
    }
}

/// The request in flight that blocks the buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    On,
    Off,
    Network,
    Password,
}

/// A change that cuts off other people, asked about first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Confirm {
    /// Turn the web server off.
    Off,
    /// Stop letting other devices on the network in.
    Network,
}

/// State of the page.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent view flags")]
pub(crate) struct Panel {
    state: Option<Result<WebInterfaceDto, Failure>>,
    loading: bool,
    next_load: Option<Instant>,
    working: Option<Working>,
    /// Whether the access password is set; `None` until known.
    password_set: Option<bool>,
    new_password: NewPassword,
    /// The password was just set on this page.
    password_saved: bool,
    /// Why the last change failed.
    error: Option<String>,
    address: Option<String>,
    /// The QR code of the address is open.
    qr: bool,
    /// It was just opened and is not scrolled into view yet.
    reveal_qr: bool,
    copied: bool,
    confirm: Option<Confirm>,
}

impl Panel {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Take an answer. Returns the address to open in the browser.
    pub(crate) fn apply(&mut self, update: Update) -> Option<String> {
        match update {
            Update::Loaded(result) => {
                self.loading = false;
                self.next_load = Some(Instant::now() + REFRESH);
                // A change under way answers with newer facts than this reading.
                if self.working.is_none() {
                    if let Ok((_, set)) = &result
                        && self.password_set != Some(true)
                    {
                        self.password_set = *set;
                    }
                    self.take(result.map(|(web, _)| web));
                }
            }
            Update::Set(result) => {
                self.working = None;
                match result {
                    Ok(state) => self.take(Ok(state)),
                    Err(Failure::Text(error)) => self.error = Some(error),
                    Err(Failure::Unsupported) => self.take(Err(Failure::Unsupported)),
                }
            }
            Update::Password(result) => {
                self.working = None;
                match result {
                    Ok(()) => {
                        self.password_set = Some(true);
                        self.password_saved = true;
                    }
                    Err(Failure::Text(error)) => self.error = Some(error),
                    Err(Failure::Unsupported) => self.password_set = None,
                }
            }
            Update::Open(address) => return Some(address),
        }
        None
    }

    fn take(&mut self, result: Result<WebInterfaceDto, Failure>) {
        let addresses: &[String] = result.as_ref().map_or(&[], |s| &s.network_urls);
        let known = self
            .address
            .as_ref()
            .is_some_and(|chosen| addresses.contains(chosen));
        if !known {
            self.address = addresses.first().cloned();
            self.copied = false;
        }
        if addresses.is_empty() {
            self.qr = false;
        }
        self.state = Some(result);
    }

    /// Draw the page. `connected` is false without a usable connection; `local` says that the
    /// daemon runs on this computer.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        local: bool,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if !connected {
            muted(ui, language.t("platform-connect-first"));
            return actions;
        }
        let due = self.next_load.is_none_or(|at| Instant::now() >= at);
        if due && !self.loading && self.working.is_none() {
            self.loading = true;
            actions.push(Action::Load);
        }
        ui.ctx().request_repaint_after(REFRESH);
        egui::ScrollArea::vertical()
            .id_salt("web-interface-page")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(720.0));
                let state = match &self.state {
                    None => {
                        Card::new().loading(true).show(ui, |ui| {
                            busy(ui, language.t("platform-loading"));
                        });
                        return;
                    }
                    Some(Err(failure)) => {
                        let text = match failure {
                            Failure::Unsupported => language.t("platform-web-unsupported"),
                            Failure::Text(text) => text.as_str(),
                        };
                        let retry = Banner::new(Severity::Warning, text)
                            .action(language.t("platform-retry"))
                            .show(ui)
                            .action;
                        if retry {
                            self.state = None;
                            self.next_load = None;
                        }
                        return;
                    }
                    Some(Ok(state)) => state.clone(),
                };
                self.switch_card(ui, language, &state, local, &mut actions);
                if state.enabled {
                    card_gap(ui);
                    Self::browser_card(ui, language, local, &mut actions);
                }
                if state.enabled && !state.network_urls.is_empty() {
                    card_gap(ui);
                    self.device_card(ui, language, &state);
                }
            });
        self.ask(ui.ctx(), language, local, &mut actions);
        actions
    }

    fn switch_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        state: &WebInterfaceDto,
        local: bool,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-web-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-web-intro"));
                if state.enabled {
                    status_text(ui, Severity::Success, language.t("platform-web-on"));
                } else {
                    status_text(ui, Severity::Info, language.t("platform-web-off"));
                }
                if !state.available {
                    status_text(
                        ui,
                        Severity::Warning,
                        language.t("platform-web-not-installed"),
                    );
                }
                // Nobody gets in before the password is set, so it comes first.
                let locked = self.password_set == Some(false) && state.available;
                if locked {
                    self.password_form(ui, language, actions);
                } else if self.password_saved {
                    status_text(ui, Severity::Success, language.t("dialogs-password-saved"));
                }
                let idle = self.working.is_none();
                let (button, wanted, turning) = if state.enabled {
                    let text = language.t("platform-web-turn-off");
                    (Button::secondary(text), false, Working::Off)
                } else {
                    let text = language.t("platform-web-turn-on");
                    let button = if locked {
                        Button::secondary(text)
                    } else {
                        Button::primary(text)
                    };
                    (button, true, Working::On)
                };
                let turning_now = matches!(self.working, Some(Working::On | Working::Off));
                let possible = idle && (state.enabled || (state.available && !locked));
                if ui
                    .add_enabled(possible, button.loading(turning_now))
                    .clicked()
                {
                    // Turning it off cuts off whoever is on another device.
                    if !wanted && (state.network || state.network_always || !local) {
                        self.confirm = Some(Confirm::Off);
                    } else {
                        self.set(turning, wanted, None, actions);
                    }
                }
                if state.enabled {
                    muted(ui, language.t("platform-web-off-hint"));
                } else if locked {
                    status_text(
                        ui,
                        Severity::Info,
                        language.t("platform-web-password-first"),
                    );
                }
                self.network_part(ui, language, state, local, locked, actions);
                if self.working == Some(Working::Network) {
                    busy(ui, language.t("platform-web-network-busy"));
                }
                if let Some(error) = &state.error {
                    status_text(
                        ui,
                        Severity::Danger,
                        tr!(
                            language,
                            "platform-web-network-error",
                            error = error.as_str()
                        ),
                    );
                }
                if let Some(error) = &self.error {
                    status_text(ui, Severity::Danger, error.as_str());
                }
            });
    }

    /// Whether other devices on the network get in.
    fn network_part(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        state: &WebInterfaceDto,
        local: bool,
        locked: bool,
        actions: &mut Vec<Action>,
    ) {
        let idle = self.working.is_none();
        if state.network_always {
            muted(ui, language.t("platform-web-network-always"));
        } else {
            let mut network = state.network;
            let check = Check::new(&mut network, language.t("platform-web-network"));
            let blocked = locked && !state.network;
            if ui.add_enabled(idle && !blocked, check).changed() {
                if !network && state.enabled {
                    self.confirm = Some(Confirm::Network);
                } else {
                    self.set(Working::Network, state.enabled, Some(network), actions);
                }
            }
            if blocked && state.enabled {
                status_text(
                    ui,
                    Severity::Info,
                    language.t("platform-web-password-first"),
                );
            }
            let hint = if local && cfg!(windows) {
                "platform-web-network-hint-windows"
            } else {
                "platform-web-network-hint"
            };
            muted(ui, language.t(hint));
        }
    }

    /// The question before other people are cut off.
    fn ask(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        local: bool,
        actions: &mut Vec<Action>,
    ) {
        let Some(confirm) = self.confirm else { return };
        let (title, text, commit) = match confirm {
            Confirm::Off if local => (
                "platform-web-off-ask",
                "platform-web-off-hint",
                "platform-web-turn-off",
            ),
            Confirm::Off => (
                "platform-web-off-ask",
                "platform-web-off-remote-text",
                "platform-web-turn-off",
            ),
            Confirm::Network => (
                "platform-web-close-ask",
                "platform-web-close-text",
                "platform-web-close",
            ),
        };
        let mut answer = None;
        let response = Dialog::new("web-confirm", DialogSize::Small, language.t(title)).show(
            ctx,
            |ui, first| {
                ui.label(language.t(text));
                let buttons = dialog_actions(
                    ui,
                    Button::danger(language.t(commit)),
                    Button::secondary(language.t("platform-cancel")),
                    first,
                );
                if buttons.commit.clicked() {
                    answer = Some(true);
                } else if buttons.safe.clicked() {
                    answer = Some(false);
                }
            },
        );
        if response.close_requested {
            answer = Some(false);
        }
        let Some(yes) = answer else { return };
        self.confirm = None;
        if !yes {
            return;
        }
        match confirm {
            Confirm::Off => self.set(Working::Off, false, None, actions),
            Confirm::Network => self.set(Working::Network, true, Some(false), actions),
        }
    }

    /// Set the access password, in the place where it is missing.
    fn password_form(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        ui.label(RichText::new(language.t("dialogs-password-title")).strong());
        ui.label(language.t("dialogs-password-purpose"));
        let form = ui.add_enabled_ui(self.working.is_none(), |ui| {
            let button = language.t("dialogs-password-set");
            self.new_password.show(ui, language, button)
        });
        if let Some(password) = form.inner {
            self.working = Some(Working::Password);
            self.error = None;
            actions.push(Action::Password(password));
        }
        if self.working == Some(Working::Password) {
            busy(ui, language.t("platform-web-password-busy"));
        }
        ui.separator();
    }

    fn browser_card(ui: &mut egui::Ui, language: Language, local: bool, actions: &mut Vec<Action>) {
        Card::new()
            .title(language.t("platform-web-here"))
            .fill_width()
            .show(ui, |ui| {
                // This computer needs no password when Ferrosky runs on it.
                let hint = if local {
                    "platform-web-here-hint"
                } else {
                    "platform-web-here-hint-remote"
                };
                muted(ui, language.t(hint));
                if ui
                    .add(Button::secondary(language.t("platform-web-open-browser")))
                    .clicked()
                {
                    actions.push(Action::Open);
                }
            });
    }

    fn device_card(&mut self, ui: &mut egui::Ui, language: Language, state: &WebInterfaceDto) {
        let Some(mut address) = self.address.clone() else {
            return;
        };
        Card::new()
            .title(language.t("platform-web-devices"))
            .fill_width()
            .show(ui, |ui| {
                if state.network_urls.len() > 1 {
                    let options: Vec<(String, &str)> = state
                        .network_urls
                        .iter()
                        .map(|url| (url.clone(), url.as_str()))
                        .collect();
                    Field::new(language.t("platform-web-address"))
                        .width(FieldWidth::Wide)
                        .help(language.t("platform-web-address-help"))
                        .choice(ui, &mut address, &options);
                    if self.address.as_ref() != Some(&address) {
                        self.address = Some(address.clone());
                        self.copied = false;
                    }
                } else {
                    ui.label(language.t("platform-web-address"));
                    ui.label(RichText::new(&address).monospace().strong());
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(Button::secondary(language.t("platform-web-copy")))
                        .clicked()
                    {
                        ui.ctx().copy_text(address.clone());
                        self.copied = true;
                    }
                    let label = if self.qr {
                        "platform-web-qr-hide"
                    } else {
                        "platform-web-qr-show"
                    };
                    if ui.add(Button::secondary(language.t(label))).clicked() {
                        self.qr = !self.qr;
                        self.reveal_qr = self.qr;
                    }
                    if self.copied {
                        status_text(ui, Severity::Success, language.t("platform-copied"));
                    }
                });
                if self.qr {
                    let shown = ui.scope(|ui| address_code(ui, language, &address));
                    if std::mem::take(&mut self.reveal_qr) {
                        shown.response.scroll_to_me(None);
                    }
                }
                if address.starts_with("http://") {
                    muted(ui, language.t("platform-web-plain-http"));
                }
            });
    }

    fn set(
        &mut self,
        working: Working,
        enabled: bool,
        network: Option<bool>,
        actions: &mut Vec<Action>,
    ) {
        self.working = Some(working);
        self.error = None;
        self.password_saved = false;
        actions.push(Action::Set(WebInterfaceRequest { enabled, network }));
    }
}

/// The QR code of the address.
fn address_code(ui: &mut egui::Ui, language: Language, address: &str) {
    let Ok(code) = QrCode::encode_text(address, QrCodeEcc::Medium) else {
        status_text(ui, Severity::Danger, language.t("platform-web-qr-failed"));
        return;
    };
    muted(ui, language.t("platform-web-qr-hint"));
    draw_code(ui, &code, language.t("platform-web-qr-alt"));
}

/// Draw the modules in the QR colours of the theme.
fn draw_code(ui: &mut egui::Ui, code: &QrCode, alt: &str) {
    let (light, dark) = theme::tokens(ui.ctx()).qr_code();
    // Whole physical pixels keep the modules sharp and equally wide.
    let scale = ui.ctx().pixels_per_point();
    let module = (4.0 * scale).round().max(1.0) / scale;
    let modules = code.size() + 2 * QUIET_ZONE;
    // A QR code has at most 185 modules with its margin.
    #[allow(clippy::cast_precision_loss)]
    let at = |index: i32| index as f32 * module;
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(at(modules)), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, alt));
    if !ui.is_rect_visible(rect) {
        return;
    }
    let origin = rect.min.round_to_pixels(scale);
    let painter = ui.painter();
    painter.rect_filled(rect, 0.0, light);
    for y in 0..code.size() {
        for x in 0..code.size() {
            if code.get_module(x, y) {
                let corner = origin + Vec2::new(at(x + QUIET_ZONE), at(y + QUIET_ZONE));
                painter.rect_filled(
                    egui::Rect::from_min_size(corner, Vec2::splat(module)),
                    0.0,
                    dark,
                );
            }
        }
    }
}

#[cfg(test)]
fn state(enabled: bool, urls: &[&str]) -> WebInterfaceDto {
    WebInterfaceDto {
        available: true,
        enabled,
        network: !urls.is_empty(),
        network_always: false,
        local_url: enabled.then(|| "http://127.0.0.1:7420".to_owned()),
        network_urls: urls.iter().map(|&url| url.to_owned()).collect(),
        error: None,
    }
}

/// Every state of the page with a name, for tests and the screenshot walkthrough.
#[cfg(test)]
pub(crate) fn examples() -> Vec<(&'static str, Panel)> {
    let with = |state: WebInterfaceDto, password_set: bool| {
        let mut panel = Panel::default();
        panel.apply(Update::Loaded(Ok((state, Some(password_set)))));
        panel
    };
    let loaded = |state: WebInterfaceDto| with(state, true);
    let one = ["http://192.168.1.20:7420/"];
    let two = ["http://192.168.1.20:7420/", "http://10.0.0.5:7420/"];
    let missing = WebInterfaceDto {
        available: false,
        ..state(false, &[])
    };
    let blocked = WebInterfaceDto {
        network: true,
        error: Some("address in use".to_owned()),
        ..state(true, &[])
    };
    let mut old = Panel::default();
    old.apply(Update::Loaded(Err(Failure::Unsupported)));
    let mut waiting = loaded(state(false, &[]));
    waiting.working = Some(Working::On);
    let mut code = loaded(state(true, &one));
    code.qr = true;
    let mut chosen = with(state(false, &[]), false);
    chosen.new_password.fill("sternklare Nacht", "sternklar");
    let mut set = with(state(false, &[]), false);
    set.apply(Update::Password(Ok(())));
    let mut all = vec![
        ("web-off", loaded(state(false, &[]))),
        ("web-turning-on", waiting),
        ("web-on", loaded(state(true, &[]))),
        ("web-network", loaded(state(true, &two))),
        ("web-network-error", loaded(blocked)),
        ("web-qr", code),
        ("web-password-missing", with(state(false, &[]), false)),
        ("web-password-differs", chosen),
        ("web-password-set", set),
        ("web-on-password-missing", with(state(true, &[]), false)),
        ("web-not-installed", loaded(missing)),
        ("web-unsupported", old),
    ];
    for (_, panel) in &mut all {
        // The answer of a real daemon would replace the example.
        panel.loading = true;
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};

    type Bench = (Panel, Vec<Action>);

    fn harness(panel: Panel, theme: Theme, language: Language) -> Harness<'static, Bench> {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 1000.0))
            .build_ctx_state(
                move |ctx, (panel, sent): &mut Bench| {
                    if std::mem::take(&mut first) {
                        theme.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                sent.extend(panel.show(ui, language, true, true));
                            },
                        );
                    }
                },
                (panel, Vec::new()),
            );
        h.run_steps(5);
        h
    }

    fn loaded(dto: WebInterfaceDto) -> Panel {
        let mut panel = Panel::default();
        assert_eq!(panel.apply(Update::Loaded(Ok((dto, Some(true))))), None);
        panel
    }

    fn click(h: &mut Harness<'_, Bench>, label: &str) {
        h.get_by_label(label).click();
        h.run_steps(3);
    }

    #[test]
    fn the_button_switches_the_server_on_and_off() {
        let mut h = harness(loaded(state(false, &[])), Theme::Dark, Language::German);
        click(&mut h, "Webserver einschalten");
        let on = WebInterfaceRequest {
            enabled: true,
            network: None,
        };
        assert_eq!(h.state().1, [Action::Set(on)]);
        // The button waits for the answer.
        assert!(h.state().0.working.is_some());

        h.state_mut().0.apply(Update::Set(Ok(state(true, &[]))));
        h.state_mut().1.clear();
        h.run_steps(3);
        click(&mut h, "Webserver ausschalten");
        let off = WebInterfaceRequest {
            enabled: false,
            network: None,
        };
        assert_eq!(h.state().1, [Action::Set(off)]);
    }

    #[test]
    fn other_devices_are_let_in_by_the_check_box() {
        let mut h = harness(loaded(state(true, &[])), Theme::Dark, Language::English);
        assert!(h.query_by_label("Show QR code").is_none());
        click(
            &mut h,
            "Let other devices on the network in (phone, tablet)",
        );
        let request = WebInterfaceRequest {
            enabled: true,
            network: Some(true),
        };
        assert_eq!(h.state().1, [Action::Set(request)]);
        let reached = state(true, &["http://192.168.1.20:7420"]);
        h.state_mut().0.apply(Update::Set(Ok(reached)));
        h.run_steps(3);
        assert!(h.query_by_label("http://192.168.1.20:7420").is_some());
        assert!(h.query_by_label("Show QR code").is_some());
    }

    #[test]
    fn the_browser_opens_the_plain_address_and_the_code_shows_it() {
        let mut h = harness(
            loaded(state(true, &["http://192.168.1.20:7420"])),
            Theme::Dark,
            Language::English,
        );
        click(&mut h, "Open in browser");
        assert_eq!(h.state().1, [Action::Open]);
        let address = "http://127.0.0.1:7420/";
        let opened = h.state_mut().0.apply(Update::Open(address.to_owned()));
        assert_eq!(opened.as_deref(), Some(address));
        let code = "QR code for the web interface";
        assert!(h.query_by_label(code).is_none());
        click(&mut h, "Show QR code");
        assert!(h.query_by_label(code).is_some());
        click(&mut h, "Hide QR code");
        assert!(h.query_by_label(code).is_none());
        // Switching off drops the code and the address.
        h.state_mut().0.qr = true;
        h.state_mut().0.apply(Update::Set(Ok(state(false, &[]))));
        assert!(!h.state().0.qr && h.state().0.address.is_none());
    }

    #[test]
    fn the_password_comes_before_the_server() {
        let mut panel = Panel::default();
        panel.apply(Update::Loaded(Ok((state(false, &[]), Some(false)))));
        let mut h = harness(panel, Theme::Night, Language::German);
        click(&mut h, "Webserver einschalten");
        click(&mut h, "Andere Geräte im Netzwerk zulassen (Handy, Tablet)");
        assert!(h.state().1.is_empty(), "both wait for the password");
        assert!(h.query_by_label_contains("Lege zuerst").is_some());
        let form = &mut h.state_mut().0.new_password;
        form.fill("sternklare Nacht", "sternklare Nacht");
        h.run_steps(3);
        click(&mut h, "Passwort festlegen");
        let secret = Secret::new("sternklare Nacht".to_owned());
        assert_eq!(h.state().1, [Action::Password(secret)]);
        assert!(h.state().0.new_password.is_empty());
        // A refusal keeps the form and says why.
        let refused = Err(Failure::Text("Nein".to_owned()));
        h.state_mut().0.apply(Update::Password(refused));
        h.run_steps(3);
        assert!(h.query_by_label_contains("Nein").is_some());
        assert!(h.query_by_label("Neues Passwort").is_some());
        h.state_mut().0.apply(Update::Password(Ok(())));
        h.state_mut().1.clear();
        h.run_steps(3);
        assert!(h.query_by_label("Neues Passwort").is_none());
        click(&mut h, "Webserver einschalten");
        assert!(matches!(h.state().1[..], [Action::Set(_)]));
    }

    #[test]
    fn a_daemon_without_passwords_still_switches() {
        let mut panel = Panel::default();
        panel.apply(Update::Loaded(Ok((state(false, &[]), None))));
        let mut h = harness(panel, Theme::Dark, Language::English);
        click(&mut h, "Turn web server on");
        assert!(matches!(h.state().1[..], [Action::Set(_)]));
    }

    #[test]
    fn cutting_off_other_devices_asks_first() {
        let reached = state(true, &["http://192.168.1.20:7420"]);
        let mut h = harness(loaded(reached), Theme::Dark, Language::English);
        let network = "Let other devices on the network in (phone, tablet)";
        click(&mut h, network);
        assert!(h.state().1.is_empty(), "nothing is sent yet");
        click(&mut h, "Cancel");
        assert!(h.state().1.is_empty() && h.state().0.confirm.is_none());
        click(&mut h, network);
        click(&mut h, "Keep others out");
        let closed = WebInterfaceRequest {
            enabled: true,
            network: Some(false),
        };
        assert_eq!(h.state().1, [Action::Set(closed)]);

        let reached = state(true, &["http://192.168.1.20:7420"]);
        let mut h = harness(loaded(reached), Theme::Dark, Language::English);
        click(&mut h, "Turn web server off");
        assert!(h.state().1.is_empty(), "nothing is sent yet");
        // The second button of that name is the one of the dialog.
        h.get_all_by_label("Turn web server off")
            .last()
            .unwrap()
            .click();
        h.run_steps(3);
        assert!(matches!(h.state().1[..], [Action::Set(_)]));
    }

    #[test]
    fn failures_are_told_apart() {
        let mut panel = Panel::default();
        panel.apply(Update::Loaded(Err(Failure::Unsupported)));
        let h = harness(panel, Theme::Dark, Language::English);
        assert!(h.query_by_label_contains("older").is_some());
        assert!(h.query_by_label("Turn web server on").is_none());

        // A refused change keeps the known state and says why.
        let mut panel = loaded(state(false, &[]));
        panel.apply(Update::Set(Err(Failure::Text("No rights".to_owned()))));
        let h = harness(panel, Theme::Dark, Language::English);
        assert!(h.query_by_label_contains("No rights").is_some());
        assert!(h.query_by_label("Turn web server on").is_some());

        // Without the browser client there is nothing to switch on.
        let mut missing = state(false, &[]);
        missing.available = false;
        let mut h = harness(loaded(missing), Theme::Dark, Language::English);
        click(&mut h, "Turn web server on");
        assert_eq!(h.state().1, []);
    }
}
