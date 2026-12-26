// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Turns of the mount's adjustment knobs: words for the turns that are left, and learning once
//! what one turn of a knob does. The daemon calculates the turns from the profile.

use super::Language;
use crate::i18n::tr;
use crate::theme::components::{Button, Field, FieldWidth};
use eframe::egui;
use ferrosky_proto::polar::PolarMeasurementEvent;
use serde_json::{Value, json};

/// Less movement than this, in arcminutes, is not told from the scatter of the measurements.
const LEAST_ARCMIN: f64 = 2.0;

/// Turns shorter than this need no hand on the knob.
const NONE: f64 = 0.02;

/// "1.25 turns clockwise", or nothing when the knob is unknown or right.
pub(super) fn turns_left(turns: Option<f64>, l: Language) -> Option<String> {
    let turns = turns.filter(|turns| turns.is_finite() && turns.abs() >= NONE)?;
    let amount = l.decimal(turns.abs(), 2);
    Some(if turns > 0.0 {
        tr!(l, "polar-knobs-clockwise", turns = amount)
    } else {
        tr!(l, "polar-knobs-counterclockwise", turns = amount)
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Axis {
    #[default]
    Azimuth,
    Altitude,
}

impl Axis {
    fn error(self, measurement: &PolarMeasurementEvent) -> Option<f64> {
        match self {
            Self::Azimuth => measurement.azimuth_error_arcmin,
            Self::Altitude => measurement.altitude_error_arcmin,
        }
    }

    fn name(self, l: Language) -> &'static str {
        match self {
            Self::Azimuth => l.t("polar-knobs-azimuth"),
            Self::Altitude => l.t("polar-knobs-altitude"),
        }
    }

    /// Arcminutes per turn and the settings patch after `turns` clockwise turns changed the
    /// error; `None` when the axis hardly moved.
    fn learn(self, before: f64, after: f64, turns: f64, northern: bool) -> Option<(f64, Value)> {
        let moved = after - before;
        if !moved.is_finite() || moved.abs() < LEAST_ARCMIN || turns <= 0.0 {
            return None;
        }
        let per_turn = (moved.abs() / turns * 100.0).round() / 100.0;
        // A positive azimuth error asks for a move left, so a move left makes it smaller. A
        // positive altitude error asks for a move down in the north and up in the south.
        let telescope = match self {
            Self::Azimuth => json!({
                "azimuthKnobArcminPerTurn": per_turn,
                "azimuthKnobClockwise": if moved < 0.0 { "left" } else { "right" },
            }),
            Self::Altitude => json!({
                "altitudeKnobArcminPerTurn": per_turn,
                "altitudeKnobClockwise": if (moved < 0.0) == northern { "down" } else { "up" },
            }),
        };
        Some((per_turn, json!({ "telescope": telescope })))
    }
}

#[derive(Default)]
enum Step {
    #[default]
    Idle,
    /// The user turns the knob; the error before that.
    Turning(f64),
    /// The knob was turned at this sample; the next one may still be blurred.
    Measuring {
        before: f64,
        turned_at: u64,
    },
    Saving(Axis, f64),
    Learned(Axis, f64),
    TooLittle,
    Failed(String),
}

/// The section below the adjustment view.
pub(super) struct Knobs {
    axis: Axis,
    turns: f64,
    step: Step,
}

impl Default for Knobs {
    fn default() -> Self {
        Self {
            axis: Axis::default(),
            turns: 1.0,
            step: Step::default(),
        }
    }
}

impl Knobs {
    /// The profile was saved, or not.
    pub(super) fn saved(&mut self, result: Result<(), String>) {
        if let Step::Saving(axis, per_turn) = self.step {
            self.step = match result {
                Ok(()) => Step::Learned(axis, per_turn),
                Err(error) => Step::Failed(error),
            };
        }
    }

    /// Follow the measurements; returns the settings patch once a knob is learned.
    fn follow(&mut self, measurement: &PolarMeasurementEvent) -> Option<Value> {
        let Step::Measuring { before, turned_at } = self.step else {
            return None;
        };
        let after = self.axis.error(measurement)?;
        if measurement.sample_index < turned_at + 2 {
            return None;
        }
        let learned = self
            .axis
            .learn(before, after, self.turns, measurement.northern);
        let (step, patch) = match learned {
            Some((per_turn, patch)) => (Step::Saving(self.axis, per_turn), Some(patch)),
            None => (Step::TooLittle, None),
        };
        self.step = step;
        patch
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        measurement: Option<&PolarMeasurementEvent>,
        may_control: bool,
        l: Language,
    ) -> Option<Value> {
        let patch = measurement.and_then(|measurement| self.follow(measurement));
        egui::CollapsingHeader::new(l.t("polar-knobs-title"))
            .id_salt("polar-knobs")
            .show(ui, |ui| {
                ui.label(l.t("polar-knobs-intro"));
                match self.step {
                    Step::Turning(before) => {
                        ui.strong(tr!(
                            l,
                            "polar-knobs-turn-now",
                            knob = self.axis.name(l),
                            turns = l.decimal(self.turns, 2)
                        ));
                        ui.horizontal_wrapped(|ui| {
                            let done = Button::primary(l.t("polar-knobs-done"));
                            let ready = measurement.map(|m| m.sample_index);
                            if ui.add_enabled(ready.is_some(), done).clicked()
                                && let Some(turned_at) = ready
                            {
                                self.step = Step::Measuring { before, turned_at };
                            }
                            self.cancel(ui, l);
                        });
                    }
                    Step::Measuring { .. } => {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(l.t("polar-knobs-measuring"));
                            self.cancel(ui, l);
                        });
                    }
                    _ => self.choose(ui, measurement, may_control, l),
                }
            });
        patch
    }

    fn cancel(&mut self, ui: &mut egui::Ui, l: Language) {
        if ui
            .add(Button::secondary(l.t("polar-knobs-cancel")))
            .clicked()
        {
            self.step = Step::Idle;
        }
    }

    fn choose(
        &mut self,
        ui: &mut egui::Ui,
        measurement: Option<&PolarMeasurementEvent>,
        may_control: bool,
        l: Language,
    ) {
        ui.horizontal_wrapped(|ui| {
            for axis in [Axis::Azimuth, Axis::Altitude] {
                ui.radio_value(&mut self.axis, axis, axis.name(l));
            }
        });
        Field::new(l.t("polar-knobs-turns"))
            .width(FieldWidth::Narrow)
            .number(ui, &mut self.turns, 0.1..=20.0, None);
        let error = measurement.and_then(|measurement| self.axis.error(measurement));
        let saving = matches!(self.step, Step::Saving(..));
        let begin = Button::secondary(l.t("polar-knobs-begin")).loading(saving);
        let clicked = ui
            .add_enabled(may_control && error.is_some() && !saving, begin)
            .clicked();
        if error.is_none() {
            ui.label(l.t("polar-knobs-need-measurement"));
        }
        match &self.step {
            Step::Learned(axis, per_turn) => {
                ui.label(tr!(
                    l,
                    "polar-knobs-learned",
                    knob = axis.name(l),
                    arcmin = l.decimal(*per_turn, 1)
                ));
            }
            Step::TooLittle => {
                ui.label(l.t("polar-knobs-too-little"));
            }
            Step::Failed(error) => {
                crate::theme::components::status_text(
                    ui,
                    crate::theme::components::Severity::Danger,
                    error,
                );
            }
            _ => {}
        }
        if clicked && let Some(error) = error {
            self.step = Step::Turning(error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_is_learned_from_the_error_before_and_after_it() {
        let learned = |axis: Axis, before, after, turns, northern| {
            axis.learn(before, after, turns, northern)
                .map(|(_, patch)| patch["telescope"].clone())
        };
        let azimuth = |per_turn: f64, way: &str| {
            Some(json!({"azimuthKnobArcminPerTurn": per_turn, "azimuthKnobClockwise": way}))
        };
        let altitude = |per_turn: f64, way: &str| {
            Some(json!({"altitudeKnobArcminPerTurn": per_turn, "altitudeKnobClockwise": way}))
        };
        assert_eq!(
            learned(Axis::Azimuth, 40.0, 10.0, 1.0, true),
            azimuth(30.0, "left")
        );
        assert_eq!(
            learned(Axis::Azimuth, 40.0, 100.0, 2.0, false),
            azimuth(30.0, "right")
        );
        assert_eq!(
            learned(Axis::Altitude, 5.0, -15.0, 1.0, true),
            altitude(20.0, "down")
        );
        assert_eq!(
            learned(Axis::Altitude, 5.0, -15.0, 1.0, false),
            altitude(20.0, "up")
        );
        assert_eq!(learned(Axis::Azimuth, 5.0, 6.0, 1.0, true), None);
        assert_eq!(learned(Axis::Azimuth, 5.0, f64::NAN, 1.0, true), None);
    }

    #[test]
    fn turns_are_named_with_their_direction() {
        let german = |turns| turns_left(Some(turns), Language::German);
        assert_eq!(
            german(1.25).as_deref(),
            Some("1,25 Umdrehungen rechtsherum")
        );
        assert_eq!(german(-0.5).as_deref(), Some("0,50 Umdrehungen linksherum"));
        assert_eq!(german(0.01), None);
        assert_eq!(turns_left(None, Language::German), None);
    }
}
