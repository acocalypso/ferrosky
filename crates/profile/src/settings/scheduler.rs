// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Night scheduler preferences (S1): rule weights, the over-shoot allowance, wait limits,
//! modelled overheads for the preview and defaults for new projects.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::validate::{Violation, check_range};

/// Weights of the scoring rules, 0 to 100 each; the planner normalises them by their sum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SchedulerWeights {
    /// Project priority.
    #[schema(minimum = 0, maximum = 100)]
    pub priority: u32,
    /// Percent complete.
    #[schema(minimum = 0, maximum = 100)]
    pub percent_complete: u32,
    /// Setting soonest.
    #[schema(minimum = 0, maximum = 100)]
    pub setting_soonest: u32,
    /// Meridian-window preference.
    #[schema(minimum = 0, maximum = 100)]
    pub meridian_window: u32,
    /// Switch stickiness.
    #[schema(minimum = 0, maximum = 100)]
    pub stickiness: u32,
    /// Moon tolerance.
    #[schema(minimum = 0, maximum = 100)]
    pub moon_tolerance: u32,
}

impl Default for SchedulerWeights {
    fn default() -> Self {
        Self {
            priority: 50,
            percent_complete: 50,
            setting_soonest: 50,
            meridian_window: 75,
            stickiness: 67,
            moon_tolerance: 0,
        }
    }
}

/// Modelled time costs of the preview, in seconds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SchedulerOverheads {
    /// Slew, centre and settle on a target change.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub target_change_s: f64,
    /// One filter change.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub filter_change_s: f64,
    /// One autofocus run.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub autofocus_s: f64,
    /// One meridian flip.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub flip_s: f64,
    /// One dither and settle.
    #[schema(minimum = 0.0, maximum = 3600.0)]
    pub dither_s: f64,
}

impl Default for SchedulerOverheads {
    fn default() -> Self {
        Self {
            target_change_s: 180.0,
            filter_change_s: 10.0,
            autofocus_s: 180.0,
            flip_s: 300.0,
            dither_s: 10.0,
        }
    }
}

/// Planner preferences of the profile (`/scheduler`). Projects themselves are instance-wide
/// data in the scheduler store; the site, horizon and filters come from this profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct SchedulerSettings {
    /// Global rule weights; a project may override them.
    pub weights: SchedulerWeights,
    /// Over-shoot allowance without grading in percent of the wanted frames, 100 to 300.
    #[schema(minimum = 100, maximum = 300)]
    pub exposure_throttle_percent: u32,
    /// Longest single wait in seconds, 60 to 86400.
    #[schema(minimum = 60, maximum = 86400)]
    pub idle_wait_max_s: u32,
    /// Park the mount for waits longer than ten minutes and unpark afterwards.
    pub park_on_wait: bool,
    /// Modelled overheads of the preview.
    pub overheads: SchedulerOverheads,
    /// Finished visit children kept in the sequence tree, 10 to 1000.
    #[schema(minimum = 10, maximum = 1000)]
    pub retain_children: u32,
    /// Template for new projects: a project document the scheduler service validates (the
    /// profile crate does not know the project model).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_project: Option<Value>,
}

impl Default for SchedulerSettings {
    fn default() -> Self {
        Self {
            weights: SchedulerWeights::default(),
            exposure_throttle_percent: 125,
            idle_wait_max_s: 1800,
            park_on_wait: false,
            overheads: SchedulerOverheads::default(),
            retain_children: 50,
            default_project: None,
        }
    }
}

impl SchedulerSettings {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        let wp = format!("{p}/weights");
        for (field, value) in [
            ("priority", self.weights.priority),
            ("percentComplete", self.weights.percent_complete),
            ("settingSoonest", self.weights.setting_soonest),
            ("meridianWindow", self.weights.meridian_window),
            ("stickiness", self.weights.stickiness),
            ("moonTolerance", self.weights.moon_tolerance),
        ] {
            check_range(out, &wp, field, f64::from(value), 0.0, 100.0);
        }
        check_range(
            out,
            p,
            "exposureThrottlePercent",
            f64::from(self.exposure_throttle_percent),
            100.0,
            300.0,
        );
        check_range(
            out,
            p,
            "idleWaitMaxS",
            f64::from(self.idle_wait_max_s),
            60.0,
            86_400.0,
        );
        check_range(
            out,
            p,
            "retainChildren",
            f64::from(self.retain_children),
            10.0,
            1000.0,
        );
        let op = format!("{p}/overheads");
        for (field, value) in [
            ("targetChangeS", self.overheads.target_change_s),
            ("filterChangeS", self.overheads.filter_change_s),
            ("autofocusS", self.overheads.autofocus_s),
            ("flipS", self.overheads.flip_s),
            ("ditherS", self.overheads.dither_s),
        ] {
            check_range(out, &op, field, value, 0.0, 3600.0);
        }
        if let Some(project) = &self.default_project
            && !project.is_object()
        {
            crate::validate::push(
                out,
                &format!("{p}/defaultProject"),
                "must be an object".into(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let mut out = Vec::new();
        SchedulerSettings::default().validate("/scheduler", &mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn ranges_report_pointers() {
        let mut settings = SchedulerSettings::default();
        settings.weights.stickiness = 101;
        settings.exposure_throttle_percent = 99;
        settings.idle_wait_max_s = 30;
        settings.retain_children = 5;
        settings.overheads.flip_s = -1.0;
        settings.default_project = Some(Value::from(3));
        let mut out = Vec::new();
        settings.validate("/scheduler", &mut out);
        let pointers: Vec<&str> = out.iter().map(|v| v.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/scheduler/weights/stickiness",
                "/scheduler/exposureThrottlePercent",
                "/scheduler/idleWaitMaxS",
                "/scheduler/retainChildren",
                "/scheduler/overheads/flipS",
                "/scheduler/defaultProject",
            ]
        );
    }

    #[test]
    fn an_old_document_loads_with_defaults() {
        let old: SchedulerSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old, SchedulerSettings::default());
        let one: SchedulerSettings =
            serde_json::from_str(r#"{"weights": {"stickiness": 10}}"#).unwrap();
        assert_eq!(one.weights.stickiness, 10);
        assert_eq!(one.weights.priority, 50);
    }
}
