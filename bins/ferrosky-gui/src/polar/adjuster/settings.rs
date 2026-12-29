// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The settings of the adjuster that a user may need; the rest stays as the daemon sent it.

use super::{Language, axis_name};
use crate::i18n::tr;
use crate::theme::components::{
    Button, Check, Dialog, DialogSize, Field, FieldWidth, dialog_actions,
};
use eframe::egui;
use ferrosky_proto::polar_adjuster::{
    PolarAdjusterAxis, PolarAdjusterAxisSettings, PolarAdjusterDto, PolarAdjusterKind,
    PolarAdjusterSettings,
};

/// Settings being edited.
pub(super) struct Draft {
    original: PolarAdjusterSettings,
    edited: PolarAdjusterSettings,
    /// The question about a large move cap is open.
    asking: bool,
}

fn number(label: &str) -> Field<'_> {
    Field::new(label).width(FieldWidth::Narrow)
}

/// Edit a whole number in a field of decimals.
fn whole(
    ui: &mut egui::Ui,
    label: &str,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    unit: Option<&str>,
) {
    let mut decimal = f64::from(*value);
    let limits = f64::from(*range.start())..=f64::from(*range.end());
    if number(label)
        .number(ui, &mut decimal, limits, unit)
        .changed()
    {
        // The field keeps the range of the whole numbers.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rounded = decimal.round() as u32;
        *value = rounded;
    }
}

impl Draft {
    pub(super) fn new(settings: &PolarAdjusterSettings) -> Self {
        Self {
            original: *settings,
            edited: *settings,
            asking: false,
        }
    }

    pub(super) fn changed(&self) -> bool {
        self.original != self.edited
    }

    /// The settings to save and whether a large move cap was confirmed.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        dto: &PolarAdjusterDto,
        idle: bool,
        l: Language,
    ) -> Option<(PolarAdjusterSettings, bool)> {
        self.axes(ui, dto, l);
        ui.horizontal_wrapped(|ui| {
            number(l.t("polar-adjuster-settle")).number(
                ui,
                &mut self.edited.settle_s,
                0.0..=60.0,
                Some("s"),
            );
            self.limits(ui, dto, l);
        });
        if dto.kind == PolarAdjusterKind::MlastroRpa {
            ui.add(Check::new(
                &mut self.edited.mlastro.auto_reverse,
                l.t("polar-adjuster-auto-reverse"),
            ));
        }
        if !self.changed() {
            return None;
        }
        let mut save = None;
        ui.horizontal_wrapped(|ui| {
            let button = Button::primary(l.t("polar-adjuster-save"));
            if ui.add_enabled(idle, button).clicked() {
                if self.large_cap(dto) {
                    self.asking = true;
                } else {
                    save = Some((self.edited, false));
                }
            }
            if ui
                .add(Button::secondary(l.t("polar-adjuster-discard")))
                .clicked()
            {
                self.edited = self.original;
            }
        });
        if !idle {
            ui.label(l.t("polar-adjuster-blocked"));
        }
        if self.asking && self.confirmed(ui.ctx(), l) {
            save = Some((self.edited, true));
        }
        save
    }

    fn axes(&mut self, ui: &mut egui::Ui, dto: &PolarAdjusterDto, l: Language) {
        let speeds = dto
            .capabilities
            .as_ref()
            .map_or(1..=100, |can| can.speed_min..=can.speed_max);
        let mlastro = dto.kind == PolarAdjusterKind::MlastroRpa;
        let aapa = dto.kind == PolarAdjusterKind::Aapa;
        for axis in [PolarAdjusterAxis::Azimuth, PolarAdjusterAxis::Altitude] {
            let altitude = axis == PolarAdjusterAxis::Altitude;
            let backlash = !mlastro
                && (!altitude
                    || dto
                        .capabilities
                        .as_ref()
                        .is_some_and(|can| can.altitude_backlash));
            let values: &mut PolarAdjusterAxisSettings = if altitude {
                &mut self.edited.altitude
            } else {
                &mut self.edited.azimuth
            };
            ui.push_id(axis_name(axis, l), |ui| {
                ui.strong(axis_name(axis, l));
                ui.horizontal_wrapped(|ui| {
                    // One speed for both axes on MLAstro.
                    if !(mlastro && altitude) {
                        whole(
                            ui,
                            l.t("polar-adjuster-speed"),
                            &mut values.speed,
                            speeds.clone(),
                            None,
                        );
                    }
                    if !mlastro && !aapa {
                        number(l.t("polar-adjuster-steps")).number(
                            ui,
                            &mut values.steps_per_unit,
                            1.0..=100_000.0,
                            None,
                        );
                    }
                    if backlash {
                        number(l.t("polar-adjuster-backlash")).number(
                            ui,
                            &mut values.backlash,
                            0.0..=90.0,
                            Some("′"),
                        );
                    }
                });
                ui.add(Check::new(
                    &mut values.reversed,
                    l.t("polar-adjuster-reversed"),
                ));
                if aapa {
                    let gear = if altitude {
                        &mut self.edited.aapa.altitude.gear
                    } else {
                        &mut self.edited.aapa.azimuth.gear
                    };
                    ui.horizontal_wrapped(|ui| {
                        number(l.t("polar-adjuster-gear")).number(
                            ui,
                            &mut gear.ratio,
                            0.01..=100_000.0,
                            Some(": 1"),
                        );
                        whole(
                            ui,
                            l.t("polar-adjuster-motor-steps"),
                            &mut gear.motor_steps,
                            1..=100_000,
                            None,
                        );
                    });
                }
            });
        }
    }

    /// The largest correction, and the part of the error that is corrected at once.
    fn limits(&mut self, ui: &mut egui::Ui, dto: &PolarAdjusterDto, l: Language) {
        let cap = match dto.kind {
            PolarAdjusterKind::Oapa => Some((&mut self.edited.oapa.move_cap_arcmin, 1.0..=300.0)),
            PolarAdjusterKind::Aapa => {
                Some((&mut self.edited.aapa.max_correction_arcmin, 0.1..=120.0))
            }
            PolarAdjusterKind::MlastroRpa => {
                Some((&mut self.edited.mlastro.max_step_arcmin, 1.0..=600.0))
            }
            _ => None,
        };
        if let Some((cap, range)) = cap {
            number(l.t("polar-adjuster-cap")).number(ui, cap, range, Some("′"));
        }
        if dto.kind == PolarAdjusterKind::MlastroRpa {
            let mut percent = self.edited.mlastro.fraction * 100.0;
            if number(l.t("polar-adjuster-fraction"))
                .number(ui, &mut percent, 5.0..=100.0, Some("%"))
                .changed()
            {
                self.edited.mlastro.fraction = percent / 100.0;
            }
        }
    }

    fn large_cap(&self, dto: &PolarAdjusterDto) -> bool {
        let cap = self.edited.oapa.move_cap_arcmin;
        dto.kind == PolarAdjusterKind::Oapa
            && cap > dto.move_cap_confirm_above_arcmin
            && cap > self.original.oapa.move_cap_arcmin
    }

    fn confirmed(&mut self, ctx: &egui::Context, l: Language) -> bool {
        let mut commit = false;
        let dialog = Dialog::new(
            "polar-adjuster-cap",
            DialogSize::Small,
            l.t("polar-adjuster-cap-title"),
        )
        .show(ctx, |ui, first| {
            ui.label(tr!(
                l,
                "polar-adjuster-cap-question",
                arcmin = l.decimal(self.edited.oapa.move_cap_arcmin, 0)
            ));
            let buttons = dialog_actions(
                ui,
                Button::primary(l.t("polar-adjuster-cap-confirm")),
                Button::secondary(l.t("polar-knobs-cancel")),
                first,
            );
            commit = buttons.commit.clicked();
            buttons.safe.clicked()
        });
        if commit || dialog.inner || dialog.close_requested {
            self.asking = false;
        }
        commit
    }
}
