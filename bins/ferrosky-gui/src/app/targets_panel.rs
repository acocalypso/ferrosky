// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Targets workspace and its asynchronous device actions.

#[cfg(test)]
#[path = "targets_tests.rs"]
mod tests;

use super::{App, Update};
use crate::i18n::tr;
use crate::network::{self, Target};
use crate::shell::{Area, GuidingTab};
use crate::targets::{self, Selection, parse_dec, parse_ra};
use crate::theme::components::{Severity, status_text};
use crate::theme::{
    self,
    components::{self, Button, Card, TreeRow},
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::job_result;
use ferrosky_proto::{
    CaptureCamera, Coordinates, EpochDto, Job, JobState, SlewRequest, Uuid,
    catalog::{CatalogPackDto, CatalogVisibility},
    platesolve::{CenterRequest, CenterResult},
};
use ferrosky_sequencer::store::{Collection, StoredEntry};
use std::mem;
use std::time::Duration;

/// Pack discovery is separate from search, including when a daemon cannot answer.
#[derive(Default)]
pub(super) enum Catalogue {
    #[default]
    Unknown,
    Loading,
    Ready(Vec<CatalogPackDto>),
    Unavailable(String),
}

#[derive(Default)]
pub(super) struct Motion {
    pending: bool,
    job: Option<Uuid>,
    cancelling: bool,
    pub(super) feedback: Option<Result<String, String>>,
    reveal: bool,
}

pub(super) enum MotionUpdate {
    Started(String, bool, Result<Box<Job>, String>),
    Finished(Uuid, bool, Result<Box<Job>, String>),
    Cancelled(Uuid, Result<Box<Job>, String>),
}

/// How the chosen target was chosen.
#[derive(Default)]
struct Choice {
    /// It comes from the coordinate fields.
    typed: bool,
    /// The coordinate texts read last, so that only an edit chooses a target.
    seen: (String, String),
    /// Bring it into view.
    reveal: bool,
}

#[derive(Default)]
pub(super) struct Library {
    entries: Vec<StoredEntry>,
    /// The chosen target when it is no catalogue object: a saved target, typed coordinates or
    /// the target of a planetarium.
    pub(super) selected: Option<Selection>,
    choice: Choice,
    requested: bool,
    pending: bool,
    pub(super) feedback: Option<Result<&'static str, String>>,
    removed: Option<StoredEntry>,
}

impl Library {
    pub(super) fn invalidate(&mut self) {
        self.requested = false;
    }
}

/// Where a saved target is stored.
enum Saved {
    Entry(StoredEntry),
    Favourite(Uuid),
}

pub(super) enum LibraryUpdate {
    Loaded(Result<Vec<StoredEntry>, String>),
    Saved(Result<StoredEntry, String>),
    Removed(Box<StoredEntry>, Result<(), String>),
}

#[derive(Clone, Copy)]
pub(super) enum TargetAction {
    Slew,
    Center,
    Sequence,
    Capture,
    Save,
    Atlas,
}

/// What a button of the chosen target asks for.
enum Chosen {
    Do(TargetAction),
    Remove(Saved),
}

pub(super) fn visibility_view(
    ui: &mut egui::Ui,
    visibility: &CatalogVisibility,
    palette: &crate::theme::Palette,
    language: Language,
) {
    let time = |value: Option<ferrosky_proto::Timestamp>| {
        value.map_or_else(|| "-".to_owned(), super::tonight::clock)
    };
    ui.label(
        RichText::new(tr!(
            language,
            "targets-rise-transit-set",
            rise = time(visibility.rise),
            transit = time(visibility.transit),
            set = time(visibility.set)
        ))
        .color(palette.muted),
    );
    if let Some(separation) = visibility.moon_separation_deg {
        ui.label(
            RichText::new(tr!(
                language,
                "targets-moon-separation",
                separation = format!("{separation:.0}")
            ))
            .color(palette.muted),
        );
    }
    // Above the curve, which fills the whole box.
    if visibility.curve.len() > 1 {
        ui.label(
            RichText::new(language.t("targets-altitude-axis"))
                .small()
                .color(palette.muted),
        );
    }
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 64.0), egui::Sense::hover());
    if let Some(first) = visibility.curve.first()
        && let Some(highest) = visibility
            .curve
            .iter()
            .max_by(|a, b| a.altitude_deg.total_cmp(&b.altitude_deg))
    {
        let label = tr!(
            language,
            "targets-altitude-curve",
            start = format!("{:.0}", first.altitude_deg),
            max = format!("{:.0}", highest.altitude_deg),
            time = time(Some(highest.at))
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label.clone()));
    }
    let painter = ui.painter_at(rect);
    let t = crate::theme::tokens(ui.ctx());
    painter.rect_filled(rect, t.shape.radius_control, palette.viewport);
    let curve = &visibility.curve;
    if curve.len() > 1 {
        let to_point = |index: usize, altitude: f64| {
            let x = rect.left() + rect.width() * index as f32 / (curve.len() - 1) as f32;
            let y = rect.bottom() - rect.height() * (altitude.clamp(0.0, 90.0) / 90.0) as f32;
            egui::pos2(x, y)
        };
        let points: Vec<_> = curve
            .iter()
            .enumerate()
            .map(|(i, sample)| to_point(i, sample.altitude_deg))
            .collect();
        painter.add(egui::Shape::line(
            points,
            egui::Stroke::new(t.shape.emphasis, palette.accent),
        ));
    }
}

impl App {
    pub(super) fn reset_targets(&mut self) {
        self.atlas = super::atlas::Panel::default();
        self.target_picker = targets::Picker::default();
        self.catalogue = Catalogue::default();
        self.focus_target_coordinates = false;
        self.target_motion = Motion::default();
        self.target_library = Library::default();
        self.removed_favourite = None;
        self.selected = None;
        self.visibility = None;
        self.visibility_id.clear();
        self.favourites.clear();
        self.sequence.set_favourites(&[]);
        self.target_name = None;
    }

    /// The page over its full width: what finds a target, then the chosen target and the
    /// library. A wide window shows both in two columns, a narrow one below each other.
    pub(super) fn target_panel(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        self.request_catalogue(ctx);
        self.request_target_library(ctx);
        self.follow_coordinates(ctx);
        theme::title(ui, self.interface.language.t("targets-targets"));
        self.target_motion_view(ctx, ui);
        let column = theme::tokens(ctx).size.live_min_width;
        let area = |id: &str| {
            egui::ScrollArea::vertical()
                .id_salt(("targets", id))
                .auto_shrink([false, false])
        };
        if ui.available_width() >= column * 2.0 + ui.spacing().item_spacing.x {
            ui.columns(2, |columns| {
                area("find").show(&mut columns[0], |ui| {
                    self.find_cards(ctx, ui);
                    self.planetarium_card(ctx, ui);
                });
                area("chosen").show(&mut columns[1], |ui| {
                    self.chosen_card(ctx, ui);
                    self.library_card(ctx, ui);
                });
            });
        } else {
            area("all").show(ui, |ui| {
                self.find_cards(ctx, ui);
                self.chosen_card(ctx, ui);
                self.planetarium_card(ctx, ui);
                self.library_card(ctx, ui);
            });
        }
    }

    /// The catalogue and coordinates.
    fn find_cards(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let l = self.interface.language;
        let empty = matches!(&self.catalogue, Catalogue::Ready(packs) if packs.is_empty());
        if empty {
            self.catalogue_search(ctx, ui);
        } else {
            Card::new()
                .fill_width()
                .title(l.t("targets-catalogue"))
                .show(ui, |ui| self.catalogue_search(ctx, ui));
        }
        ui.add_space(theme::space(ui).inline);
        let coordinates = Card::new().fill_width();
        let coordinates = if empty {
            coordinates
        } else {
            coordinates.title(l.t("targets-coordinates"))
        };
        coordinates.show(ui, |ui| self.coordinate_inputs(ui));
        ui.add_space(theme::space(ui).inline);
    }

    /// "Get target from planetarium": ask the program and show the answer, which then is the
    /// chosen target.
    fn planetarium_card(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let language = self.interface.language;
        let programs = self.features.planetariums().to_vec();
        if programs.is_empty() {
            return;
        }
        let ready = self.usable();
        let action = Card::new()
            .fill_width()
            .title(language.t("platform-planetarium-title"))
            .show(ui, |ui| {
                self.planetarium.show(ui, language, ready, &programs)
            })
            .inner;
        ui.add_space(theme::space(ui).inline);
        if let Some(action) = action
            && let Some(client) = self.client.clone()
        {
            self.dispatch(ctx, async move {
                Update::Planetarium(Box::new(action.execute(client).await))
            });
        }
    }

    /// Typed coordinates are the chosen target as soon as both values are complete.
    fn follow_coordinates(&mut self, ctx: &egui::Context) {
        let now = (
            self.manual_ra.trim().to_owned(),
            self.manual_dec.trim().to_owned(),
        );
        if self.target_library.choice.seen == now {
            return;
        }
        if let (Some(ra_deg), Some(dec_deg)) = (parse_ra(&now.0), parse_dec(&now.1)) {
            let selection = Selection {
                name: format!("RA {} Dec {}", now.0, now.1),
                coordinates: Coordinates {
                    ra_deg,
                    dec_deg,
                    epoch: EpochDto::J2000,
                },
                rotation_deg: None,
            };
            self.select_point(ctx, selection);
            self.target_library.choice.typed = true;
            self.target_library.choice.reveal = false;
        } else if mem::take(&mut self.target_library.choice.typed) {
            self.target_library.selected = None;
        }
        self.target_library.choice.seen = now;
    }

    /// The one chosen target, wherever it comes from, with everything that can be done with it.
    fn chosen_card(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let object = self.selected.clone();
        let point = object.as_ref().map_or_else(
            || self.target_library.selected.clone(),
            |object| {
                object.coordinates.clone().map(|coordinates| Selection {
                    name: object.name.clone(),
                    coordinates,
                    rotation_deg: None,
                })
            },
        );
        let Some(name) = object
            .as_ref()
            .map(|object| object.name.clone())
            .or_else(|| point.as_ref().map(|point| point.name.clone()))
        else {
            return;
        };
        let card = Card::new()
            .fill_width()
            .selected(true)
            .title(&name)
            .show(ui, |ui| {
                self.chosen_target(ctx, ui, object.as_ref(), point);
            });
        if mem::take(&mut self.target_library.choice.reveal) {
            card.response.scroll_to_me(None);
        }
        ui.add_space(theme::space(ui).inline);
    }

    fn chosen_target(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        object: Option<&Target>,
        point: Option<Selection>,
    ) {
        let l = self.interface.language;
        let palette = self.theme.palette();
        let mut facts = Vec::new();
        if let Some(point) = point.as_ref().filter(|_| !self.target_library.choice.typed) {
            facts.push(position_text(&point.coordinates));
        }
        if let Some(rotation) = point.as_ref().and_then(|point| point.rotation_deg) {
            facts.push(tr!(
                l,
                "targets-rotation",
                rotation = l.decimal(rotation, 1)
            ));
        }
        if let Some(object) = object {
            let kind = targets::kind_name(&object.object_type, l);
            facts.push(kind.unwrap_or(&object.object_type).to_owned());
            if let Some(magnitude) = object.magnitude {
                facts.push(format!("mag {}", l.decimal(magnitude, 1)));
            }
            if let Some(size) = object.size_arcmin {
                facts.push(format!("{} arcmin", l.decimal(size, 1)));
            }
            if let Some(surface) = object.surface_brightness {
                facts.push(format!("{} mag/arcsec²", l.decimal(surface, 1)));
            }
            facts.extend(object.constellation.clone());
        }
        if !facts.is_empty() {
            ui.label(RichText::new(facts.join(", ")).color(palette.muted));
        }
        let saved = point.as_ref().and_then(|point| self.saved_target(point));
        let action = self.target_actions(ui, point.as_ref(), saved);
        if point.is_some() {
            ui.add_enabled(
                !self.target_motion.pending,
                egui::Checkbox::new(
                    &mut self.sync_on_center,
                    l.t("targets-allow-mount-sync-when-centering"),
                ),
            )
            .on_hover_text(l.t("targets-if-disabled-corrections-use-offsets"));
        }
        if let Some(visibility) = &self.visibility {
            visibility_view(ui, visibility, &palette, l);
        } else if !self.visibility_id.is_empty() {
            ui.label(RichText::new(l.t("targets-visibility-loading")).color(palette.muted));
        }
        match action {
            Some(Chosen::Do(action)) => {
                if let Some(point) = point {
                    self.apply_target_action(ctx, action, point);
                }
            }
            Some(Chosen::Remove(Saved::Entry(entry))) => self.remove_library_target(ctx, entry),
            Some(Chosen::Remove(Saved::Favourite(id))) => self.remove_favourite(ctx, id),
            None => {}
        }
    }

    /// Where the library holds this target.
    fn saved_target(&self, point: &Selection) -> Option<Saved> {
        let same = |other: &Selection| {
            other.name == point.name
                && (other.coordinates.ra_deg - point.coordinates.ra_deg).abs() < 1e-6
                && (other.coordinates.dec_deg - point.coordinates.dec_deg).abs() < 1e-6
        };
        self.target_library
            .entries
            .iter()
            .find(|entry| library_selection(entry).is_some_and(|other| same(&other)))
            .map(|entry| Saved::Entry(entry.clone()))
            .or_else(|| {
                self.favourites
                    .iter()
                    .find(|favourite| same(&Selection::from_favourite(favourite)))
                    .map(|favourite| Saved::Favourite(favourite.id))
            })
    }

    fn catalogue_search(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let palette = self.theme.palette();
        let language = self.interface.language;
        match &self.catalogue {
            Catalogue::Ready(packs) if packs.is_empty() => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(language.t("targets-no-catalogue-packs-installed"));
                    if ui.add(Button::primary(self.interface.language.t("targets-enter-coordinates"))).clicked() {
                        self.focus_target_coordinates = true;
                    }
                    ui.hyperlink_to(self.interface.language.t("targets-install-catalogue-packs"), "https://github.com/acocalypso/ferrosky/blob/main/README.md#catalogues-and-plate-solving");
                });
            }
            Catalogue::Ready(packs) => {
                let ready = self.usable();
                let action = self.target_picker.show(ui, palette, language, ready, false);
                ui.collapsing(
                    self.interface.language.t("targets-catalogue-attribution"),
                    |ui| {
                        for pack in packs {
                            ui.label(&pack.attribution);
                        }
                    },
                );
                if let Some(action) = action {
                    match action {
                        targets::Action::Search(search) => {
                            let Some(client) = self.client.clone() else {
                                return;
                            };
                            self.run(
                                ctx,
                                async move {
                                    network::search(&client, &search.query, search.filter).await
                                },
                                move |result| Update::Targets(search.id, result),
                            );
                        }
                        targets::Action::Select(target) => self.select_target(ctx, *target),
                    }
                }
            }
            Catalogue::Unavailable(error) => {
                status_text(
                    ui,
                    Severity::Danger,
                    tr!(
                        self.interface.language,
                        "targets-catalogue-unavailable",
                        error = error.as_str()
                    ),
                );
                if ui
                    .button(self.interface.language.t("targets-retry-catalogue"))
                    .clicked()
                {
                    self.catalogue = Catalogue::Unknown;
                }
            }
            Catalogue::Loading => {
                ui.label(
                    RichText::new(self.interface.language.t("targets-checking-catalogue"))
                        .color(palette.muted),
                );
            }
            Catalogue::Unknown => {
                ui.label(
                    RichText::new(
                        self.interface
                            .language
                            .t("targets-connect-daemon-search-catalogue"),
                    )
                    .color(palette.muted),
                );
            }
        }
    }

    fn request_catalogue(&mut self, ctx: &egui::Context) {
        if !matches!(self.catalogue, Catalogue::Unknown) {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.catalogue = Catalogue::Loading;
        self.run(
            ctx,
            async move { client.catalog_packs().await },
            Update::Catalogue,
        );
    }

    pub(super) fn apply_catalogue(&mut self, result: Result<Vec<CatalogPackDto>, String>) {
        self.catalogue = match result {
            Ok(packs) => {
                self.focus_target_coordinates = packs.is_empty();
                Catalogue::Ready(packs)
            }
            Err(error) => Catalogue::Unavailable(error),
        };
    }

    pub(super) fn target_readiness(&self) -> (bool, bool) {
        let snapshot = self.snapshot.as_ref();
        let mount_ready = self.usable()
            && !self.target_motion.pending
            && snapshot.is_some_and(|s| {
                s.devices.mount.connected
                    && s.devices.mount.state.as_deref() != Some("slewing")
                    && !s.jobs.iter().any(|job| {
                        !job.state.is_terminal()
                            && job.resources.iter().any(|resource| resource == "mount")
                    })
            });
        let camera_ready = snapshot.is_some_and(|s| s.devices.camera.connected && !s.imaging.busy);
        (mount_ready, camera_ready)
    }

    fn target_actions(
        &mut self,
        ui: &mut egui::Ui,
        selection: Option<&Selection>,
        saved: Option<Saved>,
    ) -> Option<Chosen> {
        let (mount_ready, camera_ready) = self.target_readiness();
        let l = self.interface.language;
        let point = selection.is_some();
        let usable = self.usable();
        let can_slew = mount_ready && point;
        let can_center = can_slew && camera_ready;
        let can_store = point && usable && !self.target_library.pending;
        // A mount or camera that is not connected does not appear.
        let (has_mount, has_camera) = self.snapshot.as_ref().map_or((false, false), |s| {
            (s.devices.mount.connected, s.devices.camera.connected)
        });
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            let mut offer = |ui: &mut egui::Ui, enabled, button, chosen| {
                if ui.add_enabled(enabled, button).clicked() {
                    action = Some(chosen);
                }
            };
            for (enabled, button, chosen) in [
                (
                    can_center,
                    Button::primary(l.t("targets-slew-center")),
                    TargetAction::Center,
                ),
                (
                    can_slew,
                    Button::secondary(l.t("targets-slew")),
                    TargetAction::Slew,
                ),
                (
                    point && usable,
                    Button::secondary(l.t("sequence-add-sequence")),
                    TargetAction::Sequence,
                ),
                (
                    point,
                    Button::secondary(l.t("atlas-show")),
                    TargetAction::Atlas,
                ),
                (
                    point,
                    Button::secondary(l.t("targets-use-as-capture-target")),
                    TargetAction::Capture,
                ),
            ] {
                let shown = match chosen {
                    TargetAction::Center => has_mount && has_camera,
                    TargetAction::Slew => has_mount,
                    _ => true,
                };
                if shown {
                    offer(ui, enabled, button, Chosen::Do(chosen));
                }
            }
            match saved {
                Some(Saved::Entry(entry)) if entry.built_in => {}
                Some(saved) => offer(
                    ui,
                    can_store,
                    Button::secondary(l.t("targets-remove-from-library")),
                    Chosen::Remove(saved),
                ),
                None => offer(
                    ui,
                    can_store,
                    Button::secondary(l.t("sequence-save-target-library")),
                    Chosen::Do(TargetAction::Save),
                ),
            }
            if self.target_name.is_some()
                && ui.add(Button::quiet(l.t("targets-go-guiding"))).clicked()
            {
                self.shell.nav.guiding = GuidingTab::Live;
                self.shell.nav.area = Area::Guiding;
            }
        });
        if !point {
            status_text(ui, Severity::Info, l.t("targets-choose-first"));
        } else if has_mount && !(can_center || can_slew && !has_camera) {
            let reason = if can_slew {
                l.t("targets-center-needs-camera")
            } else {
                l.t("targets-slew-needs-mount")
            };
            status_text(ui, Severity::Info, reason);
        }
        action
    }

    pub(super) fn apply_target_action(
        &mut self,
        ctx: &egui::Context,
        action: TargetAction,
        selection: Selection,
    ) {
        match action {
            TargetAction::Slew | TargetAction::Center => {
                self.start_target_motion(ctx, selection, matches!(action, TargetAction::Center));
            }
            TargetAction::Capture => self.target_name = Some(selection.name),
            TargetAction::Atlas => {
                self.atlas
                    .center_on(&selection.coordinates, &selection.name);
                self.shell.nav.area = Area::Atlas;
            }
            TargetAction::Sequence => {
                self.sequence.stage_target(selection);
                self.shell.nav.area = Area::Sequence;
            }
            TargetAction::Save => {
                let spec = selection.spec();
                match serde_json::to_value(&spec) {
                    Ok(data) => self.save_library_target(ctx, spec.name, data),
                    Err(error) => self.target_library.feedback = Some(Err(error.to_string())),
                }
            }
        }
    }

    fn start_target_motion(&mut self, ctx: &egui::Context, selection: Selection, center: bool) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let sync = self.sync_on_center;
        self.target_motion = Motion {
            reveal: true,
            pending: true,
            ..Motion::default()
        };
        self.run(
            ctx,
            async move {
                if center {
                    client
                        .observatory_center(&center_request(selection.coordinates, sync), None)
                        .await
                } else {
                    client
                        .mount_slew(&SlewRequest {
                            target: Some(selection.coordinates),
                            alt_az: None,
                            guard: Some(true),
                        })
                        .await
                }
                .map(Box::new)
            },
            move |result| {
                Update::TargetMotion(MotionUpdate::Started(selection.name, center, result))
            },
        );
    }

    pub(super) fn apply_target_motion(&mut self, ctx: &egui::Context, update: MotionUpdate) {
        match update {
            MotionUpdate::Started(name, center, Ok(job)) => {
                self.target_name = Some(name);
                self.target_motion.job = Some(job.id);
                self.next_poll = std::time::Instant::now();
                if job.state.is_terminal() {
                    self.finish_target_motion(center, &job);
                } else if let Some(client) = self.client.clone() {
                    let id = job.id;
                    self.run(
                        ctx,
                        async move {
                            client
                                .wait_job(id, Duration::from_mins(15))
                                .await
                                .map(Box::new)
                        },
                        move |result| {
                            Update::TargetMotion(MotionUpdate::Finished(id, center, result))
                        },
                    );
                }
            }
            MotionUpdate::Started(_, _, Err(error)) => {
                self.target_motion = Motion {
                    reveal: true,
                    feedback: Some(Err(error)),
                    ..Motion::default()
                };
            }
            MotionUpdate::Finished(id, center, result) if self.target_motion.job == Some(id) => {
                match result {
                    Ok(job) => self.finish_target_motion(center, &job),
                    Err(error) => self.target_motion.feedback = Some(Err(error)),
                }
            }
            MotionUpdate::Cancelled(id, result) if self.target_motion.job == Some(id) => {
                match result {
                    Ok(job) if job.state.is_terminal() => {
                        self.finish_target_motion(job.kind == "observatory.center", &job);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        self.target_motion.cancelling = false;
                        self.target_motion.feedback = Some(Err(error));
                    }
                }
            }
            _ => {}
        }
    }

    fn finish_target_motion(&mut self, center: bool, job: &Job) {
        // The job response can precede the next snapshot. Reconcile only the
        // completed motion so the status bar and target controls agree.
        if job.state.is_terminal()
            && let Some(snapshot) = &mut self.snapshot
            && let Some(cached) = snapshot.jobs.iter_mut().find(|item| item.id == job.id)
        {
            cached.clone_from(job);
        }
        self.next_poll = std::time::Instant::now();
        let l = self.interface.language;
        let feedback = if job.state == JobState::Cancelled {
            Ok(l.t("targets-target-motion-stopped").to_owned())
        } else if center {
            job_result::<CenterResult>(job).map(|result| {
                tr!(
                    l,
                    "targets-centered-residual",
                    residual = l.decimal(result.error_arcsec, 1),
                    exposures = result.iterations
                )
            })
        } else {
            job_result::<serde_json::Value>(job).map(|_| {
                self.interface
                    .language
                    .t("targets-slew-complete")
                    .to_owned()
            })
        };
        self.target_motion = Motion {
            reveal: true,
            feedback: Some(feedback.map_err(|error| crate::i18n::client_error_text(&error))),
            ..Motion::default()
        };
    }

    pub(super) fn target_motion_view(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let l = self.interface.language;
        let reveal = std::mem::take(&mut self.target_motion.reveal);
        if self.target_motion.pending {
            let progress_row = ui.horizontal_wrapped(|ui| {
                ui.spinner();
                let job = self.target_motion.job;
                let progress = self
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.jobs.iter().find(|item| Some(item.id) == job))
                    .and_then(|item| item.progress.message.as_deref());
                ui.label(if self.target_motion.cancelling {
                    l.t("targets-stopping-target-motion")
                } else {
                    progress.unwrap_or(l.t("targets-moving-target"))
                });
                if let (Some(id), Some(client)) = (job, self.client.clone())
                    && ui
                        .add_enabled(
                            !self.target_motion.cancelling,
                            Button::danger(self.interface.language.t("targets-stop-target-motion")),
                        )
                        .clicked()
                {
                    self.target_motion.cancelling = true;
                    self.run(
                        ctx,
                        async move { client.cancel_job(id).await.map(Box::new) },
                        move |result| Update::TargetMotion(MotionUpdate::Cancelled(id, result)),
                    );
                }
            });
            if reveal {
                progress_row.response.scroll_to_me(None);
            }
        }
        if let Some(feedback) = &self.target_motion.feedback {
            let response = match feedback {
                Ok(text) => status_text(ui, Severity::Success, text),
                Err(error) => status_text(ui, Severity::Danger, error),
            };
            if reveal {
                response.scroll_to_me(None);
            }
        }
    }

    pub(super) fn select_target(&mut self, ctx: &egui::Context, target: Target) {
        self.visibility = None;
        self.visibility_id.clone_from(&target.id);
        if let Some(client) = self.client.clone() {
            let id = target.id.clone();
            self.run(
                ctx,
                async move {
                    network::visibility(&client, &id)
                        .await
                        .map(|visibility| (id, visibility))
                },
                Update::Visibility,
            );
        }
        self.selected = Some(target);
        self.target_library.selected = None;
        self.target_library.choice.typed = false;
        self.target_library.choice.reveal = true;
    }

    /// Choose a position that is no catalogue object.
    pub(super) fn select_point(&mut self, ctx: &egui::Context, point: Selection) {
        self.selected = None;
        self.target_picker.deselect();
        self.visibility = None;
        let id = format!(
            "point:{}:{}",
            point.coordinates.ra_deg, point.coordinates.dec_deg
        );
        self.visibility_id.clone_from(&id);
        if let Some(client) = self.client.clone() {
            let position = point.coordinates.clone();
            self.run(
                ctx,
                async move { network::point_visibility(&client, id, position).await },
                Update::Visibility,
            );
        }
        self.target_library.selected = Some(point);
        self.target_library.choice.typed = false;
        self.target_library.choice.reveal = true;
    }

    fn remove_favourite(&mut self, ctx: &egui::Context, id: Uuid) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.removed_favourite = self
            .favourites
            .iter()
            .find(|favourite| favourite.id == id)
            .cloned();
        self.action_pending = true;
        self.run(
            ctx,
            async move { network::remove_favourite(&client, id).await },
            Update::Favourites,
        );
    }

    /// Store a favourite from explicit fields (manual coordinates or Undo of a removal).
    fn create_favourite(&mut self, ctx: &egui::Context, request: network::TargetFavoriteRequest) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.action_pending = true;
        self.run(
            ctx,
            async move { network::create_favourite(&client, request).await },
            Update::Favourites,
        );
    }

    fn restore_favourite(&mut self, ctx: &egui::Context) {
        let Some(favourite) = self.removed_favourite.take() else {
            return;
        };
        self.create_favourite(
            ctx,
            network::TargetFavoriteRequest {
                name: favourite.name,
                ra_deg: favourite.ra_deg,
                dec_deg: favourite.dec_deg,
                rotation_deg: favourite.rotation_deg,
                notes: favourite.notes,
                catalog_object_id: favourite.catalog_object_id,
            },
        );
    }

    fn request_target_library(&mut self, ctx: &egui::Context) {
        if self.target_library.requested || self.target_library.pending {
            return;
        }
        let Some(client) = self.client.clone() else {
            return;
        };
        self.target_library.requested = true;
        self.target_library.pending = true;
        self.run(
            ctx,
            async move { client.sequence_library(Collection::Targets).await },
            |result| Update::TargetLibrary(LibraryUpdate::Loaded(result)),
        );
    }

    fn save_library_target(&mut self, ctx: &egui::Context, name: String, data: serde_json::Value) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.target_library.pending = true;
        self.run(
            ctx,
            async move {
                client
                    .sequence_library_create(Collection::Targets, &name, &data)
                    .await
                    .map(|entry| entry.value)
            },
            |result| Update::TargetLibrary(LibraryUpdate::Saved(result)),
        );
    }

    fn remove_library_target(&mut self, ctx: &egui::Context, entry: StoredEntry) {
        let Some(client) = self.client.clone() else {
            return;
        };
        self.target_library.pending = true;
        let deleted = Box::new(entry.clone());
        self.run(
            ctx,
            async move {
                let etag = format!("\"{}\"", entry.revision);
                client
                    .sequence_library_delete(Collection::Targets, entry.id, Some(&etag))
                    .await
            },
            move |result| Update::TargetLibrary(LibraryUpdate::Removed(deleted, result)),
        );
    }

    pub(super) fn apply_target_library(&mut self, update: LibraryUpdate) {
        let library = &mut self.target_library;
        library.pending = false;
        match update {
            LibraryUpdate::Loaded(Ok(entries)) => library.entries = entries,
            LibraryUpdate::Saved(Ok(entry)) => {
                library.entries.push(entry);
                library.feedback = Some(Ok(self.interface.language.t("targets-target-saved")));
                self.sequence.invalidate_target_library();
            }
            LibraryUpdate::Removed(entry, Ok(())) => {
                library.entries.retain(|stored| stored.id != entry.id);
                library.feedback = Some(Ok(self.interface.language.t("targets-target-removed")));
                library.removed = Some(*entry);
                self.sequence.invalidate_target_library();
            }
            LibraryUpdate::Loaded(Err(error))
            | LibraryUpdate::Saved(Err(error))
            | LibraryUpdate::Removed(_, Err(error)) => library.feedback = Some(Err(error)),
        }
    }

    /// The saved targets, all of them, one row each.
    fn library_card(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let l = self.interface.language;
        let mut rows: Vec<(&str, Uuid, Option<Selection>)> = self
            .target_library
            .entries
            .iter()
            .map(|entry| (entry.name.as_str(), entry.id, library_selection(entry)))
            .chain(self.favourites.iter().map(|favourite| {
                (
                    favourite.name.as_str(),
                    favourite.id,
                    Some(Selection::from_favourite(favourite)),
                )
            }))
            .collect();
        rows.sort_by_cached_key(|(name, id, _)| (name.to_lowercase(), *id));
        let rows: Vec<(String, Uuid, Option<Selection>)> = rows
            .into_iter()
            .map(|(name, id, selection)| (name.to_owned(), id, selection))
            .collect();
        let chosen = self
            .target_library
            .selected
            .as_ref()
            .map(|point| (point.name.clone(), point.coordinates.clone()));
        let mut pick = None;
        Card::new()
            .fill_width()
            .title(l.t("sequence-target-library"))
            .show(ui, |ui| {
                self.library_feedback(ctx, ui);
                if ui
                    .add(Button::secondary(l.t("import-open-targets")))
                    .clicked()
                {
                    crate::nina_import::request_open(ui.ctx());
                }
                if rows.is_empty() && !self.target_library.pending {
                    ui.label(
                        RichText::new(l.t("targets-library-empty"))
                            .color(self.theme.palette().muted),
                    );
                }
                for (name, id, selection) in rows {
                    let position = selection
                        .as_ref()
                        .map(|point| short_position(&point.coordinates));
                    let current = selection
                        .as_ref()
                        .map(|point| (point.name.clone(), point.coordinates.clone()))
                        == chosen
                        && chosen.is_some();
                    ui.push_id(id, |ui| {
                        ui.add_enabled_ui(selection.is_some(), |ui| {
                            let row = TreeRow::new(0, &name)
                                .selected(current)
                                .trailing(position.as_deref().unwrap_or_default());
                            if row.show(ui).response.clicked() {
                                pick = selection;
                            }
                        });
                    });
                }
            });
        if let Some(point) = pick {
            self.target_name = Some(point.name.clone());
            self.select_point(ctx, point);
        }
    }

    fn library_feedback(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        let can_edit = self.usable() && !self.target_library.pending;
        if let Some(feedback) = &self.target_library.feedback {
            let mut retry = false;
            ui.horizontal_wrapped(|ui| match feedback {
                Ok(text) => {
                    ui.label(*text);
                }
                Err(error) => {
                    status_text(ui, Severity::Danger, error);
                    retry = ui
                        .button(self.interface.language.t("targets-refresh-target-library"))
                        .clicked();
                }
            });
            if retry {
                self.target_library.feedback = None;
                self.target_library.invalidate();
            }
        }
        if let Some(name) = self
            .target_library
            .removed
            .as_ref()
            .map(|entry| entry.name.clone())
        {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(
                    self.interface.language,
                    "targets-removed",
                    name = name.as_str()
                ));
                if ui
                    .add_enabled(
                        can_edit,
                        Button::secondary(self.interface.language.t("sequence-undo-2")),
                    )
                    .clicked()
                    && let Some(entry) = self.target_library.removed.take()
                {
                    self.save_library_target(ctx, entry.name, entry.data);
                } else if ui
                    .button(self.interface.language.t("sequence-dismiss"))
                    .clicked()
                {
                    self.target_library.removed = None;
                }
            });
        }
        if let Some(removed) = &self.removed_favourite {
            let name = removed.name.clone();
            let mut undo = false;
            let mut dismiss = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(
                    self.interface.language,
                    "targets-removed",
                    name = name.as_str()
                ));
                undo = ui
                    .add_enabled(
                        self.usable(),
                        egui::Button::new(self.interface.language.t("sequence-undo-2")),
                    )
                    .clicked();
                dismiss = ui
                    .button(self.interface.language.t("sequence-dismiss"))
                    .clicked();
            });
            if undo {
                self.restore_favourite(ctx);
            } else if dismiss {
                self.removed_favourite = None;
            }
        }
    }

    /// Labelled RA and Dec fields side by side with inline validation.
    fn coordinate_inputs(&mut self, ui: &mut egui::Ui) {
        let l = self.interface.language;
        let focus_ra = mem::take(&mut self.focus_target_coordinates);
        ui.horizontal_wrapped(|ui| {
            for (label, hint, value, focus) in [
                (
                    l.t("targets-right-ascension-j2000"),
                    l.t("targets-e-g-05-35-17-3-hours"),
                    &mut self.manual_ra,
                    focus_ra,
                ),
                (
                    l.t("targets-declination-j2000"),
                    l.t("targets-e-g-05-23-28-degrees"),
                    &mut self.manual_dec,
                    false,
                ),
            ] {
                ui.vertical(|ui| {
                    let label = ui.label(label);
                    let field = ui
                        .add(components::input(
                            ui,
                            value,
                            components::FieldWidth::Default,
                            hint,
                        ))
                        .labelled_by(label.id);
                    if focus {
                        field.request_focus();
                        field.scroll_to_me(None);
                    }
                });
            }
        });
        ui.label(
            RichText::new(l.t("targets-coordinate-format-help"))
                .small()
                .color(theme::tokens(ui.ctx()).color.ink_muted),
        );
        if !self.manual_ra.trim().is_empty() && parse_ra(&self.manual_ra).is_none() {
            status_text(
                ui,
                Severity::Danger,
                l.t("targets-enter-ra-as-hours-0-24-example-05-35-17"),
            );
        }
        if !self.manual_dec.trim().is_empty() && parse_dec(&self.manual_dec).is_none() {
            status_text(
                ui,
                Severity::Danger,
                l.t("targets-enter-dec-as-degrees-90-90-example-05-23"),
            );
        }
    }
}

/// A position as the page writes it.
fn position_text(position: &Coordinates) -> String {
    format!(
        "RA {}  Dec {}",
        crate::sequence::format_ra(position.ra_deg),
        crate::sequence::format_dec(position.dec_deg)
    )
}

/// The same in whole minutes for a row of the library.
fn short_position(position: &Coordinates) -> String {
    let cut = |text: String, unit: char| {
        text.find(unit)
            .map_or(text.clone(), |end| text[..=end].to_owned())
    };
    format!(
        "{}  {}",
        cut(crate::sequence::format_ra(position.ra_deg), 'm'),
        cut(crate::sequence::format_dec(position.dec_deg), '\'')
    )
}

fn library_selection(entry: &StoredEntry) -> Option<Selection> {
    let coordinate = entry
        .data
        .get("coordinates")
        .or_else(|| entry.data.get("target"))?;
    let (ra_deg, dec_deg) = (
        coordinate.get("raDeg")?.as_f64()?,
        coordinate.get("decDeg")?.as_f64()?,
    );
    if !(0.0..360.0).contains(&ra_deg) || !(-90.0..=90.0).contains(&dec_deg) {
        return None;
    }
    Some(Selection {
        name: entry.name.clone(),
        coordinates: Coordinates {
            ra_deg,
            dec_deg,
            epoch: EpochDto::J2000,
        },
        rotation_deg: entry
            .data
            .get("rotationDeg")
            .and_then(serde_json::Value::as_f64),
    })
}

fn center_request(target: Coordinates, sync: bool) -> CenterRequest {
    CenterRequest {
        target,
        capture: ferrosky_proto::LiveViewRequest {
            camera: CaptureCamera::Camera,
            exposure_s: 2.0,
            binning: None,
            subframe: None,
        },
        tolerance_arcsec: None,
        position_angle_deg: None,
        rotation_tolerance_deg: None,
        max_attempts: None,
        sync: Some(sync),
        guard: Some(true),
    }
}
