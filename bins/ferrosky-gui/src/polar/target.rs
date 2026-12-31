// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The target of the adjustment: the pole in the middle, the tolerance as a ring around it, and
//! the measurements that come closer while somebody turns the knobs. The web interface draws the
//! same (`web/src/screens/polar/Target.svelte`).

use super::tppa_view::{altitude_move, azimuth_move};
use crate::theme::Tokens;
use crate::ui_preferences::Language;
use eframe::egui::{self, Align2, FontId, Pos2, Sense, Stroke, Vec2};
use ferrosky_proto::Uuid;
use ferrosky_proto::polar::{PolarMeasurementEvent, PolarSessionDto};

/// Rings in arcminutes. They sit at equal distances, so the last arcminute stays visible.
const RINGS: [f64; 4] = [1.0, 5.0, 15.0, 60.0];
/// Measurements that stay visible.
const KEPT: usize = 40;

/// The way of the axis in one session.
#[derive(Default)]
pub(super) struct Trail {
    session: Option<Uuid>,
    last: u64,
    points: Vec<Vec2>,
}

impl Trail {
    /// Add what a snapshot of the session reports.
    pub(super) fn extend(&mut self, session: &PolarSessionDto) {
        if let Some(measurement) = &session.measurement {
            self.add(measurement);
        }
    }

    /// Add a measurement once; a new session starts a new way.
    fn add(&mut self, measurement: &PolarMeasurementEvent) {
        if self.session != Some(measurement.session_id) {
            *self = Self {
                session: Some(measurement.session_id),
                ..Self::default()
            };
        } else if measurement.sample_index <= self.last {
            return;
        }
        if let Some(point) = place(measurement) {
            self.last = measurement.sample_index;
            if self.points.len() == KEPT {
                self.points.remove(0);
            }
            self.points.push(point);
        }
    }
}

/// Distance from the centre, 0 to 1, for an error in arcminutes.
fn radius(arcmin: f64) -> f32 {
    let mut from = 0.0;
    for (index, to) in RINGS.into_iter().enumerate() {
        if arcmin <= to {
            return ((index as f64 + (arcmin - from) / (to - from)) / RINGS.len() as f64) as f32;
        }
        from = to;
    }
    1.0
}

/// Where a measurement sits, with the pole at the origin and the outer ring at 1. Following the
/// arrows of the table leads to the centre.
fn place(measurement: &PolarMeasurementEvent) -> Option<Vec2> {
    let azimuth = measurement.azimuth_error_arcmin?;
    let altitude = measurement.altitude_error_arcmin?;
    let way = |step: Option<(super::tppa_view::Move, &str)>| {
        step.map_or(Vec2::ZERO, |(step, _)| step.arrow())
    };
    let offset = way(azimuth_move(azimuth, measurement.northern)) * azimuth.abs() as f32
        + way(altitude_move(altitude, measurement.northern)) * altitude.abs() as f32;
    let length = azimuth.hypot(altitude);
    Some(if length > 0.0 {
        -offset * (radius(length) / length as f32)
    } else {
        Vec2::ZERO
    })
}

/// An error as people read it at the mount: 26″, 2′ 20″, 1′ or 1° 12′.
pub(super) fn angle(l: Language, arcmin: f64) -> String {
    if !arcmin.is_finite() {
        return "?".into();
    }
    let parts = |small: f64, unit: char, part: char| {
        let (whole, rest) = ((small / 60.0).floor(), small % 60.0);
        let whole = format!("{}{unit}", l.decimal(whole, 0));
        if rest > 0.0 {
            format!("{whole} {}{part}", l.decimal(rest, 0))
        } else {
            whole
        }
    };
    let seconds = (arcmin.abs() * 60.0).round();
    if seconds < 60.0 {
        format!("{}\u{2033}", l.decimal(seconds, 0))
    } else if seconds < 3600.0 {
        parts(seconds, '\u{2032}', '\u{2033}')
    } else {
        parts((seconds / 60.0).round(), '\u{b0}', '\u{2032}')
    }
}

/// Paint the target as a square of `side` points and return its response.
pub(super) fn paint(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    side: f32,
    measurement: &PolarMeasurementEvent,
    trail: &Trail,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(side), Sense::hover());
    let painter = ui.painter_at(rect);
    let outer = side / 2.0 - tokens.space.inline;
    let centre = rect.center();
    let at = |point: Vec2| -> Pos2 { centre + point * outer };
    let line = Stroke::new(tokens.shape.line, tokens.color.line);
    for ring in RINGS {
        painter.circle_stroke(centre, radius(ring) * outer, line);
    }
    painter.line_segment([at(egui::vec2(-1.0, 0.0)), at(egui::vec2(1.0, 0.0))], line);
    painter.line_segment([at(egui::vec2(0.0, -1.0)), at(egui::vec2(0.0, 1.0))], line);
    let tolerance = (radius(measurement.tolerance_arcmin) * outer).max(4.0);
    if measurement
        .total_error_arcmin
        .is_some_and(|total| total <= measurement.tolerance_arcmin)
    {
        painter.circle_filled(centre, tolerance, tokens.color.success.gamma_multiply(0.25));
    }
    painter.circle_stroke(
        centre,
        tolerance,
        Stroke::new(tokens.shape.focus, tokens.color.success),
    );
    for (ring, name) in RINGS
        .into_iter()
        .zip(["1\u{2032}", "5\u{2032}", "15\u{2032}", "1\u{b0}"])
    {
        painter.text(
            at(Vec2::splat(radius(ring) * std::f32::consts::FRAC_1_SQRT_2)),
            Align2::LEFT_TOP,
            name,
            FontId::proportional(tokens.text.caption),
            tokens.color.ink_muted,
        );
    }
    let kept = trail.points.len();
    if trail.session == Some(measurement.session_id) {
        for (index, point) in trail.points.iter().enumerate() {
            let strength = 0.25 + 0.6 * (index + 1) as f32 / kept as f32;
            painter.circle_filled(
                at(*point),
                tokens.space.inline * 0.35,
                tokens.color.accent.gamma_multiply(strength),
            );
        }
    }
    if let Some(point) = place(measurement) {
        painter.circle(
            at(point),
            tokens.space.inline * 0.8,
            tokens.color.accent,
            Stroke::new(tokens.shape.line, tokens.color.ground),
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rings_have_equal_distances_and_far_errors_stay_at_the_edge() {
        for (arcmin, expected) in [
            (0.0, 0.0),
            (1.0, 0.25),
            (3.0, 0.375),
            (5.0, 0.5),
            (15.0, 0.75),
            (60.0, 1.0),
            (300.0, 1.0),
        ] {
            assert!((radius(arcmin) - expected).abs() < 1e-6, "{arcmin}");
        }
    }

    #[test]
    fn angles_use_the_unit_that_fits() {
        let l = Language::English;
        assert_eq!(angle(l, 0.43), "26\u{2033}");
        assert_eq!(angle(l, -2.333), "2\u{2032} 20\u{2033}");
        assert_eq!(angle(l, 1.0), "1\u{2032}");
        assert_eq!(angle(l, 59.999), "1\u{b0}");
        assert_eq!(angle(l, 72.0), "1\u{b0} 12\u{2032}");
    }
}
