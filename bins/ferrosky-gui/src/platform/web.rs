// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Web interface: switch the daemon's web server on and off, let other devices on the
//! network in, and pair a browser, on this computer with one click or on a phone with a QR code.

use super::{busy, card_gap, muted};
use crate::i18n::tr;
use crate::theme::components::{Banner, Button, Card, Check, Field, FieldWidth, Severity};
use crate::theme::{self, components::status_text};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText, Sense, Vec2, emath::GuiRounding as _};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{PairingCodeDto, Timestamp, WebInterfaceDto, WebInterfaceRequest};
use qrcodegen::{QrCode, QrCodeEcc};
use std::fmt::Write as _;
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

/// What a new pairing code is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Purpose {
    /// Open the web interface in the browser of this computer.
    Open,
    /// Show the QR code for another device.
    Show,
}

/// A request to run against the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Read the switch.
    Load,
    /// Change the switch.
    Set(WebInterfaceRequest),
    /// Create a pairing code.
    Pair(Purpose),
}

/// The answer of the daemon.
pub(crate) enum Update {
    /// The switch after a [`Action::Load`].
    Loaded(Result<WebInterfaceDto, Failure>),
    /// The switch after a [`Action::Set`].
    Set(Result<WebInterfaceDto, Failure>),
    /// A pairing code, and the daemon address the interface itself uses.
    Paired(Purpose, String, Result<Box<PairingCodeDto>, Failure>),
}

impl Action {
    /// Run the request.
    pub(crate) async fn execute(self, client: Client) -> Update {
        match self {
            Self::Load => Update::Loaded(client.web_interface().await.map_err(Into::into)),
            Self::Set(request) => {
                Update::Set(client.set_web_interface(&request).await.map_err(Into::into))
            }
            Self::Pair(purpose) => Update::Paired(
                purpose,
                client.base_url().to_string(),
                client
                    .system_pairing_code()
                    .await
                    .map(Box::new)
                    .map_err(Into::into),
            ),
        }
    }
}

/// The request in flight that blocks the buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Working {
    On,
    Off,
    Network,
    Pair(Purpose),
}

/// The pairing link behind the shown QR code.
struct Invite {
    link: String,
    expires_at: Timestamp,
    /// Not scrolled into view yet.
    fresh: bool,
}

/// State of the page.
#[derive(Default)]
pub(crate) struct Panel {
    state: Option<Result<WebInterfaceDto, Failure>>,
    loading: bool,
    next_load: Option<Instant>,
    working: Option<Working>,
    /// Why the last change or pairing failed.
    error: Option<String>,
    address: Option<String>,
    invite: Option<Invite>,
    copied: bool,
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
                    self.take(result);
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
            Update::Paired(purpose, base, result) => {
                self.working = None;
                // The daemon keeps one code at a time, so an older QR code is dead now.
                self.invite = None;
                match (result, purpose) {
                    (Ok(code), Purpose::Open) => return Some(pair_url(&base, &code.link)),
                    (Ok(code), Purpose::Show) => {
                        self.invite = Some(Invite {
                            link: code.link,
                            expires_at: code.expires_at,
                            fresh: true,
                        });
                    }
                    (Err(Failure::Text(error)), _) => self.error = Some(error),
                    // No pairing on this daemon: the page itself asks for a token.
                    (Err(Failure::Unsupported), _) => return Some(base),
                }
            }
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
            self.invite = None;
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
                    self.browser_card(ui, language, &mut actions);
                }
                if state.enabled && !state.network_urls.is_empty() {
                    card_gap(ui);
                    self.device_card(ui, language, &state, &mut actions);
                }
            });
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
                let idle = self.working.is_none();
                let (button, wanted, turning) = if state.enabled {
                    let text = language.t("platform-web-turn-off");
                    (Button::secondary(text), false, Working::Off)
                } else {
                    let text = language.t("platform-web-turn-on");
                    (Button::primary(text), true, Working::On)
                };
                let turning_now = matches!(self.working, Some(Working::On | Working::Off));
                let possible = idle && (state.enabled || state.available);
                if ui
                    .add_enabled(possible, button.loading(turning_now))
                    .clicked()
                {
                    self.set(turning, wanted, None, actions);
                }
                if state.enabled {
                    muted(ui, language.t("platform-web-off-hint"));
                }
                if state.network_always {
                    muted(ui, language.t("platform-web-network-always"));
                } else {
                    let mut network = state.network;
                    let check = Check::new(&mut network, language.t("platform-web-network"));
                    if ui.add_enabled(idle, check).changed() {
                        self.set(Working::Network, state.enabled, Some(network), actions);
                    }
                    let hint = if local && cfg!(windows) {
                        "platform-web-network-hint-windows"
                    } else {
                        "platform-web-network-hint"
                    };
                    muted(ui, language.t(hint));
                }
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

    fn browser_card(&mut self, ui: &mut egui::Ui, language: Language, actions: &mut Vec<Action>) {
        Card::new()
            .title(language.t("platform-web-here"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-web-here-hint"));
                let opening = self.working == Some(Working::Pair(Purpose::Open));
                let button =
                    Button::secondary(language.t("platform-web-open-browser")).loading(opening);
                if ui.add_enabled(self.working.is_none(), button).clicked() {
                    self.pair(Purpose::Open, actions);
                }
            });
    }

    fn device_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        state: &WebInterfaceDto,
        actions: &mut Vec<Action>,
    ) {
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
                    let showing = self.working == Some(Working::Pair(Purpose::Show));
                    let label = if self.invite.is_some() {
                        "platform-web-qr-new"
                    } else {
                        "platform-web-qr-show"
                    };
                    let button = Button::secondary(language.t(label)).loading(showing);
                    if ui.add_enabled(self.working.is_none(), button).clicked() {
                        self.pair(Purpose::Show, actions);
                    }
                    if self.copied {
                        status_text(ui, Severity::Success, language.t("platform-copied"));
                    }
                });
                if let Some(invite) = &mut self.invite {
                    let shown = ui.scope(|ui| invitation(ui, language, &address, invite));
                    if std::mem::take(&mut invite.fresh) {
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
        actions.push(Action::Set(WebInterfaceRequest { enabled, network }));
    }

    fn pair(&mut self, purpose: Purpose, actions: &mut Vec<Action>) {
        self.working = Some(Working::Pair(purpose));
        self.error = None;
        actions.push(Action::Pair(purpose));
    }
}

/// The QR code with its remaining time, or the words that it expired.
fn invitation(ui: &mut egui::Ui, language: Language, address: &str, invite: &Invite) {
    let left = invite.expires_at.0.duration_since(jiff::Timestamp::now());
    // Negative when it is over.
    let left = Duration::try_from(left).unwrap_or_default();
    if left.is_zero() {
        status_text(ui, Severity::Warning, language.t("platform-web-qr-expired"));
        return;
    }
    ui.ctx().request_repaint_after(Duration::from_secs(1));
    let url = pair_url(address, &invite.link);
    let Ok(code) = QrCode::encode_text(&url, QrCodeEcc::Medium) else {
        status_text(ui, Severity::Danger, language.t("platform-web-qr-failed"));
        return;
    };
    muted(ui, language.t("platform-web-qr-hint"));
    draw_code(ui, &code, language.t("platform-web-qr-alt"));
    ui.label(tr!(
        language,
        "platform-web-qr-left",
        time = super::duration_text(left.as_secs_f64())
    ));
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

/// The address that opens the web interface and pairs the browser. The link is a one-time
/// secret, so it goes into the fragment, which a browser never sends to a server.
fn pair_url(address: &str, link: &str) -> String {
    let mut url = format!("{}/#pair=", address.trim_end_matches('/'));
    for byte in link.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            url.push(char::from(byte));
        } else {
            // Writing to a string cannot fail.
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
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

#[cfg(test)]
fn code(seconds: i64) -> PairingCodeDto {
    let expires = if seconds < 0 {
        jiff::Timestamp::UNIX_EPOCH
    } else {
        jiff::Timestamp::now() + Duration::from_secs(seconds.unsigned_abs())
    };
    PairingCodeDto {
        code: "ABCD-EFGH".to_owned(),
        expires_at: Timestamp(expires),
        instance_id: ferrosky_proto::Uuid::from_u128(1),
        tls_fingerprint: None,
        link: "FSKPAIR1:abc/+=".to_owned(),
    }
}

/// Every state of the page with a name, for tests and the screenshot walkthrough.
#[cfg(test)]
pub(crate) fn examples() -> Vec<(&'static str, Panel)> {
    let loaded = |state: WebInterfaceDto| {
        let mut panel = Panel::default();
        panel.apply(Update::Loaded(Ok(state)));
        panel
    };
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
    let mut invited = loaded(state(true, &one));
    invited.apply(Update::Paired(
        Purpose::Show,
        String::new(),
        Ok(Box::new(code(300))),
    ));
    let mut expired = loaded(state(true, &one));
    expired.apply(Update::Paired(
        Purpose::Show,
        String::new(),
        Ok(Box::new(code(-1))),
    ));
    vec![
        ("web-off", loaded(state(false, &[]))),
        ("web-turning-on", waiting),
        ("web-on", loaded(state(true, &[]))),
        ("web-network", loaded(state(true, &two))),
        ("web-network-error", loaded(blocked)),
        ("web-qr", invited),
        ("web-qr-expired", expired),
        ("web-not-installed", loaded(missing)),
        ("web-unsupported", old),
    ]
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
        assert_eq!(panel.apply(Update::Loaded(Ok(dto))), None);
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
    fn a_code_opens_the_browser_or_becomes_a_qr_code() {
        let mut panel = loaded(state(true, &["http://192.168.1.20:7420"]));
        let base = || "http://127.0.0.1:7420/".to_owned();
        let opened = panel.apply(Update::Paired(
            Purpose::Open,
            base(),
            Ok(Box::new(code(300))),
        ));
        assert_eq!(
            opened.as_deref(),
            Some("http://127.0.0.1:7420/#pair=FSKPAIR1%3Aabc%2F%2B%3D")
        );
        assert!(panel.invite.is_none());
        assert_eq!(
            panel.apply(Update::Paired(
                Purpose::Show,
                base(),
                Ok(Box::new(code(300)))
            )),
            None
        );
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            let mut panel = loaded(state(true, &["http://192.168.1.20:7420"]));
            panel.apply(Update::Paired(
                Purpose::Show,
                base(),
                Ok(Box::new(code(300))),
            ));
            let h = harness(panel, theme, Language::English);
            assert!(h.query_by_label("QR code for the web interface").is_some());
        }
        panel.apply(Update::Paired(
            Purpose::Show,
            base(),
            Ok(Box::new(code(-1))),
        ));
        let h = harness(panel, Theme::Dark, Language::English);
        assert!(h.query_by_label("QR code for the web interface").is_none());
        assert!(h.query_by_label_contains("expired").is_some());
    }

    #[test]
    fn switching_off_drops_the_code_and_the_address() {
        let mut panel = loaded(state(true, &["http://192.168.1.20:7420"]));
        panel.apply(Update::Paired(
            Purpose::Show,
            String::new(),
            Ok(Box::new(code(300))),
        ));
        panel.apply(Update::Set(Ok(state(false, &[]))));
        assert!(panel.invite.is_none() && panel.address.is_none());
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
