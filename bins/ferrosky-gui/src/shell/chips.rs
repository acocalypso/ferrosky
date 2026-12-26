// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What runs or needs an answer now, as chips in the top bar. Nothing is shown while the rig is
//! idle. Every chip is a button that opens its source: a waiting prompt, the faulted device, the
//! sequence, live guiding, the jobs panel, a guiding alert.

use super::{Action, Area, GuidingTab};
use crate::app::SettingsTab;
use crate::host_load::Room;
use crate::i18n::tr;
use crate::theme;
use crate::theme::components::{Chip, Status};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{DeviceKindDto, GuiderAlertSeverity};

/// What the chips show.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Chips {
    /// Prompts waiting for an answer.
    pub(crate) prompts: usize,
    /// A device that reports a fault, with its name.
    pub(crate) fault: Option<(DeviceKindDto, String)>,
    /// The disk for images runs full, with the free bytes.
    pub(crate) room: Option<(Room, u64)>,
    /// Severity and title of the last guiding alert.
    pub(crate) alert: Option<(GuiderAlertSeverity, String)>,
    /// A sequence runs.
    pub(crate) sequence: bool,
    /// Total guiding RMS in arcseconds while guiding runs.
    pub(crate) rms: Option<f64>,
    /// Role and link of the group, or the barrier that runs; `None` when standalone.
    pub(crate) group: Option<(Status, String)>,
    /// The first other running job, in words ("Frame 2 of 3, 5 s left").
    pub(crate) job: Option<String>,
}

struct Item {
    status: Status,
    text: String,
    hint: Option<String>,
    action: Action,
}

impl Chips {
    /// The chips in order of urgency.
    fn items(&self, language: Language) -> Vec<Item> {
        let mut items = Vec::new();
        let mut push = |status, text, hint, action| {
            items.push(Item {
                status,
                text,
                hint,
                action,
            });
        };
        if self.prompts > 0 {
            let text = tr!(language, "shell-prompts-waiting", count = self.prompts);
            push(Status::NeedsYou, text, None, Action::ShowPrompts);
        }
        if let Some((kind, name)) = &self.fault {
            let text = tr!(language, "shell-device-fault", device = name.as_str());
            push(Status::Failed, text, None, Action::OpenDevice(*kind));
        }
        if let Some((room, free)) = self.room {
            let free = language.size(free);
            let (status, text) = match room {
                Room::Low => (
                    Status::NeedsYou,
                    tr!(language, "shell-disk-low", free = free),
                ),
                Room::Critical => (
                    Status::Failed,
                    tr!(language, "shell-disk-critical", free = free),
                ),
            };
            push(status, text, None, Action::Settings(SettingsTab::Images));
        }
        if let Some((severity, alert)) = &self.alert {
            let (status, label) = match severity {
                GuiderAlertSeverity::Info => (Status::Idle, language.t("shell-guiding-info")),
                GuiderAlertSeverity::Warning => {
                    (Status::NeedsYou, language.t("shell-guiding-alert"))
                }
                GuiderAlertSeverity::Critical => {
                    (Status::Failed, language.t("shell-critical-guiding-alert"))
                }
            };
            let text = format!("{label}: {alert}");
            let hint = tr!(language, "shell-open-incidents", alert = text.as_str());
            push(
                status,
                text,
                Some(hint),
                Action::Guiding(GuidingTab::Incidents),
            );
        }
        if self.sequence {
            push(
                Status::Running,
                language.t("shell-job-sequence-run").to_owned(),
                None,
                Action::Open(Area::Sequence),
            );
        }
        if let Some(rms) = self.rms {
            push(
                Status::Running,
                tr!(
                    language,
                    "shell-guiding-rms",
                    rms = language.decimal(rms, 2)
                ),
                None,
                Action::Guiding(GuidingTab::Live),
            );
        }
        if let Some(job) = &self.job {
            push(Status::Running, job.clone(), None, Action::ToggleJobs);
        }
        if let Some((status, text)) = &self.group {
            push(
                *status,
                text.clone(),
                Some(language.t("group-chip-open").to_owned()),
                Action::OpenGroup,
            );
        }
        items
    }
}

/// Draw the chips into the room left in a right-to-left row. A chip is cut to that room, and
/// chips that no longer fit are left out, the least urgent first.
pub(crate) fn show(ui: &mut egui::Ui, chips: &Chips, language: Language) -> Option<Action> {
    let least = theme::tokens(ui.ctx()).size.field_width[0];
    let mut action = None;
    for item in chips.items(language) {
        let room = ui.available_width() - ui.spacing().item_spacing.x;
        if room < least {
            break;
        }
        let response = ui.add(
            Chip::new(item.status, &item.text)
                .clickable(true)
                .max_width(room),
        );
        if response
            .on_hover_text(item.hint.as_deref().unwrap_or(&item.text))
            .clicked()
        {
            action = Some(item.action);
        }
    }
    action
}
