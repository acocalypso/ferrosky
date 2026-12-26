// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Tilt inspector: crops of the corners, sides and centre with their star size, and the verdict
//! in words.

use crate::i18n::{client_error_text, tr};
use crate::network;
use crate::theme::{
    self,
    components::{Button, Severity, TitleLevel, status_text, title},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_client::Client;
use ferrosky_proto::{
    FieldPlaceDto as Place, FieldZoneDto, ImageSummary, ImageTiltDto, TiltDto, TiltLevelDto, Uuid,
};

/// Crops per side, and the gap between them as a part of a full mosaic (256 px crops, 4 px gaps).
const CELLS: f32 = 3.0;
const GAP: f32 = 4.0 / 776.0;
/// Below this width the words stand under the crops.
const SIDE_BY_SIDE: f32 = 620.0;
/// From here on the corners together are worth a sentence.
const CORNERS_PERCENT: f64 = 10.0;

/// Everything about one picture.
pub(crate) struct Inspection {
    summary: ImageSummary,
    tilt: ImageTiltDto,
    crops: egui::ColorImage,
}

pub(super) async fn load(client: &Client, id: Uuid) -> Result<Box<Inspection>, String> {
    let all = async {
        let (image, tilt, crops) = tokio::try_join!(
            client.image(id),
            client.image_tilt(id),
            client.image_aberration(id)
        )?;
        Ok(Box::new(Inspection {
            summary: image.summary,
            tilt,
            crops: network::decode_preview(crops).await?,
        }))
    };
    all.await
        .map_err(|error: ferrosky_client::ClientError| client_error_text(&error))
}

/// State of the view.
#[derive(Default)]
pub(super) struct Inspector {
    drawn: bool,
    pending: Option<Uuid>,
    result: Option<(Uuid, Result<Box<Inspection>, String>)>,
    texture: Option<(Uuid, egui::TextureHandle)>,
}

impl Inspector {
    /// The picture to ask for now.
    pub(super) fn due(&mut self, wanted: Option<Uuid>) -> Option<Uuid> {
        let drawn = std::mem::take(&mut self.drawn);
        let id = wanted.filter(|_| drawn && self.pending.is_none())?;
        if self.result.as_ref().is_some_and(|(known, _)| *known == id) {
            return None;
        }
        self.pending = Some(id);
        Some(id)
    }

    pub(super) fn apply(&mut self, id: Uuid, result: Result<Box<Inspection>, String>) {
        self.pending = None;
        self.result = Some((id, result));
    }

    /// Draw the view for picture `wanted`. The previous one stays until the new one is measured.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, wanted: Option<Uuid>, l: Language) {
        self.drawn = true;
        let Some(wanted) = wanted else {
            ui.label(l.t("capture-capture-exposure-see-it-here"));
            return;
        };
        if self.result.as_ref().is_none_or(|(id, _)| *id != wanted) {
            ui.ctx().request_repaint();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(l.t("capture-tilt-measuring"));
            });
        }
        let mut retry = false;
        match &self.result {
            None => {}
            Some((_, Err(error))) => {
                let text = tr!(l, "capture-tilt-unavailable", error = error.as_str());
                status_text(ui, Severity::Danger, text);
                retry = ui
                    .add(Button::secondary(l.t("capture-retry-image")))
                    .clicked();
            }
            Some((id, Ok(found))) => {
                if self.texture.as_ref().is_none_or(|(known, _)| known != id) {
                    let texture = ui.ctx().load_texture(
                        "capture-tilt",
                        found.crops.clone(),
                        egui::TextureOptions::LINEAR,
                    );
                    self.texture = Some((*id, texture));
                }
                if let Some((_, texture)) = &self.texture {
                    layout(ui, found, texture, l);
                }
            }
        }
        if retry {
            self.result = None;
        }
    }

    /// Give the measured picture an even field that gets worse to the top left.
    #[cfg(test)]
    pub(super) fn tilt_for_test(&mut self) {
        if let Some((_, Ok(found))) = &mut self.result {
            for zone in &mut found.tilt.zones {
                zone.star_count = 40;
                zone.hfr_px = Some(2.9 - f64::from(zone.row + zone.column) * 0.12);
            }
            found.tilt.tilt = Some(TiltDto {
                worse: Place::TopLeft,
                better: Place::BottomRight,
                percent: 19.8,
                level: TiltLevelDto::Clear,
            });
            found.tilt.corners_percent = Some(12.0);
        }
    }

    #[cfg(test)]
    pub(super) fn ready(&self) -> bool {
        matches!(self.result, Some((_, Ok(_))))
    }
}

fn layout(ui: &mut egui::Ui, found: &Inspection, texture: &egui::TextureHandle, l: Language) {
    let area = ui.available_size();
    if area.x < SIDE_BY_SIDE {
        egui::ScrollArea::vertical()
            .id_salt("capture-tilt")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                words(ui, found, l);
                crops(ui, found, texture, ui.available_width(), l);
            });
        return;
    }
    // One sample per point at most: larger crops show nothing new.
    let side = area
        .y
        .min(area.x * 0.6)
        .min(texture.resolution_vec2().x.max(area.x * 0.3));
    ui.horizontal_top(|ui| {
        crops(ui, found, texture, side, l);
        ui.add_space(theme::space(ui).stack);
        ui.vertical(|ui| {
            egui::ScrollArea::vertical()
                .id_salt("capture-tilt")
                .auto_shrink([false, false])
                .show(ui, |ui| words(ui, found, l));
        });
    });
}

/// "at the top left" and so on.
fn place(place: Place, l: Language) -> &'static str {
    match place {
        Place::TopLeft => l.t("capture-tilt-top-left"),
        Place::Top => l.t("capture-tilt-top"),
        Place::TopRight => l.t("capture-tilt-top-right"),
        Place::Right => l.t("capture-tilt-right"),
        Place::BottomRight => l.t("capture-tilt-bottom-right"),
        Place::Bottom => l.t("capture-tilt-bottom"),
        Place::BottomLeft => l.t("capture-tilt-bottom-left"),
        Place::Left => l.t("capture-tilt-left"),
    }
}

/// Place of a zone; the centre has none.
fn zone_place(zone: &FieldZoneDto) -> Option<Place> {
    Some(match (zone.row, zone.column) {
        (0, 0) => Place::TopLeft,
        (0, 1) => Place::Top,
        (0, _) => Place::TopRight,
        (1, 0) => Place::Left,
        (1, 1) => return None,
        (1, _) => Place::Right,
        (_, 0) => Place::BottomLeft,
        (_, 1) => Place::Bottom,
        _ => Place::BottomRight,
    })
}

/// Whether the verdict calls this corner worse, alone or as a part of a side.
fn is_worse(zone: &FieldZoneDto, tilt: &TiltDto) -> bool {
    let (top, bottom) = (zone.row == 0, zone.row == 2);
    let (left, right) = (zone.column == 0, zone.column == 2);
    let corner = (top || bottom) && (left || right);
    tilt.level != TiltLevelDto::None
        && corner
        && match tilt.worse {
            Place::TopLeft => top && left,
            Place::Top => top,
            Place::TopRight => top && right,
            Place::Right => right,
            Place::BottomRight => bottom && right,
            Place::Bottom => bottom,
            Place::BottomLeft => bottom && left,
            Place::Left => left,
        }
}

fn words(ui: &mut egui::Ui, found: &Inspection, l: Language) {
    let percent = |value: f64| l.decimal(value, 0);
    if let Some(tilt) = &found.tilt.tilt {
        let heading = match tilt.level {
            TiltLevelDto::None => l.t("capture-tilt-none"),
            TiltLevelDto::Slight => l.t("capture-tilt-slight"),
            TiltLevelDto::Clear => l.t("capture-tilt-clear"),
            TiltLevelDto::Strong => l.t("capture-tilt-strong"),
        };
        title(ui, TitleLevel::Section, heading);
        ui.label(if tilt.level == TiltLevelDto::None {
            tr!(l, "capture-tilt-even", percent = percent(tilt.percent))
        } else {
            tr!(
                l,
                "capture-tilt-worse",
                worse = place(tilt.worse, l),
                better = place(tilt.better, l),
                percent = percent(tilt.percent)
            )
        });
    } else {
        title(ui, TitleLevel::Section, l.t("capture-tilt-unknown"));
        ui.label(l.t("capture-tilt-few-stars"));
    }
    if let Some(corners) = found
        .tilt
        .corners_percent
        .filter(|corners| *corners >= CORNERS_PERCENT)
    {
        ui.add_space(theme::space(ui).inline);
        ui.label(tr!(l, "capture-tilt-corners", percent = percent(corners)));
    }
    ui.add_space(theme::space(ui).stack);
    let summary = &found.summary;
    let mut parts = vec![crate::platform::local_time(
        summary.captured_at.0,
        "%H:%M:%S",
    )];
    parts.extend(summary.target_name.clone());
    parts.extend(summary.filter.clone());
    if let Some(hfr) = found.tilt.hfr_px {
        parts.push(format!("HFR {} px", l.decimal(hfr, 2)));
    }
    parts.push(tr!(l, "capture-mark-count", count = found.tilt.star_count));
    ui.weak(parts.join(", "));
    ui.add_space(theme::space(ui).stack);
    ui.weak(l.t("capture-tilt-hint"));
    if summary.view_rotated {
        ui.weak(l.t("capture-tilt-rotated"));
    }
}

fn crops(
    ui: &mut egui::Ui,
    found: &Inspection,
    texture: &egui::TextureHandle,
    side: f32,
    l: Language,
) {
    let t = theme::tokens(ui.ctx());
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
    egui::Image::new(texture)
        .tint(t.color.texture_tint())
        .paint_at(ui, rect);
    let gap = side * GAP;
    let cell = (side - (CELLS - 1.0) * gap) / CELLS;
    for (index, zone) in found.tilt.zones.iter().enumerate() {
        let corner = egui::vec2(zone.column as f32, zone.row as f32) * (cell + gap);
        let area = egui::Rect::from_min_size(rect.min + corner, egui::Vec2::splat(cell));
        let value = zone
            .hfr_px
            .map_or_else(|| "-".to_owned(), |hfr| l.decimal(hfr, 2));
        let worse = found
            .tilt
            .tilt
            .as_ref()
            .is_some_and(|tilt| is_worse(zone, tilt));
        let painter = ui.painter_at(rect);
        let ink = t.color.ink;
        let text = format!("HFR {value}");
        let galley = painter.layout_no_wrap(text, egui::TextStyle::Body.resolve(ui.style()), ink);
        let pad = t.space.inline / 2.0;
        let at = area.left_bottom() + egui::vec2(pad * 2.0, -galley.size().y - pad * 2.0);
        let plate = egui::Rect::from_min_size(at, galley.size()).expand(pad);
        painter.rect_filled(plate, t.shape.radius_control, t.color.ground);
        painter.galley(at, galley, ink);
        if worse {
            painter.rect_stroke(
                area,
                0.0,
                egui::Stroke::new(t.shape.focus, t.color.warning),
                egui::StrokeKind::Inside,
            );
        }
        let name = tr!(
            l,
            "capture-tilt-zone",
            place = zone_place(zone).map_or(l.t("capture-tilt-centre"), |at| place(at, l)),
            hfr = value,
            count = zone.star_count
        );
        let response = ui.interact(
            area,
            ui.scope_id().with(("tilt", index)),
            egui::Sense::hover(),
        );
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &name));
        response.on_hover_text(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};

    fn inspection(tilt: &serde_json::Value, corners: f64) -> Box<Inspection> {
        let zones: Vec<_> = (0..9)
            .map(|n| {
                serde_json::json!({ "row": n / 3, "column": n % 3, "starCount": 40 + n,
                    "hfrPx": 2.0 + f64::from(n) / 10.0 })
            })
            .collect();
        Box::new(Inspection {
            summary: super::super::night::tests::picture(0, "Ha", 2.0),
            tilt: serde_json::from_value(serde_json::json!({
                "starCount": 396, "hfrPx": 2.4, "zones": zones, "tilt": tilt,
                "cornersPercent": corners,
            }))
            .unwrap(),
            crops: egui::ColorImage::filled([776, 776], egui::Color32::GRAY),
        })
    }

    fn harness(found: Box<Inspection>, language: Language, width: f32) -> Harness<'static> {
        let id = Uuid::now_v7();
        let mut view = Inspector::default();
        view.apply(id, Ok(found));
        let mut themed = false;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(width, 420.0))
            .build_ui(move |ui| {
                // The text styles of the theme hold from the next frame on.
                if std::mem::replace(&mut themed, true) {
                    view.show(ui, Some(id), language);
                } else {
                    Theme::Dark.apply(ui.ctx());
                }
            });
        harness.run_steps(3);
        harness
    }

    #[test]
    fn the_verdict_names_the_worse_corner_and_the_size() {
        let tilt = serde_json::json!({ "worse": "topLeft", "better": "bottomRight",
            "percent": 12.3, "level": "slight" });
        let h = harness(inspection(&tilt, 3.0), Language::German, 760.0);
        h.get_by_label("Leichte Verkippung");
        h.get_by_label("Die Sterne oben links sind 12 % schlechter als unten rechts.");
        h.get_by_label("oben links: HFR 2,00 px, 40 Sterne");
        assert!(h.query_by_label_contains("Bildfeldebner").is_none());
        let h = harness(inspection(&tilt, 22.0), Language::English, 400.0);
        h.get_by_label("The stars at the top left are 12 % worse than at the bottom right.");
        h.get_by_label_contains("All corners together are 22 % worse");
    }

    #[test]
    fn too_few_stars_give_advice_instead_of_a_verdict() {
        let h = harness(
            inspection(&serde_json::Value::Null, 0.0),
            Language::English,
            760.0,
        );
        h.get_by_label("Too few stars");
    }

    #[test]
    fn a_side_marks_both_of_its_corners() {
        let tilt = |worse, level| TiltDto {
            worse,
            better: Place::Bottom,
            percent: 20.0,
            level,
        };
        let marked = |tilt: &TiltDto| {
            (0..9)
                .filter(|n| {
                    let zone = FieldZoneDto {
                        row: n / 3,
                        column: n % 3,
                        star_count: 9,
                        hfr_px: None,
                    };
                    is_worse(&zone, tilt)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(marked(&tilt(Place::Top, TiltLevelDto::Clear)), [0, 2]);
        assert_eq!(marked(&tilt(Place::BottomLeft, TiltLevelDto::Clear)), [6]);
        assert_eq!(marked(&tilt(Place::Top, TiltLevelDto::None)).len(), 0);
    }
}
