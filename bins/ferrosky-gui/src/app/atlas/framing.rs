// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Camera and mosaic planning for the current atlas pointing.
use super::{
    App, Button, Duration, Frame, Instant, Language, Point, Reply, Update, Uuid, egui, j2000,
};
use crate::i18n::tr;
use crate::theme::components::{Check, Field as Input, FieldWidth};
use ferrosky_proto::framing::{Field, Mosaic, MosaicRequest, Train};

pub(super) struct Planner {
    pub open: bool,
    pub name: String,
    pub rotation: f64,
    pub result: Option<Mosaic>,
    pub request: Option<Uuid>,
    pub saved: bool,
    /// The picture the framing came from.
    pub file: super::file::Taker,
    /// When the plan last changed. The mosaic follows after a short pause.
    changed: Option<Instant>,
    columns: u32,
    rows: u32,
    percent: u32,
    manual: bool,
    train: Train,
}
impl Default for Planner {
    fn default() -> Self {
        Self {
            open: false,
            name: "Atlas".into(),
            rotation: 0.,
            result: None,
            request: None,
            saved: false,
            file: super::file::Taker::default(),
            changed: None,
            columns: 1,
            rows: 1,
            percent: 15,
            manual: false,
            train: Train {
                width_px: 3000,
                height_px: 2000,
                pixel_um: 3.76,
                focal_mm: 500.,
            },
        }
    }
}
impl Planner {
    pub fn clear(&mut self) {
        self.result = None;
        self.request = None;
        self.saved = false;
        self.changed = Some(Instant::now());
    }
    /// The computed mosaic, when there is more than one field.
    pub fn mosaic(&self) -> Option<&Mosaic> {
        self.result
            .as_ref()
            .filter(|_| self.open && self.columns * self.rows > 1)
    }
    /// The field the plan works with: typed by hand, or that of the camera.
    pub fn field(&self, camera: Option<Field>) -> Option<Field> {
        self.result
            .as_ref()
            .map(|mosaic| mosaic.field)
            .or(camera.filter(|_| !self.manual))
    }
    /// The thin outline of the picture the framing came from.
    pub fn outline(&self, camera: Option<Field>) -> Option<Frame> {
        self.file.outline(self.field(camera)).filter(|_| self.open)
    }
    #[cfg(test)]
    pub(super) fn set_grid(&mut self, columns: u32, rows: u32) {
        self.columns = columns;
        self.rows = rows;
        self.clear();
    }
    pub fn frames(&self, point: Point, field: Option<Field>) -> Vec<Frame> {
        if !self.open {
            return vec![];
        }
        if let Some(result) = &self.result {
            return result
                .panels
                .iter()
                .map(|p| Frame {
                    center: j2000(p.ra_deg, p.dec_deg),
                    rotation: p.rotation_deg,
                    degrees: [result.field.width_deg, result.field.height_deg],
                })
                .collect();
        }
        field
            .filter(|_| !self.manual)
            .map(|f| Frame {
                center: point,
                degrees: [f.width_deg, f.height_deg],
                rotation: self.rotation,
            })
            .into_iter()
            .collect()
    }
    fn fields(&mut self, ui: &mut egui::Ui, lang: Language) {
        let mut changed = false;
        let mut turned = false;
        let mut count = |ui: &mut egui::Ui, id, value: &mut u32, top: u32, unit| {
            let mut number = f64::from(*value);
            let touched = Input::new(lang.t(id))
                .width(FieldWidth::Narrow)
                .number(
                    ui,
                    &mut number,
                    f64::from(top.min(1))..=f64::from(top),
                    unit,
                )
                .changed();
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the field keeps the number in range"
            )]
            if touched {
                *value = number.round() as u32;
                changed = true;
            }
        };
        // Two fields a row: they fit the narrow panel of a small window in every density.
        ui.horizontal(|ui| {
            count(ui, "atlas-columns", &mut self.columns, 16, None);
            count(ui, "atlas-rows", &mut self.rows, 16, None);
        });
        ui.horizontal(|ui| {
            turned = Input::new(lang.t("atlas-angle"))
                .width(FieldWidth::Narrow)
                .number(ui, &mut self.rotation, -360.0..=360.0, Some("°"))
                .changed();
            if self.columns * self.rows > 1 {
                let mut overlap = f64::from(self.percent);
                if Input::new(lang.t("atlas-overlap"))
                    .width(FieldWidth::Narrow)
                    .number(ui, &mut overlap, 0.0..=90.0, Some("%"))
                    .changed()
                {
                    #[allow(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "the field keeps the number in range"
                    )]
                    let percent = overlap.round().clamp(0.0, 90.0) as u32;
                    self.percent = percent;
                    changed = true;
                }
            }
        });
        changed |= turned;
        if ui
            .add(Check::new(&mut self.manual, lang.t("atlas-manual")))
            .changed()
        {
            changed = true;
        }
        if self.manual {
            let mut width = self.train.width_px;
            let mut height = self.train.height_px;
            ui.horizontal(|ui| {
                for (id, value) in [
                    ("atlas-sensor-width", &mut width),
                    ("atlas-sensor-height", &mut height),
                ] {
                    let mut number = f64::from(*value);
                    if Input::new(lang.t(id))
                        .width(FieldWidth::Narrow)
                        .number(ui, &mut number, 1.0..=100_000.0, None)
                        .changed()
                    {
                        #[allow(
                            clippy::cast_possible_truncation,
                            clippy::cast_sign_loss,
                            reason = "the field keeps the number in range"
                        )]
                        {
                            *value = number.round() as u32;
                        }
                        changed = true;
                    }
                }
            });
            ui.horizontal(|ui| {
                changed |= Input::new(lang.t("atlas-pixel"))
                    .width(FieldWidth::Narrow)
                    .number(ui, &mut self.train.pixel_um, 0.1..=100.0, Some("µm"))
                    .changed();
                changed |= Input::new(lang.t("atlas-focal"))
                    .width(FieldWidth::Narrow)
                    .number(ui, &mut self.train.focal_mm, 1.0..=50_000.0, Some("mm"))
                    .changed();
            });
            self.train.width_px = width;
            self.train.height_px = height;
        }
        if changed {
            self.clear();
        }
    }
}

/// How long the plan rests before the mosaic is computed again.
const REST: Duration = Duration::from_millis(400);

impl App {
    /// Camera field, rotation and mosaic for the middle of the map.
    pub(super) fn atlas_framing(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, lang: Language) {
        let panel = &mut self.atlas;
        let planner = &mut panel.plan;
        ui.strong(lang.t("atlas-frame"));
        let field = planner.field(panel.sky.field);
        match field {
            Some(field) => {
                ui.label(tr!(
                    lang,
                    "atlas-field",
                    width = lang.decimal(field.width_deg, 2),
                    height = lang.decimal(field.height_deg, 2),
                    scale = lang.decimal(field.scale_arcsec, 2)
                ));
            }
            None if !planner.manual => {
                ui.label(lang.t("atlas-no-camera"));
            }
            None => {}
        }
        self.atlas_file(ctx, ui, field, lang);
        let panel = &mut self.atlas;
        let planner = &mut panel.plan;
        planner.fields(ui, lang);
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            if planner.mosaic().is_some()
                && ui
                    .add_enabled(
                        !planner.saved && planner.request.is_none(),
                        Button::secondary(lang.t(if planner.saved {
                            "atlas-saved"
                        } else {
                            "atlas-save"
                        })),
                    )
                    .clicked()
            {
                save = true;
            }
            if ui
                .add(Button::quiet(lang.t("atlas-frame-remove")))
                .clicked()
            {
                planner.open = false;
                planner.file.forget();
                panel.drawer = super::Drawer::Closed;
            }
        });
        if save {
            self.mosaic_request(ctx, true);
        }
    }

    /// Compute the mosaic when the plan has come to rest. A single field needs no request, only
    /// a field typed by hand does.
    pub(super) fn atlas_mosaic(&mut self, ctx: &egui::Context) {
        let planner = &self.atlas.plan;
        let available = planner.manual || self.atlas.sky.field.is_some();
        let needed = planner.columns * planner.rows > 1 || planner.manual;
        if !planner.open || !available || !needed || planner.result.is_some() {
            return;
        }
        if planner.request.is_some() {
            return;
        }
        // An error stays until the plan changes.
        let Some(changed) = planner.changed else {
            return;
        };
        let rest = REST.saturating_sub(changed.elapsed());
        if rest.is_zero() {
            self.atlas.plan.changed = None;
            self.mosaic_request(ctx, false);
        } else {
            ctx.request_repaint_after(rest);
        }
    }

    fn mosaic_request(&mut self, ctx: &egui::Context, save: bool) {
        let Some(client) = self.client.clone() else {
            return;
        };
        let p = self.atlas.view.center;
        let planner = &mut self.atlas.plan;
        let id = Uuid::now_v7();
        planner.request = Some(id);
        let name = planner.name.trim();
        let request = MosaicRequest {
            name: if name.is_empty() { "Atlas" } else { name }.to_owned(),
            ra_deg: p.ra_deg,
            dec_deg: p.dec_deg,
            columns: planner.columns,
            rows: planner.rows,
            overlap: f64::from(planner.percent) / 100.,
            rotation_deg: planner.rotation,
            train: if save {
                planner.result.as_ref().map(|m| m.field.train)
            } else {
                planner.manual.then_some(planner.train)
            },
        };
        self.dispatch(ctx, async move {
            let result = if save {
                client.save_mosaic(&request).await
            } else {
                client.framing_mosaic(&request).await
            };
            Update::Atlas(Box::new(Reply::Plan(
                id,
                result.map_err(|e| crate::i18n::client_error_text(&e)),
                save,
            )))
        });
    }
}
