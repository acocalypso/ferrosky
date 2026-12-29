// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::{
    DevicesSummaryDto, FilterChoice, FlatEntryRequest, FlatMode, Language, MAX_COUNT, RichText,
    egui,
};
use crate::theme::components::{Severity, named, status_text};

pub(super) enum RowAction {
    None,
    Remove,
    Up,
    Down,
}

const MODES: [(FlatMode, &str); 5] = [
    (FlatMode::AutoExposure, "flats-mode-auto-exposure"),
    (FlatMode::AutoBrightness, "flats-mode-auto-brightness"),
    (FlatMode::Sky, "flats-mode-sky"),
    (FlatMode::Trained, "flats-mode-trained"),
    (FlatMode::TrainedDark, "flats-mode-trained-dark"),
];

pub(super) fn mode_label(mode: FlatMode, language: Language) -> &'static str {
    MODES
        .iter()
        .find(|(item, _)| *item == mode)
        .map_or("?", |(_, id)| language.t(id))
}

/// One line of the run list. Simple mode: filter, mode, frames and a dark-flats switch;
/// advanced mode adds camera settings, the target level and the search bounds.
pub(super) fn row_editor(
    ui: &mut egui::Ui,
    language: Language,
    advanced: bool,
    filters: &[FilterChoice],
    entry: &mut FlatEntryRequest,
    index: usize,
    rows: usize,
) -> RowAction {
    let mut action = RowAction::None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(format!("{}", index + 1)).strong());
        let current = language.t("flats-filter-in-beam");
        let list = egui::ComboBox::from_id_salt("filter")
            .width(150.0)
            .selected_text(entry.filter.as_deref().unwrap_or(current))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut entry.filter, None, current);
                for filter in filters {
                    let selected = entry.filter.as_deref() == Some(filter.name.as_str());
                    if ui.selectable_label(selected, &filter.name).clicked() {
                        entry.filter = Some(filter.name.clone());
                        if let Some(defaults) = &filter.defaults {
                            defaults.apply(entry);
                        }
                    }
                }
            });
        named(list.response, language.t("sequence-filter"));
        let list = egui::ComboBox::from_id_salt("mode")
            .width(210.0)
            .selected_text(mode_label(entry.mode, language))
            .show_ui(ui, |ui| {
                for (mode, id) in MODES {
                    if mode == FlatMode::TrainedDark && !advanced && entry.mode != mode {
                        continue;
                    }
                    ui.selectable_value(&mut entry.mode, mode, language.t(id));
                }
            });
        named(list.response, language.t("flats-mode"));
        let label = ui.label(language.t("guide-log-frames"));
        let before = entry.count;
        ui.add(
            crate::theme::components::number_drag(&mut entry.count)
                .range(1..=MAX_COUNT)
                .speed(0.2),
        )
        .labelled_by(label.id);
        if entry.mode == FlatMode::TrainedDark {
            entry.dark_count = 0;
        } else if advanced {
            let label = ui.label(language.t("flats-dark-flats"));
            ui.add(
                crate::theme::components::number_drag(&mut entry.dark_count)
                    .range(0..=MAX_COUNT)
                    .speed(0.2),
            )
            .labelled_by(label.id);
        } else {
            let mut darks = entry.dark_count > 0;
            if ui
                .checkbox(&mut darks, language.t("flats-dark-flats"))
                .on_hover_text(language.t("flats-as-many-dark-flats-as-flats-with-same"))
                .changed()
            {
                entry.dark_count = if darks { entry.count } else { 0 };
            } else if darks && entry.count != before {
                entry.dark_count = entry.count;
            }
        }
    });
    ui.horizontal_wrapped(|ui| {
        if advanced {
            if ui
                .add_enabled(index > 0, egui::Button::new(language.t("sequence-move-up")))
                .clicked()
            {
                action = RowAction::Up;
            }
            if ui
                .add_enabled(
                    index + 1 < rows,
                    egui::Button::new(language.t("sequence-move-down")),
                )
                .clicked()
            {
                action = RowAction::Down;
            }
        }
        if ui.button(language.t("flats-remove-line")).clicked() {
            action = RowAction::Remove;
        }
    });
    if advanced {
        advanced_row(ui, language, entry);
    }
    action
}

/// Largest gain and offset; the gain of a DSLR is its ISO value.
const MAX_GAIN: i32 = 1_000_000;

/// Camera settings, target level and search bounds of a line (advanced mode).
fn advanced_row(ui: &mut egui::Ui, language: Language, entry: &mut FlatEntryRequest) {
    ui.horizontal_wrapped(|ui| {
        optional_u32(ui, "Bin", &mut entry.binning, 1, 1..=8);
        optional_i32(
            ui,
            language.t("sequence-gain"),
            &mut entry.gain,
            0,
            0..=MAX_GAIN,
        );
        optional_i32(
            ui,
            language.t("sequence-offset"),
            &mut entry.offset,
            0,
            0..=MAX_GAIN,
        );
        ui.separator();
        ui.label(language.t("sequence-target"));
        percent(ui, &mut entry.target_fraction);
        ui.label("±");
        percent(ui, &mut entry.tolerance_fraction);
    });
    ui.horizontal_wrapped(|ui| match entry.mode {
        FlatMode::AutoExposure | FlatMode::Sky => {
            if entry.mode == FlatMode::AutoExposure {
                optional_u32(
                    ui,
                    language.t("flats-brightness"),
                    &mut entry.brightness,
                    100,
                    0..=u32::from(u16::MAX),
                );
            }
            optional_seconds(ui, language.t("flats-start"), &mut entry.exposure_s, 1.0);
            optional_seconds(ui, "Min", &mut entry.min_exposure_s, 0.01);
            optional_seconds(ui, "Max", &mut entry.max_exposure_s, 20.0);
        }
        FlatMode::AutoBrightness => {
            optional_seconds(
                ui,
                language.t("guide-log-exposure"),
                &mut entry.exposure_s,
                1.0,
            );
            optional_u32(
                ui,
                language.t("flats-start-brightness"),
                &mut entry.brightness,
                100,
                0..=u32::from(u16::MAX),
            );
            optional_u32(
                ui,
                "Min",
                &mut entry.min_brightness,
                0,
                0..=u32::from(u16::MAX),
            );
            optional_u32(
                ui,
                "Max",
                &mut entry.max_brightness,
                255,
                0..=u32::from(u16::MAX),
            );
        }
        FlatMode::Trained | FlatMode::TrainedDark => {
            ui.label(language.t("flats-uses-stored-exposure-this-filter-camera"));
        }
    });
}

fn optional_u32(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<u32>,
    fallback: u32,
    range: std::ops::RangeInclusive<u32>,
) {
    let mut set = value.is_some();
    if ui.checkbox(&mut set, label).changed() {
        *value = set.then_some(value.unwrap_or(fallback));
    }
    if let Some(value) = value {
        ui.add(
            crate::theme::components::number_drag(value)
                .range(range)
                .speed(0.5),
        );
    }
}

fn optional_i32(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut Option<i32>,
    fallback: i32,
    range: std::ops::RangeInclusive<i32>,
) {
    let mut set = value.is_some();
    if ui.checkbox(&mut set, label).changed() {
        *value = set.then_some(value.unwrap_or(fallback));
    }
    if let Some(value) = value {
        ui.add(
            crate::theme::components::number_drag(value)
                .range(range)
                .speed(0.5),
        );
    }
}

fn optional_seconds(ui: &mut egui::Ui, label: &str, value: &mut Option<f64>, fallback: f64) {
    let mut set = value.is_some();
    if ui.checkbox(&mut set, label).changed() {
        *value = set.then_some(value.unwrap_or(fallback));
    }
    if let Some(value) = value {
        ui.add(
            crate::theme::components::number_drag(value)
                .range(0.001..=3600.0)
                .speed(0.01)
                .suffix(" s"),
        );
    }
}

/// A fraction edited as a whole percentage.
fn percent(ui: &mut egui::Ui, fraction: &mut f64) {
    let mut value = (*fraction * 100.0).round();
    if ui
        .add(
            crate::theme::components::number_drag(&mut value)
                .range(1.0..=99.0)
                .speed(0.5)
                .suffix(" %"),
        )
        .changed()
    {
        *fraction = value / 100.0;
    }
}

/// What the run lacks before it can start, from the device summary.
pub(super) fn equipment_hints(
    ui: &mut egui::Ui,
    language: Language,
    devices: &DevicesSummaryDto,
    rows: &[FlatEntryRequest],
) -> bool {
    let mut ready = true;
    if !devices.camera.connected {
        ready = false;
        status_text(
            ui,
            Severity::Warning,
            language.t("flats-connect-camera-first"),
        );
    }
    if devices.safety_monitor.device_id.is_some()
        && !devices.safety_monitor.connected
        && rows.iter().any(|entry| entry.mode == FlatMode::Sky)
    {
        ready = false;
        status_text(
            ui,
            Severity::Warning,
            language.t("flats-connect-configured-safety-monitor-before"),
        );
    }
    if !devices.flat_device.connected && rows.iter().any(|entry| entry.mode.needs_panel()) {
        ready = false;
        status_text(
            ui,
            Severity::Warning,
            language.t("flats-connect-flat-panel-choose-sky-flats-each"),
        );
    }
    if !devices.filter_wheel.connected && rows.iter().any(|entry| entry.filter.is_some()) {
        ready = false;
        status_text(
            ui,
            Severity::Warning,
            language.t("flats-no-filter-wheel-connected-lines-with"),
        );
    }
    ready
}
