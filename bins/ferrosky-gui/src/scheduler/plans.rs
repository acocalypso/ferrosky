// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Saved night plans: save the projects under a name, bring them back, or start with an example.

use super::{Button, Language, Request, Uuid, egui};
use crate::i18n::tr;
use crate::theme::components::{Card, FieldWidth, input};
use eframe::egui::RichText;
use ferrosky_scheduler::wire::PlanSummary;

/// The page of saved plans.
#[derive(Default)]
pub(super) struct View {
    name: String,
    pub(super) list: Option<Vec<PlanSummary>>,
    /// The plan whose removal waits for a second press.
    delete: Option<Uuid>,
}

pub(super) enum Action {
    Back,
    Request(Request),
}

/// The button that saves and loads the example; also offered while there is no project at all.
pub(super) fn example(ui: &mut egui::Ui, l: Language) -> Option<Request> {
    ui.add(Button::secondary(l.t("scheduler-plan-example")))
        .on_hover_text(l.t("scheduler-plan-example-help"))
        .clicked()
        .then(|| Request::ExamplePlan(l.t("scheduler-plan-example-name").to_owned()))
}

impl View {
    /// `projects` is false while there is nothing to save.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        l: Language,
        projects: bool,
    ) -> Option<Action> {
        let mut action = None;
        let muted = crate::theme::tokens(ui.ctx()).color.ink_muted;
        if ui.add(Button::secondary(l.t("scheduler-back"))).clicked() {
            action = Some(Action::Back);
        }
        Card::new()
            .fill_width()
            .title(l.t("scheduler-plan-save-title"))
            .show(ui, |ui| {
                let label = ui.label(l.t("scheduler-plan-name"));
                ui.horizontal_wrapped(|ui| {
                    let field = ui
                        .add(
                            input(
                                ui,
                                &mut self.name,
                                FieldWidth::Wide,
                                l.t("scheduler-plan-name-hint"),
                            )
                            .char_limit(200),
                        )
                        .labelled_by(label.id);
                    let ready = projects && !self.name.trim().is_empty();
                    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let save = ui
                        .add_enabled(ready, Button::primary(l.t("scheduler-plan-save")))
                        .clicked();
                    if save || (enter && ready) {
                        let name = self.name.trim().to_owned();
                        action = Some(Action::Request(Request::SavePlan(name)));
                    }
                });
                ui.label(
                    RichText::new(l.t(if projects {
                        "scheduler-plan-save-help"
                    } else {
                        "scheduler-plan-nothing"
                    }))
                    .color(muted),
                );
            });
        Card::new()
            .fill_width()
            .title(l.t("scheduler-plans"))
            .show(ui, |ui| {
                ui.label(RichText::new(l.t("scheduler-plan-load-help")).color(muted));
                if let Some(list) = &self.list {
                    if list.is_empty() {
                        ui.label(l.t("scheduler-plan-none"));
                    }
                    for plan in list {
                        ui.separator();
                        if let Some(request) = row(ui, l, plan, &mut self.delete) {
                            action = Some(Action::Request(request));
                        }
                    }
                }
                ui.separator();
                if let Some(request) = example(ui, l) {
                    action = Some(Action::Request(request));
                }
                ui.label(RichText::new(l.t("scheduler-plan-example-help")).color(muted));
            });
        action
    }
}

fn row(
    ui: &mut egui::Ui,
    l: Language,
    plan: &PlanSummary,
    delete: &mut Option<Uuid>,
) -> Option<Request> {
    let mut request = None;
    let muted = crate::theme::tokens(ui.ctx()).color.ink_muted;
    ui.push_id(plan.id, |ui| {
        ui.strong(&plan.name);
        let saved = plan
            .saved_at
            .to_zoned_datetime(jiff::tz::TimeZone::system());
        ui.label(
            RichText::new(tr!(
                l,
                "scheduler-plan-facts",
                date = saved.strftime("%Y-%m-%d %H:%M").to_string(),
                targets = plan.targets.join(", ")
            ))
            .color(muted),
        );
        ui.horizontal_wrapped(|ui| {
            let load = Button::primary(l.t("scheduler-plan-load")).accessible_name(tr!(
                l,
                "scheduler-plan-load-named",
                name = plan.name.as_str()
            ));
            if ui.add(load).clicked() {
                request = Some(Request::LoadPlan(plan.id));
            }
            if *delete == Some(plan.id) {
                if ui
                    .add(Button::danger(l.t("scheduler-plan-delete-yes")))
                    .clicked()
                {
                    *delete = None;
                    request = Some(Request::DeletePlan(plan.id));
                }
                if ui.add(Button::secondary(l.t("scheduler-cancel"))).clicked() {
                    *delete = None;
                }
            } else if ui
                .add(
                    Button::quiet(l.t("scheduler-plan-delete")).accessible_name(tr!(
                        l,
                        "scheduler-plan-delete-named",
                        name = plan.name.as_str()
                    )),
                )
                .clicked()
            {
                *delete = Some(plan.id);
            }
        });
    });
    request
}
