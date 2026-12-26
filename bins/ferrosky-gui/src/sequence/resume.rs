// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The offer to continue a sequence that a restart of the daemon interrupted.

use super::{Panel, Request, labels};
use crate::i18n::tr;
use crate::theme::components::{Button, Card, CardVariant, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::SequenceResumeOffer;
use ferrosky_sequencer::{registry::ItemType, runtime::RunStatus};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

/// How often a page without a running sequence looks for an offer.
const IDLE_CHECK: Duration = Duration::from_secs(30);

/// What the panel knows about an interrupted run.
#[derive(Default)]
pub(super) struct Resume {
    pub(super) offer: Option<SequenceResumeOffer>,
    pub(super) checked: Option<Instant>,
    confirm_discard: bool,
}

impl Panel {
    /// Whether a page that shows no running sequence should read the state again.
    pub(crate) fn resume_due(&self) -> bool {
        // The attempt to continue ends within seconds, so follow it closely.
        let following = self
            .resume
            .offer
            .as_ref()
            .is_some_and(|offer| offer.job_id.is_some());
        following
            || self
                .resume
                .checked
                .is_none_or(|checked| checked.elapsed() >= IDLE_CHECK)
    }

    /// Show the offer, if there is one.
    pub(crate) fn resume_banner(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
    ) -> Option<Request> {
        if self
            .active
            .as_ref()
            .is_none_or(|state| state.status == RunStatus::Running)
        {
            return None;
        }
        let offer = self.resume.offer.as_ref()?;
        let types = self.types();
        let continuing = offer.job_id.is_some();
        let mut request = None;
        let mut confirm = self.resume.confirm_discard && !continuing;
        Card::new()
            .fill_width()
            .variant(CardVariant::Emphasis(Severity::Warning))
            .title(language.t("sequence-resume-title"))
            .show(ui, |ui| {
                describe(ui, offer, types, language);
                if continuing {
                    ui.horizontal_wrapped(|ui| {
                        crate::platform::busy(ui, language.t("sequence-resume-working"));
                        if ui
                            .add_enabled(
                                !self.commanding,
                                Button::danger(language.t("sequence-stop")),
                            )
                            .clicked()
                        {
                            request = Some(Request::Stop);
                        }
                    });
                    return;
                }
                ui.label(language.t(if offer.moves_mount {
                    "sequence-resume-moves"
                } else {
                    "sequence-resume-connects"
                }));
                ui.horizontal_wrapped(|ui| {
                    if confirm {
                        ui.label(language.t("sequence-resume-discard-question"));
                        if ui
                            .add(Button::danger(language.t("sequence-resume-discard")))
                            .clicked()
                        {
                            confirm = false;
                            request = Some(Request::DiscardResume);
                        }
                        if ui
                            .add(Button::secondary(language.t("sequence-resume-keep")))
                            .clicked()
                        {
                            confirm = false;
                        }
                        return;
                    }
                    if ui
                        .add_enabled(
                            !self.commanding,
                            Button::primary(language.t("sequence-resume-continue")),
                        )
                        .clicked()
                    {
                        request = Some(Request::Resume);
                    }
                    confirm = ui
                        .add_enabled(
                            !self.commanding,
                            Button::secondary(language.t("sequence-resume-discard")),
                        )
                        .clicked();
                });
            });
        self.resume.confirm_discard = confirm;
        if request.is_some() {
            self.commanding = true;
            self.action_error = None;
        }
        request
    }
}

/// Say what was interrupted and what comes next.
fn describe(
    ui: &mut egui::Ui,
    offer: &SequenceResumeOffer,
    types: Option<&HashMap<String, ItemType>>,
    language: Language,
) {
    let item = offer.next.as_ref().map(|next| {
        let name = types
            .and_then(|types| types.get(&next.kind))
            .map_or(next.kind.as_str(), |item| labels::item(item, language));
        match next.count.filter(|count| *count > 1) {
            Some(count) => tr!(
                language,
                "sequence-resume-item-count",
                item = name,
                index = (next.completed + 1).min(count),
                count = count
            ),
            None => name.to_owned(),
        }
    });
    ui.label(tr!(
        language,
        "sequence-resume-progress",
        time = crate::platform::when(offer.saved_at),
        done = offer.done,
        total = offer.total
    ));
    if let Some(item) = item {
        ui.label(match &offer.target_name {
            Some(target) => tr!(
                language,
                "sequence-resume-next-target",
                item = item,
                target = target.as_str()
            ),
            None => tr!(language, "sequence-resume-next", item = item),
        });
    }
    if offer.earlier_night {
        status_text(
            ui,
            Severity::Warning,
            language.t("sequence-resume-earlier-night"),
        );
    }
    if let Some(error) = &offer.error {
        status_text(ui, Severity::Danger, crate::i18n::problem_text(error));
    }
}
