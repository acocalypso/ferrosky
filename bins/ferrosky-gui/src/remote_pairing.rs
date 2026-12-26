// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discover a remote daemon, pair it, and optionally remember the connection.

mod access;
mod profiles;

use crate::i18n::tr;
use crate::theme::components::{Button, Dialog, DialogSize, Field, FieldWidth};
use crate::theme::components::{Severity, status_text};
use crate::ui_preferences::Language;
use std::io;
use std::time::Duration;

use eframe::egui::{self, RichText};
use ferrosky_app::discovery::{DiscoveredDaemon, browse_daemons};
use ferrosky_client::Client;
use ferrosky_proto::pairing::PairingInput;
use ferrosky_proto::{HealthDto, PairingCodeDto, PairingRedeemRequest, TokenDto, Uuid};

use crate::network;
use access::Access;
use profiles::Profiles;

/// Example daemon address shown in empty address fields.
pub(super) const ADDRESS_EXAMPLE: &str = "http://rig.local:7420";

/// A paired connection to activate in the main window.
#[derive(Clone)]
pub(super) struct RemoteConnection {
    /// Validated daemon root URL.
    pub(super) address: String,
    /// Bearer credential for this connection.
    pub(super) token: String,
}

/// Operations performed outside the UI thread.
pub(super) enum Request {
    Load,
    Scan,
    Issue,
    Redeem {
        address: String,
        code: String,
        client_name: String,
        remember: bool,
    },
    Select(String),
    Forget(String),
    Access,
    Revoke(String),
}

/// A failure of a pairing operation, put into words when it is drawn.
#[derive(Clone, Debug)]
pub(super) enum Failure {
    /// Text that is already readable (daemon answers, system errors).
    Text(String),
    /// Creating a code needs an administrator connection.
    NotAdmin,
    /// The address did not answer.
    Unreachable(String),
    /// The address answered, but not like a Ferrosky daemon.
    NotFerrosky,
    /// The input is neither a pairing code nor a pairing link.
    BadCode,
    /// The code belongs to another daemon or certificate.
    NotPaired(String),
    /// The daemon behind the address changed while pairing.
    DaemonChanged,
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl Failure {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::NotAdmin => language.t("dialogs-pairing-not-admin").to_owned(),
            Self::Unreachable(error) => {
                tr!(
                    language,
                    "dialogs-pairing-unreachable",
                    error = error.as_str()
                )
            }
            Self::NotFerrosky => language.t("dialogs-pairing-not-ferrosky").to_owned(),
            Self::BadCode => language.t("dialogs-pairing-bad-code").to_owned(),
            Self::NotPaired(error) => {
                tr!(
                    language,
                    "dialogs-pairing-not-paired",
                    error = error.as_str()
                )
            }
            Self::DaemonChanged => language.t("dialogs-pairing-daemon-changed").to_owned(),
        }
    }
}

/// A message below the pairing form.
#[derive(Clone, Debug)]
enum Notice {
    Failed(Failure),
    /// The local copy is gone, but the daemon kept the token.
    NotRevoked(Failure),
    /// Paired, but the connection could not be saved.
    NotRemembered(Failure),
}

impl Notice {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Failed(failure) => failure.text(language),
            Self::NotRevoked(failure) => tr!(
                language,
                "dialogs-pairing-not-revoked",
                error = failure.text(language)
            ),
            Self::NotRemembered(failure) => tr!(
                language,
                "dialogs-pairing-not-remembered",
                error = failure.text(language)
            ),
        }
    }
}

/// Result of redeeming a code or selecting a saved connection.
pub(super) struct Selection {
    connection: RemoteConnection,
    remember: Option<Result<Vec<String>, Failure>>,
}

/// Worker response consumed by the pairing panel.
pub(super) enum Update {
    Saved(Result<Vec<String>, Failure>),
    Forgotten {
        saved: Result<Vec<String>, Failure>,
        revoke: Result<(), Failure>,
    },
    Discovered(Result<Vec<DiscoveredDaemon>, Failure>),
    Issued(Result<(String, PairingCodeDto), Failure>),
    Access(Result<Vec<TokenDto>, Failure>),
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
            Self::Issue => Update::Issued(issue(admin).await),
            Self::Redeem {
                address,
                code,
                client_name,
                remember,
            } => Update::Selected(redeem(&address, code, client_name, remember).await),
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
        }
    }
}

/// The saved pairing for `address`, if this computer remembers one.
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

async fn issue(admin: Option<&Client>) -> Result<(String, PairingCodeDto), Failure> {
    let client = admin.ok_or(Failure::NotAdmin)?;
    let code = client
        .system_pairing_code()
        .await
        .map_err(|error| crate::coach::friendly_error(&error))?;
    Ok((client.base_url().to_string(), code))
}

/// Revoke the saved token on the daemon, then remove the local copy either way.
async fn forget(address: String) -> Update {
    let saved = address.clone();
    let revoke = match blocking(move || Profiles::user().select(saved)).await {
        Ok(connection) => match network::connect(&connection.address, &connection.token) {
            Ok(client) => match client.system_pairing_revoke().await {
                Ok(()) => Ok(()),
                // The token was already revoked or expired on the daemon.
                Err(ferrosky_client::ClientError::Problem(problem)) if problem.status == 401 => {
                    Ok(())
                }
                Err(error) => Err(Failure::Text(crate::coach::friendly_error(&error))),
            },
            Err(error) => Err(Failure::Text(error)),
        },
        Err(error) => Err(error),
    };
    let saved = blocking(move || Profiles::user().forget(&address)).await;
    Update::Forgotten { saved, revoke }
}

/// The daemon's reported instance id and the TLS certificate fingerprint this client sees,
/// read without credentials before a pairing code is sent.
async fn observe_identity(address: &str) -> Result<(Option<Uuid>, Option<String>), Failure> {
    let url = reqwest::Url::parse(address.trim()).map_err(|error| error.to_string())?;
    let mut transport = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(6))
        .tls_info(true);
    if url
        .host_str()
        .is_some_and(|host| host == "localhost" || host == "127.0.0.1" || host == "[::1]")
    {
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
    Ok((health.instance_id, fingerprint))
}

async fn redeem(
    address: &str,
    code: String,
    client_name: String,
    remember: bool,
) -> Result<Selection, Failure> {
    let input = PairingInput::parse(&code).ok_or(Failure::BadCode)?;
    // Check that this address is the daemon that issued the code before disclosing it.
    let (instance_id, fingerprint) = observe_identity(address).await?;
    input
        .verify(instance_id, fingerprint.as_deref())
        .map_err(|error| Failure::NotPaired(error.to_string()))?;
    let client = network::connect(address, "")?;
    let credential = client
        .system_pairing_redeem(&PairingRedeemRequest {
            code: input.code,
            client_name,
        })
        .await
        .map_err(|error| crate::coach::friendly_error(&error))?;
    let connection = RemoteConnection {
        address: client.base_url().to_string(),
        token: credential.token,
    };
    // Confirm the new credential reaches the same instance.
    let paired = network::connect(&connection.address, &connection.token)?;
    let info = paired
        .system_info()
        .await
        .map_err(|error| crate::coach::friendly_error(&error))?;
    if Some(info.instance.id) != instance_id {
        let _ = paired.system_pairing_revoke().await;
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
pub(super) struct Panel {
    open: bool,
    pending: bool,
    remember: bool,
    address: String,
    code: String,
    client_name: String,
    saved: Option<Vec<String>>,
    discovered: Option<Vec<DiscoveredDaemon>>,
    issued: Option<(String, PairingCodeDto)>,
    access: Access,
    notice: Option<Notice>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            open: false,
            pending: false,
            remember: false,
            address: String::new(),
            code: String::new(),
            client_name: "Ferrosky GUI".to_owned(),
            saved: None,
            discovered: None,
            issued: None,
            access: Access::default(),
            notice: None,
        }
    }
}

impl Panel {
    pub(super) fn open(&mut self) {
        self.open = true;
    }

    /// Paired connections saved on this computer; `None` until loaded.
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

    pub(super) fn apply(&mut self, update: Update) -> Option<RemoteConnection> {
        self.pending = false;
        self.notice = None;
        match update {
            Update::Saved(result) => match result {
                Ok(addresses) => self.saved = Some(addresses),
                Err(error) => {
                    self.saved.get_or_insert_with(Vec::new);
                    self.notice = Some(Notice::Failed(error));
                }
            },
            Update::Forgotten { saved, revoke } => {
                match saved {
                    Ok(addresses) => self.saved = Some(addresses),
                    Err(error) => self.notice = Some(Notice::Failed(error)),
                }
                if let Err(error) = revoke {
                    self.notice = Some(Notice::NotRevoked(error));
                }
            }
            Update::Discovered(result) => match result {
                Ok(daemons) => self.discovered = Some(daemons),
                Err(error) => self.notice = Some(Notice::Failed(error)),
            },
            Update::Issued(result) => match result {
                Ok(code) if self.open => self.issued = Some(code),
                Ok(_) => self.issued = None,
                Err(error) => self.notice = Some(Notice::Failed(error)),
            },
            Update::Access(result) => match result {
                Ok(tokens) if self.open => self.access.set(tokens),
                Ok(_) => {}
                Err(error) => self.notice = Some(Notice::Failed(error)),
            },
            Update::Selected(result) => match result {
                Ok(selection) => {
                    self.code.clear();
                    self.issued = None;
                    self.access = Access::default();
                    match selection.remember {
                        Some(Ok(addresses)) => self.saved = Some(addresses),
                        Some(Err(error)) => {
                            self.notice = Some(Notice::NotRemembered(error));
                        }
                        None => {}
                    }
                    self.open = self.notice.is_some();
                    return Some(selection.connection);
                }
                Err(error) => self.notice = Some(Notice::Failed(error)),
            },
        }
        None
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        can_issue: bool,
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
            "pair-form",
            DialogSize::Medium,
            language.t("dialogs-remote-connection"),
        )
        .form(ctx, language.t("shell-close"), |ui| {
            ui.add_enabled_ui(!self.pending, |ui| {
                self.saved_connections(ui, &mut requests, language);
                self.discovery(ui, &mut requests, language);
                self.form(ui, &mut requests, language);
                if can_issue {
                    self.host_code(ui, &mut requests, language);
                    self.access.show(ui, &mut requests, language);
                }
            });
            if self.pending {
                ui.spinner();
            }
            if let Some(notice) = &self.notice {
                status_text(ui, Severity::Danger, notice.text(language));
            }
        });
        if dialog.close_requested {
            self.open = false;
            self.issued = None;
            self.access = Access::default();
            self.code.clear();
            self.notice = None;
        }
        self.pending |= !requests.is_empty();
        requests
    }

    fn saved_connections(
        &self,
        ui: &mut egui::Ui,
        requests: &mut Vec<Request>,
        language: Language,
    ) {
        if let Some(addresses) = &self.saved
            && !addresses.is_empty()
        {
            ui.label(RichText::new(language.t("dialogs-pairing-saved")).strong());
            egui::ScrollArea::vertical()
                .id_salt("saved-pairings")
                .max_height(90.0)
                .show(ui, |ui| {
                    for address in addresses {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(address);
                            if ui.button(language.t("dialogs-pairing-connect")).clicked() {
                                requests.push(Request::Select(address.clone()));
                            }
                            if ui
                                .button(language.t("dialogs-pairing-forget"))
                                .on_hover_text(language.t_attr("dialogs-pairing-forget", "tooltip"))
                                .clicked()
                            {
                                requests.push(Request::Forget(address.clone()));
                            }
                        });
                    }
                });
            ui.separator();
        }
    }

    fn discovery(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>, language: Language) {
        if ui.button(language.t("dialogs-pairing-find")).clicked() {
            requests.push(Request::Scan);
        }
        if let Some(daemons) = &self.discovered {
            if daemons.is_empty() {
                ui.label(language.t("dialogs-pairing-none-found"));
            }
            egui::ScrollArea::vertical()
                .id_salt("discovered-pairings")
                .max_height(110.0)
                .show(ui, |ui| {
                    for daemon in daemons {
                        if ui
                            .button(format!("{}, {}", daemon.name, daemon.address))
                            .clicked()
                        {
                            self.address.clone_from(&daemon.address);
                            self.code.clear();
                            self.issued = None;
                        }
                    }
                });
        }
    }

    fn form(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>, language: Language) {
        Field::new(language.t("dialogs-pairing-address"))
            .width(FieldWidth::Wide)
            .hint(ADDRESS_EXAMPLE)
            .text(ui, &mut self.address);
        Field::new(language.t("dialogs-pairing-code"))
            .width(FieldWidth::Wide)
            .text_options(ui, &mut self.code, 160, true);
        let valid_name = (1..=25).contains(&self.client_name.trim().len())
            && !self.client_name.trim().chars().any(char::is_control);
        Field::new(language.t("dialogs-pairing-client-name"))
            .error((!valid_name).then_some(language.t("dialogs-pairing-client-name-invalid")))
            .width(FieldWidth::Wide)
            .text_options(ui, &mut self.client_name, 25, false);
        ui.checkbox(&mut self.remember, language.t("dialogs-pairing-remember"));
        if self.address.trim_start().starts_with("http://") {
            ui.label(RichText::new(language.t("dialogs-pairing-http-warning")).small());
        }
        let can_pair =
            !self.address.trim().is_empty() && !self.code.trim().is_empty() && valid_name;
        if ui
            .add_enabled(
                can_pair,
                Button::primary(language.t("dialogs-pairing-pair")),
            )
            .clicked()
        {
            requests.push(Request::Redeem {
                address: self.address.trim().to_owned(),
                code: self.code.trim().to_owned(),
                client_name: self.client_name.trim().to_owned(),
                remember: self.remember,
            });
        }
    }

    fn host_code(&self, ui: &mut egui::Ui, requests: &mut Vec<Request>, language: Language) {
        ui.separator();
        if ui
            .button(language.t("dialogs-pairing-create-code"))
            .clicked()
        {
            requests.push(Request::Issue);
        }
        if let Some((address, code)) = &self.issued {
            let remaining = code.expires_at.0.duration_since(jiff::Timestamp::now());
            // Fails when the time is over.
            if let Ok(remaining) = Duration::try_from(remaining) {
                ui.ctx().request_repaint_after(remaining);
                ui.label(address);
                ui.label(RichText::new(&code.code).monospace().strong());
                ui.label(tr!(
                    language,
                    "dialogs-pairing-expires",
                    time = code.expires_at.0.to_string()
                ));
                ui.horizontal(|ui| {
                    ui.label(language.t("dialogs-pairing-link"));
                    if ui.button(language.t("dialogs-pairing-copy")).clicked() {
                        ui.ctx().copy_text(code.link.clone());
                    }
                });
                if code.tls_fingerprint.is_none() {
                    ui.label(RichText::new(language.t("dialogs-pairing-no-tls")).small());
                }
            } else {
                ui.label(language.t("dialogs-pairing-expired"));
            }
        }
    }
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

    #[test]
    fn client_name_limit_counts_utf8_bytes_and_escape_clears_the_code() {
        let mut h = dialog();
        let panel = &mut h.state_mut().0;
        panel.address = "http://127.0.0.1:7420".into();
        panel.code = "123456".into();
        panel.client_name = "ü".repeat(13);
        h.run_steps(4);
        assert!(
            h.get_by_label("Koppeln und verbinden")
                .accesskit_node()
                .is_disabled()
        );
        h.state_mut().0.client_name.pop();
        h.run_steps(4);
        assert!(
            !h.get_by_label("Koppeln und verbinden")
                .accesskit_node()
                .is_disabled()
        );
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(!h.state().0.open && h.state().0.code.is_empty());
        assert!(h.state().1.is_empty());
    }

    #[tokio::test]
    async fn pair_without_saving_against_an_isolated_daemon() {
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
            "pairui",
            options,
        )
        .await
        .unwrap();
        let address = server.base_url().to_string();
        let admin = network::connect(&address, &server.admin_token).unwrap();
        let mut h = dialog();
        h.get_by_label("Code für das verbundene Ferrosky erstellen")
            .click();
        h.run_steps(3);
        let issue = h.state_mut().1.pop().unwrap();
        assert!(matches!(issue, Request::Issue));
        let update = issue.execute(Some(&admin)).await;
        let panel = &mut h.state_mut().0;
        panel.apply(update);
        panel.address = address;
        panel
            .code
            .clone_from(&panel.issued.as_ref().unwrap().1.link);
        h.run_steps(12);
        h.get_by_label("Koppeln und verbinden").click();
        h.run_steps(3);
        let redeem = h.state_mut().1.pop().unwrap();
        assert!(matches!(
            redeem,
            Request::Redeem {
                remember: false,
                ..
            }
        ));
        let update = redeem.execute(None).await;
        let panel = &mut h.state_mut().0;
        let connection = panel.apply(update).unwrap();
        assert!(!panel.open && panel.issued.is_none() && panel.code.is_empty());
        let client = network::connect(&connection.address, &connection.token).unwrap();
        assert_eq!(
            client.system_info().await.unwrap().instance.id,
            admin.system_info().await.unwrap().instance.id
        );

        // The administrator sees the paired client and revokes it after a confirmation.
        h.state_mut().0.open = true;
        h.run_steps(12);
        h.get_by_label("Zugänge zu diesem Ferrosky anzeigen")
            .click();
        h.run_steps(3);
        let list = h.state_mut().1.pop().unwrap();
        let update = list.execute(Some(&admin)).await;
        h.state_mut().0.apply(update);
        h.run_steps(4);
        let name = h.state().0.access.tokens.as_ref().unwrap();
        let name = name.iter().find(|t| t.name.starts_with("pair-")).unwrap();
        let name = name.name.clone();
        let revoke = format!("{name} widerrufen");
        h.get_by_label(&revoke).scroll_to_me();
        h.run_steps(4);
        h.get_by_label(&revoke).click();
        // The question scrolls into view.
        h.run_steps(12);
        assert_eq!(h.state().0.access.confirm.as_deref(), Some(name.as_str()));
        assert!(h.state().1.is_empty(), "nothing is revoked without asking");
        h.get_by_label("Zugang widerrufen").click();
        h.run_steps(3);
        let update = h.state_mut().1.pop().unwrap().execute(Some(&admin)).await;
        h.state_mut().0.apply(update);
        let left = h.state().0.access.tokens.as_ref().unwrap();
        assert!(left.iter().all(|token| !token.name.starts_with("pair-")));
        assert!(client.system_info().await.is_err());
        server.shutdown().await.unwrap();
    }
}
