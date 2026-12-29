// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Help menu: "Create diagnostics bundle..." (a zip of the daemon's state, configuration, logs
//! and crash reports for bug reports, saved to the Downloads folder) and "About Ferrosky".
//!
//! All calls run off the UI thread; the UI only keeps the dialog state.

use crate::coach::friendly_error;
use crate::i18n::tr;
use crate::theme::components::{Dialog, DialogSize};
use crate::theme::components::{Severity, status_text};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{DiagnosticsOptions, DiagnosticsPreviewDto, SystemInfo};
use std::io::{Cursor, Write as _};
use std::path::{Path, PathBuf};

/// Version of this GUI build.
const GUI_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Most days of logs the daemon accepts.
const MAX_DAYS: u32 = 14;

/// Most crash reports of the desktop app that go into a bundle.
const MAX_APP_CRASHES: usize = 5;

/// A call for the runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Request {
    /// List the files of a bundle with these options.
    Preview(DiagnosticsOptions),
    /// Create the bundle and save it to the Downloads folder.
    Create(DiagnosticsOptions),
    /// Daemon version for the About window.
    About,
}

/// A failure shown in the bundle dialog, put into words when it is drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// The daemon's answer, already readable.
    Daemon(String),
    /// Writing the zip to this path failed.
    Write(PathBuf, String),
    /// The file manager did not open.
    OpenFolder(String),
}

impl Failure {
    fn text(&self, language: Language) -> String {
        match self {
            Self::Daemon(error) => error.clone(),
            Self::Write(path, error) => tr!(
                language,
                "dialogs-diagnostics-write-failed",
                path = path.display().to_string(),
                error = error.as_str(),
            ),
            Self::OpenFolder(error) => tr!(
                language,
                "dialogs-diagnostics-open-folder-failed",
                error = error.as_str()
            ),
        }
    }
}

/// Result of a [`Request`].
pub(super) enum Update {
    Preview(DiagnosticsOptions, Result<DiagnosticsPreviewDto, String>),
    Created(Result<PathBuf, Failure>),
    About(Result<Box<SystemInfo>, String>),
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::Preview(options) => {
                let result = client
                    .system_diagnostics_preview(&options)
                    .await
                    .map_err(|e| friendly_error(&e));
                Update::Preview(options, result)
            }
            Self::Create(options) => Update::Created(save_bundle(client, &options).await),
            Self::About => Update::About(
                client
                    .system_info()
                    .await
                    .map(Box::new)
                    .map_err(|e| friendly_error(&e)),
            ),
        }
    }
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

/// Where the desktop app itself leaves a report when it crashes. The daemon keeps its own.
pub(super) fn crash_dir() -> PathBuf {
    ferrosky_app::paths::Roots::resolve(None, &ferrosky_app::config::PathsConfig::default(), false)
        .data
        .join("gui-crash")
}

/// Add the newest crash reports of the desktop app to a bundle, with the home directory and
/// credentials masked. The daemon cannot know them: it may run on another computer.
fn with_app_crashes(bundle: Vec<u8>, dir: &Path) -> Result<Vec<u8>, String> {
    let reports = ferrosky_app::diagnostics::panic::reports(dir);
    if reports.is_empty() {
        return Ok(bundle);
    }
    let home = std::env::home_dir().map(|home| home.to_string_lossy().into_owned());
    let masker = ferrosky_app::diagnostics::Masker::new(home);
    let mut zip = zip::ZipWriter::new_append(Cursor::new(bundle)).map_err(|e| e.to_string())?;
    for report in reports.iter().take(MAX_APP_CRASHES) {
        let (Some(name), Ok(text)) = (report.file_name(), std::fs::read_to_string(report)) else {
            continue;
        };
        zip.start_file(
            format!("crash-desktop-app/{}", name.to_string_lossy()),
            zip::write::SimpleFileOptions::default(),
        )
        .map_err(|e| e.to_string())?;
        zip.write_all(masker.text(&text).as_bytes())
            .map_err(|e| e.to_string())?;
    }
    zip.finish()
        .map(Cursor::into_inner)
        .map_err(|e| e.to_string())
}

/// A file name that is safe on every platform (the daemon's name or a fallback).
fn bundle_name(suggested: Option<&str>) -> String {
    let clean: String = suggested
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let zip = Path::new(&clean)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));
    if clean.len() > 4 && zip && !clean.starts_with('.') {
        clean
    } else {
        "ferrosky-diagnostics.zip".to_owned()
    }
}

async fn save_bundle(client: &Client, options: &DiagnosticsOptions) -> Result<PathBuf, Failure> {
    let bundle = client
        .system_diagnostics(options)
        .await
        .map_err(|e| Failure::Daemon(friendly_error(&e)))?;
    let path = downloads_dir().join(bundle_name(bundle.file_name.as_deref()));
    let mut part = path.clone().into_os_string();
    part.push(".part");
    let part = PathBuf::from(part);
    let zip = bundle.zip;
    let zip = tokio::task::spawn_blocking(move || with_app_crashes(zip.into(), &crash_dir()))
        .await
        .map_err(|e| e.to_string())
        .flatten()
        .map_err(|e| Failure::Write(path.clone(), e))?;
    tokio::fs::write(&part, &zip)
        .await
        .map_err(|e| Failure::Write(part.clone(), e.to_string()))?;
    tokio::fs::rename(&part, &path)
        .await
        .map_err(|e| Failure::Write(path.clone(), e.to_string()))?;
    Ok(path)
}

/// Show `path` in the platform's file manager.
fn open_folder(path: &Path) -> Result<(), Failure> {
    use std::process::Command;
    let result = if cfg!(windows) {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
    } else if cfg!(target_os = "macos") {
        Command::new("open").arg("-R").arg(path).spawn()
    } else {
        Command::new("xdg-open")
            .arg(path.parent().unwrap_or(path))
            .spawn()
    };
    result
        .map(drop)
        .map_err(|e| Failure::OpenFolder(e.to_string()))
}

/// State of the Help menu and its windows.
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent dialog toggles and request flags, as in the other panels"
)]
pub(super) struct Panel {
    open: bool,
    about_open: bool,
    days: u32,
    guide_logs: bool,
    incidents: bool,
    location: bool,
    preview: Option<DiagnosticsPreviewDto>,
    /// Options of the shown or requested preview.
    preview_for: Option<DiagnosticsOptions>,
    preview_pending: bool,
    creating: bool,
    saved: Option<PathBuf>,
    error: Option<Failure>,
    /// The listing failed; the dialog offers to try again.
    preview_failed: bool,
    about: Option<Result<Box<SystemInfo>, String>>,
    about_pending: bool,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            open: false,
            about_open: false,
            days: 3,
            guide_logs: true,
            incidents: false,
            location: false,
            preview: None,
            preview_for: None,
            preview_pending: false,
            creating: false,
            saved: None,
            error: None,
            preview_failed: false,
            about: None,
            about_pending: false,
        }
    }
}

impl Panel {
    /// Forget everything tied to the daemon (after a reconnect).
    pub(super) fn clear(&mut self) {
        self.preview = None;
        self.preview_for = None;
        self.preview_pending = false;
        self.preview_failed = false;
        self.creating = false;
        self.about = None;
        self.about_pending = false;
    }

    /// The options of the form.
    pub(super) fn options(&self) -> DiagnosticsOptions {
        DiagnosticsOptions {
            days: Some(self.days.clamp(1, MAX_DAYS)),
            include_guide_logs: Some(self.guide_logs),
            include_incidents: Some(self.incidents),
            include_location: Some(self.location),
            include_site_names: None,
        }
    }

    /// Open the bundle dialog.
    pub(super) fn open_dialog(&mut self) {
        self.open = true;
        self.saved = None;
        self.error = None;
        // A listing that failed is read again.
        if std::mem::take(&mut self.preview_failed) {
            self.preview_for = None;
        }
    }

    /// Open the About window.
    pub(super) fn open_about(&mut self) {
        self.about_open = true;
    }

    /// Requests the open windows need now (preview of changed options, daemon info).
    pub(super) fn due_requests(&mut self, ready: bool) -> Vec<Request> {
        let mut out = Vec::new();
        if !ready {
            return out;
        }
        let options = self.options();
        if self.open && !self.preview_pending && self.preview_for.as_ref() != Some(&options) {
            self.preview_pending = true;
            self.preview_for = Some(options.clone());
            out.push(Request::Preview(options));
        }
        if self.about_open && self.about.is_none() && !self.about_pending {
            self.about_pending = true;
            out.push(Request::About);
        }
        out
    }

    /// Start creating the bundle.
    pub(super) fn create(&mut self) -> Option<Request> {
        if self.creating {
            return None;
        }
        self.creating = true;
        self.saved = None;
        self.error = None;
        Some(Request::Create(self.options()))
    }

    pub(super) fn apply(&mut self, update: Update) {
        match update {
            Update::Preview(options, result) => {
                self.preview_pending = false;
                self.preview_failed = result.is_err();
                match result {
                    Ok(preview) => {
                        self.preview = Some(preview);
                        self.error = None;
                    }
                    Err(error) => {
                        self.preview = None;
                        self.error = Some(Failure::Daemon(error));
                    }
                }
                // a changed form asks again on the next frame
                self.preview_for = Some(options);
            }
            Update::Created(result) => {
                self.creating = false;
                match result {
                    Ok(path) => self.saved = Some(path),
                    Err(error) => self.error = Some(error),
                }
            }
            Update::About(result) => {
                self.about_pending = false;
                self.about = Some(result);
            }
        }
    }

    /// Draw the open windows; returns the requests to run.
    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        language: Language,
        theme: Theme,
        ready: bool,
    ) -> Vec<Request> {
        let mut requests = Vec::new();
        if self.open {
            let dialog = Dialog::new(
                "diagnostics-form",
                DialogSize::Medium,
                language.t("dialogs-diagnostics-bundle"),
            )
            .form(ctx, language.t("shell-close"), |ui| {
                if let Some(request) = self.dialog(ui, language, theme, ready) {
                    requests.push(request);
                }
            });
            self.open &= !dialog.close_requested;
        }
        if self.about_open {
            let dialog = Dialog::new(
                "about-form",
                DialogSize::Medium,
                language.t("shell-about-ferrosky"),
            )
            .form(ctx, language.t("shell-close"), |ui| {
                self.about_view(ui, language, theme);
            });
            self.about_open &= !dialog.close_requested;
        }
        requests.extend(self.due_requests(ready));
        requests
    }

    fn dialog(
        &mut self,
        ui: &mut egui::Ui,
        language: Language,
        theme: Theme,
        ready: bool,
    ) -> Option<Request> {
        let palette = theme.palette();
        ui.label(language.t("dialogs-diagnostics-intro"));
        ui.label(RichText::new(language.t("dialogs-diagnostics-privacy")).color(palette.muted));
        ui.add_space(crate::theme::space(ui).inline);
        ui.horizontal(|ui| {
            let label = ui.label(language.t("dialogs-diagnostics-days"));
            ui.add(crate::theme::components::number_drag(&mut self.days).range(1..=MAX_DAYS))
                .labelled_by(label.id);
        });
        ui.checkbox(
            &mut self.guide_logs,
            language.t("dialogs-diagnostics-guide-logs"),
        );
        ui.checkbox(
            &mut self.incidents,
            language.t("dialogs-diagnostics-incidents"),
        );
        ui.checkbox(
            &mut self.location,
            language.t("dialogs-diagnostics-location"),
        );
        ui.add_space(crate::theme::space(ui).inline);
        self.preview_view(ui, language, theme);
        ui.add_space(crate::theme::space(ui).inline);
        let mut request = None;
        ui.horizontal(|ui| {
            let label = if self.creating {
                language.t("dialogs-diagnostics-creating")
            } else {
                language.t("dialogs-diagnostics-create")
            };
            if ui
                .add_enabled(ready && !self.creating, egui::Button::new(label))
                .on_hover_text(language.t_attr("dialogs-diagnostics-create", "tooltip"))
                .clicked()
            {
                request = self.create();
            }
            if self.creating {
                ui.spinner();
            }
        });
        if !ready {
            status_text(
                ui,
                Severity::Warning,
                language.t("dialogs-diagnostics-connect-first"),
            );
        }
        if let Some(path) = self.saved.clone() {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(tr!(
                        language,
                        "dialogs-diagnostics-saved",
                        path = path.display().to_string()
                    ))
                    .color(palette.accent),
                );
                if ui
                    .add(crate::theme::components::Button::secondary(
                        language.t("dialogs-diagnostics-open-folder"),
                    ))
                    .clicked()
                    && let Err(error) = open_folder(&path)
                {
                    self.error = Some(error);
                }
            });
        }
        if let Some(error) = &self.error {
            status_text(ui, Severity::Danger, error.text(language));
        }
        request
    }

    fn preview_view(&mut self, ui: &mut egui::Ui, language: Language, theme: Theme) {
        let palette = theme.palette();
        let Some(preview) = &self.preview else {
            if self.preview_pending {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(language.t("dialogs-diagnostics-listing"));
                });
            } else if self.preview_failed
                && ui
                    .add(crate::theme::components::Button::secondary(
                        language.t("platform-retry"),
                    ))
                    .clicked()
            {
                self.preview_failed = false;
                self.preview_for = None;
                self.error = None;
            }
            return;
        };
        ui.label(
            RichText::new(tr!(
                language,
                "dialogs-diagnostics-contents",
                count = preview.files.len(),
                size = language.size(preview.total_bytes)
            ))
            .strong(),
        );
        egui::ScrollArea::vertical()
            .id_salt("diagnostics-files")
            .max_height(180.0)
            .show(ui, |ui| {
                egui::Grid::new("diagnostics-file-grid")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for file in &preview.files {
                            ui.label(&file.path);
                            let size = language.size(file.size_bytes);
                            ui.label(
                                RichText::new(if file.estimated {
                                    tr!(language, "dialogs-diagnostics-size-estimated", size = size)
                                } else {
                                    size
                                })
                                .color(palette.muted),
                            );
                            ui.end_row();
                        }
                    });
            });
        egui::CollapsingHeader::new(language.t("dialogs-diagnostics-redactions"))
            .id_salt("diagnostics-redactions")
            .show(ui, |ui| {
                for rule in &preview.redactions {
                    ui.label(RichText::new(format!("• {rule}")).color(palette.muted));
                }
            });
    }

    fn about_view(&self, ui: &mut egui::Ui, language: Language, theme: Theme) {
        let palette = theme.palette();
        ui.label(
            RichText::new("Ferrosky")
                .text_style(egui::TextStyle::Name(theme::fonts::style::DISPLAY.into()))
                .strong()
                .color(palette.accent),
        );
        ui.label(language.t("dialogs-about-tagline"));
        ui.add_space(crate::theme::space(ui).inline / 2.0);
        ui.label(tr!(
            language,
            "dialogs-about-gui-version",
            version = GUI_VERSION
        ));
        match &self.about {
            Some(Ok(info)) => {
                let version = info.version.as_str();
                let api = info.api_version.as_str();
                let profile = info.build.profile.as_str();
                ui.label(match info.build.commit.as_deref() {
                    Some(commit) => tr!(
                        language,
                        "dialogs-about-daemon-version-commit",
                        version = version,
                        api = api,
                        profile = profile,
                        commit = commit
                    ),
                    None => tr!(
                        language,
                        "dialogs-about-daemon-version",
                        version = version,
                        api = api,
                        profile = profile
                    ),
                });
                ui.label(tr!(
                    language,
                    "dialogs-about-daemon-host",
                    os = info.os.as_str(),
                    arch = info.arch.as_str(),
                    instance = info.instance.name.as_str()
                ));
            }
            Some(Err(error)) => {
                status_text(ui, Severity::Danger, error);
            }
            None => {
                ui.label(
                    RichText::new(language.t("dialogs-about-not-connected")).color(palette.muted),
                );
            }
        }
        ui.add_space(crate::theme::space(ui).inline / 2.0);
        ui.label(RichText::new(language.t("dialogs-about-licence")).color(palette.muted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::RunCtx;
    use ferrosky_proto::DiagnosticsFileDto;

    fn preview(options: DiagnosticsOptions) -> DiagnosticsPreviewDto {
        DiagnosticsPreviewDto {
            file_name: "ferrosky-diagnostics-x-20261202-120000.zip".into(),
            files: vec![DiagnosticsFileDto {
                path: "summary.json".into(),
                size_bytes: 2048,
                estimated: false,
            }],
            total_bytes: 2048,
            options,
            redactions: vec!["the home directory is replaced by ~".into()],
        }
    }

    #[test]
    fn preview_follows_the_form() {
        let mut panel = Panel::default();
        assert!(panel.due_requests(true).is_empty(), "closed: nothing to do");
        panel.open_dialog();
        assert!(panel.due_requests(false).is_empty(), "not connected");
        let first = panel.due_requests(true);
        let options = panel.options();
        assert_eq!(first, vec![Request::Preview(options.clone())]);
        assert_eq!(options.days, Some(3));
        assert_eq!(options.include_guide_logs, Some(true));
        assert_eq!(options.include_incidents, Some(false));
        assert_eq!(options.include_location, Some(false));
        // one request at a time
        assert!(panel.due_requests(true).is_empty(), "one at a time");
        panel.apply(Update::Preview(options.clone(), Ok(preview(options))));
        assert!(panel.due_requests(true).is_empty(), "up to date");
        assert!(panel.preview.is_some());
        // a changed form asks again
        panel.days = 99;
        panel.location = true;
        let again = panel.due_requests(true);
        let Request::Preview(changed) = &again[0] else {
            panic!("{again:?}")
        };
        assert_eq!(changed.days, Some(MAX_DAYS));
        assert_eq!(changed.include_location, Some(true));
    }

    #[test]
    fn a_failed_listing_can_be_tried_again() {
        use crate::test_window::BuildCtx as _;
        use egui_kittest::{Harness, kittest::Queryable as _};
        let mut panel = Panel::default();
        panel.open_dialog();
        panel.due_requests(true);
        let options = panel.options();
        panel.apply(Update::Preview(options.clone(), Err("offline".into())));
        let mut first = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(810.0, 900.0))
            .build_ctx_state(
                move |ctx, (panel, sent): &mut (Panel, Vec<Request>)| {
                    if std::mem::take(&mut first) {
                        Theme::Night.apply(ctx);
                        ctx.request_repaint();
                    } else {
                        sent.extend(panel.show(ctx, Language::English, Theme::Night, true));
                    }
                },
                (panel, Vec::new()),
            );
        h.run_steps(4);
        assert!(
            h.state().1.is_empty(),
            "the listing is not asked again by itself"
        );
        h.get_by_label(Language::English.t("platform-retry"))
            .click();
        h.run_steps(4);
        assert_eq!(h.state().1, [Request::Preview(options)]);
    }

    #[test]
    fn create_saves_and_reports() {
        let mut panel = Panel::default();
        panel.open_dialog();
        let request = panel.create();
        assert!(matches!(request, Some(Request::Create(_))));
        assert!(
            panel.create().is_none(),
            "no second bundle while one is running"
        );
        panel.apply(Update::Created(Ok(PathBuf::from("bundle.zip"))));
        assert_eq!(panel.saved.as_deref(), Some(Path::new("bundle.zip")));
        assert!(panel.create().is_some());
        panel.apply(Update::Created(Err(Failure::Daemon(
            "The daemon is not reachable".into(),
        ))));
        assert!(panel.saved.is_none());
        assert_eq!(
            panel.error,
            Some(Failure::Daemon("The daemon is not reachable".into()))
        );
        // reopening clears the last result
        panel.open_dialog();
        assert!(panel.error.is_none() && panel.saved.is_none());
    }

    #[test]
    fn crashes_of_the_app_join_the_bundle() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("README.txt", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"readme").unwrap();
        let bundle = zip.finish().unwrap().into_inner();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            with_app_crashes(bundle.clone(), dir.path()).unwrap(),
            bundle
        );
        ferrosky_app::diagnostics::panic::write_report(
            dir.path(),
            "message: boom token=abc123",
            "2026-12-01T00:00:00Z".parse().unwrap(),
        )
        .unwrap();
        let bundle = with_app_crashes(bundle, dir.path()).unwrap();
        let mut zip = zip::ZipArchive::new(Cursor::new(bundle)).unwrap();
        assert_eq!(zip.len(), 2);
        let text = std::io::read_to_string(zip.by_index(1).unwrap()).unwrap();
        assert!(text.contains("message: boom"), "{text}");
        assert!(!text.contains("abc123"), "{text}");
    }

    #[test]
    fn about_asks_the_daemon_once() {
        let mut panel = Panel::default();
        panel.open_about();
        assert_eq!(panel.due_requests(true), vec![Request::About]);
        assert!(panel.due_requests(true).is_empty(), "pending");
        panel.apply(Update::About(Err("offline".into())));
        assert!(panel.due_requests(true).is_empty(), "answered");
        panel.clear();
        assert_eq!(panel.due_requests(true), vec![Request::About]);
    }

    #[test]
    fn names_and_sizes() {
        assert_eq!(
            bundle_name(Some("ferrosky-diagnostics-rig-20261202-120000.zip")),
            "ferrosky-diagnostics-rig-20261202-120000.zip"
        );
        assert_eq!(
            bundle_name(Some("../../evil.zip")),
            "ferrosky-diagnostics.zip"
        );
        assert_eq!(bundle_name(Some("x.exe")), "ferrosky-diagnostics.zip");
        assert_eq!(bundle_name(None), "ferrosky-diagnostics.zip");
    }

    #[test]
    fn dialog_renders_headless() {
        let ctx = egui::Context::default();
        Theme::Night.apply(&ctx);
        let mut panel = Panel::default();
        panel.open_dialog();
        panel.open_about();
        let options = panel.options();
        panel.apply(Update::Preview(options.clone(), Ok(preview(options))));
        panel.apply(Update::Created(Ok(PathBuf::from("bundle.zip"))));
        let mut requests = Vec::new();
        let _ = ctx.run_ctx(egui::RawInput::default(), |ctx| {
            requests = panel.show(ctx, Language::English, Theme::Night, true);
        });
        assert_eq!(requests, vec![Request::About]);
    }
}
