// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachHost.cs (FileCoachReportStore, SimpleCoachHost)

//! Report persistence (C# `FileCoachReportStore`) and the default host working directly on a
//! [`Guider`] (C# `SimpleCoachHost`).
//!
//! Reports are stored with the model's serde names (camelCase) instead of the C# `PascalCase`; the
//! files are only read back by this store. JSON numbers in finding parameters read back as
//! doubles ([`ParamValue`](crate::core::param_value::ParamValue)), as in the C# `Normalize`.

use std::cmp::Ordering;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::host::CoachHost;
use super::measurements::lock;
use super::models::{CoachReport, CoachSettingChange};
use super::settings_map;
use crate::guiding::guider::Guider;
use crate::guiding::settle_monitor::SettleParams;

/// Stores reports as JSON files in a directory (one file per report).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCoachReportStore {
    directory: PathBuf,
}

impl FileCoachReportStore {
    /// A store in `directory` (created on the first save).
    #[must_use]
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    /// The directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Saves a report (atomically through a `.tmp` file; same id = replace).
    ///
    /// # Errors
    /// I/O or serialization errors.
    pub fn save(&self, report: &CoachReport) -> io::Result<()> {
        std::fs::create_dir_all(&self.directory)?;
        let path = self.directory.join(file_name(&report.id));
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        let json = serde_json::to_string_pretty(report).map_err(io::Error::other)?;
        std::fs::write(&tmp, json)?;
        std::fs::rename(&tmp, &path)
    }

    /// Reports newest first, without the raw drift samples. Unreadable reports are skipped.
    #[must_use]
    pub fn load(&self, max: usize) -> Vec<CoachReport> {
        if max == 0 || !self.directory.is_dir() {
            return Vec::new();
        }

        let Ok(entries) = std::fs::read_dir(&self.directory) else {
            return Vec::new();
        };

        let mut reports = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            // C# `EnumerateFiles("coach-*.json")`, case-insensitive on Windows
            let lower = name.to_ascii_lowercase();
            let is_json = Path::new(&lower)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"));
            if !(lower.starts_with("coach-") && is_json) {
                continue;
            }

            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                // skip unreadable reports
                continue;
            };
            if let Ok(r) = serde_json::from_str::<CoachReport>(&text) {
                reports.push(Self::normalize(r));
            }
        }

        newest_first(&mut reports);
        reports.truncate(max);
        reports
    }

    /// Drops the raw samples (C# `Normalize`; the parameter values are already typed).
    #[must_use]
    pub fn normalize(mut r: CoachReport) -> CoachReport {
        if let Some(d) = r.drift.as_mut() {
            d.samples.clear();
        }
        r
    }
}

fn newest_first(reports: &mut [CoachReport]) {
    reports.sort_by(|a, b| {
        b.timestamp
            .partial_cmp(&a.timestamp)
            .unwrap_or(Ordering::Equal)
    });
}

fn file_name(id: &str) -> String {
    let safe: String = id
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    format!("coach-{safe}.json")
}

#[derive(Debug, Default)]
struct HostProps {
    imaging_scale: Option<f64>,
    profile_name: Option<String>,
    trial_settle: Option<SettleParams>,
}

/// Default host working directly on a [`Guider`] (tests, standalone use): applied changes go to
/// the guider's settings, reports are kept in memory or in a [`FileCoachReportStore`].
///
/// It reads and writes the guider's [`Guider::base_settings`] (the settings without the coach's
/// temporary trial changes).
pub struct SimpleCoachHost {
    guider: Arc<Guider>,
    props: Mutex<HostProps>,
    reports: Mutex<Vec<CoachReport>>,
    store: Option<FileCoachReportStore>,
}

impl std::fmt::Debug for SimpleCoachHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimpleCoachHost")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl SimpleCoachHost {
    /// A host for `guider`; reports go to `report_directory` when given, else stay in memory.
    #[must_use]
    pub fn new(guider: Arc<Guider>, report_directory: Option<PathBuf>) -> Self {
        Self {
            guider,
            props: Mutex::new(HostProps::default()),
            reports: Mutex::new(Vec::new()),
            store: report_directory.map(FileCoachReportStore::new),
        }
    }

    /// Sets the imaging scale (arcsec/px).
    pub fn set_imaging_scale(&self, v: Option<f64>) {
        lock(&self.props).imaging_scale = v;
    }

    /// Sets the profile name.
    pub fn set_profile_name(&self, v: Option<String>) {
        lock(&self.props).profile_name = v;
    }

    /// Sets the trial settle criteria.
    pub fn set_trial_settle(&self, v: Option<SettleParams>) {
        lock(&self.props).trial_settle = v;
    }
}

impl CoachHost for SimpleCoachHost {
    fn imaging_scale(&self) -> Option<f64> {
        lock(&self.props).imaging_scale
    }

    fn profile_name(&self) -> Option<String> {
        lock(&self.props).profile_name.clone()
    }

    fn setting_value(&self, name: &str) -> Option<String> {
        settings_map::get_value(&self.guider.base_settings(), name)
    }

    fn apply_settings(&self, changes: &[CoachSettingChange]) -> Result<(), String> {
        let applied = settings_map::try_apply(&self.guider.base_settings(), changes)?;
        self.guider.update_settings(applied);
        Ok(())
    }

    fn save_report(&self, r: &CoachReport) {
        if let Some(store) = &self.store {
            // C# lets the I/O exception propagate; the trait has no error channel
            let _ = store.save(r);
            return;
        }

        let mut reports = lock(&self.reports);
        reports.retain(|x| x.id != r.id);
        reports.push(r.clone());
    }

    /// Reports of the current profile name (all when it is `None`), newest first.
    fn load_reports(&self, max: usize) -> Vec<CoachReport> {
        let all: Vec<CoachReport> = match &self.store {
            Some(store) => store.load(usize::MAX),
            None => lock(&self.reports)
                .iter()
                .cloned()
                .map(FileCoachReportStore::normalize)
                .collect(),
        };
        let profile = self.profile_name();
        let mut list: Vec<CoachReport> = all
            .into_iter()
            .filter(|r| profile.is_none() || r.profile_name == profile)
            .collect();
        newest_first(&mut list);
        list.truncate(max);
        list
    }

    fn trial_settle(&self) -> Option<SettleParams> {
        lock(&self.props).trial_settle
    }
}
