// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guiding incidents view (flight recorder): the recorded incidents with their diagnosis,
//! triggers and per-frame telemetry, the stored context image of a frame, keep / delete /
//! archive actions, and a manual "Mark incident" button.
//!
//! All calls run off the UI thread; PNG decoding and the stretch happen there too, so the UI
//! thread only uploads the finished texture.

use crate::coach::{ApiError, stamp};
use crate::i18n::tr;
use crate::theme::components::{
    Banner, Button, Card, Chip, Field, Readout, Severity, Status, TitleLevel, title,
};
use crate::theme::{Palette, Theme, tokens};
use crate::ui_preferences::Language;
use eframe::egui::{self, ColorImage, RichText, TextureHandle, TextureOptions};
use ferrosky_client::{Client, ClientError};
use ferrosky_proto::{
    GuideIncidentDto, GuideIncidentFrameDto, GuideIncidentImageKind, GuideIncidentListDto,
    GuideIncidentMarkRequest, GuideIncidentSummaryDto,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Refresh period of the list while the view is open (events refresh it sooner).
const POLL: Duration = Duration::from_secs(3);

/// Low and high clip of the display stretch, in thousandths of the pixels.
const CLIP_LOW: u64 = 5;
const CLIP_HIGH: u64 = 998;

/// A decoded and stretched incident image with its geometry.
pub(super) struct DecodedImage {
    /// Width, pixels.
    width: usize,
    /// Height, pixels.
    height: usize,
    /// 8-bit display values.
    gray: Vec<u8>,
    /// Left edge on the sensor, pixels.
    x0: i32,
    /// Top edge on the sensor, pixels.
    y0: i32,
    /// Sensor pixels per image pixel.
    binning: i32,
}

/// A failure of the view, turned into text when it is shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// The daemon refused or did not answer.
    Api(ApiError),
    /// A stored image could not be decoded.
    Decode(String),
    /// The background task that prepares an image failed.
    Task(String),
    /// The archive could not be written.
    Write { path: String, error: String },
}

impl Failure {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Api(error) => error.text(language),
            Self::Decode(error) => tr!(language, "incidents-error-decode", error = error.as_str()),
            Self::Task(error) => tr!(language, "incidents-error-task", error = error.as_str()),
            Self::Write { path, error } => tr!(
                language,
                "incidents-error-write",
                path = path.as_str(),
                error = error.as_str(),
            ),
        }
    }
}

fn api(error: &ClientError) -> Failure {
    Failure::Api(ApiError::new(error))
}

/// A finished change, turned into text when it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Done {
    Marked,
    Kept,
    Released,
    Deleted,
    DeletedUnkept(u32),
}

impl Done {
    fn text(self, language: Language) -> String {
        match self {
            Self::Marked => language.t("incidents-marked").to_owned(),
            Self::Kept => language.t("incidents-kept").to_owned(),
            Self::Released => language.t("incidents-released").to_owned(),
            Self::Deleted => language.t("incidents-deleted").to_owned(),
            Self::DeletedUnkept(count) => tr!(language, "incidents-deleted-unkept", count = count),
        }
    }
}

/// A notice of the view.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Notice {
    Done(Done),
    Archived(PathBuf),
}

impl Notice {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Done(done) => done.text(language),
            Self::Archived(path) => tr!(
                language,
                "incidents-archive-saved",
                path = path.display().to_string(),
            ),
        }
    }
}

/// Decode a 16-bit grayscale PNG into its size and pixels.
fn decode_png16(png: &[u8]) -> Result<(usize, usize, Vec<u16>), Failure> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)
        .map_err(|e| Failure::Decode(e.to_string()))?;
    let luma = image.into_luma16();
    Ok((
        luma.width() as usize,
        luma.height() as usize,
        luma.into_raw(),
    ))
}

/// Linear stretch between the 0.5 % and 99.8 % points of the histogram to 0..=255.
#[allow(clippy::cast_sign_loss, reason = "the value is clamped to 0..=255")]
fn stretch(pixels: &[u16]) -> Vec<u8> {
    if pixels.is_empty() {
        return Vec::new();
    }
    let mut histogram = vec![0_u64; 65_536];
    for &p in pixels {
        histogram[usize::from(p)] += 1;
    }
    let total = pixels.len() as u64;
    let point = |per_mille: u64| {
        let target = total * per_mille / 1000;
        let mut seen = 0_u64;
        for (value, &count) in histogram.iter().enumerate() {
            seen += count;
            if seen > target {
                return value as f32;
            }
        }
        65_535.0
    };
    let low = point(CLIP_LOW);
    let high = point(CLIP_HIGH).max(low + 1.0);
    pixels
        .iter()
        .map(|&p| (((f32::from(p) - low) / (high - low)).clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect()
}

/// Decode and stretch a PNG delivered by the daemon.
fn prepare(png: &[u8], x0: i32, y0: i32, binning: i32) -> Result<DecodedImage, Failure> {
    let (width, height, pixels) = decode_png16(png)?;
    Ok(DecodedImage {
        width,
        height,
        gray: stretch(&pixels),
        x0,
        y0,
        binning: binning.max(1),
    })
}

/// The Downloads folder of the current user (home directory fallback, then the working
/// directory).
fn downloads_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
    home.map_or_else(
        || PathBuf::from("."),
        |home| {
            let home = PathBuf::from(home);
            let downloads = home.join("Downloads");
            if downloads.is_dir() { downloads } else { home }
        },
    )
}

/// A file name that is safe on every platform.
fn archive_name(id: &str) -> String {
    let clean: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    format!("incident-{clean}.zip")
}

/// Image kind to show for a frame (context preferred, key image otherwise).
fn image_kind(frame: &GuideIncidentFrameDto) -> Option<GuideIncidentImageKind> {
    if frame.has_context {
        Some(GuideIncidentImageKind::Context)
    } else if frame.has_key {
        Some(GuideIncidentImageKind::Key)
    } else {
        None
    }
}

/// Short summary line of an incident for the list.
fn summary_text(s: &GuideIncidentSummaryDto, language: Language) -> String {
    let title = incident_title(&s.kind, language);
    if s.occurrences > 1 {
        tr!(
            language,
            "incidents-occurrences",
            title = title,
            count = s.occurrences,
        )
    } else {
        title.to_owned()
    }
}

fn incident_title(kind: &str, language: Language) -> &str {
    match kind {
        "StarLost" => language.t("incidents-kind-star-lost"),
        "Runaway" => language.t("incidents-kind-runaway"),
        "MountNotResponding" => language.t("incidents-kind-mount-not-responding"),
        "SettleTimeout" => language.t("incidents-kind-settle-timeout"),
        "CameraFailure" => language.t("incidents-kind-camera-failure"),
        "MountPaused" => language.t("incidents-kind-mount-paused"),
        "CalibrationFailed" => language.t("incidents-kind-calibration-failed"),
        "PulseLimited" => language.t("incidents-kind-pulse-limited"),
        "PulseOutputFailed" => language.t("incidents-kind-pulse-output-failed"),
        "DecFlipCorrected" => language.t("incidents-kind-dec-flip-corrected"),
        "Spike" => language.t("incidents-kind-spike"),
        "Manual" => language.t("incidents-kind-manual"),
        _ => kind,
    }
}

/// Likely cause of a diagnosis.
fn cause_name(cause: &str, language: Language) -> &str {
    match cause {
        "clouds" => language.t("incidents-cause-clouds"),
        "dew" => language.t("incidents-cause-dew"),
        "fieldJump" => language.t("incidents-cause-field-jump"),
        "guideStarOnly" => language.t("incidents-cause-guide-star-only"),
        "driftTooFast" => language.t("incidents-cause-drift-too-fast"),
        "mountNotMoving" => language.t("incidents-cause-mount-not-moving"),
        "calibrationMismatch" => language.t("incidents-cause-calibration-mismatch"),
        "mountMoved" => language.t("incidents-cause-mount-moved"),
        "camera" => language.t("incidents-cause-camera"),
        "periodicSpike" => language.t("incidents-cause-periodic-spike"),
        "unclear" => language.t("incidents-cause-unclear"),
        other => other,
    }
}

/// Timeline mark type.
fn marker_name(marker: &str, language: Language) -> &str {
    match marker {
        "trigger" => language.t("incidents-marker-trigger"),
        "recovered" => language.t("incidents-marker-recovered"),
        "note" => language.t("incidents-marker-note"),
        "gap" => language.t("incidents-marker-gap"),
        "end" => language.t("incidents-marker-end"),
        other => other,
    }
}

/// Why the frame images are missing.
fn omitted_reason(reason: &str, language: Language) -> &str {
    match reason {
        "diskSpace" => language.t("incidents-omitted-disk-space"),
        "budget" => language.t("incidents-omitted-budget"),
        other => other,
    }
}

/// Guider state name of a recorded frame (`GuiderStateKind` names).
fn guider_state(state: &str, language: Language) -> &str {
    match state {
        "Disconnected" => language.t("incidents-state-disconnected"),
        "Connecting" => language.t("incidents-state-connecting"),
        "Stopped" => language.t("incidents-state-stopped"),
        "Looping" => language.t("incidents-state-looping"),
        "Selected" => language.t("incidents-state-selected"),
        "Calibrating" => language.t("incidents-state-calibrating"),
        "Guiding" => language.t("incidents-state-guiding"),
        "LostLock" => language.t("incidents-state-lost-lock"),
        "Reacquiring" => language.t("incidents-state-reacquiring"),
        "Paused" => language.t("incidents-state-paused"),
        "Failed" => language.t("incidents-state-failed"),
        other => other,
    }
}

pub(super) enum Request {
    List,
    Detail(String),
    Image {
        id: String,
        frame: i64,
        kind: GuideIncidentImageKind,
    },
    Mark(Option<String>),
    SetKept(String, bool),
    Delete(String),
    DeleteUnkept,
    Archive(String),
}

pub(super) enum Update {
    Listed(Result<GuideIncidentListDto, Failure>),
    Detail(String, Result<Box<GuideIncidentDto>, Failure>),
    Image((String, i64), Result<DecodedImage, Failure>),
    /// A mutation finished; the list is refreshed afterwards.
    Done(Result<Done, Failure>),
    Archived(Result<PathBuf, Failure>),
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        let text = |e: ClientError| api(&e);
        match self {
            Self::List => Update::Listed(client.guider_incidents().await.map_err(text)),
            Self::Detail(id) => {
                let result = client
                    .guider_incident(&id)
                    .await
                    .map(Box::new)
                    .map_err(text);
                Update::Detail(id, result)
            }
            Self::Image { id, frame, kind } => {
                let result = match client.guider_incident_image(&id, frame, kind).await {
                    Ok(image) => {
                        let (png, x0, y0, binning) = (image.png, image.x0, image.y0, image.binning);
                        tokio::task::spawn_blocking(move || prepare(&png, x0, y0, binning))
                            .await
                            .unwrap_or_else(|e| Err(Failure::Task(e.to_string())))
                    }
                    Err(e) => Err(api(&e)),
                };
                Update::Image((id, frame), result)
            }
            Self::Mark(note) => Update::Done(
                client
                    .guider_mark_incident(&GuideIncidentMarkRequest { note })
                    .await
                    .map(|_| Done::Marked)
                    .map_err(text),
            ),
            Self::SetKept(id, kept) => Update::Done(
                client
                    .guider_set_incident_kept(&id, kept)
                    .await
                    .map(|()| if kept { Done::Kept } else { Done::Released })
                    .map_err(text),
            ),
            Self::Delete(id) => Update::Done(
                client
                    .guider_delete_incident(&id)
                    .await
                    .map(|()| Done::Deleted)
                    .map_err(text),
            ),
            Self::DeleteUnkept => Update::Done(
                client
                    .guider_delete_incidents()
                    .await
                    .map(|d| Done::DeletedUnkept(d.deleted))
                    .map_err(text),
            ),
            Self::Archive(id) => Update::Archived(save_archive(client, &id).await),
        }
    }
}

async fn save_archive(client: &Client, id: &str) -> Result<PathBuf, Failure> {
    let bytes = client
        .guider_incident_archive(id)
        .await
        .map_err(|e| api(&e))?;
    let path = downloads_dir().join(archive_name(id));
    tokio::fs::write(&path, &bytes)
        .await
        .map_err(|e| Failure::Write {
            path: path.display().to_string(),
            error: e.to_string(),
        })?;
    Ok(path)
}

/// The longest note the daemon takes, in characters.
const NOTE_MAX: usize = 500;

/// State of the incidents view.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent request flags, as in the other panels"
)]
pub(super) struct Panel {
    list: Option<GuideIncidentListDto>,
    selected: Option<String>,
    detail: Option<GuideIncidentDto>,
    detail_pending: bool,
    frame: Option<i64>,
    image: Option<DecodedImage>,
    texture: Option<TextureHandle>,
    image_key: Option<(String, i64)>,
    image_pending: bool,
    image_error: Option<Failure>,
    /// The list or the shown incident could not be read.
    error: Option<Failure>,
    /// The last action was refused; stays until the next one.
    refusal: Option<Failure>,
    notice: Option<Notice>,
    note: String,
    busy: bool,
    list_pending: bool,
    next_refresh: Instant,
    confirm_delete_all: bool,
    confirm_delete: bool,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            list: None,
            selected: None,
            detail: None,
            detail_pending: false,
            frame: None,
            image: None,
            texture: None,
            image_key: None,
            image_pending: false,
            image_error: None,
            error: None,
            refusal: None,
            notice: None,
            note: String::new(),
            busy: false,
            list_pending: false,
            next_refresh: Instant::now(),
            confirm_delete_all: false,
            confirm_delete: false,
        }
    }
}

impl Panel {
    /// Forget everything (new daemon connection).
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    /// An incident event arrived: refresh at the next opportunity.
    pub(super) fn poke(&mut self) {
        self.next_refresh = Instant::now();
    }

    /// Requests due now (called every frame while the view is open).
    pub(super) fn due_requests(&mut self) -> Vec<Request> {
        if !self.list_pending && Instant::now() >= self.next_refresh {
            self.list_pending = true;
            return vec![Request::List];
        }
        Vec::new()
    }

    pub(super) fn apply(&mut self, update: Update) -> Vec<Request> {
        let mut follow = Vec::new();
        match update {
            Update::Listed(result) => {
                self.list_pending = false;
                self.next_refresh = Instant::now() + POLL;
                match result {
                    Ok(list) => {
                        self.error = None;
                        let known = self
                            .selected
                            .as_ref()
                            .is_some_and(|id| list.incidents.iter().any(|i| &i.id == id));
                        if !known && self.selected.is_some() {
                            self.deselect();
                        }
                        // an incident that was still recording gets its final numbers
                        let refresh = self.selected.as_ref().and_then(|id| {
                            let new = list.incidents.iter().find(|i| &i.id == id)?;
                            let old = self.detail.as_ref().map(|d| &d.summary)?;
                            (new.frame_count != old.frame_count || new.ongoing != old.ongoing)
                                .then(|| id.clone())
                        });
                        self.list = Some(list);
                        if let Some(id) = refresh
                            && !self.detail_pending
                        {
                            self.detail_pending = true;
                            follow.push(Request::Detail(id));
                        }
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Update::Detail(id, result) => {
                if self.selected.as_deref() != Some(id.as_str()) {
                    return follow;
                }
                self.detail_pending = false;
                match result {
                    Ok(detail) => {
                        self.detail = Some(*detail);
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            Update::Image(key, result) => {
                if self.image_key.as_ref() != Some(&key) {
                    return follow;
                }
                self.image_pending = false;
                match result {
                    Ok(image) => {
                        self.image = Some(image);
                        self.texture = None;
                        self.image_error = None;
                    }
                    Err(e) => self.image_error = Some(e),
                }
            }
            Update::Done(result) => {
                self.busy = false;
                match result {
                    Ok(done) => {
                        if matches!(done, Done::Marked) {
                            self.note.clear();
                        }
                        self.notice = Some(Notice::Done(done));
                        self.refusal = None;
                    }
                    Err(e) => self.refusal = Some(e),
                }
                self.next_refresh = Instant::now();
                if let Some(id) = &self.selected {
                    self.detail_pending = true;
                    follow.push(Request::Detail(id.clone()));
                }
            }
            Update::Archived(result) => {
                self.busy = false;
                match result {
                    Ok(path) => {
                        self.notice = Some(Notice::Archived(path));
                        self.refusal = None;
                    }
                    Err(e) => self.refusal = Some(e),
                }
            }
        }
        follow
    }

    fn deselect(&mut self) {
        self.selected = None;
        self.detail = None;
        self.detail_pending = false;
        self.frame = None;
        self.image = None;
        self.texture = None;
        self.image_key = None;
        self.image_pending = false;
        self.image_error = None;
        self.confirm_delete = false;
    }

    fn select(&mut self, id: &str) -> Request {
        self.deselect();
        self.selected = Some(id.to_owned());
        self.detail_pending = true;
        Request::Detail(id.to_owned())
    }

    fn select_frame(&mut self, id: &str, frame: &GuideIncidentFrameDto) -> Option<Request> {
        self.frame = Some(frame.frame);
        self.image = None;
        self.texture = None;
        self.image_error = None;
        self.image_key = None;
        self.image_pending = false;
        let kind = image_kind(frame)?;
        self.image_key = Some((id.to_owned(), frame.frame));
        self.image_pending = true;
        Some(Request::Image {
            id: id.to_owned(),
            frame: frame.frame,
            kind,
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        ready: bool,
        language: Language,
    ) -> Vec<Request> {
        let palette = theme.palette();
        let mut out = Vec::new();
        egui::Panel::left("incident-list")
            .resizable(true)
            .default_size(310.0)
            .show(ui, |ui| {
                self.list_view(ui, palette, language, ready, &mut out);
            });
        egui::CentralPanel::default().show(ui, |ui| {
            for error in self.error.iter().chain(&self.refusal) {
                Banner::new(Severity::Danger, &error.text(language)).show(ui);
            }
            if let Some(notice) = &self.notice {
                Banner::new(Severity::Success, &notice.text(language)).show(ui);
            }
            egui::ScrollArea::vertical()
                .id_salt("incident-detail")
                .auto_shrink([false, false])
                .show(ui, |ui| self.detail_view(ui, palette, language, &mut out));
        });
        out
    }

    #[allow(clippy::too_many_lines, reason = "one linear layout")]
    fn list_view(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        ready: bool,
        out: &mut Vec<Request>,
    ) {
        ui.horizontal(|ui| {
            title(ui, TitleLevel::Area, language.t("incidents-title"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(
                        ready && !self.list_pending,
                        Button::secondary(language.t("incidents-refresh")),
                    )
                    .clicked()
                {
                    self.poke();
                }
            });
        });
        if !ready {
            ui.label(RichText::new(language.t("incidents-connect-daemon")).color(palette.muted));
            return;
        }
        Field::new(language.t("incidents-note")).text_options(ui, &mut self.note, NOTE_MAX, false);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!self.busy, Button::primary(language.t("incidents-mark")))
                .on_hover_text(language.t_attr("incidents-mark", "tooltip"))
                .clicked()
            {
                self.busy = true;
                self.notice = None;
                let note = self.note.trim();
                let note = (!note.is_empty()).then(|| note.to_owned());
                out.push(Request::Mark(note));
            }
            if self.confirm_delete_all {
                if ui
                    .add(Button::danger(language.t("incidents-delete")))
                    .clicked()
                {
                    self.confirm_delete_all = false;
                    self.busy = true;
                    self.deselect();
                    out.push(Request::DeleteUnkept);
                }
                if ui.add(Button::quiet(language.t("common-cancel"))).clicked() {
                    self.confirm_delete_all = false;
                }
            } else if ui
                .add_enabled(
                    !self.busy,
                    Button::quiet(language.t("incidents-delete-unkept")),
                )
                .clicked()
            {
                self.confirm_delete_all = true;
            }
        });
        if self.confirm_delete_all {
            Banner::new(
                Severity::Warning,
                language.t("incidents-delete-unkept-warning"),
            )
            .show(ui);
        }
        ui.separator();
        let Some(list) = &self.list else {
            let message = if self.list_pending {
                language.t("incidents-loading")
            } else {
                language.t("incidents-refresh-to-load")
            };
            ui.label(RichText::new(message).color(palette.muted));
            return;
        };
        if !list.enabled {
            ui.label(RichText::new(language.t("incidents-recorder-off")).color(palette.muted));
        }
        ui.label(
            RichText::new(tr!(
                language,
                "incidents-storage-line",
                used = language.size(list.used_bytes.max(0).cast_unsigned()),
                budget = language.size(list.budget_bytes.max(0).cast_unsigned()),
                max = list.max_incidents,
                recording = if list.recording_id.is_some() {
                    "yes"
                } else {
                    "no"
                },
            ))
            .small()
            .color(palette.muted),
        );
        ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
        let mut pick = None;
        egui::ScrollArea::vertical()
            .id_salt("incident-rows")
            .show(ui, |ui| {
                if list.incidents.is_empty() {
                    ui.label(RichText::new(language.t("incidents-empty")).color(palette.muted));
                }
                for incident in &list.incidents {
                    let selected = self.selected.as_deref() == Some(incident.id.as_str());
                    let summary = summary_text(incident, language);
                    let time = stamp(incident.start);
                    let title = if incident.kept {
                        tr!(
                            language,
                            "incidents-row-kept",
                            summary = summary,
                            time = time
                        )
                    } else {
                        format!("{summary}, {time}")
                    };
                    let response = ui.add_sized(
                        [ui.available_width(), 0.0],
                        egui::Button::selectable(selected, title).wrap(),
                    );
                    // Pressing it again reads an incident that failed to load.
                    let missing = self.detail.is_none() && !self.detail_pending;
                    if response.clicked() && (!selected || missing) {
                        pick = Some(incident.id.clone());
                    }
                }
            });
        if let Some(id) = pick {
            out.push(self.select(&id));
        }
    }

    #[allow(clippy::too_many_lines, reason = "one linear layout")]
    fn detail_view(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        out: &mut Vec<Request>,
    ) {
        let Some(id) = self.selected.clone() else {
            Card::new().show(ui, |ui| {
                ui.label(RichText::new(language.t("incidents-choose")).color(palette.muted));
            });
            return;
        };
        let Some(detail) = self.detail.take() else {
            if self.detail_pending {
                ui.label(language.t("incidents-loading-incident"));
            }
            return;
        };
        let s = &detail.summary;
        ui.horizontal_wrapped(|ui| {
            title(ui, TitleLevel::Area, incident_title(&s.kind, language));
            if s.ongoing {
                ui.add(Chip::new(
                    Status::Running,
                    language.t("incidents-recording-now"),
                ));
            }
            if s.kept {
                ui.add(Chip::new(Status::Done, language.t("incidents-kept-chip")));
            }
        });
        ui.horizontal_wrapped(|ui| {
            let mut kept = s.kept;
            if ui
                .checkbox(&mut kept, language.t("incidents-keep"))
                .on_hover_text(language.t_attr("incidents-keep", "tooltip"))
                .changed()
            {
                self.busy = true;
                out.push(Request::SetKept(id.clone(), kept));
            }
            if ui
                .add_enabled(
                    !self.busy,
                    Button::secondary(language.t("incidents-save-archive")),
                )
                .on_hover_text(language.t_attr("incidents-save-archive", "tooltip"))
                .clicked()
            {
                self.busy = true;
                self.notice = None;
                out.push(Request::Archive(id.clone()));
            }
            if self.confirm_delete {
                if ui
                    .add(Button::danger(language.t("incidents-delete")))
                    .clicked()
                {
                    self.confirm_delete = false;
                    self.busy = true;
                    out.push(Request::Delete(id.clone()));
                    self.deselect();
                }
                if ui.add(Button::quiet(language.t("common-cancel"))).clicked() {
                    self.confirm_delete = false;
                }
            } else if ui
                .add_enabled(!self.busy, Button::quiet(language.t("incidents-delete")))
                .clicked()
            {
                self.confirm_delete = true;
            }
            if self.busy {
                ui.spinner();
            }
        });
        if self.selected.is_none() {
            return;
        }
        if let Some(note) = &s.note {
            ui.label(tr!(language, "incidents-note-line", note = note.as_str()));
        }
        ui.label(
            RichText::new(tr!(
                language,
                "incidents-tags",
                profile = s
                    .tags
                    .profile_name
                    .as_deref()
                    .unwrap_or_else(|| language.t("incidents-no-profile")),
                camera = s
                    .tags
                    .guide_camera
                    .as_deref()
                    .unwrap_or_else(|| language.t("incidents-unknown-camera")),
                simulator = if s.tags.simulator { "yes" } else { "no" },
            ))
            .small()
            .color(palette.muted),
        );
        Card::new()
            .title(language.t("incidents-recording"))
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(Readout::new(
                        language.t("incidents-started"),
                        &stamp(s.start),
                    ));
                    ui.add(Readout::new(
                        language.t("incidents-frames"),
                        &s.frame_count.to_string(),
                    ));
                    ui.add(Readout::new(
                        language.t("incidents-storage"),
                        &language.size(s.size_bytes.max(0).cast_unsigned()),
                    ));
                });
            });
        ui.add_space(tokens(ui.ctx()).space.stack);
        Card::new()
            .title(language.t("incidents-diagnosis"))
            .show(ui, |ui| diagnosis_view(ui, palette, language, &detail));
        ui.add_space(tokens(ui.ctx()).space.stack);
        Card::new().show(ui, |ui| {
            self.frames_view(ui, palette, language, &id, &detail, out);
        });
        self.detail = Some(detail);
    }

    fn frames_view(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        id: &str,
        detail: &GuideIncidentDto,
        out: &mut Vec<Request>,
    ) {
        title(ui, TitleLevel::Section, language.t("incidents-frames"));
        if let Some(why) = &detail.summary.frames_omitted {
            ui.label(
                RichText::new(tr!(
                    language,
                    "incidents-frames-omitted",
                    reason = omitted_reason(why, language),
                ))
                .small()
                .color(palette.muted),
            );
        }
        if detail.frames.is_empty() {
            ui.label(RichText::new(language.t("incidents-no-frames")).color(palette.muted));
            return;
        }
        let row_height =
            ui.text_style_height(&egui::TextStyle::Monospace) + tokens(ui.ctx()).space.inline;
        let mut pick = None;
        egui::ScrollArea::vertical()
            .id_salt("incident-frames")
            .max_height(row_height * 9.0)
            .show_rows(ui, row_height, detail.frames.len(), |ui, range| {
                for index in range {
                    let frame = &detail.frames[index];
                    let selected = self.frame == Some(frame.frame);
                    let text = RichText::new(frame_line(frame, language)).monospace();
                    if ui.selectable_label(selected, text).clicked() {
                        pick = Some(index);
                    }
                }
            });
        if let Some(index) = pick
            && let Some(request) = self.select_frame(id, &detail.frames[index])
        {
            out.push(request);
        }
        ui.add_space(tokens(ui.ctx()).space.inline);
        self.image_view(ui, palette, language, detail);
    }

    fn image_view(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        detail: &GuideIncidentDto,
    ) {
        let Some(number) = self.frame else {
            ui.label(RichText::new(language.t("incidents-select-frame")).color(palette.muted));
            return;
        };
        let Some(frame) = detail.frames.iter().find(|f| f.frame == number) else {
            return;
        };
        if image_kind(frame).is_none() {
            ui.label(RichText::new(language.t("incidents-no-image")).color(palette.muted));
            return;
        }
        if self.image_pending {
            ui.label(language.t("incidents-loading-image"));
        }
        if let Some(error) = &self.image_error {
            Banner::new(Severity::Danger, &error.text(language)).show(ui);
        }
        let Some(image) = &self.image else { return };
        let texture = self.texture.get_or_insert_with(|| {
            ui.ctx().load_texture(
                "incident-image",
                ColorImage::from_gray([image.width, image.height], &image.gray),
                TextureOptions::NEAREST,
            )
        });
        let scale = (ui.available_width() / image.width.max(1) as f32)
            .min(420.0 / image.height.max(1) as f32)
            .max(f32::EPSILON);
        let size = egui::vec2(image.width as f32 * scale, image.height as f32 * scale);
        let resolved = tokens(ui.ctx());
        let (colors, shape) = (resolved.color, resolved.shape);
        let response = ui.add(egui::Image::new((texture.id(), size)).tint(colors.texture_tint()));
        let marks = match (
            frame.lock_x.zip(frame.lock_y),
            frame.star_x.zip(frame.star_y),
        ) {
            (Some(_), Some(_)) => language.t("incidents-marks-both"),
            (Some(_), None) => language.t("incidents-marks-lock"),
            (None, Some(_)) => language.t("incidents-marks-star"),
            (None, None) => language.t("incidents-marks-none"),
        };
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Image,
                true,
                tr!(
                    language,
                    "incidents-image-accessible",
                    number = number,
                    marks = marks,
                ),
            )
        });
        let to_screen = |x: f64, y: f64| {
            let px = (x - f64::from(image.x0)) / f64::from(image.binning);
            let py = (y - f64::from(image.y0)) / f64::from(image.binning);
            response.rect.min + egui::vec2(px as f32 * scale, py as f32 * scale)
        };
        let painter = ui.painter_at(response.rect);
        if let (Some(x), Some(y)) = (frame.lock_x, frame.lock_y) {
            painter.circle_stroke(
                to_screen(x, y),
                10.0,
                egui::Stroke::new(shape.emphasis, colors.marker),
            );
        }
        if let (Some(x), Some(y)) = (frame.star_x, frame.star_y) {
            let center = to_screen(x, y);
            let stroke = egui::Stroke::new(shape.emphasis, palette.accent);
            for axis in [egui::vec2(6.0, 0.0), egui::vec2(0.0, 6.0)] {
                painter.line_segment([center - axis, center + axis], stroke);
            }
        }
        ui.label(
            RichText::new(tr!(
                language,
                "incidents-image-caption",
                number = number,
                width = image.width,
                height = image.height,
                binning = image.binning,
            ))
            .small()
            .color(palette.muted),
        );
    }
}

fn frame_line(f: &GuideIncidentFrameDto, language: Language) -> String {
    let time = crate::platform::local_time(f.timestamp.0, "%H:%M:%S");
    let total = f.total_arcsec.map_or_else(
        || "   -  ".to_owned(),
        |v| format!("{:>5}″", language.decimal(v, 2)),
    );
    let snr = f
        .snr
        .map_or_else(|| "  -".to_owned(), |v| format!("{v:3.0}"));
    let mut flags = String::new();
    if !f.star_found {
        flags.push_str("  ");
        flags.push_str(language.t("incidents-flag-star-lost"));
    }
    if f.settling {
        flags.push_str("  ");
        flags.push_str(language.t("incidents-flag-settling"));
    }
    if f.has_context {
        flags.push_str("  ");
        flags.push_str(language.t("incidents-flag-picture"));
    }
    format!(
        "#{:<6} {time} {:<14} {total} SNR {snr}{flags}",
        f.frame,
        guider_state(&f.state, language),
    )
}

fn diagnosis_view(
    ui: &mut egui::Ui,
    palette: Palette,
    language: Language,
    detail: &GuideIncidentDto,
) {
    ui.group(|ui| {
        ui.set_width(ui.available_width());
        match &detail.diagnosis {
            Some(d) => {
                ui.label(
                    RichText::new(tr!(
                        language,
                        "incidents-likely-cause",
                        cause = cause_name(&d.cause, language),
                    ))
                    .strong(),
                );
                ui.label(&d.message);
                for evidence in &d.evidence {
                    ui.label(RichText::new(format!("• {}", evidence.message)).color(palette.muted));
                }
            }
            None => {
                ui.label(RichText::new(language.t("incidents-no-diagnosis")).color(palette.muted));
            }
        }
    });
    if !detail.triggers.is_empty() {
        egui::CollapsingHeader::new(tr!(
            language,
            "incidents-triggers",
            count = detail.triggers.len(),
        ))
        .default_open(true)
        .show(ui, |ui| {
            for t in &detail.triggers {
                let time = crate::platform::local_time(t.time.0, "%H:%M:%S");
                ui.label(format!(
                    "{} {}, {}{}",
                    time,
                    incident_title(&t.kind, language),
                    t.message,
                    t.detail
                        .as_deref()
                        .map_or_else(String::new, |d| format!(" ({d})"))
                ));
            }
        });
    }
    if !detail.markers.is_empty() {
        egui::CollapsingHeader::new(tr!(
            language,
            "incidents-timeline",
            count = detail.markers.len(),
        ))
        .show(ui, |ui| {
            for m in &detail.markers {
                let time = crate::platform::local_time(m.time.0, "%H:%M:%S");
                ui.label(format!(
                    "{} {}{}",
                    time,
                    marker_name(&m.marker_type, language),
                    m.text
                        .as_deref()
                        .map_or_else(String::new, |t| format!(": {t}"))
                ));
            }
        });
    }
    ui.add_space(tokens(ui.ctx()).space.inline);
}

#[cfg(test)]
pub(super) fn visual_fixture() -> Panel {
    use serde_json::json;

    let frames = (0..4)
        .map(|index| {
            json!({
                "frame": 940 + index, "timestamp": "2026-12-11T22:34:06Z",
                "exposureMs": 2000.0, "state": "Guiding", "settling": false, "dithering": false,
                "starFound": index != 2, "primaryEstimated": false, "lockX": 46.0, "lockY": 46.0,
                "starX": 50.0, "starY": 48.0, "totalArcsec": 2.6, "snr": ([26, 19, 0, 20][index]),
                "raDuration": 72, "raDirection": "West", "decDuration": 0, "decDirection": "",
                "raLimited": false, "decLimited": false, "stars": [], "hasContext": true,
                "hasKey": false, "crops": 0
            })
        })
        .collect::<Vec<_>>();
    let detail: GuideIncidentDto = serde_json::from_value(json!({
        "id": "20261211-223400-StarLost", "start": "2026-12-11T22:34:00Z", "end": "2026-12-11T22:34:18Z",
        "kind": "StarLost", "kinds": ["StarLost"], "occurrences": 1, "ongoing": false,
        "endReason": "recovered", "kept": true, "sizeBytes": 62464, "frameCount": 4,
        "tags": {"profileName": "Portable rig", "guideCamera": "Guide camera", "simulator": true, "pixelScale": 1.4},
        "diagnosis": {
            "cause": "clouds", "message": "Clouds likely interrupted tracking.", "parameters": {},
            "evidence": [{"code": "starSnr", "message": "Guide star signal dropped before lock was lost.", "parameters": {}}]
        },
        "triggers": [], "markers": [], "sensorWidth": 96, "sensorHeight": 96,
        "contextBinning": 1, "searchRegionPx": 12,
        "frames": frames,
    })).unwrap();
    let list = GuideIncidentListDto {
        incidents: vec![detail.summary.clone()],
        enabled: true,
        recording_id: None,
        used_bytes: 62464,
        budget_bytes: 64 * 1024 * 1024,
        max_incidents: 20,
        simulator_used_bytes: 62464,
        simulator_budget_bytes: 64 * 1024 * 1024,
    };
    #[allow(
        clippy::cast_sign_loss,
        reason = "positive synthetic intensities are capped at 255"
    )]
    let gray = (0..96 * 96)
        .map(|index| {
            let x = f64::from(index % 96);
            let y = f64::from(index / 96);
            let stars: f64 = [(50.0, 48.0, 216.0), (12.0, 28.0, 130.0), (76.0, 73.0, 94.0)]
                .into_iter()
                .map(|(sx, sy, peak)| peak * (-((x - sx).powi(2) + (y - sy).powi(2)) / 5.2).exp())
                .sum();
            (18.0 + f64::from(index * 47 % 13) + stars).min(255.0) as u8
        })
        .collect();
    Panel {
        list: Some(list),
        selected: Some(detail.summary.id.clone()),
        detail: Some(detail),
        frame: Some(941),
        image: Some(DecodedImage {
            width: 96,
            height: 96,
            gray,
            x0: 0,
            y0: 0,
            binning: 1,
        }),
        ..Panel::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png16(width: u32, height: u32, pixels: Vec<u16>) -> Vec<u8> {
        let buffer =
            image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_raw(width, height, pixels)
                .expect("buffer");
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageLuma16(buffer)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode");
        out.into_inner()
    }

    #[test]
    fn png_roundtrip_and_stretch() {
        let pixels: Vec<u16> = (0..100).map(|i| 1000 + i * 10).collect();
        let png = png16(10, 10, pixels);
        let decoded = prepare(&png, 4, 8, 2).expect("decode");
        assert_eq!((decoded.width, decoded.height), (10, 10));
        assert_eq!((decoded.x0, decoded.y0, decoded.binning), (4, 8, 2));
        assert_eq!(decoded.gray.len(), 100);
        assert!(decoded.gray[0] <= 2);
        assert_eq!(decoded.gray[99], 255);
        assert!(decoded.gray.windows(2).all(|w| w[0] <= w[1]));
    }

    #[test]
    fn stretch_handles_flat_and_empty_images() {
        assert_eq!(stretch(&[]).len(), 0);
        let flat = stretch(&[500; 16]);
        assert!(flat.iter().all(|&v| v == 0));
    }

    #[test]
    fn broken_png_is_an_error_not_a_panic() {
        assert!(prepare(b"not a png", 0, 0, 1).is_err());
    }

    #[test]
    fn archive_names_are_sanitised() {
        assert_eq!(
            archive_name("2026-11-19_a/../b"),
            "incident-2026-11-19_ab.zip"
        );
    }

    #[test]
    fn sizes_and_selection_reset() {
        let mut panel = Panel::default();
        let first = panel.due_requests();
        assert!(matches!(first.as_slice(), [Request::List]));
        assert!(panel.due_requests().is_empty());
        let _ = panel.select("a");
        assert!(
            panel
                .apply(Update::Detail("b".into(), Err(Failure::Task("x".into()))))
                .is_empty()
        );
        assert!(panel.detail_pending);
        assert!(panel.error.is_none());
    }

    #[test]
    fn api_errors_stay_inline() {
        let mut panel = Panel::default();
        let _ = panel.apply(Update::Listed(Err(Failure::Api(ApiError::Busy(
            "guider not connected".into(),
        )))));
        assert_eq!(
            panel
                .error
                .as_ref()
                .map(|e| e.text(Language::German))
                .as_deref(),
            Some("Gerade nicht möglich: guider not connected")
        );
        assert!(!panel.list_pending);
    }
}
