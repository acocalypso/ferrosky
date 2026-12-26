// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The access password of a daemon: the form that signs this computer in and the one that sets a
//! new password. The typed text stays masked, is never stored and leaves the form when it is sent.

use crate::theme::components::{Button, Check, Field, FieldWidth, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui::{self, Key, Response};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::access::{PASSWORD_MAX_BYTES, valid_password};

/// A password on its way to the daemon. Debug output hides it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Secret(String);

impl Secret {
    /// Wrap a typed password.
    pub(crate) fn new(text: String) -> Self {
        Self(text)
    }

    /// The password itself.
    #[cfg(test)]
    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// Take the password out, for a request.
    pub(crate) fn into_text(self) -> String {
        self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Set or replace the access password of the daemon. `Client::set_access_password` sends it in the
/// query of the URL, which the daemon refuses and a proxy could log, so the body is sent here.
pub(crate) async fn set(client: &Client, password: Secret) -> Result<(), ClientError> {
    let body = serde_json::json!({ "password": password.into_text() });
    let body = Some(("application/json", body.to_string().into()));
    client
        .raw(reqwest::Method::PUT, "/system/access/password", &[], body)
        .await?;
    Ok(())
}

/// One password input. egui would keep the typed text for undo, also after the form is gone.
fn input(ui: &mut egui::Ui, label: &str, value: &mut String, reveal: bool) -> Response {
    let response = Field::new(label).width(FieldWidth::Wide).text_options(
        ui,
        value,
        PASSWORD_MAX_BYTES,
        !reveal,
    );
    if let Some(mut state) = egui::text_edit::TextEditState::load(ui.ctx(), response.id) {
        state.clear_undoer();
        state.store(ui.ctx(), response.id);
    }
    response
}

/// Whether Enter was pressed in the field.
fn entered(ui: &egui::Ui, field: &Response) -> bool {
    field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter))
}

/// The button of a form, and why it is blocked in a visible line.
fn submit(
    ui: &mut egui::Ui,
    language: Language,
    label: &str,
    blocked: Option<&'static str>,
) -> bool {
    let clicked = ui
        .add_enabled(blocked.is_none(), Button::primary(label))
        .clicked();
    if let Some(reason) = blocked {
        status_text(ui, Severity::Info, language.t(reason));
    }
    clicked
}

/// Bring a form that just appeared into view, from its first label at `top` downwards.
fn reveal(ui: &egui::Ui, top: egui::Pos2) {
    let form = egui::Rect::from_min_max(top, ui.min_rect().max);
    ui.scroll_to_rect(form, Some(egui::Align::TOP));
}

/// Sign in with the password that is already set.
#[derive(Default)]
pub(crate) struct SignIn {
    password: String,
    reveal: bool,
    focus: bool,
}

impl SignIn {
    /// An empty form that takes the keyboard focus when it appears.
    pub(crate) fn focused() -> Self {
        Self {
            focus: true,
            ..Self::default()
        }
    }

    /// Draw the form. Returns the password once it is submitted.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        button: &str,
    ) -> Option<Secret> {
        let (appeared, top) = (std::mem::take(&mut self.focus), ui.cursor().min);
        let label = language.t("dialogs-password");
        let field = input(ui, label, &mut self.password, self.reveal);
        if appeared {
            field.request_focus();
        }
        let enter = entered(ui, &field);
        ui.add(Check::new(
            &mut self.reveal,
            language.t("dialogs-password-show"),
        ));
        let blocked = self
            .password
            .is_empty()
            .then_some("dialogs-password-missing");
        let clicked = submit(ui, language, button, blocked);
        if appeared {
            reveal(ui, top);
        }
        if clicked || (enter && blocked.is_none()) {
            self.reveal = false;
            return Some(Secret::new(std::mem::take(&mut self.password)));
        }
        None
    }
}

/// Choose a new password: typed twice, since it is not readable.
#[derive(Default)]
pub(crate) struct NewPassword {
    first: String,
    again: String,
    reveal: bool,
    focus: bool,
}

impl NewPassword {
    /// An empty form that takes the keyboard focus when it appears.
    pub(crate) fn focused() -> Self {
        Self {
            focus: true,
            ..Self::default()
        }
    }

    /// Message id of what is still missing.
    fn blocked(&self) -> Option<&'static str> {
        if !valid_password(&self.first) {
            Some("dialogs-password-rules")
        } else if self.again.is_empty() {
            Some("dialogs-password-repeat-missing")
        } else if self.first != self.again {
            Some("dialogs-password-differs")
        } else {
            None
        }
    }

    /// Draw the form. Returns the password once both entries agree and it is submitted.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        button: &str,
    ) -> Option<Secret> {
        let (appeared, top) = (std::mem::take(&mut self.focus), ui.cursor().min);
        let label = language.t("dialogs-password-new");
        let first = input(ui, label, &mut self.first, self.reveal);
        if appeared {
            first.request_focus();
        }
        let next = entered(ui, &first);
        let label = language.t("dialogs-password-repeat");
        let again = input(ui, label, &mut self.again, self.reveal);
        let mut enter = entered(ui, &again);
        ui.add(Check::new(
            &mut self.reveal,
            language.t("dialogs-password-show"),
        ));
        let blocked = self.blocked();
        if next && blocked.is_some() && valid_password(&self.first) {
            again.request_focus();
        }
        enter |= next;
        let clicked = submit(ui, language, button, blocked);
        if appeared {
            reveal(ui, top);
        }
        if clicked || (enter && blocked.is_none()) {
            self.again.clear();
            self.reveal = false;
            return Some(Secret::new(std::mem::take(&mut self.first)));
        }
        None
    }

    /// Fill both entries, for tests and screenshots.
    #[cfg(test)]
    pub(crate) fn fill(&mut self, first: &str, again: &str) {
        first.clone_into(&mut self.first);
        again.clone_into(&mut self.again);
    }

    /// Whether nothing typed is left.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.first.is_empty() && self.again.is_empty()
    }
}

#[cfg(test)]
impl SignIn {
    /// Fill the entry, for tests and screenshots.
    pub(crate) fn fill(&mut self, password: &str) {
        password.clone_into(&mut self.password);
    }

    /// Whether nothing typed is left.
    pub(crate) fn is_empty(&self) -> bool {
        self.password.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx;
    use egui_kittest::{Harness, kittest::Queryable};

    type Bench = (NewPassword, Vec<Secret>);

    fn harness() -> Harness<'static, Bench> {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 550.0))
            .build_ctx_state(
                move |ctx, (form, sent): &mut Bench| {
                    if std::mem::take(&mut first) {
                        crate::theme::Theme::Night.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                sent.extend(form.show(ui, Language::German, "Los"));
                            },
                        );
                    }
                },
                (NewPassword::focused(), Vec::new()),
            );
        h.run_steps(5);
        h
    }

    fn typed(h: &mut Harness<'_, Bench>, text: &str) {
        h.event(egui::Event::Text(text.to_owned()));
        h.run_steps(3);
    }

    #[test]
    fn the_keyboard_alone_sets_a_password_and_every_block_has_a_reason() {
        let mut h = harness();
        typed(&mut h, "kurz");
        assert!(h.query_by_label_contains("mindestens 8 Zeichen").is_some());
        typed(&mut h, "es Passwort");
        assert!(h.query_by_label_contains("noch einmal").is_some());
        // Enter leads to the repetition, a wrong one sends nothing.
        h.key_press(Key::Enter);
        h.run_steps(3);
        typed(&mut h, "kurzes");
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert!(h.query_by_label_contains("verschieden").is_some());
        assert_eq!(h.state().1, []);
        h.get_by_label("Passwort wiederholen").focus();
        h.run_steps(3);
        h.key_press(Key::End);
        h.run_steps(3);
        typed(&mut h, " Passwort");
        h.key_press(Key::Enter);
        h.run_steps(3);
        let (form, sent) = h.state();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].text(), "kurzes Passwort");
        assert_eq!(format!("{:?}", sent[0]), "Secret(..)");
        assert!(form.is_empty(), "the form keeps nothing");
    }
}
