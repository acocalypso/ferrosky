// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/GuidingCoachHost.cs

//! The Guiding Coach host of the internal guider. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/GuidingCoachHost.cs`.
//!
//! Imaging scale and profile name come from the application (Ferrosky has no profile service
//! here), applied changes go through the guider's settings (`try_set_setting`, persisted by the
//! application like every other internal guider setting), reports are JSON files in
//! `<data>/guider/coach` ([`FileCoachReportStore`]).
//!
//! Threading: the engine calls [`CoachHost::apply_settings`], `save_report` and `load_reports`
//! on the coach session's thread (or the caller's blocking thread for `apply_actions` and the
//! history), never inside a guide frame; this host does not implement `gain_range`, the only
//! method that runs inside a frame.

use std::path::PathBuf;

use ferrosky_guide_engine::coach::host::CoachHost;
use ferrosky_guide_engine::coach::models::{CoachReport, CoachSettingChange};
use ferrosky_guide_engine::coach::report_store::FileCoachReportStore;
use ferrosky_guide_engine::guiding::SettleParams;
use parking_lot::Mutex;

use super::options;

/// Arcseconds per radian divided by 1000 (µm / mm).
const ARCSEC_PER_RADIAN_PER_1000: f64 = 206.264_806_247_096_36;

/// Sets a guider setting by name (C# `SettingSetter`); the error is the guider's text.
pub type SettingSetter = Box<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

/// Reads a guider setting by name as an invariant-culture string.
pub type SettingGetter = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// The imaging camera scale, ″/px, of a pixel size (µm) and focal length (mm); `None` when
/// either is unknown (C# `ImagingScale`, `AstroUtil.ArcsecPerPixel`).
#[must_use]
pub fn imaging_scale(pixel_size_um: f64, focal_length_mm: f64) -> Option<f64> {
    (pixel_size_um > 0.0 && focal_length_mm > 0.0)
        .then_some(pixel_size_um / focal_length_mm * ARCSEC_PER_RADIAN_PER_1000)
}

/// C# `GuidingCoachHost`.
pub struct GuidingCoachHost {
    imaging_scale: Mutex<Option<f64>>,
    profile_name: Mutex<Option<String>>,
    get_setting: SettingGetter,
    set_setting: SettingSetter,
    settle: Box<dyn Fn() -> SettleParams + Send + Sync>,
    is_busy: Box<dyn Fn() -> bool + Send + Sync>,
    store: FileCoachReportStore,
}

impl std::fmt::Debug for GuidingCoachHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GuidingCoachHost")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl GuidingCoachHost {
    /// Name of the report folder under the guider directory.
    pub const REPORT_DIRECTORY: &str = "coach";

    /// A host whose reports live in `report_directory`.
    #[must_use]
    pub fn new(
        report_directory: impl Into<PathBuf>,
        get_setting: SettingGetter,
        set_setting: SettingSetter,
        settle: Box<dyn Fn() -> SettleParams + Send + Sync>,
        is_busy: Box<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            imaging_scale: Mutex::new(None),
            profile_name: Mutex::new(None),
            get_setting,
            set_setting,
            settle,
            is_busy,
            store: FileCoachReportStore::new(report_directory),
        }
    }

    /// Sets the imaging camera scale, ″/px (`None` = unknown; the grade then uses arcsec).
    pub fn set_imaging_scale(&self, v: Option<f64>) {
        *self.imaging_scale.lock() = v.filter(|s| s.is_finite() && *s > 0.0);
    }

    /// Sets the active profile's name (reports are filtered by it).
    pub fn set_profile_name(&self, v: Option<String>) {
        *self.profile_name.lock() = v.filter(|n| !n.is_empty());
    }
}

impl CoachHost for GuidingCoachHost {
    fn imaging_scale(&self) -> Option<f64> {
        *self.imaging_scale.lock()
    }

    fn profile_name(&self) -> Option<String> {
        self.profile_name.lock().clone()
    }

    fn setting_value(&self, name: &str) -> Option<String> {
        options::find(name)?;
        (self.get_setting)(name)
    }

    fn apply_settings(&self, changes: &[CoachSettingChange]) -> Result<(), String> {
        if let Some(c) = changes.iter().find(|c| options::find(&c.name).is_none()) {
            return Err(format!("unknown setting {}", c.name));
        }
        for c in changes {
            (self.set_setting)(&c.name, &c.value).map_err(|e| format!("{}: {e}", c.name))?;
            tracing::info!(
                "InternalGuider: coach applied {} = {} (was {})",
                c.name,
                c.value,
                c.current_value.as_deref().unwrap_or("?")
            );
        }
        Ok(())
    }

    fn save_report(&self, r: &CoachReport) {
        if let Err(e) = self.store.save(r) {
            tracing::error!("InternalGuider: coach report {} not saved: {e}", r.id);
        }
    }

    fn load_reports(&self, max: usize) -> Vec<CoachReport> {
        let profile = self.profile_name();
        self.store
            .load(usize::MAX)
            .into_iter()
            .filter(|r| profile.is_none() || r.profile_name.is_none() || r.profile_name == profile)
            .take(max)
            .collect()
    }

    fn trial_settle(&self) -> Option<SettleParams> {
        Some((self.settle)())
    }

    fn is_busy(&self) -> bool {
        (self.is_busy)()
    }
}

#[cfg(test)]
mod tests {
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/CoachPluginTests.cs
    use std::sync::Arc;

    use ferrosky_profile::InternalGuiderOptions;
    use jiff::Timestamp;

    use super::*;

    type Applied = Arc<Mutex<Vec<(String, String)>>>;

    fn create(dir: &std::path::Path) -> (GuidingCoachHost, Applied) {
        let applied: Applied = Arc::new(Mutex::new(Vec::new()));
        let a = applied.clone();
        let host = GuidingCoachHost::new(
            dir,
            Box::new(|name| options::get(&InternalGuiderOptions::default(), name)),
            Box::new(move |name, value| {
                if value == "bad" {
                    return Err("invalid".into());
                }
                a.lock().push((name.to_owned(), value.to_owned()));
                Ok(())
            }),
            Box::new(|| SettleParams::new(1.5, 10.0, 40.0)),
            Box::new(|| false),
        );
        host.set_profile_name(Some("Rig A".into()));
        (host, applied)
    }

    fn change(name: &str, value: &str) -> CoachSettingChange {
        CoachSettingChange {
            name: name.into(),
            value: value.into(),
            current_value: None,
        }
    }

    #[test]
    fn imaging_scale_from_the_profile() {
        // 206264.8″ per radian; µm and mm
        assert!((imaging_scale(3.76, 800.0).unwrap() - 0.969_444_6).abs() < 1e-7);
        assert_eq!(imaging_scale(3.76, 0.0), None);
        assert_eq!(imaging_scale(f64::NAN, 800.0), None);
    }

    #[test]
    fn apply_refuses_unknown_settings_without_applying_anything() {
        let dir = tempfile::tempdir().unwrap();
        let (host, applied) = create(dir.path());
        let e = host
            .apply_settings(&[change("RaAggression", "0.6"), change("NoSuchSetting", "1")])
            .unwrap_err();
        assert!(e.contains("NoSuchSetting"));
        assert!(applied.lock().is_empty());

        host.apply_settings(&[change("RaAggression", "0.6"), change("RaMinMove", "0.25")])
            .unwrap();
        assert_eq!(
            *applied.lock(),
            [
                ("RaAggression".to_owned(), "0.6".to_owned()),
                ("RaMinMove".to_owned(), "0.25".to_owned())
            ]
        );
    }

    #[test]
    fn apply_reports_the_setting_that_failed() {
        let dir = tempfile::tempdir().unwrap();
        let (host, _) = create(dir.path());
        assert_eq!(
            host.apply_settings(&[change("Gain", "bad")]).unwrap_err(),
            "Gain: invalid"
        );
    }

    #[test]
    fn current_values_come_from_the_plugin_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (host, _) = create(dir.path());
        assert_eq!(host.setting_value("DecGuideMode").as_deref(), Some("Auto"));
        assert_eq!(host.setting_value("NoSuchSetting"), None);
    }

    fn report(id: &str, t: Timestamp, profile: &str, grade: &str) -> CoachReport {
        CoachReport {
            id: id.into(),
            timestamp: t,
            profile_name: Some(profile.into()),
            grade: grade.into(),
            ..CoachReport::default()
        }
    }

    #[test]
    fn history_only_shows_reports_of_the_active_profile() {
        let dir = tempfile::tempdir().unwrap();
        let (host, _) = create(dir.path());
        let t0: Timestamp = "2026-09-23T21:00:00Z".parse().unwrap();
        let h = jiff::SignedDuration::from_hours(1);
        host.save_report(&report("a", t0, "Rig A", "fair"));
        host.save_report(&report("b", t0 + h, "Rig B", "fair"));
        host.save_report(&report("c", t0 + h + h, "Rig A", "fair"));

        let ids = |host: &GuidingCoachHost| {
            host.load_reports(10)
                .into_iter()
                .map(|r| r.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&host), ["c", "a"]);
        host.set_profile_name(Some("Rig B".into()));
        assert_eq!(ids(&host), ["b"]);
    }

    #[test]
    fn saving_a_report_again_replaces_it() {
        let dir = tempfile::tempdir().unwrap();
        let (host, _) = create(dir.path());
        let t0: Timestamp = "2026-09-23T21:00:00Z".parse().unwrap();
        host.save_report(&report("a", t0, "Rig A", "fair"));
        host.save_report(&report("a", t0, "Rig A", "good"));
        let all = host.load_reports(10);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].grade, "good");
    }
}
