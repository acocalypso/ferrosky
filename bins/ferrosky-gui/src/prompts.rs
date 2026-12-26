// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The global prompt layer. Every open daemon prompt (sequence message boxes, manual filter
//! changes, flat cover, meridian flip confirmations, any future `prompt.*`) shows as a dialog
//! over whatever is on screen, the oldest first, so a run never waits unseen.
//!
//! "Later" (or Esc) only hides a prompt from this window; the status strip keeps counting it and
//! opens it again. The flat wizard keeps its own inline card for the run it shows.

use crate::i18n::tr;
use crate::plugins::manager::permission_list;
use crate::shell::duration_text;
use crate::theme::components::{Banner, Button, Dialog, DialogSize, Severity, status_text};
use crate::theme::{self};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{
    PluginApprovalDto, PluginTrustDto, PromptAnswer, PromptDto, PromptState, Uuid,
};
use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Fallback poll interval when no `prompt.*` event arrives.
const POLL: Duration = Duration::from_secs(15);

/// A network call of the prompt layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// Fetch the open prompts.
    Fetch,
    /// Answer `id` with option `option`.
    Answer {
        /// The prompt.
        id: Uuid,
        /// Option index.
        option: u32,
    },
}

/// The reply to a [`Request`].
pub(crate) enum Update {
    /// The open prompts, or why they could not be read.
    Fetched(Result<Vec<PromptDto>, String>),
    /// The answer to `id` was stored, or refused.
    Answered(Uuid, Result<(), String>),
}

impl Request {
    /// Run the request.
    pub(crate) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::Fetch => Update::Fetched(
                client
                    .prompts()
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
            ),
            Self::Answer { id, option } => Update::Answered(
                id,
                client
                    .answer_prompt(id, &PromptAnswer { option })
                    .await
                    .map(|_| ())
                    .map_err(|e| crate::i18n::client_error_text(&e)),
            ),
        }
    }
}

/// State of the prompt layer.
pub(crate) struct Panel {
    open: Vec<PromptDto>,
    fetching: bool,
    due: bool,
    next_fetch: Instant,
    answering: Option<Uuid>,
    error: Option<(Uuid, String)>,
    deferred: HashSet<Uuid>,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            open: Vec::new(),
            fetching: false,
            due: true,
            next_fetch: Instant::now(),
            answering: None,
            error: None,
            deferred: HashSet::new(),
        }
    }
}

impl Panel {
    /// A `prompt.*` event arrived: fetch now.
    pub(crate) fn poke(&mut self) {
        self.due = true;
    }

    /// Forget everything (new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Requests to run now (`connected` is false while offline).
    pub(crate) fn due_requests(&mut self, connected: bool) -> Vec<Request> {
        if !connected || self.fetching || !(self.due || Instant::now() >= self.next_fetch) {
            return Vec::new();
        }
        self.fetching = true;
        self.due = false;
        vec![Request::Fetch]
    }

    /// Apply a reply.
    pub(crate) fn apply(&mut self, update: Update) {
        match update {
            Update::Fetched(result) => {
                self.fetching = false;
                self.next_fetch = Instant::now() + POLL;
                // A failed poll keeps what is shown; the next event or poll tries again.
                if let Ok(prompts) = result {
                    self.open = prompts
                        .into_iter()
                        .filter(|prompt| prompt.state == PromptState::Open)
                        .collect();
                    // The API orders by expiry; UUIDv7 orders by when each prompt opened.
                    self.open.sort_unstable_by_key(|prompt| prompt.id);
                    self.deferred
                        .retain(|id| self.open.iter().any(|prompt| prompt.id == *id));
                }
            }
            Update::Answered(id, result) => {
                self.answering = None;
                match result {
                    Ok(()) => {
                        self.open.retain(|prompt| prompt.id != id);
                        self.error = None;
                    }
                    Err(error) => self.error = Some((id, error)),
                }
                self.due = true;
            }
        }
    }

    /// Open prompts this layer is responsible for (all but `skip`).
    pub(crate) fn waiting(&self, skip: Option<Uuid>) -> usize {
        self.open
            .iter()
            .filter(|prompt| Some(prompt.id) != skip)
            .count()
    }

    /// Show the hidden prompts again (status strip badge).
    pub(crate) fn reopen(&mut self) {
        self.deferred.clear();
    }

    /// The prompt on screen: the oldest open one that is neither hidden nor `skip`.
    pub(crate) fn current(&self, skip: Option<Uuid>) -> Option<&PromptDto> {
        self.open
            .iter()
            .find(|prompt| Some(prompt.id) != skip && !self.deferred.contains(&prompt.id))
    }

    /// Draw the current prompt as a dialog; returns the answer to send.
    pub(crate) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        skip: Option<Uuid>,
        connected: bool,
    ) -> Option<Request> {
        let prompt = self.current(skip)?.clone();
        let t = theme::tokens(ctx);
        let waiting = self.waiting(skip);
        let answering = self.answering == Some(prompt.id);
        let error = self
            .error
            .as_ref()
            .filter(|(id, _)| *id == prompt.id)
            .map(|(_, error)| error.clone());
        let mut chosen = None;
        let mut later = false;
        let (title, message) = title_and_message(&prompt, language);
        let response = Dialog::new(("ferrosky.prompt", prompt.id), DialogSize::Medium, &title)
            .show(ctx, |ui, first| {
                if let Some(plugin) = &prompt.plugin {
                    plugin_question(ui, plugin, language);
                } else {
                    ui.label(
                        RichText::new(language.t("prompts-daemon-waits-your-answer"))
                            .color(t.color.ink_muted),
                    );
                    ui.add_space(t.space.inline);
                    ui.add(egui::Label::new(message.as_str()).wrap());
                }
                if let Some(text) = countdown(&prompt, language) {
                    ui.add_space(t.space.inline);
                    ui.label(RichText::new(text).monospace());
                    ctx.request_repaint_after(Duration::from_secs(1));
                }
                if let Some(error) = &error {
                    ui.add_space(t.space.inline);
                    Banner::new(Severity::Danger, error).show(ui);
                }
                if !connected {
                    ui.add_space(t.space.inline);
                    Banner::new(
                        Severity::Warning,
                        language.t("prompts-not-connected-reconnect-answer-daemon"),
                    )
                    .show(ui);
                }
                ui.add_space(t.space.section);
                ui.horizontal_wrapped(|ui| {
                    for (index, option) in prompt.options.iter().enumerate() {
                        let Ok(index) = u32::try_from(index) else {
                            continue;
                        };
                        let label = answer_label(&prompt, option, language);
                        // Refusing a plugin stops nothing.
                        let button = if stops(option) && prompt.plugin.is_none() {
                            Button::danger(label)
                        } else if index == 0 {
                            Button::primary(label)
                        } else {
                            Button::secondary(label)
                        };
                        let response = ui.add_enabled(
                            connected && !answering,
                            button.loading(answering && index == 0),
                        );
                        if first && index == 0 {
                            response.request_focus();
                        }
                        if response.clicked() {
                            chosen = Some(index);
                        }
                    }
                    later = ui
                        .add(Button::quiet(language.t("prompts-later")))
                        .on_hover_text(language.t("prompts-hide-it-here-status-strip-keeps-it"))
                        .clicked();
                });
                if waiting > 1 {
                    ui.add_space(t.space.inline);
                    let text = tr!(language, "prompts-more-waiting", count = waiting - 1);
                    ui.label(RichText::new(text).color(t.color.ink_muted));
                }
            });
        if later || response.close_requested {
            self.deferred.insert(prompt.id);
            return None;
        }
        let option = chosen?;
        self.answering = Some(prompt.id);
        self.error = None;
        Some(Request::Answer {
            id: prompt.id,
            option,
        })
    }
}

/// What the dialog says, translated where the daemon sends fixed texts.
fn title_and_message(prompt: &PromptDto, language: Language) -> (String, String) {
    if let Some((title, text)) = manual_text(prompt, language) {
        return (title.to_owned(), text);
    }
    // Match only the daemon's fixed titles. User-authored messages stay intact.
    let (title, message) = match (prompt.kind.as_str(), prompt.title.as_str()) {
        ("flatCover", _) => crate::flats::cover_text(prompt, language),
        ("confirm", "Sequence confirmation") => (
            language.t("prompts-sequence-confirmation"),
            prompt.message.as_str(),
        ),
        _ => (prompt.title.as_str(), prompt.message.as_str()),
    };
    let title = prompt
        .plugin
        .as_ref()
        .map_or_else(|| title.to_owned(), |p| plugin_title(p, language));
    (title, message.to_owned())
}

/// Title and text of a change the user makes by hand.
fn manual_text(prompt: &PromptDto, language: Language) -> Option<(&'static str, String)> {
    if let Some(filter) = &prompt.filter {
        let text = tr!(language, "prompts-manual-filter", filter = filter.as_str());
        return Some((language.t("prompts-manual-filter-title"), text));
    }
    let rotation = prompt.rotation?;
    let turn = language.decimal(rotation.turn_deg.abs(), 1);
    let target = language.decimal(rotation.target_deg, 1);
    let text = if rotation.turn_deg < 0.0 {
        tr!(
            language,
            "prompts-manual-rotator-left",
            turn = turn,
            target = target
        )
    } else {
        tr!(
            language,
            "prompts-manual-rotator-right",
            turn = turn,
            target = target
        )
    };
    Some((language.t("prompts-manual-rotator-title"), text))
}

fn plugin_title(plugin: &PluginApprovalDto, language: Language) -> String {
    let (name, version) = (plugin.name.as_str(), plugin.version.as_str());
    match &plugin.update_from {
        Some(old) => tr!(
            language,
            "plugins-ask-update",
            name = name,
            version = version,
            old = old.as_str()
        ),
        None => tr!(
            language,
            "plugins-ask-install",
            name = name,
            version = version
        ),
    }
}

/// Where a plugin comes from and what it wants to do.
fn plugin_question(ui: &mut egui::Ui, plugin: &PluginApprovalDto, language: Language) {
    let (severity, text) = match plugin.trust {
        PluginTrustDto::Official => (Severity::Success, "plugins-ask-official"),
        PluginTrustDto::Catalog => (Severity::Info, "plugins-ask-catalogue"),
        PluginTrustDto::Unlisted => (Severity::Warning, "plugins-ask-unlisted"),
    };
    status_text(ui, severity, language.t(text));
    ui.add_space(theme::tokens(ui.ctx()).space.inline);
    ui.label(language.t("plugins-may"));
    permission_list(ui, language, plugin.scope, &plugin.permissions);
}

/// Whether an option stops or aborts something (drawn as a danger action).
fn stops(option: &str) -> bool {
    let lower = option.to_ascii_lowercase();
    lower.starts_with("stop") || lower.starts_with("abort") || lower.starts_with("cancel")
}

fn answer_label(prompt: &PromptDto, option: &str, language: Language) -> String {
    let update = |plugin: &PluginApprovalDto| plugin.update_from.is_some();
    if option == "Install" && prompt.plugin.as_deref().is_some_and(update) {
        return language.t("plugins-update").to_owned();
    }
    option_label(option, language)
}

/// Translated label of the options the daemon is known to send; others as sent.
fn option_label(option: &str, language: Language) -> String {
    match option {
        "Continue sequence" => language.t("prompts-continue-sequence"),
        "Stop sequence" => language.t("sequence-stop-sequence"),
        "Continue" => language.t("prompts-continue"),
        "Done" => language.t("sequence-done"),
        "Skip" => language.t("flats-skip"),
        "Abort run" => language.t("flats-abort-run"),
        "Cancel" => language.t("common-cancel"),
        "Install" => language.t("plugins-install"),
        other => other,
    }
    .to_owned()
}

/// "If nobody answers, 'Continue sequence' is chosen in 23 h 59 min."
fn countdown(prompt: &PromptDto, language: Language) -> Option<String> {
    let expires = prompt.expires_at.as_ref()?.0.as_second();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    let now = i64::try_from(now).ok()?;
    #[allow(clippy::cast_precision_loss)]
    let left = (expires - now).max(0) as f64;
    let default = prompt
        .default_option
        .and_then(|index| prompt.options.get(usize::try_from(index).ok()?))
        .map(|option| option_label(option, language));
    let time = duration_text(left);
    Some(match default {
        Some(option) => tr!(
            language,
            "prompts-default-countdown",
            option = option,
            time = time
        ),
        None => tr!(language, "prompts-expires-in", time = time),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::{ManualRotationDto, PromptState};

    fn prompt(title: &str, message: &str) -> PromptDto {
        PromptDto {
            id: Uuid::now_v7(),
            kind: "confirm".into(),
            title: title.into(),
            message: message.into(),
            options: vec!["Done".into(), "Cancel".into()],
            default_option: Some(0),
            expires_at: None,
            state: PromptState::Open,
            answer: None,
            plugin: None,
            filter: None,
            rotation: None,
        }
    }

    #[test]
    fn changes_by_hand_are_translated_and_own_messages_are_not() {
        let own = prompt("Meine Frage", "Change the filter");
        let expected = (own.title.clone(), own.message.clone());
        assert_eq!(title_and_message(&own, Language::German), expected);

        let mut change = prompt("Change the filter", "raw");
        change.filter = Some("Ha".into());
        let (title, text) = title_and_message(&change, Language::German);
        assert_eq!(title, "Filter wechseln");
        assert!(text.contains("Ha"), "{text}");

        let mut turn = prompt("Turn the camera", "raw");
        for (turn_deg, side) in [(12.5, "12,5° im"), (-12.5, "12,5° gegen den")] {
            turn.rotation = Some(ManualRotationDto {
                target_deg: 90.0,
                turn_deg,
            });
            let (title, text) = title_and_message(&turn, Language::German);
            assert_eq!(title, "Kamera drehen");
            assert!(text.contains(side) && text.contains("90,0°"), "{text}");
        }
    }
}
