// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment options and request validation.

use crate::theme::components::{Field, FieldWidth};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::polar::{PolarMethod, PolarStartPosition, PolarStartRequest};

/// Smallest turn from which the pole method finds the axis, in degrees.
const MIN_POLE_TURN: f64 = 20.0;

struct RotationRate {
    automatic: bool,
    degrees_per_second: f64,
}

pub(super) struct Options {
    method: PolarMethod,
    pub(super) manual_mode: bool,
    exposure: f64,
    rotation: f64,
    rate: RotationRate,
    tolerance: f64,
    auto_finish: bool,
    confirmations: u32,
    slew_to_start: bool,
    altitude: f64,
    azimuth: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            method: PolarMethod::ThreePoint,
            manual_mode: false,
            exposure: 2.0,
            rotation: 30.0,
            rate: RotationRate {
                automatic: true,
                degrees_per_second: 2.0,
            },
            tolerance: 1.0,
            auto_finish: false,
            confirmations: 3,
            slew_to_start: false,
            altitude: 45.0,
            azimuth: 0.0,
        }
    }
}

impl Options {
    pub(super) fn request(&self) -> Option<PolarStartRequest> {
        self.step_error().is_none().then(|| PolarStartRequest {
            method: Some(self.method),
            exposure_s: Some(self.exposure),
            manual_mode: self.manual_mode,
            start: self.slews().then_some(PolarStartPosition {
                altitude_deg: self.altitude,
                azimuth_deg: self.azimuth,
            }),
            ra_step_deg: Some(self.rotation),
            slew_rate_deg_s: (!self.manual_mode && !self.rate.automatic)
                .then_some(self.rate.degrees_per_second),
            tolerance_arcmin: Some(self.tolerance),
            auto_finish: Some(self.auto_finish),
            consecutive_below_tolerance: Some(self.confirmations),
            ..PolarStartRequest::default()
        })
    }

    /// Whether the mount goes to a start position. With the pole method the user points the
    /// camera at the pole, which only needs the axes near their home position.
    fn slews(&self) -> bool {
        self.slew_to_start && self.method == PolarMethod::ThreePoint
    }

    pub(super) fn requires_mount(&self) -> bool {
        !self.manual_mode || self.slews()
    }

    /// The message for a step that cannot work.
    fn step_error(&self) -> Option<&'static str> {
        match self.method {
            PolarMethod::ThreePoint if self.rotation == 0.0 => Some("polar-enter-nonzero-step"),
            PolarMethod::Pole if self.rotation.abs() < MIN_POLE_TURN => {
                Some("polar-enter-larger-turn")
            }
            _ => None,
        }
    }

    fn choose_method(&mut self, ui: &mut egui::Ui, l: Language) {
        ui.label(egui::RichText::new(l.t("polar-method-heading")).strong());
        for (method, rotation, name, hint) in [
            (
                PolarMethod::ThreePoint,
                30.0,
                "polar-method-three-point",
                "polar-method-three-point-hint",
            ),
            (
                PolarMethod::Pole,
                90.0,
                "polar-method-pole",
                "polar-method-pole-hint",
            ),
        ] {
            let choice = ui.radio_value(&mut self.method, method, l.t(name));
            if choice.changed() {
                self.rotation = rotation;
            }
            explain(ui, l.t(hint));
        }
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, l: Language) {
        self.choose_method(ui, l);
        if self.method == PolarMethod::ThreePoint {
            self.start_position(ui, l);
        }
        ui.checkbox(&mut self.manual_mode, l.t("polar-rotate-ra-by-hand"));
        ui.horizontal_wrapped(|ui| {
            narrow(l.t("guide-log-exposure")).number(
                ui,
                &mut self.exposure,
                0.001..=f64::MAX,
                Some(" s"),
            );
            narrow(l.t("polar-ra-step"))
                .error(self.step_error().map(|error| l.t(error)))
                .number(ui, &mut self.rotation, -90.0..=90.0, Some("°"));
            if !self.manual_mode && !self.rate.automatic {
                narrow(l.t("polar-ra-rotation-rate")).number(
                    ui,
                    &mut self.rate.degrees_per_second,
                    0.001..=f64::MAX,
                    Some("°/s"),
                );
            }
            narrow(l.t("polar-tolerance")).number(
                ui,
                &mut self.tolerance,
                0.01..=f64::MAX,
                Some(l.t("polar-arcmin-2")),
            );
        });
        if !self.manual_mode {
            ui.checkbox(
                &mut self.rate.automatic,
                l.t("polar-choose-supported-ra-rate-automatically"),
            );
        }
        self.finish_options(ui, l);
    }

    fn finish_options(&mut self, ui: &mut egui::Ui, l: Language) {
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(
                &mut self.auto_finish,
                l.t("polar-auto-finish-within-tolerance"),
            );
            if self.auto_finish {
                let label = ui.label(l.t("polar-confirming-samples"));
                ui.add(
                    crate::theme::components::number_drag(&mut self.confirmations)
                        .range(1..=u32::MAX),
                )
                .labelled_by(label.id);
            }
        });
    }

    fn start_position(&mut self, ui: &mut egui::Ui, l: Language) {
        ui.add_space(crate::theme::space(ui).stack);
        ui.label(egui::RichText::new(l.t("polar-start-position-heading")).strong());
        ui.radio_value(
            &mut self.slew_to_start,
            false,
            l.t("polar-start-current-position"),
        );
        explain(ui, l.t("polar-start-current-position-hint"));
        ui.radio_value(
            &mut self.slew_to_start,
            true,
            l.t("polar-slew-starting-position"),
        )
        .on_hover_text(l.t("polar-requires-mount-that-can-slew-in-altitude"));
        if self.slew_to_start {
            ui.horizontal_wrapped(|ui| {
                narrow(l.t("polar-starting-altitude")).number(
                    ui,
                    &mut self.altitude,
                    0.0..=90.0,
                    Some("°"),
                );
                narrow(l.t("polar-starting-azimuth")).number(
                    ui,
                    &mut self.azimuth,
                    0.0..=359.999,
                    Some("°"),
                );
            });
        }
    }
}

/// What a choice means, below its name.
fn explain(ui: &mut egui::Ui, text: &str) {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the width of a radio button in points"
    )]
    let left = (ui.spacing().icon_width + ui.spacing().icon_spacing) as i8;
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left,
            ..egui::Margin::ZERO
        })
        .show(ui, |ui| ui.label(text));
}

fn narrow(label: &str) -> Field<'_> {
    Field::new(label).width(FieldWidth::Narrow)
}

#[test]
fn mount_selects_supported_rate_unless_overridden() {
    let mut options = Options::default();
    assert_eq!(options.request().unwrap().slew_rate_deg_s, None);
    options.rate.automatic = false;
    options.rate.degrees_per_second = 1.5;
    assert_eq!(options.request().unwrap().slew_rate_deg_s, Some(1.5));
    options.manual_mode = true;
    assert_eq!(options.request().unwrap().slew_rate_deg_s, None);
}

#[test]
fn the_pole_method_turns_far_and_never_slews() {
    let mut options = Options {
        method: PolarMethod::Pole,
        rotation: -90.0,
        slew_to_start: true,
        manual_mode: true,
        ..Options::default()
    };
    assert!(!options.requires_mount());
    let request = options.request().unwrap();
    assert_eq!(request.method, Some(PolarMethod::Pole));
    assert_eq!(request.start, None);
    options.rotation = 19.0;
    assert_eq!(options.request(), None);
}
