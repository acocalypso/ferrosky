// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings > Updates, the quiet note on Tonight, and the steps of an update of this computer.

use super::{App, Link, SettingsTab, Update};
use crate::desktop_update::{self, Next};
use crate::i18n::tr;
use crate::platform::update::{Action, Link as Connected};
use crate::shell::Action as ShellAction;
use crate::theme::components::{Banner, Severity};
use eframe::egui;
use ferrosky_app::updates::{Release, UpdateError, installation::Installation};

/// A finished step of an update of this computer.
pub(super) enum Step {
    Looked(Result<Option<Release>, UpdateError>),
    Prepared(Result<Next, UpdateError>),
    /// The programs have ended. `true`: the local connection was given up for it.
    Finished(Result<(), UpdateError>, bool),
}

impl App {
    /// Settings > Updates.
    pub(super) fn updates_settings(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let context = self.settings_context();
        let link = Connected {
            connected: context.connected,
            local: context.local,
            busy: self.snapshot.as_ref().is_some_and(|s| s.active_work),
        };
        for action in self.updates.show(ui, self.interface.language, link) {
            self.run_update(ctx, action);
        }
    }

    fn run_update(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Look => {
                let channel = self.updates.look_started();
                self.update_step(ctx, async move {
                    Step::Looked(desktop_update::look(channel).await)
                });
            }
            Action::InstallHere(version) => {
                let run = self.updates.here_started();
                self.update_step(ctx, async move {
                    let installation = Installation::detect();
                    Step::Prepared(desktop_update::prepare(installation, version, &run).await)
                });
            }
            action => {
                if let Some(client) = self.client.clone() {
                    self.dispatch(
                        ctx,
                        async move { Update::Updates(action.execute(client).await) },
                    );
                }
            }
        }
    }

    fn update_step(&self, ctx: &egui::Context, step: impl Future<Output = Step> + Send + 'static) {
        let (ctx, done) = (ctx.clone(), self.update_steps.0.clone());
        drop(self.runtime.spawn(async move {
            if done.send(step.await).is_ok() {
                ctx.request_repaint();
            }
        }));
    }

    /// Read what is known about new versions, for the top bar and Tonight.
    pub(super) fn follow_updates(&mut self, ctx: &egui::Context) {
        if self.client.is_some() && self.updates.due() {
            self.run_update(ctx, Action::Load);
        }
    }

    /// Take the finished steps.
    pub(super) fn update_steps(&mut self, ctx: &egui::Context) {
        while let Ok(step) = self.update_steps.1.try_recv() {
            match step {
                Step::Looked(result) => self.updates.looked(result),
                Step::Prepared(result) => {
                    if let Some(next) = self.updates.here_prepared(result) {
                        self.close_for_update(ctx, next);
                    }
                }
                Step::Finished(Ok(()), _) => {
                    // The person agreed to this when they confirmed the update.
                    self.exit_approved = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                Step::Finished(Err(error), resume) => {
                    self.updates.here_failed(&error);
                    if resume {
                        self.connect_local(ctx);
                    }
                }
            }
        }
    }

    /// Give up the local daemon, so that it ends and its file can be replaced.
    fn close_for_update(&mut self, ctx: &egui::Context, next: Next) {
        let local = self.link == Link::Local;
        if local {
            self.release_local();
            self.link = Link::None;
            if let Some(watcher) = self.watcher.take() {
                watcher.abort();
            }
            self.client = None;
            self.snapshot = None;
        }
        let data_dir = self.local_data_dir();
        self.update_step(ctx, async move {
            Step::Finished(desktop_update::finish(next, data_dir).await, local)
        });
    }

    /// A new version is there: one line on Tonight, never while a sequence runs, until it is
    /// closed.
    pub(super) fn update_news(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
    ) -> Option<ShellAction> {
        let language = self.interface.language;
        let version = self.updates.news()?;
        if self.interface.update_seen.as_deref() == Some(version) {
            return None;
        }
        let answer = Banner::new(
            Severity::Info,
            &tr!(language, "platform-update-news", version = version),
        )
        .action(language.t("platform-update-view"))
        .dismiss(language.t("platform-update-later"))
        .show(ui);
        ui.add_space(crate::theme::tokens(ctx).space.inline);
        if answer.action {
            Some(ShellAction::Settings(SettingsTab::Updates))
        } else if answer.dismissed {
            Some(ShellAction::HideUpdate)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::{runtime_shutdown, workstation_fixture};
    use crate::test_window::RunCtx as _;

    /// One frame in which the system asks the window to close. Returns whether it stays open.
    fn close(app: &mut App, ctx: &egui::Context) -> bool {
        let mut input = egui::RawInput::default();
        let window = input.viewports.entry(egui::ViewportId::ROOT).or_default();
        window.events.push(egui::ViewportEvent::Close);
        let output = ctx.run_ctx(input, |ctx| app.close_dialog(ctx));
        output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    }

    #[test]
    fn a_confirmed_update_closes_the_program_without_a_second_question() {
        let (daemon, mut app, ctx, _profile, _temp) = workstation_fixture();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            assert!(close(&mut app, &ctx));
            assert!(app.confirm_exit, "a person who closes the window is asked");
            app.confirm_exit = false;

            app.update_steps
                .0
                .send(Step::Finished(Ok(()), false))
                .unwrap();
            app.update_steps(&ctx);
            assert!(!close(&mut app, &ctx));
            assert!(!app.confirm_exit);
        }));
        runtime_shutdown(daemon, app);
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }
}
