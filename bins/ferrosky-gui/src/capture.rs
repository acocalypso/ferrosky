// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Capture controls, recent exposures and the live camera preview.

use crate::i18n::client_error_text;
use crate::i18n::tr;
use crate::network::{self, ImageData, Snapshot};
use crate::theme::{
    self, Theme,
    components::{Button, ThumbnailTile, TitleLevel, title},
};
use crate::ui_preferences::{Language, Mode};
use crate::viewer::{self, Stretch, View};
use eframe::egui;
use ferrosky_client::{Client, ClientError, job_result};
use ferrosky_proto::{
    CameraCapabilitiesDto, CaptureCamera, CaptureRequest, DeviceSummaryDto, FilterDto,
    FrameTypeDto, ImageListQuery, ImageStarsDto, ImageSummary, LiveViewRequest, PlateSolveResult,
    PlateSolver, ProblemCode, Uuid,
};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

pub(crate) mod night;
mod stars;
mod tilt;

const HISTORY_LIMIT: u32 = 8;
/// Sensor samples kept for stepping back and forth: three 26 MP frames.
const RECENT_BYTES: usize = 160 * 1024 * 1024;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(450);
const DEVICE_INTERVAL: Duration = Duration::from_secs(3);

/// Requests driven by the Capture workspace.
pub(super) enum Request {
    Devices(DeviceKey),
    Image(Uuid),
    History,
    Thumbnail(Uuid),
    Solvers,
    Solve(Uuid, Option<PlateSolver>),
    StartLive(LiveViewRequest, oneshot::Sender<Uuid>),
    LiveFrame(Uuid),
    StopLive(Uuid),
    Stars(Uuid),
    Night,
    Tilt(Uuid),
}

/// A Capture request's response, tagged with the resource it addressed.
pub(super) enum Update {
    Devices(DeviceKey, Result<Box<Options>, String>),
    Image(Uuid, Result<Box<ImageData>, String>),
    History(Result<Vec<ImageSummary>, String>),
    Thumbnail(Uuid, Option<egui::ColorImage>),
    Solvers(Result<Vec<PlateSolver>, String>),
    Solve(Uuid, Result<PlateSolveResult, String>),
    LiveStarted(Result<Uuid, String>),
    LiveFrame(Uuid, Result<Option<egui::ColorImage>, String>),
    LiveStopped(Uuid, Result<(), String>),
    Stars(Uuid, Result<ImageStarsDto, String>),
    Night(Result<Vec<ImageSummary>, String>),
    Tilt(Uuid, Result<Box<tilt::Inspection>, String>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct DeviceKey {
    camera: Option<String>,
    wheel: Option<String>,
}

impl DeviceKey {
    fn from_snapshot(snapshot: &Snapshot) -> Self {
        fn connected_id(device: &DeviceSummaryDto) -> Option<String> {
            device
                .connected
                .then(|| device.device_id.clone().unwrap_or_default())
        }
        Self {
            camera: connected_id(&snapshot.devices.camera),
            wheel: connected_id(&snapshot.devices.filter_wheel),
        }
    }
}

#[derive(Default)]
pub(super) struct Options {
    camera: Option<CameraCapabilitiesDto>,
    filters: Vec<FilterDto>,
}

async fn solve_image(client: &Client, id: Uuid, solver: Option<PlateSolver>) -> Update {
    let result = async {
        let job = client
            .plate_solve_request(
                &ferrosky_proto::PlateSolveRequest {
                    image_id: id,
                    solver,
                },
                None,
            )
            .await?;
        let complete = client.wait_job(job.id, Duration::from_secs(180)).await?;
        job_result(&complete)
    }
    .await;
    Update::Solve(id, result.map_err(|error| client_error_text(&error)))
}

impl Request {
    /// Execute against the current daemon. The window discards responses from old connections.
    pub(super) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::Devices(key) => {
                let (camera, filters) = tokio::join!(
                    async {
                        if key.camera.is_some() {
                            client.camera_state().await.map(|s| s.capabilities)
                        } else {
                            Ok(None)
                        }
                    },
                    async {
                        if key.wheel.is_some() {
                            client.filter_wheel_filters().await
                        } else {
                            Ok(Vec::new())
                        }
                    },
                );
                Update::Devices(
                    key,
                    match (camera, filters) {
                        (Ok(camera), Ok(filters)) => Ok(Box::new(Options { camera, filters })),
                        (Err(error), _) | (_, Err(error)) => Err(client_error_text(&error)),
                    },
                )
            }
            Self::Image(id) => Update::Image(
                id,
                network::image(client, id)
                    .await
                    .map(Box::new)
                    .map_err(|error| client_error_text(&error)),
            ),
            Self::History => {
                let query = ImageListQuery {
                    limit: Some(HISTORY_LIMIT),
                    ..ImageListQuery::default()
                };
                let page = client.images(&query).await;
                Update::History(
                    page.map(|page| page.items)
                        .map_err(|error| client_error_text(&error)),
                )
            }
            Self::Thumbnail(id) => {
                let pixels = match client.image_thumbnail(id).await {
                    Ok(bytes) => network::decode_preview(bytes).await.ok(),
                    Err(_) => None,
                };
                Update::Thumbnail(id, pixels)
            }
            Self::Solvers => Update::Solvers(
                client
                    .plate_solvers()
                    .await
                    .map_err(|error| client_error_text(&error)),
            ),
            Self::Solve(id, solver) => solve_image(client, id, solver).await,
            Self::Stars(id) => {
                let stars = client.image_stars(id, Some(stars::LIMIT)).await;
                Update::Stars(id, stars.map_err(|error| client_error_text(&error)))
            }
            Self::Night => Update::Night(night::load(client).await),
            Self::Tilt(id) => Update::Tilt(id, tilt::load(client, id).await),
            Self::StartLive(request, accepted) => {
                let result = client
                    .start_live_view(&request)
                    .await
                    .map(|job| job.id)
                    .map_err(|error| client_error_text(&error));
                if let Ok(id) = result
                    && accepted.send(id).is_err()
                {
                    // The connection changed before the UI could own this job.
                    let _ = client.cancel_job(id).await;
                }
                Update::LiveStarted(result)
            }
            Self::LiveFrame(id) => {
                let frame = match client.live_view_frame(id, None).await {
                    Ok(bytes) => network::decode_preview(bytes).await.map(Some),
                    Err(error) if error.code() == Some(ProblemCode::ImageNotFound) => Ok(None),
                    Err(error) => Err(error),
                };
                Update::LiveFrame(id, frame.map_err(|error| client_error_text(&error)))
            }
            Self::StopLive(id) => {
                let result = async {
                    let job = client.cancel_job(id).await?;
                    client.wait_job(job.id, Duration::from_secs(20)).await?;
                    Ok::<(), ClientError>(())
                }
                .await;
                Update::LiveStopped(id, result.map_err(|error| client_error_text(&error)))
            }
        }
    }
}

#[derive(Default, PartialEq, Eq)]
enum Live {
    #[default]
    Idle,
    Starting,
    Running(Uuid),
    Stopping(Uuid),
}

#[derive(Default)]
struct History {
    items: Vec<ImageSummary>,
    thumbnails: HashMap<Uuid, Option<egui::TextureHandle>>,
    pending_thumbnail: Option<Uuid>,
    last_seen: Option<Uuid>,
    requested: bool,
    pending: bool,
    error: Option<String>,
}

/// Longest exposure where the camera names none, seconds; the daemon uses the same.
const MAX_EXPOSURE_S: f64 = 86_400.0;

/// A running exposure keeps its abort path even if the device link drops.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CameraState {
    Disconnected,
    Idle,
    Busy,
    /// A sequence or a flat run has the camera, also between its pictures.
    Sequence,
}

/// A read-only view of the current workstation.
pub(super) struct Workspace<'a> {
    pub(super) theme: Theme,
    pub(super) language: Language,
    pub(super) max_texture: u32,
    pub(super) ready: bool,
    pub(super) mode: Mode,
    pub(super) camera: CameraState,
    pub(super) progress: Option<(f32, String)>,
    pub(super) target: Option<&'a str>,
    pub(super) hide_inspector: bool,
    /// Lower edge of the visible page before it scrolls, down to which the picture reaches.
    pub(super) bottom: f32,
}

/// Command emitted by the visible Capture controls.
pub(super) enum Action {
    Capture,
    Abort,
    ClearTarget,
    HideInspector(bool),
    SolverSetup,
    CheckOptics,
    Run(Request),
}

/// UI-owned Capture settings, selection and previews.
pub(super) struct Panel {
    pub(super) exposure: f64,
    pub(super) count: u32,
    gain: Option<i32>,
    readout_mode: Option<i32>,
    pub(super) offset: Option<i32>,
    pub(super) binning: Option<u32>,
    pub(super) filter: Option<String>,
    frame_type: FrameTypeDto,
    save: bool,
    device_key: DeviceKey,
    options: Options,
    devices_pending: Option<DeviceKey>,
    next_devices: Instant,
    devices_error: Option<String>,
    latest: Option<Uuid>,
    selected: Option<Uuid>,
    image_pending: Option<Uuid>,
    /// Images shown last, newest first, up to [`RECENT_BYTES`].
    recent: Vec<Arc<ImageData>>,
    image_requested: Option<Uuid>,
    image_error: Option<String>,
    /// Session-only inspection. Do not hide acquisition controls on restart.
    image_only: bool,
    pub(super) image: Option<Arc<ImageData>>,
    pub(super) stretch: Stretch,
    view: View,
    history: History,
    solvers: Option<Result<Vec<PlateSolver>, String>>,
    solver: Option<PlateSolver>,
    solving: Option<Uuid>,
    solution: Option<(Uuid, Result<PlateSolveResult, String>)>,
    live: Live,
    live_accepted: Option<oneshot::Receiver<Uuid>>,
    live_texture: Option<egui::TextureHandle>,
    live_pending: Option<Uuid>,
    live_error: Option<String>,
    next_preview: Instant,
    marks: stars::Marks,
    night: night::Night,
    tilt: tilt::Inspector,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            exposure: 1.0,
            count: 1,
            gain: None,
            readout_mode: None,
            offset: None,
            binning: None,
            filter: None,
            frame_type: FrameTypeDto::Light,
            save: true,
            device_key: DeviceKey::default(),
            options: Options::default(),
            devices_pending: None,
            next_devices: Instant::now(),
            devices_error: None,
            latest: None,
            selected: None,
            image_pending: None,
            recent: Vec::new(),
            image_requested: None,
            image_error: None,
            image_only: false,
            image: None,
            stretch: Stretch::default(),
            view: View::default(),
            history: History::default(),
            solvers: None,
            solver: None,
            solving: None,
            solution: None,
            live: Live::Idle,
            live_accepted: None,
            live_texture: None,
            live_pending: None,
            live_error: None,
            next_preview: Instant::now(),
            marks: stars::Marks::default(),
            night: night::Night::default(),
            tilt: tilt::Inspector::default(),
        }
    }
}

impl Panel {
    /// Clear daemon-owned state while preserving the operator's reusable exposure settings.
    pub(super) fn reconnect(&mut self) {
        *self = Self {
            exposure: self.exposure,
            count: self.count,
            frame_type: self.frame_type,
            save: self.save,
            ..Self::default()
        };
    }

    /// Build the exact still request from the visible settings.
    pub(super) fn capture_request(&self, target_name: Option<String>) -> CaptureRequest {
        CaptureRequest {
            camera: CaptureCamera::Camera,
            exposure_s: self.exposure,
            type_: self.frame_type,
            binning: self.binning,
            gain: self.gain,
            offset: self.offset,
            subframe: None,
            readout_mode: self.readout_mode,
            filter: self.filter.clone(),
            save: self.save,
            target_name,
            count: self.count.max(1),
        }
    }

    fn wanted_image(&self) -> Option<Uuid> {
        self.selected.or_else(|| self.latest_image())
    }

    fn latest_image(&self) -> Option<Uuid> {
        self.latest
            .or_else(|| self.history.items.first().map(|image| image.id))
    }

    /// Exposures that the timing run steps through.
    pub(super) fn bench_ids(&self) -> Vec<Uuid> {
        self.history.items.iter().map(|image| image.id).collect()
    }

    /// Pixel size of the image on screen.
    pub(super) fn bench_shown(&self) -> Option<(u32, u32)> {
        let image = self.image.as_ref()?;
        Some((image.pixels.width, image.pixels.height))
    }

    /// The image on screen.
    pub(super) fn shown_image(&self) -> Option<Uuid> {
        self.image.as_ref().map(|image| image.image.summary.id)
    }

    /// Zoom and pan of the viewer.
    pub(super) fn bench_view(&mut self) -> &mut View {
        &mut self.view
    }

    /// Select an exposure as a click on its tile does.
    pub(super) fn bench_choose(&mut self, id: Uuid) {
        self.choose_image(Some(id));
    }

    /// Refresh the recent exposures after a save or deletion.
    pub(super) fn refresh_history(&mut self) {
        self.history.requested = false;
        self.night.refresh();
    }

    fn choose_image(&mut self, id: Option<Uuid>) {
        self.selected = id;
        let wanted = self.wanted_image();
        if self.shown_image() == wanted {
            return;
        }
        self.image_requested = None;
        self.image_error = None;
        if let Some(image) = self
            .recent
            .iter()
            .find(|image| Some(image.image.summary.id) == wanted)
            .cloned()
        {
            self.image_requested = wanted;
            self.show_image(image);
        }
        // Otherwise the previous image stays until the new one has arrived.
    }

    fn observe(&mut self, snapshot: &Snapshot) {
        self.latest = snapshot.imaging.last_image_id;
        let key = DeviceKey::from_snapshot(snapshot);
        if key != self.device_key {
            if key.camera != self.device_key.camera {
                self.options.camera = None;
                self.gain = None;
                self.readout_mode = None;
                self.offset = None;
                self.binning = None;
            }
            if key.wheel != self.device_key.wheel {
                self.options.filters.clear();
                self.filter = None;
            }
            self.device_key = key;
            self.next_devices = Instant::now();
        }
        if let Live::Running(id) = self.live
            && let Some(job) = snapshot.jobs.iter().find(|job| job.id == id)
            && job.state.is_terminal()
        {
            self.end_live(job.error.as_ref().map(|error| error.title.clone()));
        }
    }

    /// Schedule bounded reads when this workspace is visible and observe running jobs.
    pub(super) fn tick(&mut self, snapshot: &Snapshot, visible: bool) -> Vec<Request> {
        self.observe(snapshot);
        let now = Instant::now();
        let mut requests = Vec::new();
        // The settings page for saving images needs the size of a frame, too.
        if !visible && self.options.camera.is_some() {
            return requests;
        }
        if self.devices_pending.is_none()
            && self.device_key.camera.is_some()
            && now >= self.next_devices
        {
            self.devices_pending = Some(self.device_key.clone());
            self.next_devices = now + DEVICE_INTERVAL;
            requests.push(Request::Devices(self.device_key.clone()));
        }
        if !visible {
            return requests;
        }
        if self.live == Live::Idle
            && self.image_pending.is_none()
            && let Some(id) = self
                .wanted_image()
                .filter(|id| Some(*id) != self.image_requested)
        {
            self.image_pending = Some(id);
            self.image_requested = Some(id);
            self.image_error = None;
            requests.push(Request::Image(id));
        }
        if self.live == Live::Idle
            && !self.history.pending
            && (!self.history.requested || self.history.last_seen != self.latest)
        {
            if !self.history.requested {
                requests.push(Request::Solvers);
            }
            self.history.pending = true;
            self.history.last_seen = self.latest;
            self.history.requested = true;
            requests.push(Request::History);
        }
        if self.live == Live::Idle
            && self.history.pending_thumbnail.is_none()
            && let Some(item) = self
                .history
                .items
                .iter()
                .find(|item| !self.history.thumbnails.contains_key(&item.id))
        {
            self.history.pending_thumbnail = Some(item.id);
            requests.push(Request::Thumbnail(item.id));
        }
        let shown = self.shown_image();
        requests.extend(self.marks.due(shown).map(Request::Stars));
        let wanted = self.wanted_image();
        requests.extend(self.tilt.due(wanted).map(Request::Tilt));
        if self.night.due(self.latest, now) {
            requests.push(Request::Night);
        }
        if let Live::Running(id) = self.live
            && self.live_pending.is_none()
            && now >= self.next_preview
        {
            self.live_pending = Some(id);
            self.next_preview = now + PREVIEW_INTERVAL;
            requests.push(Request::LiveFrame(id));
        }
        requests
    }

    /// Apply a response and update any UI-owned textures.
    pub(super) fn apply(&mut self, ctx: &egui::Context, update: Update) {
        match update {
            Update::Devices(key, result) => {
                self.devices_pending = None;
                if key == self.device_key {
                    match result {
                        Ok(options) => self.apply_options(*options),
                        Err(error) => self.devices_error = Some(error),
                    }
                }
            }
            Update::Image(id, result) => {
                self.image_pending = None;
                if self.wanted_image() == Some(id) {
                    self.apply_image(result);
                }
            }
            Update::History(result) => self.apply_history(result),
            Update::Thumbnail(id, pixels) => {
                self.history.pending_thumbnail = None;
                if let Some(item) = self.history.items.iter().find(|item| item.id == id) {
                    let rotated = item.view_rotated;
                    let texture = pixels.map(|mut pixels| {
                        if rotated {
                            // Backwards is half a turn.
                            pixels.pixels_mut().reverse();
                        }
                        ctx.load_texture(
                            format!("capture-thumbnail-{id}"),
                            pixels,
                            egui::TextureOptions::LINEAR,
                        )
                    });
                    self.history.thumbnails.insert(id, texture);
                }
            }
            Update::Solvers(result) => self.solvers = Some(result),
            Update::Solve(id, result) => {
                self.solving = None;
                self.solution = Some((id, result));
            }
            Update::LiveStarted(result) => {
                self.live_accepted = None;
                match result {
                    Ok(id) => {
                        self.live = Live::Running(id);
                        self.next_preview = Instant::now();
                    }
                    Err(error) => self.end_live(Some(error)),
                }
            }
            Update::LiveFrame(id, result) => {
                if self.live_pending == Some(id) {
                    self.live_pending = None;
                }
                if self.live == Live::Running(id) {
                    self.apply_live_frame(ctx, result);
                }
            }
            Update::LiveStopped(id, result) if self.live == Live::Stopping(id) => match result {
                Ok(()) => self.end_live(None),
                Err(error) => {
                    self.live = Live::Running(id);
                    self.live_error = Some(error);
                }
            },
            Update::LiveStopped(..) => {}
            Update::Stars(id, result) => self.marks.apply(id, result),
            Update::Night(result) => self.night.apply(result),
            Update::Tilt(id, result) => self.tilt.apply(id, result),
        }
    }

    /// Size of one image of the connected camera in pixels.
    pub(super) fn frame_size(&self) -> Option<(u32, u32)> {
        let camera = self.options.camera.as_ref()?;
        Some((camera.width_px, camera.height_px))
    }

    fn apply_options(&mut self, options: Options) {
        self.devices_error = None;
        if self
            .options
            .camera
            .as_ref()
            .map(|camera| &camera.readout_modes)
            != options.camera.as_ref().map(|camera| &camera.readout_modes)
        {
            self.readout_mode = None;
        }
        if let Some(camera) = &options.camera {
            self.gain = self.gain.filter(|value| {
                camera.gain.can_set && (camera.gain.min..=camera.gain.max).contains(value)
            });
            self.offset = self.offset.filter(|value| {
                camera.offset.can_set && (camera.offset.min..=camera.offset.max).contains(value)
            });
            self.binning = self
                .binning
                .filter(|value| camera.binning_modes.contains(value));
        }
        self.filter = self
            .filter
            .take()
            .filter(|name| options.filters.iter().any(|filter| &filter.name == name));
        self.options = options;
    }

    fn apply_image(&mut self, result: Result<Box<ImageData>, String>) {
        match result {
            Ok(image) => {
                self.show_image(Arc::from(image));
            }
            Err(error) => {
                self.image = None;
                self.image_error = Some(error);
            }
        }
    }

    /// Put `image` on screen and keep it among the recently shown ones.
    fn show_image(&mut self, image: Arc<ImageData>) {
        self.stretch.reset(image.pixels.bit_depth);
        self.stretch.auto(image.auto);
        // Frames of the same size keep the zoomed detail, so they can be compared.
        if self.image.as_ref().is_none_or(|shown| {
            (shown.pixels.width, shown.pixels.height) != (image.pixels.width, image.pixels.height)
        }) {
            self.view = View::default();
        }
        let id = image.image.summary.id;
        self.recent.retain(|other| other.image.summary.id != id);
        self.recent.insert(0, image.clone());
        let mut bytes = 0;
        self.recent.retain(|image| {
            bytes += image.pixels.data.len() * 2;
            bytes <= RECENT_BYTES
        });
        self.image = Some(image);
    }

    fn apply_history(&mut self, result: Result<Vec<ImageSummary>, String>) {
        self.history.pending = false;
        match result {
            Ok(items) => {
                self.history
                    .thumbnails
                    .retain(|id, _| items.iter().any(|image| image.id == *id));
                self.history.items = items;
                self.history.error = None;
            }
            Err(error) => self.history.error = Some(error),
        }
    }

    fn apply_live_frame(
        &mut self,
        ctx: &egui::Context,
        result: Result<Option<egui::ColorImage>, String>,
    ) {
        match result {
            Ok(Some(pixels)) => {
                self.live_error = None;
                if let Some(texture) = &mut self.live_texture {
                    texture.set(pixels, egui::TextureOptions::LINEAR);
                } else {
                    self.live_texture = Some(ctx.load_texture(
                        "capture-live",
                        pixels,
                        egui::TextureOptions::LINEAR,
                    ));
                }
            }
            Ok(None) => {}
            Err(error) => self.live_error = Some(error),
        }
    }

    fn end_live(&mut self, error: Option<String>) {
        self.live = Live::Idle;
        self.live_pending = None;
        self.live_texture = None;
        self.live_error = error;
    }

    /// Begin live view with the current still exposure and binning.
    pub(super) fn start_live(&mut self) -> Request {
        self.live = Live::Starting;
        self.live_error = None;
        let (accepted, receipt) = oneshot::channel();
        self.live_accepted = Some(receipt);
        Request::StartLive(
            LiveViewRequest {
                camera: CaptureCamera::Camera,
                exposure_s: self.exposure,
                binning: self.binning,
                subframe: None,
            },
            accepted,
        )
    }

    /// Cancel an owned live job before changing daemons, including a start in flight.
    pub(super) fn abandon_live(&mut self) -> Option<Request> {
        if let Some(mut receipt) = self.live_accepted.take() {
            // Close before checking for an id. A later sender still owns the job and cancels it,
            // whereas a sender that already delivered an id has handed responsibility to the UI.
            receipt.close();
            return receipt.try_recv().ok().map(Request::StopLive);
        }
        self.stop_live()
    }

    /// Cancel this workspace's live job if it owns one.
    pub(super) fn stop_live(&mut self) -> Option<Request> {
        let Live::Running(id) = self.live else {
            return None;
        };
        self.live = Live::Stopping(id);
        self.live_error = None;
        Some(Request::StopLive(id))
    }

    /// Keep still capture and live view from starting simultaneously.
    pub(super) fn live_is_active(&self) -> bool {
        self.live != Live::Idle
    }

    /// Draw the course of the night. Returns whether a picture was chosen, which the viewer shows.
    pub(super) fn show_night(&mut self, ui: &mut egui::Ui, theme: Theme, l: Language) -> bool {
        let chosen = self.night.show(ui, theme, l);
        if chosen.is_some() {
            self.choose_image(chosen);
        }
        chosen.is_some()
    }

    /// Draw the tilt inspector for the picture of the viewer.
    pub(super) fn show_tilt(&mut self, ui: &mut egui::Ui, l: Language) {
        if self.selected.is_some()
            && ui
                .add(Button::secondary(l.t("capture-back-latest")))
                .clicked()
        {
            self.choose_image(None);
        }
        let wanted = self.wanted_image();
        self.tilt.show(ui, wanted, l);
    }

    /// Draw capture parameters, job state, recent frames and the image viewer.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, workspace: &Workspace<'_>) -> Option<Action> {
        let language = workspace.language;
        let tools = !self.live_is_active()
            && (self.latest_image().is_some() || self.history.error.is_some());
        if !tools || self.image.is_none() {
            self.image_only = false;
        }
        let toggle = self.page_tools(ui, workspace, tools);
        let action = if self.image_only {
            None
        } else {
            self.controls(ui, workspace).or(toggle)
        };
        if let Some((fraction, text)) = &workspace.progress {
            crate::theme::components::progress(ui, *fraction, Some(text));
        }
        let colors = theme::tokens(ui.ctx()).color;
        if let Some(error) = &self.devices_error {
            ui.colored_label(
                colors.danger,
                tr!(
                    language,
                    "capture-capture-settings-unavailable",
                    error = error.as_str()
                ),
            );
        }
        if let Some(error) = &self.live_error {
            ui.colored_label(
                colors.danger,
                tr!(language, "capture-live-view-error", error = error.as_str()),
            );
        }
        if let Some(error) = &self.image_error {
            let retry = ui
                .horizontal_wrapped(|ui| {
                    ui.colored_label(
                        colors.danger,
                        tr!(
                            language,
                            "capture-image-unavailable",
                            error = error.as_str()
                        ),
                    );
                    ui.add(Button::quiet(language.t("capture-retry-image")))
                        .clicked()
                })
                .inner;
            if retry {
                self.image_requested = None;
                self.image_error = None;
            }
        }
        ui.add_space(crate::theme::space(ui).inline);
        let least = theme::tokens(ui.ctx()).size.thumb * 2.5;
        let size = egui::vec2(
            ui.available_width(),
            (workspace.bottom - ui.cursor().top()).max(least),
        );
        let column = egui::Layout::top_down(egui::Align::Min);
        let solve = ui
            .allocate_ui_with_layout(size, column, |ui| {
                if !tools || workspace.hide_inspector || self.image_only {
                    self.viewport(ui, workspace);
                    None
                } else {
                    self.still_workspace(ui, workspace)
                }
            })
            .inner;
        action.or(solve)
    }

    /// The row above the controls: picture alone, star marks and the tools column.
    fn page_tools(
        &mut self,
        ui: &mut egui::Ui,
        workspace: &Workspace<'_>,
        tools: bool,
    ) -> Option<Action> {
        let language = workspace.language;
        // The tab above already names the page where the room is short.
        let titled = ui.available_width() >= 900.0;
        ui.horizontal_wrapped(|ui| {
            if titled {
                title(ui, TitleLevel::Area, language.t("capture-title"));
            }
            if !tools {
                return None;
            }
            if self.image.is_some() {
                let label = if self.image_only {
                    language.t("capture-back-controls")
                } else {
                    language.t("capture-image-only")
                };
                if ui.add(Button::secondary(label)).clicked() {
                    self.image_only = !self.image_only;
                }
                let shown = self.shown_image();
                self.marks.switch(ui, shown, language);
                if self.image_only {
                    return None;
                }
            }
            let label = if workspace.hide_inspector {
                language.t("capture-show-tools")
            } else {
                language.t("capture-hide-tools")
            };
            ui.add(Button::secondary(label))
                .clicked()
                .then_some(Action::HideInspector(!workspace.hide_inspector))
        })
        .inner
    }

    fn still_workspace(&mut self, ui: &mut egui::Ui, workspace: &Workspace<'_>) -> Option<Action> {
        let area = ui.available_size();
        let compact = area.x < 900.0;
        // The scroll bar of the tools column is drawn at rest and takes its own width.
        let tools_width =
            (area.x * 0.30).clamp(184.0, 224.0) + ui.spacing().scroll.allocated_width();
        let viewer_width = (area.x - tools_width - ui.spacing().item_spacing.x).max(0.0);
        ui.horizontal_top(|ui| {
            let column = egui::Layout::top_down(egui::Align::Min);
            ui.allocate_ui_with_layout(egui::vec2(viewer_width, area.y), column, |ui| {
                ui.set_width(viewer_width);
                self.viewport(ui, workspace);
            });
            ui.allocate_ui_with_layout(egui::vec2(tools_width, area.y), column, |ui| {
                ui.set_width(tools_width);
                egui::ScrollArea::vertical()
                    .id_salt("capture-viewer-tools")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let image = self.image.clone();
                        if !compact && let Some(image) = &image {
                            self.image_toolbar(ui, image, workspace.language);
                        }
                        let solve = self.image_actions(ui, workspace);
                        self.filmstrip(ui, workspace.language);
                        if compact && let Some(image) = &image {
                            ui.add_space(crate::theme::space(ui).inline);
                            self.image_toolbar(ui, image, workspace.language);
                        }
                        solve
                    })
                    .inner
            })
            .inner
        })
        .inner
    }

    fn controls(&mut self, ui: &mut egui::Ui, workspace: &Workspace<'_>) -> Option<Action> {
        let mut action = None;
        let language = workspace.language;
        let live = self.live_is_active();
        let can_start = workspace.ready && workspace.camera == CameraState::Idle && !live;
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(workspace.camera != CameraState::Busy && !live, |ui| {
                self.exposure_options(ui, language);
            });
            if ui
                .add_enabled(can_start, Button::primary(language.t("capture-capture")))
                .clicked()
            {
                action = Some(Action::Capture);
            }
            if let Live::Running(_) | Live::Stopping(_) = self.live {
                let label = language.t("capture-stop-live-view");
                if ui
                    .add_enabled(matches!(self.live, Live::Running(_)), Button::danger(label))
                    .clicked()
                {
                    action = self.stop_live().map(Action::Run);
                }
            } else if ui
                .add_enabled(
                    can_start,
                    Button::secondary(language.t("capture-live-view")),
                )
                .clicked()
            {
                action = Some(Action::Run(self.start_live()));
            }
            if workspace.camera == CameraState::Busy
                && !live
                && ui
                    .add_enabled(
                        workspace.ready,
                        Button::danger(language.t("capture-abort-exposure")),
                    )
                    .on_hover_text(language.t("capture-abort-shortcut"))
                    .clicked()
            {
                action = Some(Action::Abort);
            }
        });
        if workspace.camera == CameraState::Sequence {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Info,
                language.t("capture-why-sequence"),
            );
        }
        // Without a picture the empty viewport says the same.
        if workspace.camera == CameraState::Disconnected && self.image.is_some() {
            crate::theme::components::status_text(
                ui,
                crate::theme::components::Severity::Info,
                language.t("capture-connect-camera-capture-exposure"),
            );
        }
        if workspace.mode == Mode::Advanced {
            ui.add_enabled_ui(workspace.camera != CameraState::Busy && !live, |ui| {
                self.capture_options(ui, language);
            });
        } else if !self.save || self.frame_type != FrameTypeDto::Light {
            ui.horizontal_wrapped(|ui| {
                ui.weak(frame_name(self.frame_type, language));
                if !self.save {
                    ui.weak(language.t("capture-images-will-stay-in-memory"));
                }
            });
        }
        if let Some(target) = workspace.target {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr!(language, "capture-target", target = target));
                if ui
                    .add(Button::quiet(language.t("capture-clear-target")))
                    .clicked()
                {
                    action.get_or_insert(Action::ClearTarget);
                }
            });
        }
        action
    }

    fn exposure_options(&mut self, ui: &mut egui::Ui, language: Language) {
        let exposure_range =
            self.options
                .camera
                .as_ref()
                .map_or(0.001..=MAX_EXPOSURE_S, |camera| {
                    // A driver that names no longest exposure reports zero.
                    let max = if camera.exposure_max_s > 0.0 {
                        camera.exposure_max_s
                    } else {
                        MAX_EXPOSURE_S
                    };
                    camera.exposure_min_s.min(max)..=max
                });
        let label = ui.label(language.t("guide-log-exposure"));
        ui.add(
            crate::theme::components::number_drag(&mut self.exposure)
                .range(exposure_range)
                .speed(0.05)
                .suffix(" s"),
        )
        .labelled_by(label.id);
        let label = ui.label(language.t("capture-frames"));
        ui.add(crate::theme::components::number_drag(&mut self.count).range(1..=10_000))
            .labelled_by(label.id);
        if !self.options.filters.is_empty() {
            let label = ui.label(language.t("sequence-filter"));
            let current = language.t("flats-current");
            egui::ComboBox::from_id_salt("capture-filter")
                .selected_text(self.filter.as_deref().unwrap_or(current))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.filter, None, current);
                    for filter in &self.options.filters {
                        ui.selectable_value(
                            &mut self.filter,
                            Some(filter.name.clone()),
                            &filter.name,
                        );
                    }
                })
                .response
                .labelled_by(label.id);
        }
        if let Some(camera) = &self.options.camera
            && !camera.binning_modes.is_empty()
        {
            let label = ui.label(language.t("capture-binning"));
            let default = language.t("capture-camera-default");
            let value = self
                .binning
                .map_or_else(|| default.to_owned(), binning_text);
            egui::ComboBox::from_id_salt("capture-binning")
                .selected_text(value)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.binning, None, default);
                    for &mode in &camera.binning_modes {
                        ui.selectable_value(&mut self.binning, Some(mode), binning_text(mode));
                    }
                })
                .response
                .labelled_by(label.id);
        }
    }

    fn capture_options(&mut self, ui: &mut egui::Ui, language: Language) {
        egui::CollapsingHeader::new(language.t("capture-capture-settings"))
            .id_salt("capture-settings")
            .show(ui, |ui| {
                // Not above the picture: with every device connected a small window has no room.
                if let Some(camera) = &self.options.camera {
                    readout_selector(
                        ui,
                        language,
                        &camera.readout_modes,
                        &mut self.readout_mode,
                        true,
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    if let Some(camera) = &self.options.camera {
                        for (label, caps, value) in [
                            (language.t("capture-gain"), &camera.gain, &mut self.gain),
                            (
                                language.t("capture-offset"),
                                &camera.offset,
                                &mut self.offset,
                            ),
                        ] {
                            if caps.can_set {
                                let mut enabled = value.is_some();
                                let mut pending = value.unwrap_or(caps.default);
                                let checkbox = ui.checkbox(&mut enabled, label);
                                if enabled {
                                    let field = ui.add(
                                        crate::theme::components::number_drag(&mut pending)
                                            .range(caps.min..=caps.max)
                                            .prefix(format!("{label} ")),
                                    );
                                    field.labelled_by(checkbox.id);
                                }
                                *value = enabled.then_some(pending);
                            }
                        }
                    }
                    let label = ui.label(language.t("capture-frame-type"));
                    egui::ComboBox::from_id_salt("capture-frame-type")
                        .selected_text(frame_name(self.frame_type, language))
                        .show_ui(ui, |ui| {
                            for kind in [
                                FrameTypeDto::Light,
                                FrameTypeDto::Dark,
                                FrameTypeDto::Flat,
                                FrameTypeDto::Bias,
                                FrameTypeDto::Snapshot,
                            ] {
                                ui.selectable_value(
                                    &mut self.frame_type,
                                    kind,
                                    frame_name(kind, language),
                                );
                            }
                        })
                        .response
                        .labelled_by(label.id);
                    ui.checkbox(&mut self.save, language.t("capture-save-images"));
                });
            });
        if !self.save {
            ui.weak(language.t("capture-images-will-stay-in-memory"));
        }
    }

    fn solver_choice(&mut self, ui: &mut egui::Ui, language: Language) -> bool {
        let auto = language.t("capture-automatic");
        match &self.solvers {
            Some(Ok(solvers)) if solvers.is_empty() => {
                ui.label(language.t("capture-no-solver-configured-open-settings-set"));
                false
            }
            Some(Ok(solvers)) => {
                ui.add_enabled_ui(self.solving.is_none(), |ui| {
                    let label = ui.label(language.t("capture-plate-solver"));
                    egui::ComboBox::from_id_salt("capture-plate-solver")
                        .width(ui.available_width())
                        .selected_text(self.solver.map_or(auto, solver_name))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.solver, None, auto);
                            for &solver in solvers {
                                ui.selectable_value(
                                    &mut self.solver,
                                    Some(solver),
                                    solver_name(solver),
                                );
                            }
                        })
                        .response
                        .labelled_by(label.id);
                });
                true
            }
            Some(Err(_)) => {
                ui.label(language.t("capture-solver-list-unavailable-using-automatic"));
                true
            }
            None => true,
        }
    }

    fn image_actions(&mut self, ui: &mut egui::Ui, workspace: &Workspace<'_>) -> Option<Action> {
        let language = workspace.language;
        let mut request = None;
        if let Some(latest) = self.latest_image() {
            let available = self.solver_choice(ui, language);
            ui.horizontal_wrapped(|ui| {
                if self.selected.is_some()
                    && ui
                        .add(Button::quiet(language.t("capture-back-latest")))
                        .clicked()
                {
                    self.choose_image(None);
                }
                if ui
                    .add_enabled(
                        workspace.ready && available && self.solving.is_none(),
                        Button::secondary(language.t("capture-solve-latest"))
                            .loading(self.solving.is_some()),
                    )
                    .clicked()
                {
                    request = Some(Action::Run(self.solve(latest)));
                }
                if ui
                    .add(Button::quiet(language.t("capture-solver-setup")))
                    .clicked()
                {
                    request = Some(Action::SolverSetup);
                }
            });
        }
        if let Some((id, result)) = &self.solution {
            let source = if self.latest_image() == Some(*id) {
                language.t("capture-latest-frame")
            } else {
                language.t("capture-earlier-frame")
            };
            match result {
                Ok(solution) => {
                    ui.label(tr!(
                        language,
                        "capture-solved",
                        source = source,
                        solver = solver_name(solution.solver),
                        ra = language.decimal(solution.center.ra_deg, 5),
                        dec = language.signed(solution.center.dec_deg, 5),
                        scale = language.decimal(solution.scale_x_arcsec_per_px, 2),
                        angle = language.decimal(solution.position_angle_deg, 1)
                    ));
                }
                Err(error) => {
                    ui.colored_label(
                        theme::tokens(ui.ctx()).color.danger,
                        tr!(language, "capture-plate-solve-failed", source = source),
                    );
                    if error.contains("plate solver found no match") {
                        ui.label(language.t("capture-check-focal-length-pixel-size-then-take"));
                        if ui
                            .add(Button::secondary(language.t("capture-check-profile")))
                            .clicked()
                        {
                            request = Some(Action::CheckOptics);
                        }
                    }
                    ui.collapsing(language.t("capture-error-details"), |ui| {
                        ui.label(error);
                    });
                }
            }
        }
        request
    }

    fn solve(&mut self, id: Uuid) -> Request {
        self.solving = Some(id);
        self.solution = None;
        Request::Solve(id, self.solver)
    }

    /// Show recorded metadata, independent of the current rig or next exposure.
    fn frame_details(ui: &mut egui::Ui, frame: &ImageSummary, l: Language) {
        egui::CollapsingHeader::new(l.t("capture-frame-details"))
            .id_salt("capture-frame-details")
            .show(ui, |ui| {
                if let Some(name) = &frame.camera_name {
                    ui.label(name);
                }
                if let Some(filter) = &frame.filter {
                    ui.label(filter);
                }
                let mut metric = |label: &str, value: String| {
                    ui.horizontal_wrapped(|ui| {
                        ui.weak(label);
                        ui.monospace(value);
                    });
                };
                metric(l.t("capture-binning"), format!("{0} × {0}", frame.binning));
                if let Some(temp) = frame.sensor_temperature_c {
                    metric(
                        l.t("devices-sensor-temperature"),
                        format!("{} °C", l.decimal(temp, 1)),
                    );
                }
                for (name, value) in [
                    (l.t("capture-gain"), frame.gain),
                    (l.t("capture-offset"), frame.offset),
                ] {
                    if let Some(value) = value {
                        metric(name, value.to_string());
                    }
                }
                if let Some(count) = frame.star_count {
                    metric(l.t("focus-stars"), count.to_string());
                }
                if let Some(width) = frame.fwhm_px {
                    metric("FWHM", format!("{} px", l.decimal(width, 2)));
                }
                if let Some(stats) = &frame.stats {
                    metric(l.t("capture-mean"), l.decimal(stats.mean, 1));
                    metric(l.t("capture-median"), l.decimal(stats.median, 1));
                    metric(l.t("capture-stdev"), l.decimal(stats.stdev, 1));
                }
            });
    }

    fn image_toolbar(&mut self, ui: &mut egui::Ui, image: &ImageData, language: Language) {
        let summary = &image.image.summary;
        let path = summary.file_name.as_deref();
        let basename = path.and_then(|path| path.rsplit(['/', '\\']).next());
        let name = summary
            .target_name
            .as_deref()
            .or(basename)
            .unwrap_or(language.t("capture-exposure"));
        let heading = ui.add(egui::Label::new(egui::RichText::new(name).strong()).truncate());
        if let Some(path) = path {
            heading.on_hover_text(path);
        }
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!(
                "{} x {}, {} s",
                image.pixels.width,
                image.pixels.height,
                language.decimal(summary.exposure_s, 3)
            ));
            if let Some(hfr) = summary.hfr_px {
                ui.weak(format!("HFR {} px", language.decimal(hfr, 2)));
            }
            ui.weak(format!("{:.0}%", self.view.zoom * 100.0));
        });
        Self::frame_details(ui, summary, language);
        egui::CollapsingHeader::new(language.t("capture-histogram-stretch"))
            .id_salt("capture-histogram")
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add(Button::quiet(language.t("capture-auto-stretch")))
                        .clicked()
                    {
                        self.stretch.auto(image.auto);
                    }
                    if ui
                        .add(Button::quiet(language.t("capture-linear")))
                        .clicked()
                    {
                        self.stretch.reset(image.pixels.bit_depth);
                    }
                    if ui.add(Button::quiet(language.t("capture-fit"))).clicked() {
                        self.view = View::default();
                    }
                });
                let max = f32::from(u16::MAX >> (16 - image.pixels.bit_depth.clamp(1, 16)));
                ui.horizontal_wrapped(|ui| self.stretch.controls(ui, max, language));
                let colors = theme::tokens(ui.ctx()).color;
                viewer::histogram(
                    ui,
                    &image.histogram,
                    self.stretch,
                    max,
                    (colors.accent, colors.viewport),
                    language,
                );
            });
    }

    fn filmstrip(&mut self, ui: &mut egui::Ui, language: Language) {
        if let Some(error) = &self.history.error {
            let retry = ui
                .horizontal_wrapped(|ui| {
                    ui.colored_label(
                        crate::theme::tokens(ui.ctx()).color.danger,
                        tr!(
                            language,
                            "capture-recent-exposures-unavailable",
                            error = error.as_str()
                        ),
                    );
                    ui.add(Button::quiet(language.t("capture-retry-history")))
                        .clicked()
                })
                .inner;
            if retry {
                self.refresh_history();
            }
        }
        if self.history.items.is_empty() {
            ui.weak(if self.history.pending {
                language.t("capture-loading-recent-exposures")
            } else {
                language.t("capture-no-recent-exposures")
            });
            return;
        }
        title(
            ui,
            TitleLevel::Section,
            language.t("capture-recent-exposures"),
        );
        let mut selected = None;
        let wanted = self.wanted_image();
        for (index, item) in self.history.items.iter().enumerate() {
            let name = item
                .filter
                .as_deref()
                .unwrap_or(frame_name(item.type_, language));
            let time = crate::platform::local_time(item.captured_at.0, "%H:%M:%S");
            let thumbnail = self.history.thumbnails.get(&item.id);
            let name_text = format!("{name}, {time}");
            let response = ThumbnailTile::new(&[name_text.as_str()], &name_text)
                .texture(thumbnail.and_then(Option::as_ref))
                .loading(thumbnail.is_none())
                .failed(matches!(thumbnail, Some(None)))
                .selected(wanted == Some(item.id))
                .show(ui);
            let details = tr!(
                language,
                "capture-exposure-details",
                index = index + 1,
                name = name,
                time = time,
                exposure = language.decimal(item.exposure_s, 3)
            );
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    wanted == Some(item.id),
                    &details,
                )
            });
            if response.on_hover_text(details).clicked() {
                selected = Some(item.id);
            }
        }
        if let Some(id) = selected {
            self.choose_image(Some(id));
        }
    }

    fn viewport(&mut self, ui: &mut egui::Ui, workspace: &Workspace<'_>) {
        let language = workspace.language;
        let colors = theme::tokens(ui.ctx()).color;
        egui::Frame::new().fill(colors.viewport).show(ui, |ui| {
            if let Some(texture) = &self.live_texture
                && matches!(self.live, Live::Running(_))
            {
                ui.centered_and_justified(|ui| {
                    ui.add(
                        egui::Image::new(texture)
                            .max_size(ui.available_size())
                            .tint(preview_tint(workspace.theme)),
                    );
                });
            } else if self.live == Live::Idle
                && let Some(image) = &self.image
            {
                let area = viewer::draw(
                    ui,
                    image,
                    self.stretch,
                    &mut self.view,
                    workspace.theme == Theme::Night,
                    workspace.max_texture,
                    language,
                );
                if let Some(area) = area
                    && let Some(found) = self.marks.of(image.image.summary.id)
                {
                    let (scale, place) = viewer::placement(self.view, area, image);
                    let drawn = stars::draw(ui, area, found, scale, place, language);
                    self.marks.drawn = drawn;
                }
                if self.image_pending.is_some() && self.shown_image() != self.wanted_image() {
                    let corner = egui::Rect::from_min_size(
                        ui.min_rect().min,
                        egui::Vec2::splat(theme::tokens(ui.ctx()).size.hit_min),
                    );
                    ui.put(corner, egui::Spinner::new());
                }
            } else {
                let text = match self.live {
                    Live::Starting => language.t("capture-starting-live-view"),
                    Live::Running(_) => language.t("capture-waiting-live-frame"),
                    Live::Stopping(_) => language.t("capture-stopping-live-view"),
                    Live::Idle if self.image_pending.is_some() => {
                        language.t("capture-loading-sensor-samples")
                    }
                    Live::Idle if self.image_error.is_some() => {
                        language.t("capture-no-image-display")
                    }
                    Live::Idle
                        if matches!(
                            workspace.camera,
                            CameraState::Busy | CameraState::Sequence
                        ) =>
                    {
                        language.t("capture-waiting-first-image")
                    }
                    Live::Idle if workspace.camera == CameraState::Idle => {
                        language.t("capture-capture-exposure-see-it-here")
                    }
                    Live::Idle => language.t("capture-connect-camera-capture-exposure"),
                };
                ui.allocate_ui_with_layout(
                    ui.available_size(),
                    egui::Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| {
                        ui.colored_label(colors.ink_muted, text);
                    },
                );
            }
        });
    }
}

#[cfg(test)]
impl Panel {
    pub(super) fn test_configure(&mut self) -> Option<String> {
        let camera = self.options.camera.as_ref()?;
        let filter = self
            .options
            .filters
            .iter()
            .find(|filter| !filter.current)?
            .name
            .clone();
        self.binning = camera.binning_modes.iter().copied().find(|&mode| mode == 2);
        self.offset = Some(12);
        self.filter = Some(filter.clone());
        Some(filter)
    }

    pub(super) fn test_reopen(&mut self, id: Uuid) {
        assert!(self.history.items.iter().any(|item| item.id == id));
        self.choose_image(Some(id));
    }

    pub(super) fn test_history_ready(&self, id: Uuid) -> bool {
        self.history
            .thumbnails
            .get(&id)
            .is_some_and(Option::is_some)
    }

    pub(super) fn test_solve_latest(&mut self) -> Request {
        let Ok(providers) = self.solvers.as_ref().unwrap() else {
            panic!("solver discovery failed")
        };
        assert_eq!(providers, &[PlateSolver::Simulator]);
        self.solver = Some(PlateSolver::Simulator);
        self.solve(self.latest_image().unwrap())
    }

    pub(super) fn test_mark_stars(&mut self) {
        self.marks.turn_on();
    }

    pub(super) fn test_marked(&self) -> bool {
        self.shown_image()
            .is_some_and(|id| self.marks.of(id).is_some())
    }

    pub(super) fn test_night_ready(&self) -> bool {
        self.night.count() > 0
    }

    pub(super) fn test_night_all_values(&mut self) {
        self.night.show_all_values();
    }

    pub(super) fn test_night_set(&mut self, items: Vec<ImageSummary>) {
        self.night.apply(Ok(items));
    }

    pub(super) fn test_tilt(&mut self) {
        self.tilt.tilt_for_test();
    }

    pub(super) fn test_tilt_ready(&self) -> bool {
        self.tilt.ready()
    }

    pub(super) fn test_solution(&self) -> Option<&Result<PlateSolveResult, String>> {
        self.solution.as_ref().map(|(_, result)| result)
    }

    pub(super) fn test_live_view(&self) -> Option<Uuid> {
        match self.live {
            Live::Running(id) if self.live_texture.is_some() => Some(id),
            _ => None,
        }
    }

    pub(super) fn test_options_ready(&self) -> bool {
        self.options.camera.is_some() && self.options.filters.len() > 1
    }
}

fn binning_text(mode: u32) -> String {
    format!("{mode} x {mode}")
}

/// The name of a readout mode: the modes Ferrosky names itself are translated.
pub(crate) fn readout_name(mode: &str, language: Language) -> &str {
    match mode {
        "Low conversion gain" => language.t("capture-low-conversion"),
        "High conversion gain" => language.t("capture-high-conversion"),
        "Ultra mode" => language.t("capture-ultra"),
        "Low conversion gain + Ultra mode" => language.t("capture-low-conversion-ultra"),
        "High conversion gain + Ultra mode" => language.t("capture-high-conversion-ultra"),
        _ => mode,
    }
}

/// Present driver-supplied modes without assuming that all cameras have gain switches.
/// A paired Ultra bank uses the same indices as its normal bank, offset by its size.
pub(crate) fn readout_selector(
    ui: &mut egui::Ui,
    language: Language,
    modes: &[String],
    selected: &mut Option<i32>,
    allow_default: bool,
) {
    if modes.is_empty() {
        return;
    }
    let conversion = matches!(
        modes.first().map(String::as_str),
        Some("Low conversion gain")
    ) && modes
        .get(1)
        .is_some_and(|mode| mode == "High conversion gain");
    let ultra_only = modes == ["Normal", "Ultra mode"];
    let half = modes.len() / 2;
    let paired = ultra_only
        || modes.len().is_multiple_of(2)
            && modes[..half]
                .iter()
                .zip(&modes[half..])
                .all(|(normal, ultra)| {
                    ultra.strip_suffix(" + Ultra mode") == Some(normal.as_str())
                });
    let count = if paired { half } else { modes.len() };
    let index = selected
        .and_then(|m| usize::try_from(m).ok())
        .filter(|&i| i < modes.len());
    let mut ultra = paired && index.is_some_and(|i| i >= count);
    let mut base = index.map(|i| i % count);
    let label = |i: usize| match modes[i].as_str() {
        "Low conversion gain" => language.t("capture-low-conversion"),
        "High conversion gain" => language.t("capture-high-conversion"),
        "Ultra mode" => language.t("capture-ultra"),
        _ => modes[i].as_str(),
    };
    let default = language.t("capture-camera-default");
    if conversion || ultra_only {
        ui.strong(language.t(if conversion {
            "capture-conversion"
        } else {
            "settings-field-readout-mode"
        }));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 40.0;
            if allow_default {
                ui.selectable_value(&mut base, None, default);
            }
            if conversion {
                for i in 0..count {
                    ui.selectable_value(&mut base, Some(i), label(i));
                }
            } else if allow_default {
                ui.selectable_value(&mut base, Some(0), language.t("capture-manual-mode"));
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            let title = ui.label(language.t("settings-field-readout-mode"));
            egui::ComboBox::from_id_salt("camera-readout")
                .selected_text(base.map_or(default, label))
                .show_ui(ui, |ui| {
                    if allow_default {
                        ui.selectable_value(&mut base, None, default);
                    }
                    for i in 0..count {
                        ui.selectable_value(&mut base, Some(i), label(i));
                    }
                })
                .response
                .labelled_by(title.id);
        });
    }
    if paired {
        ui.add_enabled(
            base.is_some(),
            crate::theme::components::Check::new(&mut ultra, language.t("capture-ultra")),
        );
        if base.is_none() {
            ui.weak(language.t("capture-choose-mode"));
        }
    }
    *selected = base.and_then(|i| i32::try_from(if ultra { i + count } else { i }).ok());
}

/// The product name of a plate solver, the same in every language.
pub(crate) fn solver_name(solver: PlateSolver) -> &'static str {
    match solver {
        PlateSolver::Arcsec => "Arcsec",
        PlateSolver::Skyshot => "Skyshot",
        PlateSolver::Astap => "ASTAP",
        PlateSolver::SolveField => "solve-field",
        PlateSolver::AstrometryNet => "astrometry.net",
        PlateSolver::PlateSolve2 => "PlateSolve2",
        PlateSolver::PlateSolve3 => "PlateSolve3",
        PlateSolver::Asps => "All Sky Plate Solver",
        PlateSolver::Simulator => "Simulator",
    }
}

fn frame_name(frame: FrameTypeDto, language: Language) -> &'static str {
    match frame {
        FrameTypeDto::Light => language.t("capture-light"),
        FrameTypeDto::Dark => language.t("capture-dark"),
        FrameTypeDto::Flat => "Flat",
        FrameTypeDto::Bias => "Bias",
        FrameTypeDto::Snapshot => language.t("capture-snapshot"),
    }
}

fn preview_tint(theme: Theme) -> egui::Color32 {
    theme.tokens().color.texture_tint()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ultra_switch_preserves_conversion_gain_and_updates_the_capture_request() {
        use crate::test_window::BuildCtx;
        use egui_kittest::{Harness, kittest::Queryable};

        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            for language in [Language::English, Language::German] {
                for size in [[810.0, 550.0], [1920.0, 1080.0]] {
                    let mut initialized = false;
                    let modes = [
                        "Low conversion gain",
                        "High conversion gain",
                        "Low conversion gain + Ultra mode",
                        "High conversion gain + Ultra mode",
                    ]
                    .map(str::to_owned);
                    let mut h = Harness::builder().with_size(size).build_ctx_state(
                        move |ctx, mode| {
                            if !initialized {
                                theme.apply(ctx);
                                initialized = true;
                                ctx.request_repaint();
                                return;
                            }
                            egui::CentralPanel::default().show(
                                &mut crate::test_window::root(ctx),
                                |ui| {
                                    ui.set_max_width(320.0);
                                    readout_selector(ui, language, &modes, mode, true);
                                },
                            );
                        },
                        Some(1),
                    );
                    h.run();
                    h.get_by_label(language.t("capture-ultra")).click();
                    h.run();
                    assert_eq!(*h.state(), Some(3));
                    let panel = Panel {
                        readout_mode: *h.state(),
                        ..Panel::default()
                    };
                    assert_eq!(panel.capture_request(None).readout_mode, Some(3));
                    h.get_by_label(language.t("capture-ultra")).click();
                    h.run();
                    assert_eq!(*h.state(), Some(1));
                    h.get_by_label(language.t("capture-low-conversion")).click();
                    h.run();
                    assert_eq!(*h.state(), Some(0));
                    h.get_by_label(language.t("capture-ultra")).click();
                    h.run();
                    assert_eq!(*h.state(), Some(2));
                    h.get_by_label(language.t("capture-high-conversion"))
                        .click();
                    h.run();
                    assert_eq!(*h.state(), Some(3));
                }
            }
        }
    }

    #[test]
    fn the_picture_keeps_its_height_where_the_controls_fill_the_window() {
        let height = |bottom: f32| {
            let mut capture = Panel::default();
            let mut used = 0.0;
            let mut themed = false;
            egui_kittest::Harness::builder()
                .with_size(egui::vec2(700.0, 900.0))
                .build_ui(|ui| {
                    // The text styles of the theme hold from the next frame on.
                    if !std::mem::replace(&mut themed, true) {
                        Theme::Night.apply(ui.ctx());
                        return;
                    }
                    let top = ui.cursor().top();
                    let workspace = Workspace {
                        theme: Theme::Night,
                        language: Language::German,
                        max_texture: 1024,
                        ready: true,
                        mode: Mode::Simple,
                        camera: CameraState::Idle,
                        progress: None,
                        target: None,
                        hide_inspector: false,
                        bottom: top + bottom,
                    };
                    capture.show(ui, &workspace);
                    used = ui.min_rect().bottom() - top;
                })
                .run_steps(3);
            used
        };
        assert!(height(50.0) >= 240.0, "{}", height(50.0));
        assert!((height(600.0) - 600.0).abs() < 2.0, "{}", height(600.0));
    }

    #[test]
    fn reconnect_assigns_cleanup_to_the_side_that_owns_the_live_job() {
        let id = Uuid::now_v7();
        let mut panel = Panel::default();
        let Request::StartLive(_, accepted) = panel.start_live() else {
            panic!("expected live start");
        };
        assert!(panel.abandon_live().is_none());
        assert_eq!(accepted.send(id), Err(id));

        let Request::StartLive(_, accepted) = panel.start_live() else {
            panic!("expected live start");
        };
        accepted.send(id).unwrap();
        assert!(matches!(panel.abandon_live(), Some(Request::StopLive(job)) if job == id));
    }
}
