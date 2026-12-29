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
use crate::theme::components::{Button, Card, Severity, status_text};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::Uuid;
use ferrosky_scheduler::{preview::Preview, wire::FramePage};
use net::Snapshot;
pub(crate) use net::{Reply, Request};
use std::time::{Duration, Instant};

/// The night is simulated by itself; the page stays usable meanwhile.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Simulation {
    #[default]
    Idle,
    /// Starts as soon as nothing else is under way.
    Wanted,
    Running,
    /// The projects changed during a run: its answer is shown, then the night runs again.
    Again,
}

impl Simulation {
    fn want(&mut self) {
        *self = match self {
            Self::Idle | Self::Wanted => Self::Wanted,
            Self::Running | Self::Again => Self::Again,
        };
    }

    fn answered(&mut self) {
        *self = match self {
            Self::Idle | Self::Running => Self::Idle,
            Self::Wanted | Self::Again => Self::Wanted,
        };
    }
}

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
    /// The project whose removal waits for a second press.
    delete: Option<Uuid>,
    simulation: Simulation,
    /// Why there is no simulated night.
    preview_error: Option<String>,
}

impl Panel {
    pub(crate) fn apply(&mut self, reply: Result<Reply, String>) {
        if matches!(reply, Ok(Reply::Status(..))) && (self.pending || self.next.is_none()) {
            return;
        }
        match reply {
            Ok(Reply::Preview(preview, sky)) => {
                self.simulation.answered();
                self.preview_error = None;
                self.sky = sky;
                self.preview = Some(*preview);
                return;
            }
            Ok(Reply::NoPreview(error)) => {
                self.simulation.answered();
                self.preview = None;
                self.preview_error = Some(error);
                return;
            }
            _ => {}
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
                let enabled = data.projects.iter().any(|p| p.project.enabled);
                self.snapshot = Some(*data);
                self.preview_error = None;
                if enabled {
                    self.simulation.want();
                } else {
                    self.preview = None;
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
            Ok(Reply::Preview(..) | Reply::NoPreview(_)) => {}
            Ok(Reply::Frames(id, goal, page)) => self.frames = Some((id, goal, page)),
            Ok(Reply::Plans(list)) => {
                self.plans.get_or_insert_default().list = Some(list);
            }
            Ok(Reply::PlanLoaded) => {
                self.plans = None;
                self.next = None;
            }
            Ok(Reply::Changed | Reply::Saved) => {
                self.edit = None;
                self.delete = None;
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
                        } else if self.replace.is_some() {
                            load = self.confirm_replace(ui, l, etag.as_ref());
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
            } else {
                Request::Status
            });
        }
        if op.is_none()
            && load.is_none()
            && self.next.is_some()
            && !self.pending
            && self.simulation == Simulation::Wanted
        {
            self.simulation = Simulation::Running;
            ui.ctx().request_repaint();
            return Some(SequenceRequest::Night(Request::Preview));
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
        let empty = self
            .snapshot
            .as_ref()
            .is_some_and(|s| s.projects.is_empty());
        let idle = etag.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(enabled && idle, Button::primary(l.t("scheduler-build")))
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
                op = Some(Request::Refresh);
            }
        });
        if !empty && !enabled && self.snapshot.is_some() {
            ui.weak(l.t("scheduler-build-needs-project"));
        } else if enabled && !idle {
            ui.weak(l.t("scheduler-build-needs-idle"));
        }
        let Some(data) = &self.snapshot else {
            return op;
        };
        if empty {
            ui.label(l.t("scheduler-empty"));
            ui.label(l.t("scheduler-plan-example-help"));
            return plans::example(ui, l).or(op);
        }
        if !enabled {
            status_text(ui, Severity::Info, l.t("scheduler-none-enabled"));
        }
        let unpin = data.status.pin_next.is_some();
        let last = data.status.last.as_ref();
        if unpin || last.is_some() {
            Card::new()
                .fill_width()
                .title(l.t("scheduler-now"))
                .show(ui, |ui| {
                    if let Some(outcome) = last {
                        let planned = self.preview.as_ref().map(timeline::planned);
                        timeline::live(ui, l, data, outcome, &planned.unwrap_or_default());
                    }
                    if unpin && ui.add(Button::quiet(l.t("scheduler-unpin"))).clicked() {
                        op = Some(Request::Unpin);
                    }
                });
        }
        if enabled {
            Card::new()
                .fill_width()
                .title(l.t("scheduler-tonight"))
                .show(ui, |ui| {
                    if let Some(error) = &self.preview_error {
                        status_text(ui, Severity::Danger, error);
                    } else if let Some(preview) = &self.preview {
                        timeline::show(ui, l, data, preview, self.sky.as_ref());
                    } else {
                        ui.label(l.t("scheduler-computing"));
                    }
                });
        }
        match projects::show(
            ui,
            l,
            data,
            self.preview.as_ref(),
            self.chart.as_deref(),
            &mut self.delete,
        ) {
            Some(projects::Action::Edit(draft)) => self.edit = Some(*draft),
            Some(projects::Action::Request(request)) => op = Some(request),
            None => {}
        }
        op
    }
}

impl Panel {
    /// Ask before the night plan replaces the loaded sequence.
    fn confirm_replace(
        &mut self,
        ui: &mut egui::Ui,
        l: Language,
        etag: Option<&String>,
    ) -> Option<SequenceRequest> {
        let tag = self.replace.clone()?;
        let mut load = None;
        ui.label(l.t("scheduler-confirm"));
        ui.horizontal_wrapped(|ui| {
            let replace = Button::primary(l.t("scheduler-replace"));
            if ui.add_enabled(etag == Some(&tag), replace).clicked() {
                self.replace = None;
                load = Some(SequenceRequest::LoadNight {
                    etag: tag,
                    name: l.t("scheduler-title").to_owned(),
                });
            }
            if ui.add(Button::secondary(l.t("scheduler-cancel"))).clicked() {
                self.replace = None;
            }
        });
        load
    }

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
