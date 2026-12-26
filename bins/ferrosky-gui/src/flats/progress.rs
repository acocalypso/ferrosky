// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use crate::i18n::tr;
use crate::theme::components::{Severity, status_text};

use super::{
    FlatEntryStatus, FlatFrameEvent, FlatItemState, FlatRunPhase, FlatRunStatus, Language, Outcome,
    Palette, PromptDto, RichText, Run, VecDeque, egui, exposure_text, mode_label, theme,
};

/// Phase headline or result banner, and the frame counter of the whole run.
pub(super) fn run_heading(ui: &mut egui::Ui, language: Language, outcome: Outcome, run: &Run) {
    let (done, total) = run.frames();
    match outcome {
        Outcome::Running => {
            let headline = run.status.as_ref().map_or_else(
                || language.t("flats-starting-flat-run").to_owned(),
                |status| phase_text(status, language),
            );
            theme::title(ui, &headline);
        }
        _ => result_banner(ui, language, outcome, run),
    }
    if total > 0 {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(tr!(
                    language,
                    "flats-run-frames",
                    done = done,
                    total = total
                ))
                .strong(),
            );
            #[allow(clippy::cast_precision_loss)]
            let fraction = done as f32 / total as f32;
            let width = ui
                .available_width()
                .min(crate::theme::tokens(ui.ctx()).size.field_width[2]);
            crate::theme::components::progress_width(ui, fraction, None, Some(width));
        });
    }
}

fn phase_text(status: &FlatRunStatus, language: Language) -> String {
    let entry = status
        .entry_index
        .and_then(|index| status.entries.get(index as usize));
    let filter = entry
        .and_then(|entry| entry.filter.clone())
        .unwrap_or_else(|| language.t("flats-current-filter").to_owned());
    let filter = filter.as_str();
    let text = match status.phase {
        FlatRunPhase::Preparing => language.t("flats-preparing").to_owned(),
        FlatRunPhase::Setup if entry.is_some_and(|e| !e.mode.needs_panel()) => {
            language.t("flats-preparing-optical-path").to_owned()
        }
        FlatRunPhase::Setup => tr!(language, "flats-setting-up-cover-light", filter = filter),
        FlatRunPhase::AwaitingCover => language.t("flats-waiting-you-cover").to_owned(),
        FlatRunPhase::Calibrating => tr!(language, "flats-finding-exposure", filter = filter),
        FlatRunPhase::Acquiring => tr!(language, "flats-taking-flats", filter = filter),
        FlatRunPhase::DarkFlats => language.t("flats-taking-dark-flats").to_owned(),
        FlatRunPhase::Cleanup => language.t("flats-finishing-run").to_owned(),
        FlatRunPhase::Finished => language.t("flats-finished").to_owned(),
    };
    match status.entry_index {
        Some(index) => tr!(
            language,
            "flats-phase-line",
            phase = text,
            line = index + 1,
            lines = status.entries.len()
        ),
        None => text,
    }
}

fn result_banner(ui: &mut egui::Ui, language: Language, outcome: Outcome, run: &Run) {
    let failed = run.status.as_ref().map_or(0, |status| {
        status
            .entries
            .iter()
            .filter(|entry| matches!(entry.state, FlatItemState::Failed | FlatItemState::Skipped))
            .count()
    });
    let lines = run.status.as_ref().map_or(0, |status| status.entries.len());
    let (title, severity) = match outcome {
        Outcome::Succeeded => (language.t("flats-flats-done").to_owned(), Severity::Success),
        Outcome::Partial => (
            tr!(
                language,
                "flats-finished-with-problems",
                failed = failed,
                lines = lines
            ),
            Severity::Warning,
        ),
        Outcome::Failed => (
            language.t("flats-flat-run-failed").to_owned(),
            Severity::Danger,
        ),
        Outcome::Cancelled => (
            language.t("flats-flat-run-was-cancelled").to_owned(),
            Severity::Warning,
        ),
        Outcome::Running => return,
    };
    let tokens = theme::tokens(ui.ctx());
    egui::Frame::group(ui.style())
        .stroke(egui::Stroke::new(
            tokens.shape.emphasis,
            severity.color(&tokens.color),
        ))
        .inner_margin(crate::theme::space(ui).stack)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            status_text(
                ui,
                severity,
                RichText::new(title)
                    .text_style(egui::TextStyle::Name(theme::TITLE.into()))
                    .strong(),
            );
            if let Some(problem) = &run.job.error
                && outcome != Outcome::Cancelled
            {
                ui.label(crate::i18n::problem_text_in(problem, language));
            }
        });
    ui.add_space(crate::theme::space(ui).inline);
}

/// The error of a run entry in the interface language: the localized reason, else the English text.
fn entry_error(entry: &FlatEntryStatus, error: &str, language: Language) -> String {
    entry
        .error_reason
        .as_deref()
        .and_then(|reason| language.error_text(reason, &entry.error_reason_args))
        .unwrap_or_else(|| error.to_owned())
}

// Only translate the known server prompts. Preserve any extra instructions
// from newer servers verbatim until the protocol supplies a setup code.
pub(crate) fn cover_text(prompt: &PromptDto, language: Language) -> (&str, &str) {
    let key = match (prompt.title.as_str(), prompt.message.as_str()) {
        ("Flat panel", "Place the flat panel over the telescope aperture, then choose Done.") => {
            "flats-cover-panel"
        }
        (
            "Open the optical path",
            "Remove the flat panel or telescope cover for sky flats, then choose Done.",
        ) => "flats-cover-open",
        (
            "Cover the telescope",
            "Cover the telescope light-tight for dark flats, then choose Done.",
        ) => "flats-cover-close",
        _ => return (&prompt.title, &prompt.message),
    };
    (language.t(key), language.t_attr(key, "message"))
}

/// The cover prompt: what to do and three large answers. Returns the chosen option index.
pub(super) fn prompt_card(
    ui: &mut egui::Ui,
    language: Language,
    prompt: &PromptDto,
    enabled: bool,
    focus: bool,
) -> Option<u32> {
    let tokens = theme::tokens(ui.ctx());
    let mut chosen = None;
    egui::Frame::group(ui.style())
        .stroke(egui::Stroke::new(
            tokens.shape.emphasis,
            tokens.color.warning,
        ))
        .inner_margin(crate::theme::space(ui).section)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            status_text(
                ui,
                Severity::Warning,
                RichText::new(language.t("flats-action-needed-at-telescope")).strong(),
            );
            let (title, message) = cover_text(prompt, language);
            ui.label(
                RichText::new(title)
                    .text_style(egui::TextStyle::Name(theme::TITLE.into()))
                    .strong(),
            );
            ui.label(message);
            ui.add_space(crate::theme::space(ui).stack);
            ui.horizontal_wrapped(|ui| {
                for (index, option) in prompt.options.iter().enumerate() {
                    let Ok(index) = u32::try_from(index) else {
                        continue;
                    };
                    let label = prompt_option_label(option, language);
                    let button = match option.as_str() {
                        "Done" => crate::theme::components::Button::primary(&label),
                        "Abort run" => crate::theme::components::Button::danger(&label),
                        _ => crate::theme::components::Button::secondary(label.clone())
                            .min_width(theme::CRITICAL_TARGET * 2.0),
                    };
                    let response = ui.add_enabled(enabled, button);
                    if focus && option == "Done" {
                        response.request_focus();
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        chosen = Some(index);
                    }
                }
            });
            ui.label(
                RichText::new(language.t("flats-done-cover-set-continue-skip-skip-lines"))
                    .small()
                    .color(tokens.color.ink_muted),
            );
        });
    chosen
}

fn prompt_option_label(option: &str, language: Language) -> String {
    match option {
        "Done" => language.t("sequence-done").to_owned(),
        "Skip" => language.t("flats-skip").to_owned(),
        "Abort run" => language.t("flats-abort-run").to_owned(),
        other => other.to_owned(),
    }
}

/// The entry being measured: ADU against the target, level gauge, exposure and brightness.
pub(super) fn live_card(
    ui: &mut egui::Ui,
    palette: Palette,
    language: Language,
    entry: &FlatEntryStatus,
    phase: FlatRunPhase,
) {
    egui::Frame::group(ui.style())
        .inner_margin(crate::theme::space(ui).stack)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(
                        entry
                            .adu
                            .map_or_else(|| "-".to_owned(), |adu| format!("{adu:.0} ADU")),
                    )
                    .text_style(egui::TextStyle::Name(theme::fonts::style::READOUT.into()))
                    .strong(),
                );
                if let Some(target) = entry.target_adu {
                    ui.label(
                        RichText::new(tr!(
                            language,
                            "flats-target-adu",
                            adu = format!("{target:.0}")
                        ))
                        .color(palette.muted),
                    );
                }
            });
            if let Some(level) = entry.level {
                level_gauge(ui, palette, language, level, target_level(entry));
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(exposure) = entry.exposure_s {
                    ui.label(tr!(
                        language,
                        "flats-live-exposure",
                        exposure = exposure_text(exposure, language)
                    ));
                    ui.separator();
                }
                if let Some(brightness) = entry.brightness {
                    ui.label(tr!(
                        language,
                        "flats-live-brightness",
                        brightness = brightness
                    ));
                    ui.separator();
                }
                if matches!(phase, FlatRunPhase::Acquiring | FlatRunPhase::DarkFlats) {
                    let (done, count) = if phase == FlatRunPhase::DarkFlats {
                        (entry.dark_frames_done, entry.dark_count)
                    } else {
                        (entry.frames_done, entry.count)
                    };
                    ui.label(
                        RichText::new(tr!(
                            language,
                            "flats-live-frame",
                            frame = (done + 1).min(count.max(1)),
                            count = count
                        ))
                        .strong(),
                    );
                    ui.separator();
                }
                ui.label(tr!(
                    language,
                    "flats-live-measurements",
                    count = entry.attempts
                ));
            });
        });
}

/// Target level (fraction of full scale) from the live ADU, level and target ADU.
fn target_level(entry: &FlatEntryStatus) -> Option<f64> {
    let (adu, level, target) = (entry.adu?, entry.level?, entry.target_adu?);
    (adu > 0.0 && level > 0.0).then_some(target * level / adu)
}

/// A 0..100 % bar with the latest level and a target mark.
fn level_gauge(
    ui: &mut egui::Ui,
    palette: Palette,
    language: Language,
    level: f64,
    target: Option<f64>,
) {
    let width = ui.available_width().min(420.0);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
    let label = target.map_or_else(
        || {
            tr!(
                language,
                "flats-level-value",
                level = language.decimal(level * 100.0, 1)
            )
        },
        |target| {
            tr!(
                language,
                "flats-level-value-target",
                level = language.decimal(level * 100.0, 1),
                target = language.decimal(target * 100.0, 1)
            )
        },
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, label.clone())
    });
    let painter = ui.painter_at(rect);
    let visuals = ui.visuals();
    let t = theme::tokens(ui.ctx());
    let radius = t.shape.radius_control;
    painter.rect_filled(rect, radius, visuals.extreme_bg_color);
    painter.rect_stroke(
        rect,
        radius,
        visuals.widgets.noninteractive.bg_stroke,
        egui::StrokeKind::Inside,
    );
    #[allow(clippy::cast_possible_truncation)]
    let x = |fraction: f64| rect.left() + rect.width() * fraction.clamp(0.0, 1.0) as f32;
    let filled = egui::Rect::from_min_max(rect.min, egui::pos2(x(level), rect.bottom()));
    painter.rect_filled(filled, radius, visuals.selection.bg_fill);
    if let Some(target) = target {
        painter.vline(
            x(target),
            rect.y_range(),
            egui::Stroke::new(t.shape.emphasis, palette.accent),
        );
    }
    painter.text(
        rect.right_center() - egui::vec2(crate::theme::space(ui).inline / 2.0, 0.0),
        egui::Align2::RIGHT_CENTER,
        format!("{} %", language.decimal(level * 100.0, 1)),
        egui::FontId::proportional(t.text.caption),
        visuals.text_color(),
    );
}

fn state_text(state: FlatItemState, language: Language) -> &'static str {
    match state {
        FlatItemState::Pending => language.t("flats-waiting"),
        FlatItemState::Running => language.t("flats-running"),
        FlatItemState::Succeeded => language.t("flats-done"),
        FlatItemState::Failed => language.t("flats-failed"),
        FlatItemState::Skipped => language.t("flats-skipped"),
        FlatItemState::Cancelled => language.t("flats-cancelled"),
    }
}

fn last_reading(entry: &FlatEntryStatus, language: Language) -> String {
    let exposure = entry
        .exposure_s
        .map_or_else(|| "-".to_owned(), |s| exposure_text(s, language));
    let adu = entry
        .adu
        .map_or_else(|| "-".to_owned(), |adu| format!("{adu:.0}"));
    format!("{exposure} / {adu}")
}

fn stacked_entries(ui: &mut egui::Ui, language: Language, status: &FlatRunStatus) {
    for (index, entry) in status.entries.iter().enumerate() {
        let current = status.entry_index.is_some_and(|i| i as usize == index)
            && status.phase != FlatRunPhase::Finished;
        let marker = if current { "> " } else { "" };
        let filter = entry
            .filter
            .as_deref()
            .unwrap_or_else(|| language.t("flats-current"));
        ui.separator();
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{marker}#{}, {filter}, {}",
                    index + 1,
                    mode_label(entry.mode, language)
                ))
                .strong(),
            )
            .wrap(),
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(language.t("flats-flats"));
            item_state(ui, language, entry.state, entry.frames_done, entry.count);
            if let Some(state) = entry.dark_state {
                ui.label(language.t("flats-dark-flats"));
                item_state(
                    ui,
                    language,
                    state,
                    entry.dark_frames_done,
                    entry.dark_count,
                );
            }
        });
        ui.label(tr!(
            language,
            "flats-last-reading",
            reading = last_reading(entry, language)
        ));
        if let Some(error) = &entry.error {
            status_text(ui, Severity::Danger, entry_error(entry, error, language));
        }
    }
}

pub(super) fn entries_table(ui: &mut egui::Ui, language: Language, status: &FlatRunStatus) {
    // Grid cells expand to the widest error or filter name in the column.
    if ui.available_width() < 960.
        || status.entries.iter().any(|entry| {
            entry.error.is_some()
                || entry
                    .filter
                    .as_ref()
                    .is_some_and(|name| name.chars().count() > 16)
        })
    {
        stacked_entries(ui, language, status);
        return;
    }
    egui::Grid::new("flat-entries")
        .num_columns(6)
        .striped(true)
        .spacing(egui::vec2(
            crate::theme::space(ui).section,
            crate::theme::space(ui).inline,
        ))
        .show(ui, |ui| {
            for heading in [
                "#",
                language.t("sequence-filter"),
                language.t("flats-mode"),
                language.t("flats-flats"),
                language.t("flats-dark-flats"),
                language.t("flats-last-exposure-adu"),
            ] {
                ui.strong(heading);
            }
            ui.end_row();
            for (index, entry) in status.entries.iter().enumerate() {
                let current = status.entry_index.is_some_and(|i| i as usize == index)
                    && status.phase != FlatRunPhase::Finished;
                let marker = if current { ">" } else { "" };
                ui.label(RichText::new(format!("{marker}{}", index + 1)).strong());
                ui.label(
                    entry
                        .filter
                        .as_deref()
                        .unwrap_or_else(|| language.t("flats-current")),
                );
                ui.label(mode_label(entry.mode, language));
                item_state(ui, language, entry.state, entry.frames_done, entry.count);
                match entry.dark_state {
                    Some(state) => item_state(
                        ui,
                        language,
                        state,
                        entry.dark_frames_done,
                        entry.dark_count,
                    ),
                    None => {
                        ui.label("-");
                    }
                }
                ui.label(last_reading(entry, language));
                ui.end_row();
                if let Some(error) = &entry.error {
                    ui.label("");
                    status_text(ui, Severity::Danger, entry_error(entry, error, language));
                    ui.end_row();
                }
            }
        });
}

fn item_state(ui: &mut egui::Ui, language: Language, state: FlatItemState, done: u32, count: u32) {
    let text = tr!(
        language,
        "flats-item-state",
        done = done,
        count = count,
        state = state_text(state, language)
    );
    if state == FlatItemState::Failed {
        status_text(ui, Severity::Danger, text);
    } else if matches!(state, FlatItemState::Skipped | FlatItemState::Cancelled) {
        status_text(ui, Severity::Warning, text);
    } else if state == FlatItemState::Running {
        ui.label(RichText::new(text).strong());
    } else {
        ui.label(text);
    }
}

pub(super) fn frame_log(
    ui: &mut egui::Ui,
    palette: Palette,
    language: Language,
    frames: &VecDeque<FlatFrameEvent>,
) {
    egui::Grid::new("flat-frames")
        .num_columns(5)
        .spacing(egui::vec2(
            crate::theme::space(ui).section,
            crate::theme::space(ui).inline / 2.0,
        ))
        .show(ui, |ui| {
            for heading in [
                language.t("flats-line-2"),
                language.t("guide-log-exposure"),
                "ADU",
                language.t("flats-level"),
                "",
            ] {
                ui.strong(heading);
            }
            ui.end_row();
            for frame in frames {
                let line = frame.entry_index + 1;
                ui.label(if frame.dark {
                    tr!(language, "flats-frame-line-dark", line = line)
                } else {
                    line.to_string()
                });
                ui.label(exposure_text(frame.exposure_s, language));
                ui.label(format!("{:.0}", frame.adu));
                ui.label(format!("{} %", language.decimal(frame.level * 100.0, 1)));
                if frame.accepted {
                    ui.label(language.t("flats-kept"));
                } else {
                    ui.colored_label(palette.muted, language.t("flats-probe"));
                }
                ui.end_row();
            }
        });
}
