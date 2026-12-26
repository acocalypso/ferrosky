// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! "Get target from planetarium" in the Targets workspace: read what Stellarium, Cartes du Ciel,
//! `TheSkyX`, HNSKY or C2A shows, check it against the catalogue and offer it as a target.
//!
//! The daemon only asks the program when this card asks, so nothing runs in the background.
//! Every `planetarium-*` reason arrives as a localized error with the way out in its words.

use super::site_sync::{program_name, program_of};
use super::{busy, muted};
use crate::i18n::tr;
use crate::sequence::{format_dec, format_ra};
use crate::targets::Selection;
use crate::theme::components::{Button, Field, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{PlanetariumSource, PlanetariumTargetDto};

/// What the card shows.
#[derive(Clone, Debug, Default)]
enum State {
    #[default]
    Idle,
    Loading,
    Ready(Box<PlanetariumTargetDto>),
    Failed(String),
}

/// A request to run against the daemon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Action(pub(crate) Option<PlanetariumSource>);

/// The answer of the daemon.
#[derive(Clone, Debug)]
pub(crate) struct Update(Result<Box<PlanetariumTargetDto>, String>);

impl Action {
    /// Ask the planetarium for its target.
    pub(crate) async fn execute(self, client: Client) -> Update {
        Update(
            client
                .planetarium_target(self.0)
                .await
                .map(Box::new)
                .map_err(|e| crate::i18n::client_error_text(&e)),
        )
    }
}

/// State of the planetarium card.
#[derive(Default)]
pub(crate) struct Panel {
    program: Option<PlanetariumSource>,
    state: State,
}

impl Panel {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Take the answer of a request.
    pub(crate) fn apply(&mut self, update: Update) {
        self.state = match update.0 {
            Ok(target) => State::Ready(target),
            Err(error) => State::Failed(error),
        };
    }

    /// Show the loading state without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_loading(&mut self) {
        self.state = State::Loading;
    }

    /// Show an error without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_failed(&mut self, error: &str) {
        self.state = State::Failed(error.to_owned());
    }

    /// Show a target without a daemon (tests and the walkthrough).
    #[cfg(test)]
    pub(crate) fn set_target(&mut self, target: PlanetariumTargetDto) {
        self.state = State::Ready(Box::new(target));
    }

    /// Whether a target is shown.
    #[cfg(test)]
    pub(crate) fn has_target(&self) -> bool {
        matches!(self.state, State::Ready(_))
    }

    /// The target as a selection the target actions work on.
    pub(crate) fn selection(&self) -> Option<Selection> {
        let State::Ready(target) = &self.state else {
            return None;
        };
        let name = target
            .name
            .clone()
            .or_else(|| target.catalog_object_name.clone())
            .or_else(|| target.catalog_object_id.clone())
            .unwrap_or_else(|| {
                format!(
                    "RA {} Dec {}",
                    format_ra(target.coordinates.ra_deg),
                    format_dec(target.coordinates.dec_deg)
                )
            });
        Some(Selection {
            name,
            coordinates: target.coordinates.clone(),
            rotation_deg: target.rotation_deg,
        })
    }

    /// Draw the card body. `programs` are the capability names; `ready` is false without a
    /// usable connection.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        ready: bool,
        programs: &[String],
    ) -> Option<Action> {
        let programs: Vec<PlanetariumSource> = programs
            .iter()
            .filter_map(|name| program_of(name))
            .collect();
        muted(ui, language.t("platform-planetarium-intro"));
        if programs.len() > 1 {
            let mut options: Vec<(Option<PlanetariumSource>, &str)> =
                vec![(None, language.t("platform-planetarium-preferred"))];
            options.extend(programs.iter().map(|p| (Some(*p), program_name(*p))));
            Field::new(language.t("platform-planetarium-program")).choice(
                ui,
                &mut self.program,
                &options,
            );
        }
        let loading = matches!(self.state, State::Loading);
        let mut action = None;
        if ui
            .add_enabled(
                ready && !loading,
                Button::secondary(language.t("platform-planetarium-get")),
            )
            .clicked()
        {
            self.state = State::Loading;
            action = Some(Action(self.program));
        }
        match &self.state {
            State::Idle => {}
            State::Loading => busy(ui, language.t("platform-planetarium-asking")),
            State::Failed(error) => {
                status_text(ui, Severity::Danger, error.as_str());
            }
            State::Ready(target) => target_view(ui, language, target),
        }
        action
    }
}

fn target_view(ui: &mut egui::Ui, language: Language, target: &PlanetariumTargetDto) {
    ui.add_space(crate::theme::space(ui).stack);
    match &target.name {
        Some(name) => ui.label(RichText::new(name).strong()),
        None => ui.label(RichText::new(language.t("platform-planetarium-centre")).strong()),
    };
    muted(ui, program_name(target.source));
    ui.label(format!(
        "RA {}  Dec {}",
        format_ra(target.coordinates.ra_deg),
        format_dec(target.coordinates.dec_deg)
    ));
    match target.rotation_deg {
        Some(rotation) => {
            ui.label(tr!(
                language,
                "platform-planetarium-rotation",
                rotation = language.decimal(rotation, 1)
            ));
        }
        None if target.can_get_rotation => {
            muted(ui, language.t("platform-planetarium-no-frame"));
        }
        None => {
            muted(ui, language.t("platform-planetarium-no-rotation"));
        }
    }
    match (&target.catalog_object_name, &target.catalog_object_id) {
        (name, Some(id)) => {
            let label = name
                .as_deref()
                .map_or_else(|| id.clone(), |name| format!("{id}, {name}"));
            let separation = target.catalog_separation_arcmin.unwrap_or_default();
            ui.label(tr!(
                language,
                "platform-planetarium-match",
                object = label,
                separation = language.decimal(separation, 1)
            ));
        }
        _ => {
            muted(ui, language.t("platform-planetarium-no-match"));
        }
    }
}
