// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Restart and shut down: start Ferrosky again, and restart or shut down the computer it
//! runs on, each after a confirmation.

use crate::i18n::client_error_text;
use crate::i18n::tr;
use crate::theme::components::{
    Banner, Button, Card, Dialog, DialogSize, Severity, dialog_actions,
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::{Client, ClientError};

/// What starts again or ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// The daemon.
    Ferrosky,
    /// The computer of the daemon.
    Reboot,
    /// The computer of the daemon.
    ShutDown,
}

impl Action {
    const ALL: [Self; 3] = [Self::Ferrosky, Self::Reboot, Self::ShutDown];

    const fn button(self) -> &'static str {
        match self {
            Self::Ferrosky => "platform-power-restart",
            Self::Reboot => "platform-power-reboot",
            Self::ShutDown => "platform-power-off",
        }
    }

    const fn about(self) -> &'static str {
        match self {
            Self::Ferrosky => "platform-power-restart-about",
            Self::Reboot => "platform-power-reboot-about",
            Self::ShutDown => "platform-power-off-about",
        }
    }

    const fn done(self) -> &'static str {
        match self {
            Self::Ferrosky => "platform-power-restarting",
            Self::Reboot => "platform-power-rebooting",
            Self::ShutDown => "platform-power-ending",
        }
    }

    pub(crate) async fn execute(self, client: Client) -> Answer {
        let result = match self {
            Self::Ferrosky => client.system_restart().await,
            Self::Reboot => client.host_reboot().await,
            Self::ShutDown => client.host_shutdown().await,
        };
        Answer(self, result)
    }
}

/// The answer of the daemon.
pub(crate) struct Answer(Action, Result<(), ClientError>);

/// What the page can do now.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// No daemon is connected.
    Nothing,
    /// The daemon, which may not shut down its computer.
    Ferrosky,
    /// The daemon and its computer.
    Computer,
}

/// What the page needs to know.
#[derive(Clone, Copy)]
pub(crate) struct Link {
    pub(crate) reach: Reach,
    /// The daemon runs on this computer.
    pub(crate) local: bool,
    /// A sequence or other work is running.
    pub(crate) busy: bool,
}

/// The state of the page.
#[derive(Default)]
pub(crate) struct Panel {
    ask: Option<Action>,
    waiting: bool,
    said: Option<(Severity, String)>,
}

impl Panel {
    pub(crate) fn apply(&mut self, answer: Answer, language: Language) {
        self.waiting = false;
        self.said = Some(match answer.1 {
            Ok(()) => (Severity::Info, language.t(answer.0.done()).to_owned()),
            Err(error) => (Severity::Danger, client_error_text(&error)),
        });
    }

    /// Draw the page. Returns what the user confirmed.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        link: Link,
    ) -> Option<Action> {
        Card::new()
            .fill_width()
            .title(language.t("settings-page-power"))
            .show(ui, |ui| {
                if let Some((severity, text)) = &self.said {
                    Banner::new(*severity, text).show(ui);
                }
                let blocked = match link.reach {
                    Reach::Nothing => Some("platform-power-offline"),
                    Reach::Ferrosky => Some("platform-power-not-here"),
                    Reach::Computer => None,
                };
                for action in Action::ALL {
                    let enabled = !self.waiting
                        && match link.reach {
                            Reach::Nothing => false,
                            Reach::Ferrosky => action == Action::Ferrosky,
                            Reach::Computer => true,
                        };
                    ui.add_space(ui.spacing().item_spacing.y);
                    let button = Button::secondary(language.t(action.button()));
                    if ui.add_enabled(enabled, button).clicked() {
                        self.said = None;
                        self.ask = Some(action);
                    }
                    ui.label(egui::RichText::new(language.t(action.about())).weak());
                }
                if let Some(reason) = blocked {
                    ui.add_space(ui.spacing().item_spacing.y);
                    ui.label(language.t(reason));
                }
            });
        self.confirm(ui.ctx(), language, link)
    }

    fn confirm(&mut self, ctx: &egui::Context, language: Language, link: Link) -> Option<Action> {
        let action = self.ask?;
        let name = language.t(action.button());
        let title = tr!(language, "platform-power-ask", action = name);
        let (mut commit, mut keep) = (false, false);
        let dialog = Dialog::new("power-ask", DialogSize::Small, &title).show(ctx, |ui, first| {
            if link.busy {
                Banner::new(Severity::Warning, language.t("platform-power-busy")).show(ui);
            }
            ui.label(language.t(match action {
                Action::Ferrosky => "platform-power-ask-restart",
                _ if link.local => "platform-power-ask-here",
                Action::Reboot => "platform-power-ask-reboot",
                Action::ShutDown => "platform-power-ask-off",
            }));
            let buttons = dialog_actions(
                ui,
                Button::danger(name),
                Button::secondary(language.t("platform-cancel")),
                first,
            );
            commit = buttons.commit.clicked();
            keep = buttons.safe.clicked();
        });
        if commit || keep || dialog.close_requested {
            self.ask = None;
        }
        self.waiting |= commit;
        commit.then_some(action)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtx as _;
    use crate::theme::Theme;
    use egui_kittest::{
        Harness,
        kittest::{NodeT as _, Queryable as _},
    };

    const LINK: Link = Link {
        reach: Reach::Computer,
        local: false,
        busy: true,
    };

    fn page(link: Link) -> Harness<'static, (Panel, Option<Action>)> {
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 550.0))
            .build_ctx_state(
                move |ctx, (panel, action): &mut (Panel, Option<Action>)| {
                    if std::mem::take(&mut first) {
                        Theme::Dark.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        egui::CentralPanel::default().show(
                            &mut crate::test_window::root(ctx),
                            |ui| {
                                *action = panel.show(ui, Language::English, link).or(*action);
                            },
                        );
                    }
                },
                (Panel::default(), None),
            );
        h.run_steps(5);
        h
    }

    #[test]
    fn nothing_ends_without_a_confirmation() {
        let text = |id| Language::English.t(id);
        let mut h = page(LINK);
        h.run_steps(3);
        h.get_by_label(text("platform-power-off")).click();
        h.run_steps(3);
        assert_eq!(h.state().1, None);
        // Running work is named, and Cancel leaves everything as it is.
        h.get_by_label_contains(text("platform-power-busy"));
        h.get_by_label(text("platform-cancel")).click();
        h.run_steps(3);
        assert_eq!(h.state().1, None);
        h.get_by_label(text("platform-power-off")).click();
        h.run_steps(3);
        h.get_all_by_label(text("platform-power-off"))
            .last()
            .unwrap()
            .click();
        h.run_steps(3);
        assert_eq!(h.state().1, Some(Action::ShutDown));
    }

    #[test]
    fn a_computer_that_may_not_be_shut_down_says_why() {
        let text = |id| Language::English.t(id);
        let mut h = page(Link {
            reach: Reach::Ferrosky,
            ..LINK
        });
        h.run_steps(3);
        h.get_by_label_contains(text("platform-power-not-here"));
        let off = h.get_by_label(text("platform-power-off"));
        assert!(off.accesskit_node().is_disabled());
        let restart = h.get_by_label(text("platform-power-restart"));
        assert!(!restart.accesskit_node().is_disabled());
    }
}
