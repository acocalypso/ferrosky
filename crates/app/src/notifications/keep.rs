// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What the reports keep beside themselves: the settings (`<data>/report-settings.toml`), the
//! open session (`<data>/session-open.json`, its pictures in `<data>/session-open`) and the pages
//! in the picture folder.

use super::NotificationError;
use super::page;
use super::recorder::Checkpoint;
use super::reports::ReportStore;
use crate::paths::atomic_write;
use bytes::Bytes;
use ferrosky_notify::Attachment;
use ferrosky_proto::ReportLanguage;
use ferrosky_proto::{ReportSettings, SessionReport};
use parking_lot::RwLock;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

/// The report settings.
pub(super) struct SettingsStore {
    path: PathBuf,
    current: RwLock<ReportSettings>,
}

fn store(error: impl std::fmt::Display) -> NotificationError {
    NotificationError::Store(error.to_string())
}

impl SettingsStore {
    /// Read the settings. A missing or damaged file means the defaults.
    pub(super) async fn open(data: &Path) -> Result<Self, NotificationError> {
        let path = data.join("report-settings.toml");
        let read = path.clone();
        let current = tokio::task::spawn_blocking(move || match std::fs::read_to_string(&read) {
            Ok(text) => toml::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(file = %read.display(), %error, "using the default report settings");
                ReportSettings::default()
            }),
            Err(_) => ReportSettings::default(),
        })
        .await
        .map_err(store)?;
        Ok(Self {
            path,
            current: RwLock::new(current),
        })
    }

    pub(super) fn get(&self) -> ReportSettings {
        *self.current.read()
    }

    pub(super) async fn set(&self, settings: ReportSettings) -> Result<(), NotificationError> {
        let text = toml::to_string_pretty(&settings).map_err(store)?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || atomic_write(&path, text.as_bytes()))
            .await
            .map_err(store)?
            .map_err(store)?;
        *self.current.write() = settings;
        Ok(())
    }
}

/// The reports with their settings: everything a page needs.
pub(super) struct ReportDesk {
    pub(super) reports: Arc<ReportStore>,
    pub(super) settings: SettingsStore,
}

impl ReportDesk {
    /// The page of a report, in the language of the settings unless the caller names one.
    pub(super) async fn page(
        &self,
        id: Uuid,
        language: Option<ReportLanguage>,
    ) -> Result<(Arc<SessionReport>, String), NotificationError> {
        let report = self.reports.full(id).await?;
        let mut pictures = Vec::new();
        let targets = report.details.iter().flat_map(|d| &d.targets);
        for (index, target) in targets.enumerate() {
            pictures.push(if target.picture {
                self.reports.picture(id, index).await?
            } else {
                None
            });
        }
        let language = language.unwrap_or_else(|| self.settings.get().language);
        let (report, html) = tokio::task::spawn_blocking(move || {
            let html = page::html(&report, &pictures, language);
            (report, html)
        })
        .await
        .map_err(store)?;
        Ok((report, html))
    }

    /// The page as an attachment, `None` when the settings turn it off or it cannot be made.
    pub(super) async fn attachment(&self, id: Uuid) -> Option<Attachment> {
        if !self.settings.get().attach_page {
            return None;
        }
        match self.page(id, None).await {
            Ok((report, html)) => Some(Attachment {
                name: page_name(&report),
                content_type: "text/html; charset=utf-8",
                data: Bytes::from(html),
            }),
            Err(error) => {
                tracing::warn!(%error, "the night report goes out without its page");
                None
            }
        }
    }
}

/// The file of the open session.
pub(super) fn open_session_path(data: &Path) -> PathBuf {
    data.join("session-open.json")
}

/// Read the session that was open when Ferrosky stopped.
pub(super) async fn read_checkpoint(path: PathBuf) -> Option<Checkpoint> {
    tokio::task::spawn_blocking(move || {
        let bytes = std::fs::read(&path).ok()?;
        serde_json::from_slice(&bytes)
            .inspect_err(|error| {
                tracing::warn!(file = %path.display(), %error, "the open session cannot be read");
            })
            .ok()
    })
    .await
    .ok()
    .flatten()
}

/// Write the open session.
pub(super) async fn write_checkpoint(path: PathBuf, checkpoint: Checkpoint) {
    let written =
        tokio::task::spawn_blocking(move || atomic_write(&path, &serde_json::to_vec(&checkpoint)?))
            .await
            .map_err(std::io::Error::other)
            .flatten();
    if let Err(error) = written {
        tracing::warn!(%error, "could not keep the open session");
    }
}

/// The session was closed.
pub(super) async fn remove_checkpoint(path: PathBuf) {
    let _ = tokio::fs::remove_file(&path).await;
    let _ = tokio::fs::remove_dir_all(path.with_extension("")).await;
}

fn open_picture(checkpoint: &Path, target: usize) -> PathBuf {
    checkpoint.with_extension("").join(format!("{target}.jpg"))
}

/// Keep the picture of a target of the open session: after a crash the frame itself is no longer
/// in memory. Returns whether it was written.
pub(super) async fn write_picture(checkpoint: &Path, target: usize, jpeg: Bytes) -> bool {
    let path = open_picture(checkpoint, target);
    let written = tokio::task::spawn_blocking(move || {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        atomic_write(&path, &jpeg)
    })
    .await
    .map_err(std::io::Error::other)
    .flatten();
    if let Err(error) = &written {
        tracing::warn!(%error, "could not keep a picture of the open session");
    }
    written.is_ok()
}

/// The kept picture of a target of the open session.
pub(super) async fn read_picture(checkpoint: &Path, target: usize) -> Option<Bytes> {
    tokio::fs::read(open_picture(checkpoint, target))
        .await
        .ok()
        .map(Bytes::from)
}

/// Name of the page: `night-2026-12-31-2215.html`, in local time.
pub(super) fn page_name(report: &SessionReport) -> String {
    let offset = report.details.as_ref().map_or(0, |d| d.utc_offset_min);
    let opened = jiff::tz::Offset::from_seconds(offset * 60)
        .unwrap_or(jiff::tz::Offset::UTC)
        .to_datetime(report.opened_at.0);
    format!("night-{}.html", opened.strftime("%Y-%m-%d-%H%M"))
}

/// Save the page in the folder `Reports` of the picture folder, readable like the pictures.
pub(super) async fn save_page(
    images: super::FolderFn,
    name: String,
    html: String,
) -> std::io::Result<PathBuf> {
    tokio::task::spawn_blocking(move || {
        let folder = images().join("Reports");
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(name);
        let part = path.with_extension("html.part");
        std::fs::write(&part, html)?;
        std::fs::rename(&part, &path)?;
        Ok(path)
    })
    .await
    .map_err(std::io::Error::other)?
}
