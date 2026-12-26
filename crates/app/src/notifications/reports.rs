// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Stored session reports: `<data>/reports/<uuid>.json`, the newest 100 kept.

use super::NotificationError;
use crate::paths::atomic_write;
use ferrosky_proto::{ReportPage, ReportSummary, SessionReport};
use parking_lot::RwLock;
use std::path::PathBuf;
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

    /// Store a report and drop the oldest beyond the limit.
    pub(super) async fn insert(
        &self,
        report: SessionReport,
    ) -> Result<Arc<SessionReport>, NotificationError> {
        let report = Arc::new(report);
        let path = self.dir.join(format!("{}.json", report.id));
        let bytes = serde_json::to_vec_pretty(&*report)
            .map_err(|e| NotificationError::Store(e.to_string()))?;
        tokio::task::spawn_blocking(move || atomic_write(&path, &bytes))
            .await
            .map_err(|e| NotificationError::Store(e.to_string()))?
            .map_err(|e| NotificationError::Store(e.to_string()))?;
        let dropped = {
            let mut reports = self.reports.write();
            reports.push(report.clone());
            sort(&mut reports);
            if reports.len() > self.keep {
                reports.split_off(self.keep)
            } else {
                Vec::new()
            }
        };
        if !dropped.is_empty() {
            let dir = self.dir.clone();
            tokio::task::spawn_blocking(move || {
                for old in dropped {
                    let _ = std::fs::remove_file(dir.join(format!("{}.json", old.id)));
                }
            })
            .await
            .map_err(|e| NotificationError::Store(e.to_string()))?;
        }
        Ok(report)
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
