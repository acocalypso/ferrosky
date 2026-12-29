// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment controls and the latest solver-frame overlay.

mod adjuster;
mod knobs;
mod options;
mod presentation;
mod preview;
#[cfg(test)]
mod tests;
mod tppa_view;

use crate::theme::components::{Banner, Button, Card, Severity};
use crate::ui_preferences::Language;
use adjuster::Adjuster;
use eframe::egui;
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::polar::{
    PolarFrameEvent, PolarReferenceStarRequest, PolarSessionDto, PolarSessionStatus,
    PolarStartRequest, PolarStep,
};
use ferrosky_proto::{DevicesSummaryDto, PreviewQuery, ProblemCode, Uuid};
use knobs::Knobs;
use options::Options;
use std::time::{Duration, Instant};

const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
/// How often the open page looks for a session of another client.
const SEEK_INTERVAL: Duration = Duration::from_secs(3);

/// Work the app sends to the daemon or navigation it applies locally.
pub(super) enum Action {
    Request(Request),
    Focus,
    Targets,
}

pub(super) enum Request {
    Start(PolarStartRequest),
    Refresh(Uuid),
    /// Look for a session that another client started.
    Seek,
    Command(Uuid, Command),
    Preview(PolarFrameEvent),
    /// Store what a turn of a knob does in the active profile.
    SaveKnob(serde_json::Value),
    Adjuster(adjuster::Request),
}

pub(super) enum Command {
    Pause,
    Resume,
    Stop,
    Reference(PolarReferenceStarRequest),
}

pub(super) enum Update {
    Started(Result<PolarSessionDto, String>),
    Refreshed(Result<PolarSessionDto, ClientError>),
    Found(Option<Box<PolarSessionDto>>),
    Command(Result<(), String>),
    Preview(Uuid, Result<Preview, String>),
    KnobSaved(Result<(), String>),
    Adjuster(adjuster::Update),
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::Start(options) => Update::Started(
                client
                    .start_polar_session(&options)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Refresh(id) => Update::Refreshed(client.polar_session(id).await),
            // No session is the normal answer; another failure shows at the next command.
            Self::Seek => Update::Found(client.active_polar_session().await.ok().map(Box::new)),
            Self::Command(id, command) => {
                let result = match command {
                    Command::Pause => client.pause_polar_session(id).await,
                    Command::Resume => client.resume_polar_session(id).await,
                    Command::Stop => client.stop_polar_session(id).await,
                    Command::Reference(point) => {
                        client.select_polar_reference_star(id, &point).await
                    }
                };
                Update::Command(result.map_err(|error| crate::i18n::client_error_text(&error)))
            }
            Self::SaveKnob(patch) => Update::KnobSaved(
                save_knob(client, &patch)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
            Self::Adjuster(request) => Update::Adjuster(request.execute(client).await),
            Self::Preview(frame) => Update::Preview(
                frame.image_id,
                Preview::fetch(client, frame)
                    .await
                    .map_err(|error| crate::i18n::client_error_text(&error)),
            ),
        }
    }
}

async fn save_knob(client: &Client, patch: &serde_json::Value) -> Result<(), ClientError> {
    let profile = client.active_profile().await?;
    client.patch_profile_settings(profile.id, patch).await?;
    Ok(())
}

pub(super) struct Preview {
    frame: PolarFrameEvent,
    sensor: [u32; 2],
    image: egui::ColorImage,
}

impl Preview {
    async fn fetch(client: &Client, frame: PolarFrameEvent) -> Result<Self, ClientError> {
        let query = PreviewQuery {
            width: Some(800),
            format: Some("png".into()),
            ..PreviewQuery::default()
        };
        let (metadata, bytes) = tokio::try_join!(
            client.image(frame.image_id),
            client.preview(frame.image_id, &query),
        )?;
        let image = tokio::task::spawn_blocking(move || {
            let png = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
                .map_err(|error| ClientError::Decode(error.to_string()))?
                .into_rgba8();
            Ok::<_, ClientError>(egui::ColorImage::from_rgba_unmultiplied(
                [png.width() as usize, png.height() as usize],
                png.as_raw(),
            ))
        })
        .await
        .map_err(|error| ClientError::Decode(error.to_string()))??;
        Ok(Self {
            frame,
            image,
            sensor: [metadata.summary.width_px, metadata.summary.height_px],
        })
    }
}

struct DisplayFrame {
    frame: PolarFrameEvent,
    sensor: [u32; 2],
    texture: egui::TextureHandle,
}

enum SessionIssue {
    Unavailable,
    Failure(String),
}

/// The frame views with the gauge and the table of errors. A window of normal height puts the
/// views on the left and the table on the right (stacked when narrow). A short window gives
/// priority to what is needed while turning the knobs: the zoomed region, the table and the
/// gauge come first; the whole frame, which only picks another reference star, sits beside them
/// when there is width for it and below otherwise.
fn view(
    ui: &mut egui::Ui,
    latest: Option<&PolarFrameEvent>,
    displayed: Option<&DisplayFrame>,
    error: Option<&str>,
    context: preview::Context<'_>,
) -> Option<preview::Action> {
    let Some(measurement) = context.measurement else {
        return preview::show(ui, latest, displayed, error, context);
    };
    if presentation::compact(ui.ctx()) && displayed.is_some_and(DisplayFrame::has_zoom) {
        return compact_view(ui, latest, displayed, error, context, measurement);
    }
    let l = context.l;
    if !tppa_view::side_by_side(ui) {
        let action = preview::show(ui, latest, displayed, error, context);
        tppa_view::readout(ui, l, measurement);
        return action;
    }
    let side = tppa_view::side_width(ui);
    let left = ui.available_width() - side - ui.spacing().item_spacing.x;
    let column = egui::Layout::top_down(egui::Align::Min);
    ui.horizontal_top(|ui| {
        let action = ui
            .allocate_ui_with_layout(egui::vec2(left, 0.0), column, |ui| {
                let action = preview::show(ui, latest, displayed, error, context);
                tppa_view::gauge_view(ui, l, measurement);
                action
            })
            .inner;
        ui.allocate_ui_with_layout(egui::vec2(side, 0.0), column, |ui| {
            tppa_view::table_view(ui, l, measurement);
        });
        action
    })
    .inner
}

/// The short-window layout of [`view`].
fn compact_view(
    ui: &mut egui::Ui,
    latest: Option<&PolarFrameEvent>,
    displayed: Option<&DisplayFrame>,
    error: Option<&str>,
    context: preview::Context<'_>,
    measurement: &ferrosky_proto::polar::PolarMeasurementEvent,
) -> Option<preview::Action> {
    let l = context.l;
    let mut cursor = context.cursor;
    let pane = |panes, cursor| preview::Context {
        panes,
        l,
        measurement: Some(measurement),
        cursor,
    };
    let (zoom, table, frame) = tppa_view::compact_widths(ui);
    let column = egui::Layout::top_down(egui::Align::Min);
    let mut action = None;
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(egui::vec2(zoom, 0.0), column, |ui| {
            preview::show(
                ui,
                latest,
                displayed,
                error,
                pane(preview::Panes::Zoom, None),
            );
            tppa_view::gauge_view(ui, l, measurement);
        });
        if let Some(frame) = frame {
            action = ui
                .allocate_ui_with_layout(egui::vec2(frame, 0.0), column, |ui| {
                    preview::show(
                        ui,
                        latest,
                        displayed,
                        error,
                        pane(preview::Panes::Frame, cursor.take()),
                    )
                })
                .inner;
        }
        ui.allocate_ui_with_layout(egui::vec2(table, 0.0), column, |ui| {
            tppa_view::table_view(ui, l, measurement);
        });
    });
    if frame.is_none() {
        action = preview::show(
            ui,
            latest,
            displayed,
            error,
            pane(preview::Panes::Frame, cursor.take()),
        );
    }
    action
}

#[derive(Default)]
pub(super) struct Panel {
    options: Options,
    session: Option<PolarSessionDto>,
    /// A start or a command of this page is on its way.
    session_pending: bool,
    /// The session is being read; the controls stay usable meanwhile.
    refresh_pending: bool,
    next_refresh: Option<Instant>,
    seeking: bool,
    next_seek: Option<Instant>,
    command_error: Option<String>,
    session_error: Option<SessionIssue>,
    displayed: Option<DisplayFrame>,
    preview_requested: Option<Uuid>,
    preview_pending: Option<Uuid>,
    preview_error: Option<String>,
    reference_cursor: Option<[f64; 2]>,
    knobs: Knobs,
    adjuster: Adjuster,
}

impl Panel {
    pub(super) fn clear_session(&mut self) {
        let options = std::mem::take(&mut self.options);
        let adjuster = std::mem::take(&mut self.adjuster);
        *self = Self {
            options,
            adjuster,
            ..Self::default()
        };
    }

    fn active(&self) -> Option<&PolarSessionDto> {
        self.session
            .as_ref()
            .filter(|session| session.status != PolarSessionStatus::Ended)
    }

    pub(super) fn pending_requests(
        &mut self,
        visible: bool,
    ) -> impl Iterator<Item = Request> + use<> {
        let refresh = if !(self.session_pending || self.refresh_pending)
            && self.next_refresh.is_none_or(|next| Instant::now() >= next)
            && let Some(id) = self.active().map(|session| session.id)
        {
            self.refresh_pending = true;
            Some(Request::Refresh(id))
        } else {
            None
        };
        let preview = if self.preview_pending.is_none()
            && let Some(frame) = self.session.as_ref().and_then(|item| item.frame.as_ref())
            && Some(frame.image_id) != self.preview_requested
        {
            self.preview_requested = Some(frame.image_id);
            self.preview_pending = Some(frame.image_id);
            Some(Request::Preview(frame.clone()))
        } else {
            None
        };
        let seek = (visible
            && !self.seeking
            && !self.session_pending
            && self.active().is_none()
            && self.next_seek.is_none_or(|next| Instant::now() >= next))
        .then_some(Request::Seek);
        self.seeking |= seek.is_some();
        let adjuster = self.adjuster.pending(visible).map(Request::Adjuster);
        [refresh, preview, seek]
            .into_iter()
            .flatten()
            .chain(adjuster)
    }

    pub(super) fn apply(&mut self, ctx: &egui::Context, update: Update) {
        match update {
            Update::Started(result) => {
                self.session_pending = false;
                match result {
                    Ok(session) => {
                        self.next_refresh = None;
                        self.session_error = None;
                        self.displayed = None;
                        self.preview_requested = None;
                        self.preview_error = None;
                        self.reference_cursor = None;
                        self.session = Some(session);
                    }
                    Err(error) => self.command_error = Some(error),
                }
            }
            Update::Refreshed(result) => {
                self.refresh_pending = false;
                self.next_refresh = Some(Instant::now() + REFRESH_INTERVAL);
                match result {
                    Ok(session) => {
                        self.session_error = None;
                        if let Some(displayed) = self.displayed.as_mut()
                            && let Some(frame) = &session.frame
                            && displayed.frame.image_id == frame.image_id
                        {
                            displayed.frame.overlay = frame.overlay;
                        }
                        self.session = Some(session);
                    }
                    Err(error) if error.code() == Some(ProblemCode::NotFound) => {
                        self.clear_session();
                        self.session_error = Some(SessionIssue::Unavailable);
                    }
                    Err(error) => {
                        self.session_error = Some(SessionIssue::Failure(
                            crate::i18n::client_error_text(&error),
                        ));
                    }
                }
            }
            Update::Found(found) => {
                self.seeking = false;
                self.next_seek = Some(Instant::now() + SEEK_INTERVAL);
                // Not while a start of this page is on its way.
                if let Some(session) = found
                    && !self.session_pending
                    && self.active().is_none()
                {
                    self.apply(ctx, Update::Started(Ok(*session)));
                }
            }
            Update::Command(result) => {
                self.session_pending = false;
                self.next_refresh = None;
                self.command_error = result.err();
            }
            Update::Preview(id, result) if self.preview_pending == Some(id) => {
                self.preview_pending = None;
                match result {
                    Ok(mut preview)
                        if self
                            .session
                            .as_ref()
                            .is_some_and(|session| session.id == preview.frame.session_id) =>
                    {
                        if let Some(frame) = self
                            .session
                            .as_ref()
                            .and_then(|session| session.frame.as_ref())
                            && frame.image_id == preview.frame.image_id
                        {
                            preview.frame.overlay = frame.overlay;
                        }
                        self.preview_error = None;
                        self.displayed = Some(DisplayFrame {
                            frame: preview.frame,
                            sensor: preview.sensor,
                            texture: ctx.load_texture(
                                "polar-frame",
                                preview.image,
                                egui::TextureOptions::LINEAR,
                            ),
                        });
                    }
                    Err(error) if self.preview_requested.is_some() => {
                        self.preview_error = Some(error);
                    }
                    _ => {}
                }
            }
            Update::Preview(_, _) => {}
            Update::KnobSaved(result) => self.knobs.saved(result),
            Update::Adjuster(update) => self.adjuster.apply(update),
        }
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        devices: Option<&DevicesSummaryDto>,
        language: Language,
    ) -> Option<Action> {
        let session_error = self.session_error.as_ref().map(|error| match error {
            SessionIssue::Unavailable => language.t("polar-this-session-no-longer-available"),
            SessionIssue::Failure(error) => error.as_str(),
        });
        for error in [self.command_error.as_deref(), session_error]
            .into_iter()
            .flatten()
        {
            Banner::new(Severity::Danger, error).show(ui);
        }
        let Some(session) = self.session.as_ref() else {
            let start = self.show_setup(ui, ready, devices, language);
            let adjuster = self.adjuster.show(ui, ready, language);
            return start
                .or(adjuster.map(Request::Adjuster))
                .map(Action::Request);
        };
        if session.status == PolarSessionStatus::Ended {
            return self.show_result(ui, language);
        }
        let id = session.id;
        let may_control = ready && !self.session_pending;
        let allow_reference = may_control
            && self.session_error.is_none()
            && matches!(session.step, PolarStep::Adjusting | PolarStep::Verifying);
        let step = session.adjuster.clone();
        let motors = self.adjuster.aligning(step.as_ref());
        let command = presentation::active(ui, session, motors, may_control, language);
        let stop = self
            .adjuster
            .show_alignment(ui, step.as_ref(), ready, language);
        let preview = view(
            ui,
            session.frame.as_ref(),
            self.displayed.as_ref(),
            self.preview_error.as_deref(),
            preview::Context {
                panes: preview::Panes::Both,
                l: language,
                measurement: session.measurement.as_ref(),
                cursor: allow_reference.then_some(&mut self.reference_cursor),
            },
        );
        let measurement = session.measurement.clone();
        let adjusting = matches!(session.step, PolarStep::Adjusting | PolarStep::Verifying);
        let reference = self.apply_preview(preview);
        if let Some(stop) = stop {
            return Some(Action::Request(Request::Adjuster(stop)));
        }
        let knob = (adjusting && !motors)
            .then(|| self.knobs.show(ui, measurement.as_ref(), ready, language))
            .flatten();
        if let Some(patch) = knob {
            return Some(Action::Request(Request::SaveKnob(patch)));
        }
        command.or(reference).map(|command| {
            self.session_pending = true;
            self.command_error = None;
            Action::Request(Request::Command(id, command))
        })
    }

    fn show_setup(
        &mut self,
        ui: &mut egui::Ui,
        ready: bool,
        devices: Option<&DevicesSummaryDto>,
        l: Language,
    ) -> Option<Request> {
        Card::new()
            .title(l.t("polar-polar-alignment-setup"))
            .fill_width()
            .show(ui, |ui| {
                self.options.show(ui, l);
                let has_camera = devices.is_some_and(|devices| devices.camera.connected);
                let has_mount = devices.is_some_and(|devices| devices.mount.connected);
                let requires_mount = self.options.requires_mount();
                if devices.is_none() {
                    Banner::new(
                        Severity::Info,
                        l.t("polar-connect-daemon-start-polar-alignment"),
                    )
                    .show(ui);
                } else if !has_camera {
                    Banner::new(Severity::Warning, l.t("polar-connect-imaging-camera")).show(ui);
                } else if requires_mount && !has_mount {
                    Banner::new(
                        Severity::Warning,
                        l.t("polar-connect-mount-automatic-motion"),
                    )
                    .show(ui);
                }
                let request = self.options.request();
                let can_start =
                    ready && has_camera && (!requires_mount || has_mount) && request.is_some();
                let start =
                    Button::primary(l.t("polar-start-alignment")).loading(self.session_pending);
                if ui
                    .add_enabled(can_start && !self.session_pending, start)
                    .clicked()
                {
                    self.session_pending = true;
                    self.command_error = None;
                    request.map(Request::Start)
                } else {
                    None
                }
            })
            .inner
    }

    fn show_result(&mut self, ui: &mut egui::Ui, l: Language) -> Option<Action> {
        let session = self.session.as_ref()?;
        let result = presentation::result(ui, session, l);
        let measurement = session
            .ended
            .as_ref()
            .and_then(|end| end.final_measurement.as_ref())
            .or(session.measurement.as_ref());
        let preview = view(
            ui,
            session.frame.as_ref(),
            self.displayed.as_ref(),
            self.preview_error.as_deref(),
            preview::Context {
                panes: preview::Panes::Both,
                l,
                measurement,
                cursor: None,
            },
        );
        self.apply_preview(preview);
        match result {
            Some(presentation::Next::Focus) => Some(Action::Focus),
            Some(presentation::Next::Targets) => Some(Action::Targets),
            Some(presentation::Next::Restart) => {
                self.clear_session();
                ui.ctx().request_repaint();
                None
            }
            None => None,
        }
    }

    fn apply_preview(&mut self, preview: Option<preview::Action>) -> Option<Command> {
        match preview {
            Some(preview::Action::Select(point)) => Some(Command::Reference(point)),
            Some(preview::Action::Retry) => {
                self.preview_requested = None;
                self.preview_error = None;
                None
            }
            None => None,
        }
    }
}
