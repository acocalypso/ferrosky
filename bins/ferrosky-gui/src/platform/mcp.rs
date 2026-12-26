// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > MCP: let AI programs connect, choose what one on this computer may do and which
//! tools it gets, and hand over the address and the command that sets a program up.

use super::web::Failure;
use super::{busy, card_gap, muted};
use crate::i18n::tr;
use crate::theme::components::{
    Banner, Button, Card, Check, Field, FieldWidth, Severity, status_text,
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_proto::{McpServerDto, McpServerRequest, McpToolset, Scope};
use std::time::{Duration, Instant};

/// How often the open page reads the switch again; another app may change it.
const REFRESH: Duration = Duration::from_secs(30);
/// Product names of the supported clients, the same in every language.
const CLAUDE: &str = "Claude Desktop";
const CLAUDE_CODE: &str = "Claude Code";
const VSCODE: &str = "VS Code";

/// A request to run against the daemon.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Read the switch.
    Load,
    /// Change the switch.
    Set(McpServerRequest),
}

/// The answer of the daemon: the switch after an [`Action`].
pub(crate) enum Update {
    Loaded(Result<McpServerDto, Failure>),
    Set(Result<McpServerDto, Failure>),
}

impl Action {
    /// Run the request.
    pub(crate) async fn execute(self, client: ferrosky_client::Client) -> Update {
        match self {
            Self::Load => Update::Loaded(client.mcp_server().await.map_err(Into::into)),
            Self::Set(request) => {
                Update::Set(client.set_mcp_server(&request).await.map_err(Into::into))
            }
        }
    }
}

/// A client `ferrosky mcp config` can write a configuration for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Client {
    #[default]
    Claude,
    ClaudeCode,
    Vscode,
    Generic,
}

impl Client {
    fn api(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::ClaudeCode => "claude-code",
            Self::Vscode => "vscode",
            Self::Generic => "generic",
        }
    }
}

/// The daemon address without a slash at the end.
fn base(address: &str) -> &str {
    address.trim().trim_end_matches('/')
}

/// The endpoint of the daemon at `address`.
fn endpoint(address: &str) -> String {
    format!("{}/mcp", base(address))
}

/// The command that prints the configuration of `client` for the daemon.
fn config_command(address: &str, client: Client) -> String {
    format!(
        "ferrosky mcp config --client {} --url {}",
        client.api(),
        base(address)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Copied {
    Address,
    Command,
}

/// State of the page.
#[derive(Default)]
pub(crate) struct Panel {
    state: Option<Result<McpServerDto, Failure>>,
    loading: bool,
    next_load: Option<Instant>,
    /// A change is under way.
    working: bool,
    /// Why the last change failed.
    error: Option<String>,
    client: Client,
    copied: Option<Copied>,
}

impl Panel {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Take an answer.
    pub(crate) fn apply(&mut self, update: Update) {
        match update {
            Update::Loaded(result) => {
                self.loading = false;
                self.next_load = Some(Instant::now() + REFRESH);
                // A change under way answers with newer facts than this reading.
                if !self.working {
                    self.state = Some(result);
                }
            }
            Update::Set(result) => {
                self.working = false;
                match result {
                    Err(Failure::Text(error)) => self.error = Some(error),
                    result => self.state = Some(result),
                }
            }
        }
    }

    /// Draw the page. `connected` is false without a usable connection; `address` is the one the
    /// app uses itself.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        connected: bool,
        address: &str,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        if !connected {
            muted(ui, language.t("platform-connect-first"));
            return actions;
        }
        let due = self.next_load.is_none_or(|at| Instant::now() >= at);
        if due && !self.loading && !self.working {
            self.loading = true;
            actions.push(Action::Load);
        }
        ui.ctx().request_repaint_after(REFRESH);
        let state = match &self.state {
            None => {
                Card::new().loading(true).fill_width().show(ui, |ui| {
                    busy(ui, language.t("platform-loading"));
                });
                return actions;
            }
            Some(Err(failure)) => {
                let text = match failure {
                    Failure::Unsupported => language.t("platform-mcp-unsupported"),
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
                return actions;
            }
            Some(Ok(state)) => state.clone(),
        };
        self.switch_card(ui, language, &state, &mut actions);
        if state.enabled {
            card_gap(ui);
            self.rights_card(ui, language, &state, &mut actions);
            card_gap(ui);
            self.connect_card(ui, language, address);
        }
        actions
    }

    fn switch_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        state: &McpServerDto,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-mcp-title"))
            .fill_width()
            .show(ui, |ui| {
                muted(ui, language.t("platform-mcp-intro"));
                if !state.available {
                    status_text(
                        ui,
                        Severity::Warning,
                        language.t("platform-mcp-not-installed"),
                    );
                    return;
                }
                let button = if state.enabled {
                    status_text(ui, Severity::Success, language.t("platform-mcp-enabled"));
                    Button::secondary(language.t("platform-mcp-turn-off"))
                } else {
                    status_text(ui, Severity::Info, language.t("platform-mcp-disabled"));
                    Button::primary(language.t("platform-mcp-turn-on"))
                };
                if ui.add_enabled(!self.working, button).clicked() {
                    self.set(
                        McpServerRequest {
                            enabled: Some(!state.enabled),
                            ..McpServerRequest::default()
                        },
                        actions,
                    );
                }
                if let Some(error) = &self.error {
                    status_text(ui, Severity::Danger, error.as_str());
                }
            });
    }

    fn rights_card(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        state: &McpServerDto,
        actions: &mut Vec<Action>,
    ) {
        Card::new()
            .title(language.t("platform-mcp-rights"))
            .fill_width()
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.working, |ui| {
                    let mut scope = state.tokenless_scope;
                    let mut options = vec![
                        (Scope::Read, language.t("platform-mcp-scope-read")),
                        (Scope::Control, language.t("platform-mcp-scope-control")),
                    ];
                    // Only a configuration file gives this right; show it when it is set.
                    if scope == Scope::Admin {
                        options.push((Scope::Admin, language.t("platform-mcp-scope-admin")));
                    }
                    Field::new(language.t("platform-mcp-scope"))
                        .width(FieldWidth::Wide)
                        .help(language.t("platform-mcp-scope-help"))
                        .choice(ui, &mut scope, &options);
                    if scope != state.tokenless_scope {
                        let request = McpServerRequest {
                            tokenless_scope: Some(scope),
                            ..McpServerRequest::default()
                        };
                        self.set(request, actions);
                    }
                    if scope != Scope::Read {
                        status_text(
                            ui,
                            Severity::Warning,
                            language.t("platform-mcp-scope-warning"),
                        );
                    }
                    for (toolset, label, hint) in [
                        (
                            McpToolset::Sequencer,
                            "platform-mcp-tools-sequencer",
                            "platform-mcp-tools-sequencer-hint",
                        ),
                        (
                            McpToolset::Operations,
                            "platform-mcp-tools-operations",
                            "platform-mcp-tools-operations-hint",
                        ),
                    ] {
                        let mut on = state.toolsets.contains(&toolset);
                        if ui.add(Check::new(&mut on, language.t(label))).changed() {
                            let mut toolsets = state.toolsets.clone();
                            toolsets.retain(|t| *t != toolset);
                            if on {
                                toolsets.push(toolset);
                            }
                            let request = McpServerRequest {
                                toolsets: Some(toolsets),
                                ..McpServerRequest::default()
                            };
                            self.set(request, actions);
                        }
                        muted(ui, language.t(hint));
                    }
                });
            });
    }

    fn connect_card(&mut self, ui: &mut egui::Ui, language: Language, address: &str) {
        Card::new()
            .title(language.t("platform-mcp-connect"))
            .fill_width()
            .show(ui, |ui| {
                let options = [
                    (Client::Claude, CLAUDE),
                    (Client::ClaudeCode, CLAUDE_CODE),
                    (Client::Vscode, VSCODE),
                    (Client::Generic, language.t("platform-mcp-generic")),
                ];
                Field::new(language.t("platform-mcp-client")).choice(
                    ui,
                    &mut self.client,
                    &options,
                );
                muted(ui, language.t("platform-mcp-command-hint"));
                let command = config_command(address, self.client);
                ui.add(egui::Label::new(RichText::new(&command).monospace()).wrap());
                let name = options
                    .iter()
                    .find(|(client, _)| *client == self.client)
                    .map_or("", |(_, name)| *name);
                self.copy(
                    ui,
                    language,
                    &tr!(language, "platform-mcp-copy-command", client = name),
                    Copied::Command,
                    command,
                );
                ui.label(language.t("platform-mcp-address"));
                let url = endpoint(address);
                ui.add(egui::Label::new(RichText::new(&url).monospace()).wrap());
                self.copy(
                    ui,
                    language,
                    language.t("platform-mcp-copy-address"),
                    Copied::Address,
                    url,
                );
                muted(ui, language.t("platform-mcp-token-hint"));
            });
    }

    fn copy(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        label: &str,
        what: Copied,
        text: String,
    ) {
        ui.horizontal_wrapped(|ui| {
            if ui.add(Button::secondary(label)).clicked() {
                ui.ctx().copy_text(text);
                self.copied = Some(what);
            }
            if self.copied == Some(what) {
                status_text(ui, Severity::Success, language.t("platform-copied"));
            }
        });
    }

    fn set(&mut self, request: McpServerRequest, actions: &mut Vec<Action>) {
        self.working = true;
        self.error = None;
        actions.push(Action::Set(request));
    }
}

/// The page in every state, for pictures and layout tests.
#[cfg(test)]
pub(crate) fn examples() -> Vec<(&'static str, Panel)> {
    let state = |enabled, tokenless_scope, toolsets: &[McpToolset]| McpServerDto {
        available: true,
        enabled,
        tokenless_scope,
        toolsets: toolsets.to_vec(),
    };
    let loaded = |state: McpServerDto| {
        let mut panel = Panel::default();
        panel.apply(Update::Loaded(Ok(state)));
        panel
    };
    let missing = McpServerDto {
        available: false,
        ..state(false, Scope::Read, &[])
    };
    let mut old = Panel::default();
    old.apply(Update::Loaded(Err(Failure::Unsupported)));
    let mut refused = loaded(state(true, Scope::Read, &[]));
    refused.apply(Update::Set(Err(Failure::Text(
        "The connection was lost.".to_owned(),
    ))));
    vec![
        ("mcp-off", loaded(state(false, Scope::Read, &[]))),
        ("mcp-on", loaded(state(true, Scope::Read, &[]))),
        (
            "mcp-control",
            loaded(state(true, Scope::Control, &McpToolset::ALL)),
        ),
        ("mcp-admin", loaded(state(true, Scope::Admin, &[]))),
        ("mcp-error", refused),
        ("mcp-not-installed", loaded(missing)),
        ("mcp-unsupported", old),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_and_command_follow_the_daemon_address() {
        let address = "http://astropi.local:7420/";
        assert_eq!(endpoint(address), "http://astropi.local:7420/mcp");
        assert_eq!(
            config_command(address, Client::Vscode),
            "ferrosky mcp config --client vscode --url http://astropi.local:7420"
        );
        assert!(config_command(address, Client::Generic).contains("--client generic"));
    }

    #[test]
    fn an_old_reading_does_not_undo_a_change_under_way() {
        let (_, mut panel) = examples().remove(0);
        panel.working = true;
        let on = McpServerDto {
            available: true,
            enabled: true,
            tokenless_scope: Scope::Read,
            toolsets: Vec::new(),
        };
        panel.apply(Update::Loaded(Ok(on.clone())));
        assert!(matches!(&panel.state, Some(Ok(state)) if !state.enabled));
        panel.apply(Update::Set(Ok(on)));
        assert!(matches!(&panel.state, Some(Ok(state)) if state.enabled));
        assert!(!panel.working);
    }
}
