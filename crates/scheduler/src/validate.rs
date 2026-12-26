// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Range and consistency checks for [`Project`]; every failure carries a JSON pointer.

use std::collections::HashSet;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::model::{
    Constraints, ExposureGoal, ExposureOrder, GradingRules, MeridianMode, MoonAvoidance, Project,
    RuleWeights, SchedTarget, TwilightLimit,
};

/// Largest number of projects in one store.
pub const MAX_PROJECTS: usize = 256;

/// One failed check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Violation {
    /// JSON pointer of the offending value, relative to the project document.
    pub pointer: String,
    /// What is wrong.
    pub message: String,
}

struct Report(Vec<Violation>);

impl Report {
    fn add(&mut self, pointer: &str, message: impl Into<String>) {
        self.0.push(Violation {
            pointer: pointer.to_owned(),
            message: message.into(),
        });
    }

    fn range(&mut self, pointer: &str, value: f64, range: RangeInclusive<f64>) {
        if !range.contains(&value) {
            self.add(
                pointer,
                format!("must be between {} and {}", range.start(), range.end()),
            );
        }
    }

    fn int(&mut self, pointer: &str, value: u32, range: RangeInclusive<u32>) {
        if !range.contains(&value) {
            self.add(
                pointer,
                format!("must be between {} and {}", range.start(), range.end()),
            );
        }
    }

    fn count(&mut self, pointer: &str, len: usize, range: RangeInclusive<usize>) {
        if !range.contains(&len) {
            self.add(
                pointer,
                format!(
                    "must hold between {} and {} items",
                    range.start(),
                    range.end()
                ),
            );
        }
    }

    fn name(&mut self, pointer: &str, name: &str) {
        let chars = name.chars().count();
        if !(1..=200).contains(&chars) || name.trim().is_empty() {
            self.add(pointer, "must be 1 to 200 characters");
        }
    }
}

impl Project {
    /// Check every range and consistency rule; an empty list means the project is valid.
    #[must_use]
    pub fn validate(&self) -> Vec<Violation> {
        let mut report = Report(Vec::new());
        report.name("/name", &self.name);
        report.int("/minimumTimeMinutes", self.minimum_time_minutes, 1..=600);
        if self
            .notes
            .as_ref()
            .is_some_and(|notes| notes.len() > 20_000)
        {
            report.add("/notes", "must be at most 20000 bytes");
        }
        constraints(&mut report, &self.constraints);
        if let ExposureOrder::Cycle { frames_per_switch } = self.exposure_order {
            report.int(
                "/exposureOrder/cycle/framesPerSwitch",
                frames_per_switch,
                0..=100,
            );
        }
        grading(&mut report, &self.grading);
        if let Some(weights) = &self.weights {
            self::weights(&mut report, weights);
        }
        report.count("/targets", self.targets.len(), 1..=64);
        let mut target_ids = HashSet::new();
        let mut goal_ids = HashSet::new();
        for (index, target) in self.targets.iter().enumerate() {
            let base = format!("/targets/{index}");
            if !target_ids.insert(target.id) {
                report.add(&format!("{base}/id"), "duplicate target id");
            }
            sched_target(&mut report, &base, target, &mut goal_ids);
        }
        report.0
    }
}

fn constraints(report: &mut Report, c: &Constraints) {
    report.range(
        "/constraints/minAltitudeDeg",
        c.min_altitude_deg,
        0.0..=89.0,
    );
    if let Some(max) = c.max_altitude_deg
        && !(max > c.min_altitude_deg && max <= 90.0)
    {
        report.add(
            "/constraints/maxAltitudeDeg",
            "must be above minAltitudeDeg and at most 90",
        );
    }
    report.range(
        "/constraints/horizonOffsetDeg",
        c.horizon_offset_deg,
        -10.0..=30.0,
    );
    if let Some([start, end]) = c.hour_angle_h {
        for (index, value) in [start, end].into_iter().enumerate() {
            report.range(
                &format!("/constraints/hourAngleH/{index}"),
                value,
                -12.0..=12.0,
            );
        }
        if start.partial_cmp(&end) != Some(std::cmp::Ordering::Less) {
            report.add("/constraints/hourAngleH", "start must be before end");
        }
    }
    if let MeridianMode::Avoid { window_minutes } = c.meridian {
        report.int(
            "/constraints/meridian/avoid/windowMinutes",
            window_minutes,
            1..=360,
        );
    }
    if let (Some(start), Some(end)) = (c.start_date, c.end_date)
        && start > end
    {
        report.add("/constraints/endDate", "must not be before startDate");
    }
}

fn grading(report: &mut Report, g: &GradingRules) {
    if let Some(rms) = g.max_guide_rms_arcsec
        && !(rms > 0.0 && rms.is_finite())
    {
        report.add("/grading/maxGuideRmsArcsec", "must be positive");
    }
    if let Some(hfr) = g.auto_accept_hfr_px
        && !(hfr > 0.0 && hfr.is_finite())
    {
        report.add("/grading/autoAcceptHfrPx", "must be positive");
    }
    report.range("/grading/sigmaK", g.sigma_k, 1.0..=10.0);
    report.int("/grading/minSamples", g.min_samples, 3..=100);
    report.int(
        "/grading/populationSize",
        g.population_size,
        g.min_samples.max(3)..=500,
    );
    report.int("/grading/delayPercent", g.delay_percent, 0..=100);
}

fn weights(report: &mut Report, w: &RuleWeights) {
    for (name, value) in [
        ("priority", w.priority),
        ("percentComplete", w.percent_complete),
        ("settingSoonest", w.setting_soonest),
        ("meridianWindow", w.meridian_window),
        ("stickiness", w.stickiness),
        ("moonTolerance", w.moon_tolerance),
    ] {
        report.int(&format!("/weights/{name}"), value, 0..=100);
    }
}

fn sched_target(report: &mut Report, base: &str, t: &SchedTarget, goal_ids: &mut HashSet<Uuid>) {
    report.name(&format!("{base}/name"), &t.name);
    report.range(
        &format!("{base}/coordinates/raDeg"),
        t.coordinates.ra_deg,
        0.0..=360.0,
    );
    if t.coordinates.ra_deg >= 360.0 {
        report.add(&format!("{base}/coordinates/raDeg"), "must be below 360");
    }
    report.range(
        &format!("{base}/coordinates/decDeg"),
        t.coordinates.dec_deg,
        -90.0..=90.0,
    );
    if let Some(rotation) = t.rotation_deg
        && !(0.0..360.0).contains(&rotation)
    {
        report.add(
            &format!("{base}/rotationDeg"),
            "must be at least 0 and below 360",
        );
    }
    report.count(&format!("{base}/goals"), t.goals.len(), 1..=16);
    for (index, goal) in t.goals.iter().enumerate() {
        let path = format!("{base}/goals/{index}");
        if !goal_ids.insert(goal.id) {
            report.add(&format!("{path}/id"), "duplicate goal id");
        }
        exposure_goal(report, &path, goal);
    }
}

fn exposure_goal(report: &mut Report, base: &str, g: &ExposureGoal) {
    if !(g.exposure_s > 0.0 && g.exposure_s <= 3600.0) {
        report.add(
            &format!("{base}/exposureS"),
            "must be above 0 and at most 3600",
        );
    }
    if let Some(binning) = g.binning {
        report.int(&format!("{base}/binning"), binning, 1..=8);
    }
    report.int(&format!("{base}/wanted"), g.wanted, 1..=10_000);
    if g.filter.as_ref().is_some_and(|f| f.trim().is_empty()) {
        report.add(&format!("{base}/filter"), "must not be empty");
    }
    twilight(report, &format!("{base}/twilight"), g.twilight);
    moon(report, &format!("{base}/moon"), &g.moon);
}

fn twilight(report: &mut Report, base: &str, t: TwilightLimit) {
    report.int(&format!("{base}/offsetMinutes"), t.offset_minutes, 0..=120);
}

fn moon(report: &mut Report, base: &str, m: &MoonAvoidance) {
    report.range(
        &format!("{base}/separationDeg"),
        m.separation_deg,
        0.0..=180.0,
    );
    report.range(&format!("{base}/widthDays"), m.width_days, 0.5..=14.0);
    if let Some(relax) = &m.relax {
        report.range(&format!("{base}/relax/scale"), relax.scale, 0.0..=10.0);
        report.range(
            &format!("{base}/relax/minAltDeg"),
            relax.min_alt_deg,
            -15.0..=90.0,
        );
        report.range(
            &format!("{base}/relax/maxAltDeg"),
            relax.max_alt_deg,
            -15.0..=90.0,
        );
        if relax.min_alt_deg.partial_cmp(&relax.max_alt_deg) != Some(std::cmp::Ordering::Less) {
            report.add(
                &format!("{base}/relax/minAltDeg"),
                "must be below maxAltDeg",
            );
        }
    }
}
