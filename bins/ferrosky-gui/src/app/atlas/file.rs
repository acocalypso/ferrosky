// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Take the framing over from a picture: choose a file of this computer or of the computer that
//! runs Ferrosky, wait for its position, and frame the same field again.

use super::{
    App, Button, Duration, Frame, Language, Panel, Reply, Severity, Update, Uuid, data, egui,
    status_text,
};
use crate::i18n::{client_error_text, problem_text, reason_text, tr};
use ferrosky_client::Client;
use ferrosky_proto::framing::{Field, FileFraming, FileFramingRequest};
use ferrosky_proto::{FileList, Job, JobState};
use std::path::{Component, Path, PathBuf, Prefix};
use tokio::sync::oneshot;

/// The formats the daemon reads, for the file dialog and the list of files.
const EXTENSIONS: [&str; 5] = ["fits", "fit", "fts", "fz", "xisf"];
/// The daemon refuses larger uploads unless it is configured otherwise.
const MAX_BYTES: u64 = 512 * 1024 * 1024;

enum Step {
    /// The file dialog of the system is open.
    Choosing,
    /// The sender stops the transfer.
    Sending(oneshot::Sender<()>),
    /// The daemon reads or solves the picture; `None` until the job is known.
    Solving(Option<Uuid>),
}

/// The files of a folder on the computer that runs Ferrosky.
#[derive(Default)]
struct Browser {
    root: Option<String>,
    folder: String,
    files: Vec<(String, bool)>,
    /// Where the next page begins.
    more: Option<String>,
    request: Option<Uuid>,
}

#[derive(Default)]
pub(super) struct Taker {
    work: Option<(Uuid, Step)>,
    stopping: bool,
    error: Option<String>,
    /// The picture whose framing was taken over.
    pub(super) framing: Option<FileFraming>,
    /// File roots of the daemon.
    pub(super) roots: Vec<String>,
    browser: Option<Browser>,
}

/// Progress of the work, sent to the panel.
pub(in crate::app) enum Event {
    Chosen(Option<PathBuf>),
    Started(Result<Option<Box<Job>>, String>),
    Finished(Result<Box<Job>, String>),
    Listed(Result<FileList, String>),
}

enum Wish {
    Choose,
    Cancel,
    Browse,
    Open(Option<String>, String),
    More,
    Take(String, String),
}

fn network_path(path: &Path) -> bool {
    matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
}

fn is_picture(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|end| {
            EXTENSIONS
                .iter()
                .any(|known| known.eq_ignore_ascii_case(end))
        })
}

async fn send(client: &Client, path: &Path, language: Language) -> Result<Job, String> {
    if network_path(path) {
        return Err(language.t("atlas-file-network").to_owned());
    }
    let unreadable =
        |error: std::io::Error| tr!(language, "import-read-failed", error = error.to_string());
    let file = tokio::fs::File::open(path).await.map_err(unreadable)?;
    if file.metadata().await.map_err(unreadable)?.len() > MAX_BYTES {
        return Err(reason_text("framing-file-too-large"));
    }
    client
        .framing_upload(file)
        .await
        .map_err(|error| client_error_text(&error))
}

impl Taker {
    /// Forget the picture; work that runs goes on.
    pub(super) fn forget(&mut self) {
        self.framing = None;
        self.error = None;
    }

    #[cfg(test)]
    pub(super) fn idle(&self) -> bool {
        self.work.is_none()
    }

    #[cfg(test)]
    pub(super) fn message(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The field of the picture, while it is another one than the frame of the camera.
    pub(super) fn outline(&self, field: Option<Field>) -> Option<Frame> {
        let framing = self.framing.as_ref().filter(|f| differs(f, field))?;
        Some(Frame {
            center: data::point(&framing.center),
            degrees: [framing.width_deg, framing.height_deg],
            rotation: framing.position_angle_deg,
        })
    }

    /// What came out, the buttons, and what runs.
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        field: Option<Field>,
        connected: bool,
        lang: Language,
    ) -> Option<Wish> {
        // The outcome comes first: a small window shows little more than the first lines.
        if let Some(error) = &self.error {
            status_text(ui, Severity::Danger, error);
        }
        if let Some(framing) = &self.framing {
            status_text(
                ui,
                Severity::Success,
                lang.t(if framing.solver.is_some() {
                    "atlas-file-solved"
                } else {
                    "atlas-file-read"
                }),
            );
            if differs(framing, field) {
                let [width, height] =
                    [framing.width_deg, framing.height_deg].map(|side| lang.decimal(side, 2));
                let text = match field {
                    Some(field) => tr!(
                        lang,
                        "atlas-file-differs",
                        width = width,
                        height = height,
                        own_width = lang.decimal(field.width_deg, 2),
                        own_height = lang.decimal(field.height_deg, 2)
                    ),
                    None => tr!(lang, "atlas-file-field", width = width, height = height),
                };
                status_text(ui, Severity::Warning, text);
            }
        }
        let mut wish = None;
        if let Some((_, step)) = &self.work {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(lang.t(match step {
                    Step::Choosing => "atlas-file-choosing",
                    Step::Sending(_) => "atlas-file-sending",
                    Step::Solving(_) => "atlas-file-solving",
                }));
            });
            if !matches!(step, Step::Choosing)
                && ui
                    .add_enabled(!self.stopping, Button::secondary(lang.t("common-cancel")))
                    .clicked()
            {
                wish = Some(Wish::Cancel);
            }
        } else {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(connected, Button::secondary(lang.t("atlas-file-choose")))
                    .clicked()
                {
                    wish = Some(Wish::Choose);
                }
                if !self.roots.is_empty()
                    && ui
                        .add(
                            Button::quiet(lang.t("atlas-file-browse"))
                                .active(self.browser.is_some()),
                        )
                        .clicked()
                {
                    wish = Some(Wish::Browse);
                }
            });
            if let Some(browser) = &self.browser {
                wish = browser.show(ui, &self.roots, lang).or(wish);
            }
        }
        wish
    }
}

fn differs(framing: &FileFraming, field: Option<Field>) -> bool {
    field.is_none_or(|field| framing.differs_from(field.width_deg, field.height_deg))
}

impl Browser {
    fn show(&self, ui: &mut egui::Ui, roots: &[String], lang: Language) -> Option<Wish> {
        let mut wish = None;
        let mut row = |ui: &mut egui::Ui, text: String, next: Wish| {
            let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
            let button = egui::Button::selectable(false, text)
                .min_size(size)
                .truncate();
            if ui.add(button).clicked() {
                wish = Some(next);
            }
        };
        let Some(root) = &self.root else {
            for root in roots {
                let next = Wish::Open(Some(root.clone()), String::new());
                row(ui, format!("{root}/"), next);
            }
            return wish;
        };
        ui.add(
            egui::Label::new(egui::RichText::new(format!("{root}/{}", self.folder)).weak())
                .truncate(),
        );
        let up = match self.folder.rsplit_once('/') {
            Some((parent, _)) => Wish::Open(Some(root.clone()), parent.to_owned()),
            None if self.folder.is_empty() => Wish::Open(None, String::new()),
            None => Wish::Open(Some(root.clone()), String::new()),
        };
        row(ui, lang.t("atlas-file-up").to_owned(), up);
        for (name, folder) in &self.files {
            let path = if self.folder.is_empty() {
                name.clone()
            } else {
                format!("{}/{name}", self.folder)
            };
            if *folder {
                row(ui, format!("{name}/"), Wish::Open(Some(root.clone()), path));
            } else {
                row(ui, name.clone(), Wish::Take(root.clone(), path));
            }
        }
        if self.request.is_some() {
            ui.spinner();
        } else if self.more.is_some() {
            row(ui, lang.t("atlas-file-more").to_owned(), Wish::More);
        } else if self.files.is_empty() {
            ui.weak(lang.t("atlas-file-none"));
        }
        wish
    }
}

impl Panel {
    /// Frame the field of the picture with the camera, turned the same way.
    fn take_framing(&mut self, framing: FileFraming) {
        let name = framing.object_name.clone().unwrap_or_default();
        self.center_on(&framing.center, &name);
        self.plan.open = true;
        self.plan.rotation = (framing.position_angle_deg * 100.0).round() / 100.0 % 360.0;
        let own = self.sky.field.map_or(0.0, |field| field.diagonal_deg);
        let old = framing.width_deg.hypot(framing.height_deg);
        self.view.fov = (own.max(old) * 2.0).clamp(0.05, 150.0);
        self.plan.file.framing = Some(framing);
    }
}

impl App {
    /// Rows for the framing panel.
    pub(super) fn atlas_file(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        field: Option<Field>,
        lang: Language,
    ) {
        let connected = self.client.is_some();
        let Some(wish) = self.atlas.plan.file.show(ui, field, connected, lang) else {
            return;
        };
        let taker = &mut self.atlas.plan.file;
        match wish {
            Wish::Choose => {
                let id = Uuid::now_v7();
                taker.work = Some((id, Step::Choosing));
                taker.error = None;
                taker.browser = None;
                self.dispatch(ctx, async move {
                    let dialog = || {
                        rfd::FileDialog::new()
                            .add_filter("FITS, XISF", &EXTENSIONS)
                            .pick_file()
                    };
                    let path = tokio::task::spawn_blocking(dialog).await.ok().flatten();
                    Update::Atlas(Box::new(Reply::File(id, Event::Chosen(path))))
                });
            }
            Wish::Cancel => match taker.work.take() {
                Some((id, Step::Solving(job))) => {
                    taker.work = Some((id, Step::Solving(job)));
                    taker.stopping = true;
                    self.stop_framing(ctx, job);
                }
                Some((_, Step::Sending(stop))) => {
                    let _ = stop.send(());
                }
                _ => {}
            },
            Wish::Browse => {
                taker.browser = match taker.browser {
                    Some(_) => None,
                    None => Some(Browser::default()),
                };
            }
            Wish::Open(root, folder) => {
                taker.browser = Some(Browser {
                    root,
                    folder,
                    ..Browser::default()
                });
                self.list_pictures(ctx);
            }
            Wish::More => self.list_pictures(ctx),
            Wish::Take(root, path) => {
                let Some(client) = self.client.clone() else {
                    return;
                };
                let id = Uuid::now_v7();
                taker.work = Some((id, Step::Solving(None)));
                taker.error = None;
                self.dispatch(ctx, async move {
                    let request = FileFramingRequest { root, path };
                    let job = client.framing_file(&request).await;
                    let job = job
                        .map(|job| Some(Box::new(job)))
                        .map_err(|e| client_error_text(&e));
                    Update::Atlas(Box::new(Reply::File(id, Event::Started(job))))
                });
            }
        }
    }

    fn stop_framing(&self, ctx: &egui::Context, job: Option<Uuid>) {
        // Without a job yet the cancellation follows when its number arrives.
        if let Some((client, job)) = self.client.clone().zip(job) {
            self.dispatch(ctx, async move {
                // The waiting request reports how the job ended.
                let _ = client.cancel_job(job).await;
                Update::Atlas(Box::new(Reply::Done))
            });
        }
    }

    fn list_pictures(&mut self, ctx: &egui::Context) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let Some(browser) = &mut self.atlas.plan.file.browser else {
            return;
        };
        let Some(root) = browser.root.clone() else {
            return;
        };
        let id = Uuid::now_v7();
        browser.request = Some(id);
        let folder = browser.folder.clone();
        let after = browser.more.take();
        self.dispatch(ctx, async move {
            let list = client
                .file_list(&root, Some(&folder), after.as_deref(), Some(1000))
                .await
                .map_err(|error| client_error_text(&error));
            Update::Atlas(Box::new(Reply::File(id, Event::Listed(list))))
        });
    }

    /// Send a picture of this computer to the daemon.
    pub(super) fn send_picture(&mut self, ctx: &egui::Context, path: PathBuf) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let id = Uuid::now_v7();
        let (stop, stopped) = oneshot::channel();
        let taker = &mut self.atlas.plan.file;
        taker.work = Some((id, Step::Sending(stop)));
        taker.error = None;
        let lang = self.interface.language;
        self.dispatch(ctx, async move {
            let job = tokio::select! {
                biased;
                _ = stopped => Ok(None),
                job = send(&client, &path, lang) => job.map(|job| Some(Box::new(job))),
            };
            Update::Atlas(Box::new(Reply::File(id, Event::Started(job))))
        });
    }

    pub(super) fn file_reply(&mut self, ctx: &egui::Context, id: Uuid, event: Event) {
        let taker = &mut self.atlas.plan.file;
        if let Event::Listed(list) = event {
            if let Some(browser) = taker
                .browser
                .as_mut()
                .filter(|browser| browser.request == Some(id))
            {
                browser.request = None;
                match list {
                    Ok(list) => {
                        browser.more = list.next_after;
                        browser.files.extend(
                            list.entries
                                .into_iter()
                                .filter(|entry| entry.directory || is_picture(&entry.name))
                                .map(|entry| (entry.name, entry.directory)),
                        );
                    }
                    Err(error) => taker.error = Some(error),
                }
            }
            return;
        }
        if taker.work.as_ref().is_none_or(|(work, _)| *work != id) {
            return;
        }
        taker.work = None;
        match event {
            Event::Chosen(Some(path)) => self.send_picture(ctx, path),
            Event::Started(Ok(Some(job))) => {
                taker.work = Some((id, Step::Solving(Some(job.id))));
                if taker.stopping {
                    self.stop_framing(ctx, Some(job.id));
                }
                let Some(client) = self.client.clone() else {
                    return;
                };
                self.dispatch(ctx, async move {
                    let job = client
                        .wait_job(job.id, Duration::from_mins(20))
                        .await
                        .map(Box::new)
                        .map_err(|error| client_error_text(&error));
                    Update::Atlas(Box::new(Reply::File(id, Event::Finished(job))))
                });
            }
            Event::Finished(Ok(job)) => {
                taker.stopping = false;
                let framing = job
                    .result
                    .as_ref()
                    .and_then(|result| serde_json::from_value(result.clone()).ok());
                match (job.state, framing) {
                    (JobState::Cancelled, _) => {}
                    (JobState::Succeeded, Some(framing)) => {
                        taker.browser = None;
                        self.atlas.take_framing(framing);
                    }
                    _ => {
                        taker.error = Some(job.error.as_ref().map_or_else(
                            || reason_text("framing-file-solver-failed"),
                            problem_text,
                        ));
                    }
                }
            }
            Event::Started(Err(error)) | Event::Finished(Err(error)) => {
                taker.stopping = false;
                taker.error = Some(error);
            }
            Event::Chosen(None) | Event::Started(Ok(None)) | Event::Listed(_) => {}
        }
    }
}
