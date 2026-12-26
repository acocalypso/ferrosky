// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plan and inspect an observing night. No device action runs until sequence start.

mod editor;
mod net;
mod plans;
mod progress;
mod projects;
#[cfg(test)]
pub(crate) mod tests;
mod timeline;
mod visibility;

use crate::sequence::Request as SequenceRequest;
use crate::theme::components::{Button, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::Uuid;
use ferrosky_scheduler::{preview::Preview, wire::FramePage};
use net::Snapshot;
pub(crate) use net::{Reply, Request};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct Panel {
    pub(crate) open: bool,
    language: Language,
    pending: bool,
    snapshot: Option<Snapshot>,
    next: Option<Instant>,
    error: Option<String>,
    preview: Option<Preview>,
    sky: Option<timeline::SkyStrip>,
    chart: Option<Box<visibility::Chart>>,
    edit: Option<editor::Draft>,
    frames: Option<(Uuid, Uuid, FramePage)>,
    replace: Option<String>,
    plans: Option<plans::View>,
    /// Show the night as soon as the loaded projects are here.
    preview_next: bool,
}

impl Panel {
    pub(crate) fn apply(&mut self, reply: Result<Reply, String>) {
        if matches!(reply, Ok(Reply::Status(..))) && (self.pending || self.next.is_none()) {
            return;
        }
        self.pending = false;
        self.next = Some(Instant::now() + Duration::from_secs(8));
        match reply {
            Err(e) => self.error = Some(e),
            Ok(Reply::Search(target, id, results)) => {
                if let Some(picker) = self.edit.as_mut().and_then(|d| d.pickers.get_mut(&target)) {
                    picker.apply(id, results);
                }
            }
            Ok(Reply::Snapshot(data)) => {
                self.chart = None;
                self.snapshot = Some(*data);
                if self.preview_next {
                    self.next = Some(Instant::now());
                }
            }
            Ok(Reply::Status(status, progress)) => {
                if let Some(data) = self.snapshot.as_mut() {
                    if data.status.visit.as_ref().map(|v| v.project_id)
                        == status.visit.as_ref().map(|v| v.project_id)
                    {
                        data.status = *status;
                        if let Some((id, values)) = progress {
                            data.progress.insert(id, values);
                        }
                    } else {
                        self.next = None;
                    }
                }
            }
            Ok(Reply::Chart(chart)) => {
                if chart.is_none() {
                    self.error = Some(self.language.t("scheduler-site-error").to_owned());
                }
                self.chart = chart;
            }
            Ok(Reply::Preview(preview, sky)) => {
                self.sky = sky;
                self.preview = Some(*preview);
            }
            Ok(Reply::Frames(id, goal, page)) => self.frames = Some((id, goal, page)),
            Ok(Reply::Plans(list)) => {
                self.plans.get_or_insert_default().list = Some(list);
            }
            Ok(Reply::PlanLoaded) => {
                self.plans = None;
                self.preview = None;
                self.preview_next = true;
                self.next = None;
            }
            Ok(Reply::Changed | Reply::Saved) => {
                self.edit = None;
                self.preview = None;
                self.next = None;
            }
        }
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        l: Language,
        etag: Option<String>,
    ) -> Option<SequenceRequest> {
        let mut op = None;
        self.language = l;
        let mut load = None;
        if let Some(e) = &self.error {
            status_text(ui, Severity::Danger, e);
        }
        if self.pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(l.t("scheduler-loading"));
            });
        }
        if self.edit.is_some() {
            op = self.show_draft(ui, l);
        } else {
            egui::ScrollArea::vertical()
                .id_salt("scheduler")
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add_enabled_ui(!self.pending, |ui| {
                        if let Some((id, goal, page)) = &self.frames {
                            if ui.add(Button::secondary(l.t("scheduler-back"))).clicked() {
                                self.frames = None;
                                self.next = None;
                                self.preview = None;
                                self.error = None;
                            } else {
                                op = progress::frames(ui, l, *id, *goal, page);
                            }
                        } else if let Some(view) = &mut self.plans {
                            let projects = self
                                .snapshot
                                .as_ref()
                                .is_some_and(|data| !data.projects.is_empty());
                            match view.show(ui, l, projects) {
                                Some(plans::Action::Back) => {
                                    self.plans = None;
                                    self.error = None;
                                    self.next = None;
                                }
                                Some(plans::Action::Request(request)) => op = Some(request),
                                None => {}
                            }
                        } else if let Some(tag) = &self.replace {
                            ui.label(l.t("scheduler-confirm"));
                            let mut close = false;
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled(
                                        etag.as_ref() == Some(tag),
                                        Button::primary(l.t("scheduler-replace")),
                                    )
                                    .clicked()
                                {
                                    load = Some(SequenceRequest::LoadNight {
                                        etag: tag.clone(),
                                        name: l.t("scheduler-title").to_owned(),
                                    });
                                    close = true;
                                }
                                if ui.add(Button::secondary(l.t("scheduler-cancel"))).clicked() {
                                    close = true;
                                }
                            });
                            if close {
                                self.replace = None;
                            }
                        } else {
                            op = self.overview(ui, l, etag);
                        }
                    });
                    reveal_focus(ui);
                });
        }
        if op.is_none()
            && !self.pending
            && self.edit.is_none()
            && self.frames.is_none()
            && self.replace.is_none()
            && self.plans.is_none()
            && self.error.is_none()
            && load.is_none()
            && self.next.is_none_or(|t| Instant::now() >= t)
        {
            op = Some(if self.snapshot.is_none() || self.next.is_none() {
                Request::Refresh
            } else if std::mem::take(&mut self.preview_next) {
                Request::Preview
            } else {
                Request::Status
            });
        }
        if let Some(req) = op {
            self.pending = !matches!(req, Request::Status);
            self.next = Some(Instant::now() + Duration::from_secs(30));
            self.error = None;
            return Some(SequenceRequest::Night(req));
        }
        load
    }

    fn overview(
        &mut self,
        ui: &mut egui::Ui,
        l: Language,
        etag: Option<String>,
    ) -> Option<Request> {
        let mut op = None;
        let enabled = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.projects.iter().any(|p| p.project.enabled));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(enabled, Button::primary(l.t("scheduler-preview")))
                .clicked()
            {
                op = Some(Request::Preview);
            }
            if ui
                .add_enabled(
                    enabled && etag.is_some(),
                    Button::secondary(l.t("scheduler-build")),
                )
                .clicked()
            {
                self.replace = etag;
            }
            if ui.add(Button::secondary(l.t("scheduler-new"))).clicked() {
                match editor::Draft::new() {
                    Ok(draft) => self.edit = Some(draft),
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            if ui.add(Button::secondary(l.t("scheduler-plans"))).clicked() {
                self.plans = Some(plans::View::default());
                op = Some(Request::Plans);
            }
            if ui.add(Button::quiet(l.t("scheduler-refresh"))).clicked() {
                self.preview = None;
                op = Some(Request::Refresh);
            }
        });
        let Some(data) = &self.snapshot else {
            return op;
        };
        if data.projects.is_empty() {
            ui.label(l.t("scheduler-empty"));
            ui.label(l.t("scheduler-plan-example-help"));
            return plans::example(ui, l).or(op);
        }
        if let Some(preview) = &self.preview {
            timeline::show(ui, l, data, preview, self.sky.as_ref());
            if ui
                .add(Button::quiet(l.t("scheduler-close-preview")))
                .clicked()
            {
                self.preview = None;
            }
        } else if let Some(outcome) = &data.status.last {
            timeline::why(ui, l, data, outcome);
        }
        if data.status.pin_next.is_some() && ui.add(Button::quiet(l.t("scheduler-unpin"))).clicked()
        {
            op = Some(Request::Unpin);
        }
        if let Some(action) =
            projects::show(ui, l, data, self.preview.as_ref(), self.chart.as_deref())
        {
            match action {
                projects::Action::Edit(draft) => self.edit = Some(*draft),
                projects::Action::Request(request) => op = Some(request),
            }
        }
        op
    }
}

impl Panel {
    fn show_draft(&mut self, ui: &mut egui::Ui, l: Language) -> Option<Request> {
        let mut op = None;
        ui.add_enabled_ui(!self.pending, |ui| {
            if let Some(edit) = self.edit.as_mut() {
                match edit.show(ui, l, self.snapshot.as_ref()) {
                    editor::Action::Search(id, search) => {
                        op = Some(Request::Search(id, search));
                    }
                    editor::Action::Save => {
                        op = Some(Request::Save(
                            Box::new(edit.project.clone()),
                            edit.etag.clone(),
                        ));
                    }
                    editor::Action::Cancel => {
                        self.edit = None;
                        self.error = None;
                        self.next = None;
                    }
                    editor::Action::None => {}
                }
            }
        });
        op
    }
}

// Keyboard traversal can reach a control outside the clipped scroll viewport.
// Move only on a focus change so manual scrolling still works.
fn reveal_focus(ui: &egui::Ui) {
    if let Some(id) = ui.memory(egui::Memory::focused)
        && let Some(control) = ui.ctx().read_response(id)
        && control.gained_focus()
        && control.layer_id == ui.layer_id()
        && ui.min_rect().contains(control.rect.center())
        && !ui.clip_rect().contains_rect(control.rect)
    {
        control.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
}
