// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Who may use the connected daemon: its access password, and the tokens of apps, scripts and
//! signed-in devices.

use super::{Failure, Request};
use crate::access_password::{NewPassword, Secret};
use crate::i18n::tr;
use crate::theme::components::{Button, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{Scope, TokenDto};

/// The token list, loaded on request, and the entry waiting for confirmation.
#[derive(Default)]
pub(super) struct Access {
    pub(super) tokens: Option<Vec<TokenDto>>,
    pub(super) confirm: Option<String>,
    /// The question was just asked and still has to be scrolled into view.
    reveal: bool,
    /// The form for a new access password, while it is open.
    pub(super) password: Option<NewPassword>,
    /// A new password was just set.
    saved: bool,
}

/// Set or replace the access password.
pub(super) async fn set_password(admin: Option<&Client>, password: Secret) -> Result<(), Failure> {
    let client = admin.ok_or(Failure::NotAdmin)?;
    Ok(crate::access_password::set(client, password).await?)
}

/// The name a token is shown with. A signed-in device has `pair-<id>-<device>`.
fn shown_name(name: &str) -> &str {
    name.strip_prefix("pair-")
        .and_then(|rest| rest.split_once('-'))
        .filter(|(id, device)| {
            id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) && !device.is_empty()
        })
        .map_or(name, |(_, device)| device)
}

/// Every token, sorted by name.
pub(super) async fn load(admin: Option<&Client>) -> Result<Vec<TokenDto>, Failure> {
    let client = admin.ok_or(Failure::NotAdmin)?;
    let mut tokens = client.tokens().await?;
    tokens.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(tokens)
}

/// Revoke `name`, then read the list again.
pub(super) async fn revoke(admin: Option<&Client>, name: &str) -> Result<Vec<TokenDto>, Failure> {
    let client = admin.ok_or(Failure::NotAdmin)?;
    client.revoke_token(name).await?;
    load(admin).await
}

impl Access {
    pub(super) fn set(&mut self, tokens: Vec<TokenDto>) {
        self.tokens = Some(tokens);
        self.confirm = None;
    }

    /// The daemon took the new password.
    pub(super) fn password_saved(&mut self) {
        self.password = None;
        self.saved = true;
    }

    fn password(&mut self, ui: &mut egui::Ui, requests: &mut Vec<Request>, language: Language) {
        ui.separator();
        let Some(form) = &mut self.password else {
            if ui.button(language.t("dialogs-password-change")).clicked() {
                self.password = Some(NewPassword::focused());
                self.saved = false;
            }
            if self.saved {
                status_text(ui, Severity::Success, language.t("dialogs-password-saved"));
            }
            return;
        };
        ui.label(RichText::new(language.t("dialogs-password-title")).strong());
        ui.label(language.t("dialogs-password-purpose"));
        if let Some(password) = form.show(ui, language, language.t("dialogs-password-set")) {
            requests.push(Request::SetPassword(password));
        }
        if ui.button(language.t("common-cancel")).clicked() {
            self.password = None;
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        requests: &mut Vec<Request>,
        language: Language,
    ) {
        self.password(ui, requests, language);
        ui.separator();
        let Some(tokens) = &self.tokens else {
            if ui.button(language.t("dialogs-access-show")).clicked() {
                requests.push(Request::Access);
            }
            return;
        };
        ui.label(RichText::new(language.t("dialogs-access-title")).strong());
        for token in tokens {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(shown_name(&token.name)).strong());
                ui.label(scope(token.scope, language));
                ui.label(
                    RichText::new(tr!(
                        language,
                        "dialogs-access-created",
                        date = crate::platform::local_time(token.created_at.0, "%Y-%m-%d")
                    ))
                    .small(),
                );
                if let Some(at) = &token.expires_at {
                    let date = crate::platform::local_time(at.0, "%Y-%m-%d");
                    if at.0 < jiff::Timestamp::now() {
                        status_text(
                            ui,
                            Severity::Warning,
                            tr!(language, "dialogs-access-expired", date = date),
                        );
                    } else {
                        ui.label(
                            RichText::new(tr!(language, "dialogs-access-expires", date = date))
                                .small(),
                        );
                    }
                }
                if self.confirm.as_ref() != Some(&token.name)
                    && ui
                        .add(Button::quiet(tr!(
                            language,
                            "dialogs-access-revoke",
                            name = shown_name(&token.name)
                        )))
                        .clicked()
                {
                    self.confirm = Some(token.name.clone());
                    self.reveal = true;
                }
            });
            if self.confirm.as_ref() == Some(&token.name) {
                ui.label(language.t("dialogs-access-confirm"));
                let mut keep = false;
                ui.horizontal_wrapped(|ui| {
                    let revoke =
                        ui.add(Button::danger(language.t("dialogs-access-confirm-revoke")));
                    if std::mem::take(&mut self.reveal) {
                        revoke.scroll_to_me(Some(egui::Align::Center));
                    }
                    if revoke.clicked() {
                        requests.push(Request::Revoke(token.name.clone()));
                    }
                    keep = ui.button(language.t("dialogs-access-keep")).clicked();
                });
                if keep {
                    self.confirm = None;
                }
            }
        }
    }
}

fn scope(scope: Scope, language: Language) -> &'static str {
    language.t(match scope {
        Scope::Read => "dialogs-access-read",
        Scope::Control => "dialogs-access-control",
        Scope::Admin => "dialogs-access-admin",
    })
}

#[cfg(test)]
mod tests {
    use super::shown_name;

    #[test]
    fn a_signed_in_device_is_shown_with_its_own_name() {
        let id = "0193f2c1a7b47000800000000000abcd";
        assert_eq!(shown_name(&format!("pair-{id}-Mac-mini")), "Mac-mini");
        for name in ["admin", "pair-programming", "pair-1-x", "nightly-report"] {
            assert_eq!(shown_name(name), name);
        }
    }
}
