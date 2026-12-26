// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The device list of the Rig page: the user's own devices, then the entry to add one.

use super::Page;
use crate::theme::{
    self,
    components::{Button, Card, DeviceRow, Glyph, Status},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::DeviceKindDto as Kind;

/// The state a row shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RowState {
    /// A device is chosen but not connected.
    Disconnected,
    /// A connect job is running.
    Connecting,
    /// Connected.
    Connected,
    /// The device reports a fault.
    Fault,
}

impl RowState {
    /// The mark of the state.
    fn status(self) -> Status {
        match self {
            Self::Disconnected => Status::Idle,
            Self::Connecting => Status::Running,
            Self::Connected => Status::Done,
            Self::Fault => Status::Failed,
        }
    }

    /// The state in words.
    pub(super) fn words(self, language: Language) -> &'static str {
        language.t(match self {
            Self::Disconnected => "rig-state-disconnected",
            Self::Connecting => "rig-state-connecting",
            Self::Connected => "rig-state-connected",
            Self::Fault => "rig-state-fault",
        })
    }
}

/// One row to draw.
pub(super) struct Row {
    /// The slot.
    pub(super) kind: Kind,
    /// The kind in words.
    pub(super) label: &'static str,
    /// The device name.
    pub(super) detail: String,
    /// The most useful live value, else the state in words.
    pub(super) value: String,
    /// The state.
    pub(super) state: RowState,
}

/// The slots of the "Imaging" group.
pub(super) const IMAGING: [Kind; 6] = [
    Kind::Camera,
    Kind::Mount,
    Kind::Focuser,
    Kind::FilterWheel,
    Kind::GuideCamera,
    Kind::Guider,
];

/// The slots of the "Observatory" group.
pub(super) const OBSERVATORY: [Kind; 6] = [
    Kind::Rotator,
    Kind::Dome,
    Kind::FlatDevice,
    Kind::Switch,
    Kind::Weather,
    Kind::SafetyMonitor,
];

/// Draw the list. Returns the page the user chose with the pointer or the keyboard. In a
/// `compact` list the value takes the place of the device name.
pub(super) fn show(
    ui: &mut egui::Ui,
    rows: &[Row],
    selected: Page,
    compact: bool,
    language: Language,
) -> Option<Page> {
    let mut chosen = None;
    Card::new().fill_width().show(ui, |ui| {
        let tokens = theme::tokens(ui.ctx());
        ui.spacing_mut().item_spacing.y = tokens.space.inline / 2.0;
        for kind in IMAGING.into_iter().chain(OBSERVATORY) {
            let Some(row) = rows.iter().find(|row| row.kind == kind) else {
                continue;
            };
            let detail = if compact { &row.value } else { &row.detail };
            let mut widget = DeviceRow::new(
                Glyph::of_device(kind),
                row.label,
                detail,
                row.state.status(),
            )
            .state_words(row.state.words(language))
            .selected(selected == Page::Device(kind));
            if !compact {
                widget = widget.value(&row.value);
            }
            let response = ui.push_id(kind, |ui| widget.show(ui)).inner;
            // A press, Enter and moving the focus with the arrow keys all select the row.
            if response.clicked() || response.gained_focus() {
                chosen = Some(Page::Device(kind));
            }
        }
        ui.add_space(tokens.space.inline);
        // As wide as the rows: the label wraps instead of pushing the card out of the list.
        let add = Button::secondary(language.t("rig-add-device"))
            .active(selected == Page::Add)
            .width(ui.available_width());
        if ui.add(add).clicked() {
            chosen = Some(Page::Add);
        }
    });
    chosen
}
