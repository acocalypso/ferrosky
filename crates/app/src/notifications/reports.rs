// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Stored session reports: `<data>/reports/<uuid>.json` stays in memory, the details and the
//! pictures in the folder `<data>/reports/<uuid>/` are read when a client asks for them.

use super::NotificationError;
use crate::paths::atomic_write;
use bytes::Bytes;
use ferrosky_proto::{NightDetails, NightHistory, ReportPage, ReportSummary, SessionReport};
use parking_lot::RwLock;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use uuid::Uuid;

/// Summary line of a report.
pub(super) fn summary(report: &SessionReport) -> ReportSummary {
    ReportSummary {
        id: report.id,
        opened_at: report.opened_at,
        closed_at: report.closed_at,
        close_reason: report.close_reason,
        images: report.totals.images,
        exposure_s: report.totals.exposure_s,
        targets: report
            .targets
            .iter()
            .filter_map(|t| t.name.clone())
            .collect(),
    }
}

/// Details of a report in its folder.
const DETAILS: &str = "details.json";

fn night_dir(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(id.to_string())
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, NotificationError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| NotificationError::Store(e.to_string()))?
        .map_err(|e| NotificationError::Store(e.to_string()))
}

pub(super) struct ReportStore {
    dir: PathBuf,
    keep: usize,
    /// Newest first.
    reports: RwLock<Vec<Arc<SessionReport>>>,
}

impl ReportStore {
    /// Load the stored reports. An unreadable file is skipped with a warning.
    pub(super) async fn open(dir: PathBuf, keep: usize) -> Result<Self, NotificationError> {
        let read = dir.clone();
        let mut reports = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            let Ok(entries) = std::fs::read_dir(&read) else {
                return out;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                match std::fs::read(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| {
                        serde_json::from_slice::<SessionReport>(&bytes).map_err(|e| e.to_string())
                    }) {
                    Ok(report) => out.push(Arc::new(report)),
                    Err(error) => {
                        tracing::warn!(file = %path.display(), %error, "skipping an unreadable session report");
                    }
                }
            }
            out
        })
        .await
        .map_err(|e| NotificationError::Store(e.to_string()))?;
        sort(&mut reports);
        Ok(Self {
            dir,
            keep,
            reports: RwLock::new(reports),
        })
    }

    /// Store a report with a picture per target and drop the oldest beyond the limit. The report
    /// comes back with its details.
    pub(super) async fn insert(
        &self,
        mut report: SessionReport,
        pictures: Vec<Option<Bytes>>,
    ) -> Result<Arc<SessionReport>, NotificationError> {
        if let Some(details) = report.details.as_deref_mut() {
            self.add_history(&report.targets, report.id, details);
        }
        let full = Arc::new(report);
        let mut light = (*full).clone();
        light.details = None;
        let light = Arc::new(light);
        let (dir, written, small) = (self.dir.clone(), full.clone(), light.clone());
        blocking(move || {
            let night = night_dir(&dir, written.id);
            for (index, jpeg) in pictures.iter().enumerate() {
                if let Some(jpeg) = jpeg {
                    atomic_write(&night.join(format!("{index}.jpg")), jpeg)?;
                }
            }
            if let Some(details) = &written.details {
                atomic_write(&night.join(DETAILS), &serde_json::to_vec(details)?)?;
            }
            // The report itself comes last: a crash in between leaves no half report.
            let bytes = serde_json::to_vec_pretty(&*small)?;
            atomic_write(&dir.join(format!("{}.json", small.id)), &bytes)
        })
        .await?;
        let dropped = {
            let mut reports = self.reports.write();
            reports.push(light);
            sort(&mut reports);
            if reports.len() > self.keep {
                reports.split_off(self.keep)
            } else {
                Vec::new()
            }
        };
        for old in dropped {
            self.remove_files(old.id).await?;
        }
        Ok(full)
    }

    /// Delete a report with everything that belongs to it.
    pub(super) async fn remove(&self, id: Uuid) -> Result<(), NotificationError> {
        if self.get(id).is_none() {
            return Err(NotificationError::ReportNotFound(id));
        }
        self.remove_files(id).await?;
        self.reports.write().retain(|r| r.id != id);
        Ok(())
    }

    async fn remove_files(&self, id: Uuid) -> Result<(), NotificationError> {
        let dir = self.dir.clone();
        blocking(move || {
            for removed in [
                std::fs::remove_file(dir.join(format!("{id}.json"))),
                std::fs::remove_dir_all(night_dir(&dir, id)),
            ] {
                match removed {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error);
                    }
                    _ => {}
                }
            }
            Ok(())
        })
        .await
    }

    /// A report with its details. Reports of older versions have none.
    pub(super) async fn full(&self, id: Uuid) -> Result<Arc<SessionReport>, NotificationError> {
        let light = self.get(id).ok_or(NotificationError::ReportNotFound(id))?;
        let path = night_dir(&self.dir, id).join(DETAILS);
        let details = blocking(move || match std::fs::read(&path) {
            Ok(bytes) => Ok(serde_json::from_slice::<NightDetails>(&bytes)
                .inspect_err(|error| {
                    tracing::warn!(file = %path.display(), %error, "skipping unreadable report details");
                })
                .ok()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        })
        .await?;
        Ok(match details {
            None => light,
            Some(details) => {
                let mut full = (*light).clone();
                full.details = Some(Box::new(details));
                Arc::new(full)
            }
        })
    }

    /// The picture of a target, if there is one.
    pub(super) async fn picture(
        &self,
        id: Uuid,
        index: usize,
    ) -> Result<Option<Bytes>, NotificationError> {
        if self.get(id).is_none() {
            return Err(NotificationError::ReportNotFound(id));
        }
        let path = night_dir(&self.dir, id).join(format!("{index}.jpg"));
        blocking(move || match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(Bytes::from(bytes))),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        })
        .await
    }

    /// Earlier sessions with the same targets, and the exposure time of all of them.
    fn add_history(
        &self,
        targets: &[ferrosky_proto::ReportTarget],
        id: Uuid,
        details: &mut NightDetails,
    ) {
        let reports = self.reports.read();
        for (target, details) in targets.iter().zip(&mut details.targets) {
            let mut nights = vec![target];
            if let Some(name) = target.name.as_deref() {
                for report in reports.iter().filter(|r| r.id != id) {
                    let Some(earlier) = report.targets.iter().find(|t| {
                        t.name
                            .as_deref()
                            .is_some_and(|n| n.trim().eq_ignore_ascii_case(name.trim()))
                    }) else {
                        continue;
                    };
                    nights.push(earlier);
                    let hfr: Vec<f64> = earlier
                        .filters
                        .iter()
                        .filter_map(|f| f.median_hfr_px)
                        .collect();
                    details.history.push(NightHistory {
                        report_id: report.id,
                        opened_at: report.opened_at,
                        frames: earlier.frames,
                        exposure_s: earlier.exposure_s,
                        median_hfr_px: super::recorder::median(&hfr),
                    });
                }
            }
            for night in nights {
                details.total_exposure_s += night.exposure_s;
                for filter in &night.filters {
                    let name = filter.filter.as_deref().unwrap_or_default();
                    let known = details
                        .total_by_filter
                        .keys()
                        .find(|known| known.eq_ignore_ascii_case(name))
                        .cloned()
                        .unwrap_or_else(|| name.to_owned());
                    *details.total_by_filter.entry(known).or_default() += filter.exposure_s;
                }
            }
        }
    }

    pub(super) fn get(&self, id: Uuid) -> Option<Arc<SessionReport>> {
        self.reports.read().iter().find(|r| r.id == id).cloned()
    }

    pub(super) fn latest(&self) -> Option<Arc<SessionReport>> {
        self.reports.read().first().cloned()
    }

    /// A page, newest first. The cursor is the id of the last report of the previous page.
    pub(super) fn page(
        &self,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<ReportPage, NotificationError> {
        let reports = self.reports.read();
        let start = match cursor {
            None => 0,
            Some(raw) => {
                let id = Uuid::parse_str(raw).map_err(|_| NotificationError::CursorInvalid)?;
                reports
                    .iter()
                    .position(|r| r.id == id)
                    .map(|i| i + 1)
                    .ok_or(NotificationError::CursorInvalid)?
            }
        };
        let rest = &reports[start.min(reports.len())..];
        let items: Vec<_> = rest.iter().take(limit).map(|r| summary(r)).collect();
        let next_cursor = (rest.len() > items.len())
            .then(|| items.last().map(|s| s.id.to_string()))
            .flatten();
        Ok(ReportPage { items, next_cursor })
    }
}

fn sort(reports: &mut [Arc<SessionReport>]) {
    reports.sort_by(|a, b| {
        let key = |r: &SessionReport| (r.closed_at.0, r.id);
        key(b).cmp(&key(a))
    });
}
