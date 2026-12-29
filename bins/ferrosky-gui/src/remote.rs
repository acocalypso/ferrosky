// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Find a daemon on another computer, sign in with its access password, and optionally remember
//! the connection.

mod access;
mod profiles;

use crate::access_password::{NewPassword, Secret, SignIn};
use crate::i18n::{client_error_text, tr};
use crate::theme::components::{Button, Check, Dialog, DialogSize, Field, FieldWidth};
use crate::theme::components::{Severity, status_text};
use crate::ui_preferences::Language;
use std::io;
use std::time::Duration;

use eframe::egui::{self, RichText};
use ferrosky_app::discovery::{DiscoveredDaemon, browse_daemons};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::access::CLIENT_NAME_MAX_BYTES;
use ferrosky_proto::{AccessLoginRequest, AccessStatusDto, HealthDto, TokenDto, Uuid};

use crate::network;
use access::Access;
use profiles::Profiles;

/// Example daemon address shown in empty address fields.
pub(super) const ADDRESS_EXAMPLE: &str = "http://rig.local:7420";

/// A connection with its credential, to activate in the main window.
#[derive(Clone)]
pub(super) struct RemoteConnection {
    /// Validated daemon root URL.
    pub(super) address: String,
    /// Bearer credential for this connection.
    pub(super) token: String,
}

/// Which daemon answers at an address: its instance id and its TLS certificate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    instance: Option<Uuid>,
    fingerprint: Option<String>,
}

/// What an address answered: who is there and how this computer gets in.
#[derive(Clone, Debug)]
pub(super) struct Gate {
    address: String,
    identity: Identity,
    status: AccessStatusDto,
}

/// Operations performed outside the UI thread.
pub(super) enum Request {
    Load,
    Scan,
    /// Ask the daemon at an address how to get in.
    Check(String),
    /// Sign in, or set the first password when the daemon has none.
    Enter {
        gate: Gate,
        password: Secret,
        remember: bool,
    },
    Select(String),
    Forget(String),
    Access,
    Revoke(String),
    /// Set the access password of the connected daemon.
    SetPassword(Secret),
}

/// A failed operation, put into words when it is drawn.
#[derive(Clone, Debug)]
pub(super) enum Failure {
    /// Text that is already readable (daemon answers, system errors).
    Text(String),
    /// This needs an administrator connection.
    NotAdmin,
    /// The address did not answer.
    Unreachable(String),
    /// The address answered, but not like a Ferrosky daemon.
    NotFerrosky,
    /// The daemon predates the access password.
    TooOld,
    /// Somebody set or reset the password meanwhile: ask the daemon again.
    Outdated(String),
    /// Another daemon answers at the address now.
    DaemonChanged,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        Self::Text(client_error_text(&error))
    }
}

impl Failure {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Text(text) | Self::Outdated(text) => text.clone(),
            Self::NotAdmin => language.t("dialogs-remote-not-admin").to_owned(),
            Self::Unreachable(error) => {
                tr!(
                    language,
                    "dialogs-remote-unreachable",
                    error = error.as_str()
                )
            }
            Self::NotFerrosky => language.t("dialogs-remote-not-ferrosky").to_owned(),
            Self::TooOld => language.t("dialogs-remote-too-old").to_owned(),
            Self::DaemonChanged => language.t("dialogs-remote-daemon-changed").to_owned(),
        }
    }
}

/// A message below the form.
#[derive(Clone, Debug)]
enum Notice {
    Failed(Failure),
    /// The local copy is gone, but the daemon kept the token.
    NotRevoked(Failure),
    /// Signed in, but the connection could not be saved.
    NotRemembered(Failure),
}

impl Notice {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Failed(failure) => failure.text(language),
            Self::NotRevoked(failure) => tr!(
                language,
                "dialogs-remote-not-revoked",
                error = failure.text(language)
            ),
            Self::NotRemembered(failure) => tr!(
                language,
                "dialogs-remote-not-remembered",
                error = failure.text(language)
            ),
        }
    }
}

/// Result of signing in or selecting a saved connection.
pub(super) struct Selection {
    connection: RemoteConnection,
    remember: Option<Result<Vec<String>, Failure>>,
}

/// Worker response consumed by the panel.
pub(super) enum Update {
    Saved(Result<Vec<String>, Failure>),
    Forgotten {
        saved: Result<Vec<String>, Failure>,
        revoke: Result<(), Failure>,
    },
    Discovered(Result<Vec<DiscoveredDaemon>, Failure>),
    Checked(Result<Gate, Failure>),
    Access(Result<Vec<TokenDto>, Failure>),
    PasswordSet(Result<(), Failure>),
    Selected(Result<Selection, Failure>),
}

impl Request {
    pub(super) async fn execute(self, admin: Option<&Client>) -> Update {
        match self {
            Self::Load => Update::Saved(blocking(|| Profiles::user().addresses()).await),
            Self::Scan => Update::Discovered(
                browse_daemons()
                    .await
                    .map_err(|e| Failure::Text(e.to_string())),
            ),
            Self::Check(address) => Update::Checked(check(address).await),
            Self::Enter {
                gate,
                password,
                remember,
            } => Update::Selected(enter(gate, password, remember).await),
            Self::Select(address) => Update::Selected(
                blocking(move || Profiles::user().select(address))
                    .await
                    .map(|connection| Selection {
                        connection,
                        remember: None,
                    }),
            ),
            Self::Forget(address) => forget(address).await,
            Self::Access => Update::Access(access::load(admin).await),
            Self::Revoke(name) => Update::Access(access::revoke(admin, &name).await),
            Self::SetPassword(password) => {
                Update::PasswordSet(access::set_password(admin, password).await)
            }
        }
    }
}

/// The saved connection for `address`, if this computer remembers one.
pub(super) async fn saved_connection(address: String) -> Option<RemoteConnection> {
    blocking(move || Profiles::user().select(address))
        .await
        .ok()
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Failure::Text(error.to_string()))?
        .map_err(|error| Failure::Text(error.to_string()))
}

/// Revoke the saved token on the daemon, then remove the local copy either way.
async fn forget(address: String) -> Update {
    let saved = address.clone();
    let revoke = match blocking(move || Profiles::user().select(saved)).await {
        Ok(connection) => match network::connect(&connection.address, &connection.token) {
            Ok(client) => match client.system_pairing_revoke().await {
                Ok(()) => Ok(()),
                // The token was already revoked or expired on the daemon.
                Err(ClientError::Problem(problem)) if problem.status == 401 => Ok(()),
                Err(error) => Err(error.into()),
            },
            Err(error) => Err(Failure::Text(error)),
        },
        Err(error) => Err(error),
    };
    let saved = blocking(move || Profiles::user().forget(&address)).await;
    Update::Forgotten { saved, revoke }
}

/// The daemon's reported instance id and the TLS certificate fingerprint this client sees,
/// read without credentials before a password is sent.
async fn observe_identity(address: &str) -> Result<Identity, Failure> {
    let url = reqwest::Url::parse(address).map_err(|error| error.to_string())?;
    let mut transport = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6))
        .tls_info(true);
    if network::is_local(&url) {
        transport = transport.no_proxy();
    }
    let response = transport
        .build()
        .map_err(|error| error.to_string())?
        .get(
            url.join("api/v1/system/health")
                .map_err(|error| error.to_string())?,
        )
        .send()
        .await
        .map_err(|error| Failure::Unreachable(error.to_string()))?;
    let fingerprint = response
        .extensions()
        .get::<reqwest::tls::TlsInfo>()
        .and_then(reqwest::tls::TlsInfo::peer_certificate)
        .map(ferrosky_proto::pairing::tls_fingerprint);
    let health: HealthDto = response.json().await.map_err(|_| Failure::NotFerrosky)?;
    Ok(Identity {
        instance: health.instance_id,
        fingerprint,
    })
}

/// Who answers at `address`, and whether a password is set there.
async fn check(address: String) -> Result<Gate, Failure> {
    let client = network::connect(&address, "")?;
    let identity = observe_identity(&address).await?;
    let status = client.access_status().await.map_err(|error| {
        // A daemon without this public route answers 404, or 401 before it looks for the route.
        if error
            .problem()
            .is_some_and(|problem| matches!(problem.status, 401 | 404))
        {
            Failure::TooOld
        } else {
            error.into()
        }
    })?;
    Ok(Gate {
        address,
        identity,
        status,
    })
}

/// The name of this computer as a daemon lists it.
pub(super) fn this_computer() -> String {
    client_name(sysinfo::System::host_name().ok())
}

fn client_name(host: Option<String>) -> String {
    let mut name: String = host
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    name.truncate(name.floor_char_boundary(CLIENT_NAME_MAX_BYTES));
    let name = name.trim();
    if name.is_empty() {
        "Ferrosky GUI".to_owned()
    } else {
        name.to_owned()
    }
}

/// Exchange the password for a token of this computer.
async fn enter(gate: Gate, password: Secret, remember: bool) -> Result<Selection, Failure> {
    // The password only goes to the daemon that was checked.
    if observe_identity(&gate.address).await? != gate.identity {
        return Err(Failure::DaemonChanged);
    }
    let client = network::connect(&gate.address, "")?;
    let request = AccessLoginRequest {
        password: password.into_text(),
        client_name: this_computer(),
    };
    let answer = if gate.status.password_set {
        client.access_login(&request).await
    } else {
        client.access_setup(&request).await
    };
    let credential = answer.map_err(|error| {
        let reason = error.problem().and_then(|p| p.reason.as_deref());
        if matches!(reason, Some("access-setup-closed" | "access-no-password")) {
            Failure::Outdated(client_error_text(&error))
        } else {
            error.into()
        }
    })?;
    let connection = RemoteConnection {
        address: client.base_url().to_string(),
        token: credential.token,
    };
    // Confirm the new credential reaches the same instance.
    let signed_in = network::connect(&connection.address, &connection.token)?;
    let info = signed_in.system_info().await?;
    if Some(info.instance.id) != gate.identity.instance {
        let _ = signed_in.system_pairing_revoke().await;
        return Err(Failure::DaemonChanged);
    }
    let remember = if remember {
        let saved = connection.clone();
        Some(blocking(move || Profiles::user().remember(saved)).await)
    } else {
        None
    };
    Ok(Selection {
        connection,
        remember,
    })
}

/// Remote-connection window and its pending operation.
#[derive(Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent view flags")]
pub(super) struct Panel {
    open: bool,
    pending: bool,
    remember: bool,
    address: String,
    /// The answer of the address; it counts only while the address is unchanged.
    gate: Option<Gate>,
    sign_in: SignIn,
    new_password: NewPassword,
    saved: Option<Vec<String>>,
    /// The saved connection that is about to be forgotten.
    forget: Option<String>,
    discovered: Option<Vec<DiscoveredDaemon>>,
    access: Access,
    notice: Option<Notice>,
    /// The notice is new and still has to be scrolled into view.
    reveal_notice: bool,
}

impl Panel {
    pub(super) fn open(&mut self) {
        self.open = true;
    }

    /// Fill in the address of a daemon that asks for a sign-in.
    pub(super) fn set_address(&mut self, address: &str) {
        address.clone_into(&mut self.address);
    }

    /// Connections saved on this computer; `None` until loaded.
    pub(super) fn saved(&self) -> Option<&[String]> {
        self.saved.as_deref()
    }

    /// The request that loads the saved connections, once, while none is pending.
    pub(super) fn load_request(&mut self) -> Option<Request> {
        if self.saved.is_some() || self.pending {
            return None;
        }
        self.pending = true;
        Some(Request::Load)
    }

    fn tell(&mut self, notice: Notice) {
        self.notice = Some(notice);
        self.reveal_notice = true;
    }

    /// Forget everything typed and everything a daemon answered.
    fn reset(&mut self) {
        self.gate = None;
        self.sign_in = SignIn::default();
        self.new_password = NewPassword::default();
        self.access = Access::default();
        self.forget = None;
        self.notice = None;
    }

    pub(super) fn apply(&mut self, update: Update) -> Option<RemoteConnection> {
        self.pending = false;
        self.notice = None;
        match update {
            Update::Saved(result) => match result {
                Ok(addresses) => self.saved = Some(addresses),
                Err(error) => {
                    self.saved.get_or_insert_with(Vec::new);
                    self.tell(Notice::Failed(error));
                }
            },
            Update::Forgotten { saved, revoke } => {
                match saved {
                    Ok(addresses) => self.saved = Some(addresses),
                    Err(error) => self.tell(Notice::Failed(error)),
                }
                if let Err(error) = revoke {
                    self.tell(Notice::NotRevoked(error));
                }
            }
            Update::Discovered(result) => match result {
                Ok(daemons) => self.discovered = Some(daemons),
                Err(error) => self.tell(Notice::Failed(error)),
            },
            Update::Checked(result) => match result {
                Ok(gate) if self.open => {
                    self.sign_in = SignIn::focused();
                    self.new_password = NewPassword::focused();
                    self.gate = Some(gate);
                }
                Ok(_) => {}
                Err(error) => {
                    self.gate = None;
                    self.tell(Notice::Failed(error));
                }
            },
            Update::Access(result) => match result {
                Ok(tokens) if self.open => self.access.set(tokens),
                Ok(_) => {}
                Err(error) => self.tell(Notice::Failed(error)),
            },
            Update::PasswordSet(result) => match result {
                Ok(()) => self.access.password_saved(),
                Err(error) => self.tell(Notice::Failed(error)),
            },
            Update::Selected(result) => match result {
                Ok(selection) => {
                    self.reset();
                    match selection.remember {
                        Some(Ok(addresses)) => self.saved = Some(addresses),
                        Some(Err(error)) => self.tell(Notice::NotRemembered(error)),
                        None => {}
                    }
                    self.open = self.notice.is_some();
                    return Some(selection.connection);
                }
                Err(error) => {
                    if matches!(error, Failure::Outdated(_) | Failure::DaemonChanged) {
                        self.gate = None;
                    }
                    self.sign_in = SignIn::focused();
                    self.new_password = NewPassword::focused();
                    self.tell(Notice::Failed(error));
                }
            },
        }
        None
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        connected: bool,
    ) -> Vec<Request> {
        if !self.open {
            return Vec::new();
        }
        let mut requests = Vec::new();
        if self.saved.is_none() && !self.pending {
            self.pending = true;
            requests.push(Request::Load);
        }
        let dialog = Dialog::new(
            "remote-form",
            DialogSize::Medium,
            language.t("dialogs-remote-connection"),
        )
        .form(ctx, language.t("shell-close"), |ui| {
            ui.add_enabled_ui(!self.pending, |ui| {
                self.saved_connections(ui, &mut requests, language);
                self.discovery(ui, &mut requests, language);
                self.form(ui, &mut requests, language);
            });
            if self.pending {
                ui.spinner();
            }
            if let Some(notice) = &self.notice {
                let shown = ui.scope(|ui| {
                    status_text(ui, Severity::Danger, notice.text(language));
                });
                if std::mem::take(&mut self.reveal_notice) {
                    shown.response.scroll_to_me(None);
                }
            }
            if connected {
                ui.add_enabled_ui(!self.pending, |ui| {
                    self.access.show(ui, &mut requests, language);
                });
            }
        });
        if dialog.close_requested {
            self.open = false;
            self.reset();
        }
        self.pending |= !requests.is_empty();
        requests
    }

    fn saved_connections(
        &mut self,
        ui: &mut egui::Ui,
        requests: &mut Vec<Request>,
        language: Language,
    ) {
        if let Some(addresses) = &self.saved
            && !addresses.is_empty()
        {
            ui.label(RichText::new(language.t("dialogs-remote-saved")).strong());
            egui::ScrollArea::vertical()
                .id_salt("saved-connections")
                .max_height(90.0)
                .show(ui, |ui| {
                    for address in addresses {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(address);
                            if ui.button(language.t("dialogs-remote-connect")).clicked() {
                                requests.push(Request::Select(address.clone()));
                            }
                            if ui
                                .button(language.t("dialogs-remote-forget"))
                                .on_hover_text(language.t_attr("dialogs-remote-forget", "tooltip"))
                                .clicked()
                            {
                                self.forget = Some(address.clone());
                            }
                        });
                        if self.forget.as_ref() != Some(address) {
                            continue;
                        }
                        // The daemon revokes the access, so ask first.
                        ui.label(language.t("dialogs-remote-forget-ask"));
                        ui.horizontal_wrapped(|ui| {
                            let revoke =
                                ui.add(Button::danger(language.t("dialogs-remote-forget-confirm")));
                            revoke.scroll_to_me(None);
                            if revoke.clicked() {
                                requests.push(Request::Forget(address.clone()));
                                self.forget = None;
                            }
                            if ui
                                .button(language.t("dialogs-remote-forget-keep"))
                                .clicked()
                            {
                                self.forget = None;
                            }
                        });
                    }
                });
            ui.separator();
        }
    }

    fn discovery(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>, language: Language) {
        if ui.button(language.t("dialogs-remote-find")).clicked() {
            requests.push(Request::Scan);
        }
        let mut chosen = None;
        if let Some(daemons) = &self.discovered {
            if daemons.is_empty() {
                ui.label(language.t("dialogs-remote-none-found"));
            }
            egui::ScrollArea::vertical()
                .id_salt("discovered-daemons")
                .max_height(110.0)
                .show(ui, |ui| {
                    for daemon in daemons {
                        if ui
                            .button(format!("{}, {}", daemon.name, daemon.address))
                            .clicked()
                        {
                            chosen = Some(daemon.address.clone());
                        }
                    }
                });
        }
        if let Some(address) = chosen {
            self.address = address;
            self.check(requests);
        }
    }

    /// Ask the daemon at the address how to get in.
    fn check(&mut self, requests: &mut Vec<Request>) {
        let address = crate::launch::daemon_address(&self.address);
        self.address.clone_from(&address);
        self.gate = None;
        requests.push(Request::Check(address));
    }

    fn form(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>, language: Language) {
        let field = Field::new(language.t("dialogs-remote-address"))
            .width(FieldWidth::Wide)
            .hint(ADDRESS_EXAMPLE)
            .text(ui, &mut self.address);
        let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let gate = self
            .gate
            .clone()
            .filter(|gate| gate.address == self.address.trim());
        let Some(gate) = gate.filter(|gate| gate.status.password_set || gate.status.setup_open)
        else {
            self.next_step(ui, requests, language, enter);
            return;
        };
        if gate.address.starts_with("http://") {
            ui.label(RichText::new(language.t("platform-web-plain-http")).small());
        }
        if !gate.status.password_set {
            ui.label(language.t("dialogs-remote-first-password"));
        }
        ui.add(Check::new(
            &mut self.remember,
            language.t("dialogs-remote-remember"),
        ));
        let password = if gate.status.password_set {
            let button = language.t("dialogs-remote-sign-in");
            self.sign_in.show(ui, language, button)
        } else {
            let button = language.t("dialogs-remote-set-and-connect");
            self.new_password.show(ui, language, button)
        };
        if let Some(password) = password {
            requests.push(Request::Enter {
                gate,
                password,
                remember: self.remember,
            });
        }
    }

    /// The address is not checked yet, or the daemon there lets nobody in so far.
    fn next_step(
        &mut self,
        ui: &mut egui::Ui,
        requests: &mut Vec<Request>,
        language: Language,
        enter: bool,
    ) {
        let closed = self
            .gate
            .as_ref()
            .is_some_and(|gate| gate.address == self.address.trim());
        let button = if closed {
            status_text(
                ui,
                Severity::Warning,
                language.t("error-access-setup-closed"),
            );
            "dialogs-remote-check-again"
        } else {
            "dialogs-remote-next"
        };
        let ready = !self.address.trim().is_empty();
        let clicked = ui
            .add_enabled(ready, Button::primary(language.t(button)))
            .clicked();
        if !ready && !self.pending {
            status_text(
                ui,
                Severity::Info,
                language.t("dialogs-remote-address-missing"),
            );
        }
        if ready && (clicked || enter) {
            self.check(requests);
        }
    }
}

/// Every state of the sign-in form with a name, for tests and the screenshot walkthrough.
#[cfg(test)]
pub(super) fn examples() -> Vec<(&'static str, Panel)> {
    let gate = |password_set, setup_open| {
        let mut panel = Panel {
            open: true,
            saved: Some(vec!["http://raspberrypi.local:7420/".to_owned()]),
            address: "http://sternwarte-teleskop.local:7420".to_owned(),
            ..Panel::default()
        };
        panel.apply(Update::Checked(Ok(Gate {
            address: panel.address.clone(),
            identity: Identity {
                instance: Some(Uuid::from_u128(1)),
                fingerprint: None,
            },
            status: AccessStatusDto {
                password_set,
                setup_open,
            },
        })));
        panel
    };
    let mut wrong = gate(true, false);
    wrong.apply(Update::Selected(Err(Failure::Text(
        crate::i18n::reason_text("access-wrong-password"),
    ))));
    let mut first = gate(false, true);
    first.new_password.fill("sternklare Nacht", "sternklar");
    let mut change = Panel {
        open: true,
        saved: Some(Vec::new()),
        ..Panel::default()
    };
    change.access.password = Some(NewPassword::focused());
    vec![
        ("remote-change-password", change),
        ("remote-sign-in", gate(true, false)),
        ("remote-wrong-password", wrong),
        ("remote-first-password", first),
        ("remote-setup-closed", gate(false, false)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use ferrosky_testkit::daemon;

    fn dialog() -> Harness<'static, (Panel, Vec<Request>)> {
        let panel = Panel {
            open: true,
            saved: Some(Vec::new()),
            ..Panel::default()
        };
        let mut initialize = true;
        let mut h = Harness::builder().build_ctx_state(
            move |ctx, (panel, requests)| {
                if std::mem::take(&mut initialize) {
                    crate::theme::Theme::Night.apply(ctx);
                    ctx.request_repaint();
                } else {
                    requests.extend(panel.show(ctx, Language::German, true));
                }
            },
            (panel, Vec::new()),
        );
        h.set_size(egui::vec2(1280., 900.));
        h.run_steps(12);
        h
    }

    /// Run the newest request of the dialog and give it the answer.
    async fn answer(
        h: &mut Harness<'static, (Panel, Vec<Request>)>,
        admin: Option<&Client>,
    ) -> Option<RemoteConnection> {
        let request = h.state_mut().1.pop().unwrap();
        let update = request.execute(admin).await;
        let connection = h.state_mut().0.apply(update);
        h.run_steps(6);
        connection
    }

    fn click(h: &mut Harness<'static, (Panel, Vec<Request>)>, label: &str) {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(4);
        h.get_by_label(label).click();
        h.run_steps(6);
    }

    #[test]
    fn the_client_name_is_the_computer_cut_to_the_limit() {
        assert_eq!(client_name(Some("astro-pc".into())), "astro-pc");
        // 13 umlauts are 26 bytes: the cut never splits a letter.
        assert_eq!(client_name(Some("ü".repeat(13))), "ü".repeat(12));
        for nameless in [None, Some(String::new()), Some(" \n".into())] {
            assert_eq!(client_name(nameless), "Ferrosky GUI");
        }
    }

    fn signing_in() -> Panel {
        let mut all = examples().into_iter();
        all.find(|(name, _)| *name == "remote-sign-in").unwrap().1
    }

    #[test]
    fn the_answer_of_the_address_decides_what_is_asked() {
        for (name, panel) in examples().into_iter().skip(1) {
            let mut h = dialog();
            h.state_mut().0 = panel;
            h.run_steps(12);
            let shown = |label: &str| h.query_by_label(label).is_some();
            assert_eq!(
                (
                    shown("Anmelden"),
                    shown("Passwort festlegen und verbinden"),
                    shown("Erneut prüfen")
                ),
                match name {
                    "remote-first-password" => (false, true, false),
                    "remote-setup-closed" => (false, false, true),
                    _ => (true, false, false),
                },
                "{name}"
            );
        }
        // Another address has not answered yet.
        let mut h = dialog();
        h.state_mut().0 = signing_in();
        h.state_mut().0.address = "rig.local:7420".into();
        h.run_steps(12);
        assert!(h.query_by_label("Anmelden").is_none());
        click(&mut h, "Weiter");
        assert!(matches!(
            h.state().1.last(),
            Some(Request::Check(address)) if address == "http://rig.local:7420"
        ));
    }

    #[test]
    fn a_new_form_scrolls_into_view_in_the_smallest_window() {
        let mut h = dialog();
        h.set_size(egui::vec2(810., 550.));
        let mut panel = signing_in();
        let gate = panel.gate.take().unwrap();
        h.state_mut().0 = panel;
        h.run_steps(12);
        h.state_mut().0.apply(Update::Checked(Ok(gate)));
        h.run_steps(40);
        let close = h.get_by_label("Schließen").rect();
        for label in ["Passwort", "Anmelden"] {
            let nodes = h.query_all_by_label(label);
            let lowest = nodes.map(|node| node.rect().bottom()).fold(0., f32::max);
            assert!(lowest > 0. && lowest <= close.top(), "{label}: {lowest}");
        }
    }

    #[test]
    fn forgetting_a_connection_asks_first() {
        let mut h = dialog();
        h.state_mut().0.saved = Some(vec!["http://rig.local:7420/".to_owned()]);
        h.run_steps(12);
        click(&mut h, "Entfernen");
        click(&mut h, "Verbindung behalten");
        assert!(h.state().1.is_empty() && h.state().0.forget.is_none());
        click(&mut h, "Entfernen");
        click(&mut h, "Entfernen und widerrufen");
        assert!(matches!(&h.state().1[..], [Request::Forget(_)]));
    }

    #[test]
    fn enter_signs_in_and_escape_clears_the_password() {
        let mut h = dialog();
        h.state_mut().0 = signing_in();
        h.run_steps(12);
        assert!(
            h.get_by_label("Anmelden").accesskit_node().is_disabled(),
            "nothing typed yet"
        );
        // The password field has the focus already.
        h.event(egui::Event::Text("sternklar".into()));
        h.run_steps(3);
        assert!(!h.state().0.sign_in.is_empty());
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(matches!(
            &h.state().1[..],
            [Request::Enter { password, remember: false, .. }] if password.text() == "sternklar"
        ));
        assert!(h.state().0.sign_in.is_empty());
        let mut h = dialog();
        h.state_mut().0 = signing_in();
        h.state_mut().0.sign_in.fill("sternklar");
        h.run_steps(12);
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        let panel = &h.state().0;
        assert!(!panel.open && panel.sign_in.is_empty() && panel.gate.is_none());
        assert!(h.state().1.is_empty());
    }

    #[tokio::test]
    async fn the_first_computer_sets_the_password_and_the_next_one_signs_in() {
        let root = tempfile::tempdir().unwrap();
        let options = daemon::SpawnOptions {
            port: Some(0),
            deployment: Some(format!(
                "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={}\n",
                serde_json::json!(root.path().join("claims"))
            )),
            ..Default::default()
        };
        let server = daemon::spawn(
            daemon::binary().await.unwrap(),
            root.path(),
            "remoteui",
            options,
        )
        .await
        .unwrap();
        let address = server.base_url().to_string();
        let admin = network::connect(&address, &server.admin_token).unwrap();
        let instance = admin.system_info().await.unwrap().instance.id;

        // Nobody has set a password: this computer chooses it.
        let mut h = dialog();
        h.state_mut().0.address.clone_from(&address);
        h.run_steps(6);
        click(&mut h, "Weiter");
        answer(&mut h, None).await;
        h.state_mut().0.new_password.fill("sternklar", "sternklar");
        h.run_steps(6);
        click(&mut h, "Passwort festlegen und verbinden");
        let first = answer(&mut h, None).await.unwrap();
        assert!(!h.state().0.open && h.state().0.new_password.is_empty());
        let client = network::connect(&first.address, &first.token).unwrap();
        assert_eq!(client.system_info().await.unwrap().instance.id, instance);

        // The next one needs it, and may try again after a typo.
        let mut h = dialog();
        h.state_mut().0.address.clone_from(&address);
        h.run_steps(6);
        click(&mut h, "Weiter");
        answer(&mut h, None).await;
        h.state_mut().0.sign_in.fill("bedeckt");
        h.run_steps(6);
        click(&mut h, "Anmelden");
        assert!(answer(&mut h, None).await.is_none());
        assert!(h.state().0.notice.is_some() && h.state().0.sign_in.is_empty());
        h.state_mut().0.sign_in.fill("sternklar");
        h.run_steps(6);
        click(&mut h, "Anmelden");
        let second = answer(&mut h, None).await.unwrap();
        let second = network::connect(&second.address, &second.token).unwrap();
        assert_eq!(second.system_info().await.unwrap().instance.id, instance);
        second.system_pairing_revoke().await.unwrap();

        // The administrator changes the password.
        h.state_mut().0.open = true;
        h.run_steps(12);
        click(&mut h, "Zugriffspasswort festlegen oder ändern");
        let form = h.state_mut().0.access.password.as_mut().unwrap();
        form.fill("mondfinster", "mondfinster");
        h.run_steps(6);
        click(&mut h, "Passwort festlegen");
        answer(&mut h, Some(&admin)).await;
        assert!(
            h.query_by_label_contains("Das neue Passwort gilt")
                .is_some()
        );
        let login = AccessLoginRequest {
            password: "mondfinster".into(),
            client_name: "Tablet".into(),
        };
        let anyone = network::connect(&address, "").unwrap();
        anyone.access_login(&login).await.unwrap();

        // The administrator sees the first computer and revokes it after a confirmation.
        click(&mut h, "Zugänge zu diesem Ferrosky anzeigen");
        answer(&mut h, Some(&admin)).await;
        let computer = client_name(sysinfo::System::host_name().ok());
        assert!(h.query_by_label_contains("pair-").is_none());
        click(&mut h, &format!("{computer} widerrufen"));
        // The question scrolls into view.
        h.run_steps(12);
        let name = h.state().0.access.confirm.clone().unwrap();
        assert!(name.starts_with("pair-") && name.ends_with(&computer));
        assert!(h.state().1.is_empty(), "nothing is revoked without asking");
        h.get_by_label("Zugang widerrufen").click();
        h.run_steps(3);
        answer(&mut h, Some(&admin)).await;
        let left = h.state().0.access.tokens.as_ref().unwrap();
        assert!(left.iter().all(|token| token.name != name));
        assert!(client.system_info().await.is_err());
        server.shutdown().await.unwrap();
    }
}
