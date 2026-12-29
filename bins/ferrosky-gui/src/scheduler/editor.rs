// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Edits stay local until the daemon accepts a conditional save.

use super::{Button, Language, egui};
use ferrosky_scheduler::model::{ExposureGoal, ExposureOrder, Project, SchedTarget, Twilight};

/// Longest name of a project or target the daemon takes.
const NAME_LIMIT: usize = 200;

pub(super) struct Draft {
    pub pickers: std::collections::HashMap<ferrosky_proto::Uuid, crate::targets::Picker>,
    pub project: Project,
    pub etag: Option<String>,
}
pub(super) enum Action {
    Search(ferrosky_proto::Uuid, crate::targets::Search),
    Save,
    Cancel,
    None,
}

impl Draft {
    pub fn new() -> Result<Self, serde_json::Error> {
        let project = serde_json::from_value(
            serde_json::json!({"name":"","targets":[{"name":"","coordinates":{"raDeg":0.0,"decDeg":0.0},"goals":[{"wanted":10,"exposureS":60.0}]}]}),
        )?;
        Ok(Self {
            pickers: std::collections::HashMap::new(),
            project,
            etag: None,
        })
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        l: Language,
        data: Option<&super::Snapshot>,
    ) -> Action {
        let mut action = Action::None;
        let issues = self.project.validate();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(issues.is_empty(), Button::primary(l.t("scheduler-save")))
                .clicked()
            {
                action = Action::Save;
            }
            if ui.add(Button::secondary(l.t("scheduler-cancel"))).clicked() {
                action = Action::Cancel;
            }
            if let Some(issue) = issues.first() {
                if issue.pointer.ends_with("/name") {
                    ui.label(l.t("scheduler-name-required"));
                } else {
                    let field = issue.pointer.rsplit('/').next().unwrap_or_default();
                    let item = ferrosky_proto::ValidationErrorItem::new(
                        &issue.pointer,
                        issue.message.clone(),
                    );
                    let why = crate::i18n::refused_value_text(&item, l);
                    ui.label(format!("{field}: {why}"));
                }
            }
        });
        ui.separator();
        if matches!(action, Action::None) {
            return egui::ScrollArea::vertical()
                .id_salt(("scheduler-editor", self.project.id))
                .show(ui, |ui| {
                    let result = self.fields(ui, l, data);
                    super::reveal_focus(ui);
                    result
                })
                .inner;
        }
        action
    }

    fn fields(&mut self, ui: &mut egui::Ui, l: Language, data: Option<&super::Snapshot>) -> Action {
        let mut action = Action::None;
        let p = &mut self.project;
        let label = ui.label(l.t("scheduler-name"));
        ui.add(
            crate::theme::components::input(
                ui,
                &mut p.name,
                crate::theme::components::FieldWidth::Default,
                "",
            )
            .char_limit(NAME_LIMIT),
        )
        .labelled_by(label.id);
        ui.horizontal_wrapped(|ui| {
            ui.label(l.t("scheduler-minimum"));
            ui.add(
                crate::theme::components::number_drag(&mut p.minimum_time_minutes).range(1..=600),
            );
            ui.label(l.t("scheduler-altitude"));
            ui.add(
                crate::theme::components::number_drag(&mut p.constraints.min_altitude_deg)
                    .range(0.0..=89.0),
            );
            ui.checkbox(&mut p.constraints.use_horizon, l.t("scheduler-horizon"));
        });
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(
                &mut p.exposure_order,
                ExposureOrder::Batch,
                l.t("scheduler-batch"),
            );
            if ui
                .selectable_label(
                    matches!(p.exposure_order, ExposureOrder::Cycle { .. }),
                    l.t("scheduler-cycle"),
                )
                .clicked()
            {
                p.exposure_order = ExposureOrder::Cycle {
                    frames_per_switch: 1,
                };
            }
            if let ExposureOrder::Cycle { frames_per_switch } = &mut p.exposure_order {
                ui.label(l.t("scheduler-switch"));
                ui.add(crate::theme::components::number_drag(frames_per_switch).range(0..=100));
            }
            ui.selectable_value(
                &mut p.exposure_order,
                ExposureOrder::MoonTolerantFirst,
                l.t("scheduler-tolerant"),
            );
            ui.checkbox(&mut p.grading.enabled, l.t("scheduler-grading"));
        });
        let mut remove = None;
        ui.collapsing(l.t("scheduler-limits"), |ui| limits(ui, l, p));
        let multiple = p.targets.len() > 1;
        for (i, t) in p.targets.iter_mut().enumerate() {
            ui.separator();
            ui.push_id(t.id, |ui| {
                let picker = self.pickers.entry(t.id).or_default();
                if let Some(search) = catalogue(ui, l, t, picker) {
                    action = Action::Search(t.id, search);
                }
                target(ui, l, t, data);
                if multiple
                    && ui
                        .add(Button::quiet(l.t("scheduler-remove-target")))
                        .clicked()
                {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            p.targets.remove(i);
        }
        if ui
            .add_enabled(
                p.targets.len() < 64,
                Button::secondary(l.t("scheduler-add-target")),
            )
            .clicked()
            && let Ok(mut draft) = Self::new()
        {
            p.targets.append(&mut draft.project.targets);
        }
        if p.targets.len() >= 64 {
            ui.weak(l.t("scheduler-target-limit"));
        }

        action
    }
}

fn catalogue(
    ui: &mut egui::Ui,
    l: Language,
    t: &mut SchedTarget,
    picker: &mut crate::targets::Picker,
) -> Option<crate::targets::Search> {
    let palette = crate::theme::tokens(ui.ctx()).theme.palette();
    match picker.show(ui, palette, l, true, true) {
        Some(crate::targets::Action::Search(search)) => return Some(search),
        Some(crate::targets::Action::Select(selected)) => {
            if let Some(coords) = selected.coordinates {
                t.name = selected.name;
                t.coordinates.ra_deg = coords.ra_deg;
                t.coordinates.dec_deg = coords.dec_deg;
                t.catalog_object_id = None;
            }
        }
        None => {}
    }
    None
}

fn target(ui: &mut egui::Ui, l: Language, t: &mut SchedTarget, data: Option<&super::Snapshot>) {
    let label = ui.label(l.t("scheduler-target"));
    ui.add(
        crate::theme::components::input(
            ui,
            &mut t.name,
            crate::theme::components::FieldWidth::Default,
            "",
        )
        .char_limit(NAME_LIMIT),
    )
    .labelled_by(label.id);
    ui.horizontal_wrapped(|ui| {
        ui.label(l.t("scheduler-ra"));
        ui.add(
            crate::theme::components::number_drag(&mut t.coordinates.ra_deg)
                .speed(0.01)
                .max_decimals(6)
                .range(0.0..=359.999_999),
        );
        ui.label(l.t("scheduler-dec"));
        ui.add(
            crate::theme::components::number_drag(&mut t.coordinates.dec_deg)
                .speed(0.01)
                .max_decimals(6)
                .range(-90.0..=90.0),
        );
    });
    let multiple = t.goals.len() > 1;
    let mut remove = None;
    for (i, g) in t.goals.iter_mut().enumerate() {
        ui.push_id(g.id, |ui| {
            goal(ui, l, g, data);
            if multiple
                && ui
                    .add(Button::quiet(l.t("scheduler-remove-goal")))
                    .clicked()
            {
                remove = Some(i);
            }
        });
    }
    if let Some(i) = remove {
        t.goals.remove(i);
    }
    if ui
        .add_enabled(
            t.goals.len() < 16,
            Button::secondary(l.t("scheduler-add-goal")),
        )
        .clicked()
        && let Ok(g) = serde_json::from_value(serde_json::json!({"wanted":10,"exposureS":60.0}))
    {
        t.goals.push(g);
    }
    if t.goals.len() >= 16 {
        ui.weak(l.t("scheduler-goal-limit"));
    }
}

fn goal(ui: &mut egui::Ui, l: Language, g: &mut ExposureGoal, data: Option<&super::Snapshot>) {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(l.t("scheduler-filter"));
        egui::ComboBox::from_id_salt("filter")
            .width(124.)
            .selected_text(g.filter.as_deref().unwrap_or(l.t("scheduler-no-filter")))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut g.filter, None, l.t("scheduler-no-filter"));
                for filter in data.into_iter().flat_map(|d| &d.filters) {
                    ui.selectable_value(&mut g.filter, Some(filter.clone()), filter);
                }
            })
            .response
            .labelled_by(label.id);
        let label = ui.label(l.t("scheduler-wanted"));
        ui.add(crate::theme::components::number_drag(&mut g.wanted).range(1..=10000))
            .labelled_by(label.id);
        let label = ui.label(l.t("scheduler-exposure"));
        ui.add(
            crate::theme::components::number_drag(&mut g.exposure_s)
                .speed(0.1)
                .range(0.001..=3600.0),
        )
        .labelled_by(label.id);
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(l.t("scheduler-twilight"));
        for (choice, label) in [
            (Twilight::Astronomical, l.t("scheduler-astro")),
            (Twilight::Nautical, l.t("scheduler-nautical")),
            (Twilight::Civil, l.t("scheduler-civil")),
            (Twilight::Any, l.t("scheduler-any")),
        ] {
            ui.selectable_value(&mut g.twilight.level, choice, label);
        }
        ui.label(l.t("scheduler-offset"));
        ui.add(
            crate::theme::components::number_drag(&mut g.twilight.offset_minutes).range(0..=120),
        );
    });
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut g.moon.enabled, l.t("scheduler-avoid"));
        if g.moon.enabled {
            ui.label(l.t("scheduler-separation"));
            ui.add(
                crate::theme::components::number_drag(&mut g.moon.separation_deg)
                    .range(0.0..=180.0),
            );
            ui.label(l.t("scheduler-moon-width"));
            ui.add(
                crate::theme::components::number_drag(&mut g.moon.width_days)
                    .speed(0.1)
                    .range(0.5..=14.),
            );
            ui.checkbox(&mut g.moon.must_be_down, l.t("scheduler-down-moon"));
            if let Some((age, alt)) = data.and_then(|d| d.moon)
                && let Some(deg) =
                    ferrosky_scheduler::sky::moon::required_separation_deg(&g.moon, age, alt)
            {
                ui.strong(format!(
                    "{} {}°",
                    l.t("scheduler-required"),
                    l.decimal(deg, 1)
                ));
            }
        }
    });
}

fn limits(ui: &mut egui::Ui, l: Language, p: &mut Project) {
    use ferrosky_scheduler::model::MeridianMode;
    let c = &mut p.constraints;
    ui.horizontal_wrapped(|ui| {
        let mut capped = c.max_altitude_deg.is_some();
        if ui.checkbox(&mut capped, l.t("scheduler-max")).changed() {
            c.max_altitude_deg = capped.then_some(90.);
        }
        if let Some(max) = &mut c.max_altitude_deg {
            ui.add(
                crate::theme::components::number_drag(max)
                    .range((c.min_altitude_deg + 0.01)..=90.0),
            );
        }
        if c.use_horizon {
            ui.label(l.t("scheduler-horizon-offset"));
            ui.add(
                crate::theme::components::number_drag(&mut c.horizon_offset_deg)
                    .range(-10.0..=30.0),
            );
        }
    });
    ui.horizontal_wrapped(|ui| {
        let mut window = matches!(c.meridian, MeridianMode::Avoid { .. });
        if ui.checkbox(&mut window, l.t("scheduler-transit")).changed() {
            c.meridian = if window {
                MeridianMode::Avoid { window_minutes: 60 }
            } else {
                MeridianMode::Flip
            };
        }
        if let MeridianMode::Avoid { window_minutes } = &mut c.meridian {
            ui.add(crate::theme::components::number_drag(window_minutes).range(1..=360));
        }
        let mut hour = c.hour_angle_h.is_some();
        if ui
            .checkbox(&mut hour, l.t("scheduler-hour-angle"))
            .changed()
        {
            c.hour_angle_h = hour.then_some([-12., 12.]);
        }
        if let Some([start, end]) = &mut c.hour_angle_h {
            ui.add(
                crate::theme::components::number_drag(start)
                    .speed(0.1)
                    .range(-12.0..=(*end - 0.1).max(-12.0)),
            );
            ui.add(
                crate::theme::components::number_drag(end)
                    .speed(0.1)
                    .range((*start + 0.1).min(12.0)..=12.0),
            );
        }
    });
    if p.grading.enabled {
        ui.horizontal_wrapped(|ui| {
            let mut reject = p.grading.max_guide_rms_arcsec.is_some();
            if ui.checkbox(&mut reject, l.t("scheduler-max-rms")).changed() {
                p.grading.max_guide_rms_arcsec = reject.then_some(1.0);
            }
            if let Some(max) = &mut p.grading.max_guide_rms_arcsec {
                ui.add(
                    crate::theme::components::number_drag(max)
                        .speed(0.01)
                        .range(0.0001..=100.0),
                );
            }
            ui.label(l.t("scheduler-samples"));
            ui.add(
                crate::theme::components::number_drag(&mut p.grading.min_samples).range(3..=100),
            );
            ui.label(l.t("scheduler-sigma"));
            ui.add(
                crate::theme::components::number_drag(&mut p.grading.sigma_k)
                    .speed(0.1)
                    .range(1.0..=10.0),
            );
        });
    }
}
