// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Rings around the detected stars of the shown picture, with their half-flux radius.

use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, Severity, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{ImageStarsDto, Uuid};

/// Stars asked for; the daemon sends the brightest first.
pub(super) const LIMIT: u32 = 500;
/// Numbers drawn at once, so a dense field stays readable.
const LABELS: usize = 60;
/// Screen area per ring in square points: a small picture shows only the brightest stars.
const RING_AREA: f64 = 900.0;
/// Ring radius in half-flux radii.
const RING_HFR: f64 = 2.5;

/// The switch and the stars of one picture.
#[derive(Default)]
pub(super) struct Marks {
    on: bool,
    pending: Option<Uuid>,
    result: Option<(Uuid, Result<ImageStarsDto, String>)>,
    /// Rings in the last frame; more fit when the picture is magnified.
    pub(super) drawn: u32,
}

impl Marks {
    /// The picture whose stars are needed now.
    pub(super) fn due(&mut self, shown: Option<Uuid>) -> Option<Uuid> {
        let id = shown.filter(|_| self.on && self.pending.is_none())?;
        if self.result.as_ref().is_some_and(|(known, _)| *known == id) {
            return None;
        }
        self.pending = Some(id);
        Some(id)
    }

    pub(super) fn apply(&mut self, id: Uuid, result: Result<ImageStarsDto, String>) {
        self.pending = None;
        self.result = Some((id, result));
    }

    /// The stars of picture `id`, when the switch is on.
    pub(super) fn of(&self, id: Uuid) -> Option<&ImageStarsDto> {
        match self.result.as_ref()? {
            (known, Ok(stars)) if self.on && *known == id => Some(stars),
            _ => None,
        }
    }

    /// The switch, and what it found.
    pub(super) fn switch(&mut self, ui: &mut egui::Ui, shown: Option<Uuid>, l: Language) {
        ui.checkbox(&mut self.on, l.t("capture-mark-stars"));
        if !self.on {
            return;
        }
        let result = self.result.as_ref().filter(|(id, _)| Some(*id) == shown);
        match result {
            None => {
                ui.spinner();
                ui.label(l.t("capture-mark-searching"));
            }
            Some((_, Ok(stars))) => {
                ui.weak(if stars.star_count > self.drawn {
                    tr!(
                        l,
                        "capture-mark-some",
                        count = stars.star_count,
                        drawn = self.drawn
                    )
                } else {
                    tr!(l, "capture-mark-count", count = stars.star_count)
                });
            }
            Some((_, Err(error))) => {
                let text = tr!(l, "capture-mark-failed", error = error.as_str());
                status_text(ui, Severity::Danger, text);
                if ui.add(Button::quiet(l.t("capture-retry-image"))).clicked() {
                    self.result = None;
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn turn_on(&mut self) {
        self.on = true;
    }
}

/// Draw rings and numbers. `place` maps a position in the picture to the screen, `scale` is
/// points per pixel of the picture. Returns how many stars have a ring, also outside `area`.
pub(super) fn draw(
    ui: &egui::Ui,
    area: egui::Rect,
    stars: &ImageStarsDto,
    scale: f32,
    place: impl Fn(f64, f64) -> egui::Pos2,
    l: Language,
) -> u32 {
    let t = theme::tokens(ui.ctx());
    let painter = ui.painter_at(area);
    let stroke = egui::Stroke::new(t.shape.line, t.color.marker);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut taken: Vec<egui::Rect> = Vec::new();
    let pixels = f64::from(stars.width_px) * f64::from(stars.height_px);
    let room = pixels * f64::from(scale).powi(2) / RING_AREA;
    let mut marked = 0;
    for star in &stars.stars {
        if f64::from(marked) >= room {
            break;
        }
        marked += 1;
        let center = place(star.x_px, star.y_px);
        // Never so small that the ring hides the star.
        let radius = ((star.hfr_px * RING_HFR) as f32 * scale).max(t.space.inline * 0.75);
        if !area.expand(radius).contains(center) {
            continue;
        }
        painter.circle_stroke(center, radius, stroke);
        if taken.len() >= LABELS {
            continue;
        }
        let galley =
            painter.layout_no_wrap(l.decimal(star.hfr_px, 1), font.clone(), t.color.marker);
        let at = center + egui::vec2(radius + t.shape.emphasis, -galley.size().y / 2.0);
        let label = egui::Rect::from_min_size(at, galley.size()).expand(t.shape.emphasis);
        if area.contains_rect(label) && !taken.iter().any(|other| other.intersects(label)) {
            // A bright star behind the number would hide it.
            painter.rect_filled(
                label,
                t.shape.radius_control,
                t.color.viewport.gamma_multiply(0.7),
            );
            painter.galley(at, galley, t.color.marker);
            taken.push(label);
        }
    }
    marked
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stars_are_asked_for_once_per_picture_and_only_when_wanted() {
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        let mut marks = Marks::default();
        assert_eq!(marks.due(Some(first)), None);
        marks.turn_on();
        assert_eq!(marks.due(None), None);
        assert_eq!(marks.due(Some(first)), Some(first));
        assert_eq!(marks.due(Some(second)), None, "one request at a time");
        marks.apply(first, Err("lost".into()));
        assert_eq!(marks.due(Some(first)), None, "no endless retry");
        assert_eq!(marks.due(Some(second)), Some(second));
        let found = ImageStarsDto {
            width_px: 10,
            height_px: 10,
            star_count: 0,
            hfr_px: None,
            stars: Vec::new(),
        };
        marks.apply(second, Ok(found));
        assert!(marks.of(second).is_some() && marks.of(first).is_none());
    }
}
