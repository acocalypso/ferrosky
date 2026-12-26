// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Project priorities and per-target progress.

use super::{Button, Language, Preview, Request, Snapshot, Uuid, editor::Draft, egui};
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

pub(super) fn show(
    ui: &mut egui::Ui,
    l: Language,
    data: &Snapshot,
    preview: Option<&Preview>,
    chart: Option<&super::visibility::Chart>,
) -> Option<Action> {
    let mut result = None;
    ui.separator();
    ui.strong(l.t("scheduler-projects"));
    ui.label(l.t("scheduler-order-help"));
    for (i, stored) in data.projects.iter().enumerate() {
        let p = &stored.project;
        let draft = || Draft {
            pickers: std::collections::HashMap::new(),
            project: p.clone(),
            etag: Some(format!("\"{}\"", stored.revision)),
        };
        ui.push_id(p.id, |ui| {
            let row = ui
                .horizontal_wrapped(|ui| {
                    let mut enabled = p.enabled;
                    if ui
                        .checkbox(&mut enabled, format!("{}. {}", i + 1, p.name))
                        .changed()
                    {
                        let mut d = draft();
                        d.project.enabled = enabled;
                        result = Some(Action::Request(Request::Save(Box::new(d.project), d.etag)));
                    }
                    let handle = ui
                        .add(Button::quiet(l.t("scheduler-rank")))
                        .interact(egui::Sense::click_and_drag());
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
                                    && ui.input_mut(|input| {
                                        input.consume_key(egui::Modifiers::ALT, key)
                                    }))
                        {
                            result = Some(Action::Request(order(&data.projects, i, to)));
                        }
                    }
                    if ui.add(Button::secondary(l.t("scheduler-edit"))).clicked() {
                        result = Some(Action::Edit(Box::new(draft())));
                    }
                })
                .response;
            if let Some(id) = row.dnd_release_payload::<Uuid>()
                && let Some(from) = data.projects.iter().position(|v| v.project.id == *id)
                && from != i
            {
                result = Some(Action::Request(order(&data.projects, from, i)));
            }
            if let Some(n) = preview
                .and_then(|v| v.estimates.iter().find(|e| e.project_id == p.id))
                .and_then(|e| e.nights)
            {
                ui.label(format!("{} {n}", l.t("scheduler-nights")));
            }
            if let Some(action) = targets(ui, l, data, stored, chart) {
                result = Some(action);
            }
            ui.separator();
        });
    }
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
