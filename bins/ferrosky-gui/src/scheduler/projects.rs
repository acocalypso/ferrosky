// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Project priorities and per-target progress.

use super::{Button, Language, Preview, Request, Snapshot, Uuid, editor::Draft, egui};
use crate::i18n::tr;
use crate::theme::components::{Card, Severity, TitleLevel, progress_thin, status_text, title};
use eframe::egui::RichText;
use ferrosky_scheduler::store::StoredProject;

pub(super) enum Action {
    Edit(Box<Draft>),
    Request(Request),
}

pub(super) fn order(projects: &[StoredProject], from: usize, to: usize) -> Request {
    let mut ids = projects.iter().map(|s| s.project.id).collect::<Vec<Uuid>>();
    let moved = ids.remove(from);
    ids.insert(to, moved);
    Request::Order(ids)
}

/// Two columns of projects need at least this many body text heights.
const TWO_COLUMNS: f32 = 70.;

pub(super) fn show(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    preview: Option<&Preview>,
    chart: Option<&super::visibility::Chart>,
    delete: &mut Option<Uuid>,
) -> Option<Action> {
    let mut result = None;
    let muted = crate::theme::tokens(ui.ctx()).color.ink_muted;
    title(ui, TitleLevel::Section, l.t("scheduler-projects"));
    if data.projects.len() > 1 {
        ui.label(RichText::new(l.t("scheduler-order-help")).color(muted));
    }
    let wide = ui.available_width() > ui.text_style_height(&egui::TextStyle::Body) * TWO_COLUMNS;
    let columns = if wide && data.projects.len() > 1 {
        2
    } else {
        1
    };
    ui.columns(columns, |ui| {
        for (i, stored) in data.projects.iter().enumerate() {
            let ui = &mut ui[i % columns];
            ui.push_id(stored.project.id, |ui| {
                let card = Card::new().fill_width().show(ui, |ui| {
                    header(ui, l, data, i, delete).or_else(|| {
                        if let Some(text) = preview.and_then(|v| nights(l, v, stored)) {
                            ui.label(RichText::new(text).color(muted));
                        }
                        targets(ui, l, data, stored, chart)
                    })
                });
                if card.inner.is_some() {
                    result = card.inner;
                }
                if let Some(id) = card.response.dnd_release_payload::<Uuid>()
                    && let Some(from) = data.projects.iter().position(|v| v.project.id == *id)
                    && from != i
                {
                    result = Some(Action::Request(order(&data.projects, from, i)));
                }
            });
        }
    });
    result
}

/// How long a project still takes; nothing for a project that is switched off.
fn nights(l: Language, preview: &Preview, stored: &StoredProject) -> Option<String> {
    let estimate = preview
        .estimates
        .iter()
        .find(|e| e.project_id == stored.project.id)?;
    let nights = estimate.nights.filter(|_| stored.project.enabled)?;
    Some(if nights == 0 {
        l.t("scheduler-reject-complete").to_owned()
    } else {
        tr!(l, "scheduler-nights", count = nights)
    })
}

/// Name and switch of the project, its place in the order, and what can be done with it.
fn header(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    i: usize,
    delete: &mut Option<Uuid>,
) -> Option<Action> {
    let mut result = None;
    let stored = &data.projects[i];
    let p = &stored.project;
    let tag = format!("\"{}\"", stored.revision);
    let mut enabled = p.enabled;
    let name = RichText::new(format!("{}. {}", i + 1, p.name)).strong();
    if ui.checkbox(&mut enabled, name).changed() {
        let mut project = p.clone();
        project.enabled = enabled;
        result = Some(Action::Request(Request::Save(
            Box::new(project),
            Some(tag.clone()),
        )));
    }
    if *delete == Some(p.id) {
        let active = data
            .status
            .visit
            .as_ref()
            .is_some_and(|visit| data.status.running && visit.project_id == p.id);
        if active {
            status_text(ui, Severity::Warning, l.t("error-scheduler-project-active"));
        } else {
            status_text(ui, Severity::Warning, l.t("scheduler-delete-help"));
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!active, Button::danger(l.t("scheduler-delete-yes")))
                .clicked()
            {
                result = Some(Action::Request(Request::Delete(p.id, tag.clone())));
            }
            if ui.add(Button::secondary(l.t("scheduler-cancel"))).clicked() {
                *delete = None;
            }
        });
        return result;
    }
    ui.horizontal_wrapped(|ui| {
        if ui.add(Button::secondary(l.t("scheduler-edit"))).clicked() {
            result = Some(Action::Edit(Box::new(Draft {
                pickers: std::collections::HashMap::new(),
                project: p.clone(),
                etag: Some(tag.clone()),
            })));
        }
        if data.projects.len() > 1 {
            let handle = ui
                .add(Button::quiet(l.t("scheduler-rank")))
                .interact(egui::Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Grab);
            if handle.drag_started() {
                handle.dnd_set_drag_payload(p.id);
            }
            for (key, label, to) in [
                (egui::Key::ArrowUp, l.t("scheduler-up"), i.checked_sub(1)),
                (
                    egui::Key::ArrowDown,
                    l.t("scheduler-down"),
                    (i + 1 < data.projects.len()).then_some(i + 1),
                ),
            ] {
                let pressed = ui.add_enabled(to.is_some(), Button::quiet(label)).clicked();
                if let Some(to) = to
                    && (pressed
                        || handle.has_focus()
                            && ui.input_mut(|input| input.consume_key(egui::Modifiers::ALT, key)))
                {
                    result = Some(Action::Request(order(&data.projects, i, to)));
                }
            }
        }
        let remove = Button::quiet(l.t("scheduler-delete")).accessible_name(tr!(
            l,
            "scheduler-delete-named",
            name = p.name.as_str()
        ));
        if ui.add(remove).clicked() {
            *delete = Some(p.id);
        }
    });
    result
}

fn targets(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    stored: &StoredProject,
    chart: Option<&super::visibility::Chart>,
) -> Option<Action> {
    let mut result = None;
    let p = &stored.project;
    for target in &p.targets {
        ui.push_id(target.id, |ui| {
            let progress = data
                .progress
                .get(&p.id)
                .and_then(|v| v.iter().find(|t| t.target_id == target.id));
            let percent = progress.map_or(0., |t| t.percent);
            let text = format!("{}   {percent:.0}%", target.name);
            // Done, as a bar over the name and the number.
            progress_thin(ui, percent as f32 / 100., None);
            egui::CollapsingHeader::new(text)
                .id_salt("goals")
                .default_open(data.projects.len() <= 3 && p.targets.len() <= 3)
                .show(ui, |ui| {
                    if let Some(plot) = chart.filter(|c| c.id == target.id) {
                        ui.push_id("visibility-chart", |ui| plot.show(ui, l));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(Button::quiet(l.t("scheduler-visibility"))).clicked() {
                            result = Some(Action::Request(Request::Chart(
                                target.id,
                                Box::new(p.clone()),
                            )));
                        }
                        if ui
                            .add_enabled(
                                p.enabled && target.enabled,
                                Button::secondary(l.t("scheduler-pin")),
                            )
                            .clicked()
                        {
                            result = Some(Action::Request(Request::Pin(target.id)));
                        }
                        if ui
                            .add_enabled(
                                !data.status.skipped.contains(&target.id),
                                Button::quiet(l.t("scheduler-skip")),
                            )
                            .clicked()
                        {
                            result = Some(Action::Request(Request::Skip(target.id)));
                        }
                    });
                    if !(p.enabled && target.enabled) {
                        ui.weak(l.t("scheduler-pin-disabled"));
                    } else if data.status.skipped.contains(&target.id) {
                        ui.weak(l.t("scheduler-skipped-tonight"));
                    }
                    if let Some(t) = progress
                        && let Some(req) = super::progress::goals(ui, l, p.id, target, t)
                    {
                        result = Some(Action::Request(req));
                    }
                });
        });
    }
    result
}
