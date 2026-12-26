// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Polar alignment image overlay in original sensor coordinates.

use super::tppa_view::{self, Canvas, Mapper};
use super::{DisplayFrame, Language};
use crate::i18n::tr;
use crate::theme::components::{Banner, Severity, focus_ring};
use crate::theme::tokens::Tokens;
use eframe::egui::{self, Key, Modifiers, Sense, Stroke, StrokeKind};
use ferrosky_proto::polar::{
    PolarFrameEvent, PolarMeasurementEvent, PolarOverlayDto, PolarReferenceStarRequest,
};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Select(PolarReferenceStarRequest),
    Retry,
}

/// What the views need besides the frame: the language, the latest measurement for the tolerance
/// and the selection cursor while the operator may pick another star.
pub(super) struct Context<'a> {
    pub(super) panes: Panes,
    pub(super) l: Language,
    pub(super) measurement: Option<&'a PolarMeasurementEvent>,
    pub(super) cursor: Option<&'a mut Option<[f64; 2]>>,
}

/// Which of the two canvases to draw: the zoomed correction region, the whole frame or both.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Panes {
    Both,
    /// The zoomed region; the whole frame when no correction is known yet.
    Zoom,
    Frame,
}

impl DisplayFrame {
    /// Whether a zoomed correction region exists, so the whole frame can be shown separately.
    pub(super) fn has_zoom(&self) -> bool {
        self.frame
            .overlay
            .is_some_and(|overlay| overlay.correction.is_some())
    }
}

/// Height of both canvases: the room the central area has (it does not change while the page
/// scrolls), less the page title, the gauge or caption below and the controls above.
pub(super) fn pane_height(ctx: &egui::Context) -> f32 {
    let t = crate::theme::tokens(ctx);
    let chrome = if super::presentation::compact(ctx) {
        5.5 * t.size.control_height
    } else {
        6.5 * t.size.control_height
    };
    (crate::shell::work_area(ctx).height() - chrome).clamp(t.size.thumb * 1.5, 480.0)
}

pub(super) fn show(
    ui: &mut egui::Ui,
    latest: Option<&PolarFrameEvent>,
    displayed: Option<&DisplayFrame>,
    error: Option<&str>,
    context: Context<'_>,
) -> Option<Action> {
    let Context {
        panes,
        l,
        measurement,
        cursor,
    } = context;
    let latest = latest?;
    if let Some(error) = error
        && panes != Panes::Frame
    {
        let message = tr!(l, "polar-alignment-frame-unavailable", error = error);
        if Banner::new(Severity::Warning, &message)
            .action(l.t("polar-retry-frame"))
            .show(ui)
            .action
        {
            return Some(Action::Retry);
        }
    }
    let Some(frame) = displayed else {
        if error.is_none() && panes != Panes::Frame {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(l.t("polar-loading-alignment-frame"));
            });
        }
        return None;
    };
    let current = latest.image_id == frame.frame.image_id;
    if !current && panes != Panes::Frame {
        ui.label(l.t("polar-showing-last-available-alignment-frame"));
    }
    frame
        .show(ui, panes, l, measurement, cursor.filter(|_| current))
        .map(Action::Select)
}

impl DisplayFrame {
    /// The zoomed correction region and the whole frame side by side (the two canvases of the
    /// `TPAPAVM` template). Returns the star the operator picked on the whole frame.
    fn show(
        &self,
        ui: &mut egui::Ui,
        panes: Panes,
        l: Language,
        measurement: Option<&PolarMeasurementEvent>,
        cursor: Option<&mut Option<[f64; 2]>>,
    ) -> Option<PolarReferenceStarRequest> {
        let tokens = crate::theme::tokens(ui.ctx());
        let overlay = self.frame.overlay;
        let tolerance = measurement.map(|measurement| measurement.tolerance_arcmin);
        let texture_size = self.texture.resolution_vec2();
        let height = pane_height(ui.ctx());
        let region = overlay
            .and_then(|overlay| overlay.correction)
            .map(|correction| tppa_view::crop_region(&correction));
        if panes == Panes::Zoom
            && let (Some(region), Some(overlay)) = (region, overlay)
        {
            let size = egui::vec2(ui.available_width(), height);
            let zoom = Zoom {
                region,
                overlay,
                tolerance,
                size,
            };
            self.zoomed(ui, &tokens, l, &zoom);
            return None;
        }
        let zoom_width = if region.is_some() && panes == Panes::Both {
            height.min(ui.available_width() * 0.4)
        } else {
            0.0
        };
        let scale = ((ui.available_width() - zoom_width - tokens.space.stack) / texture_size.x)
            .min(height / texture_size.y);
        let sense = if cursor.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui
            .horizontal(|ui| {
                if let (Some(region), Some(overlay), true) = (region, overlay, panes == Panes::Both)
                {
                    let zoom = Zoom {
                        region,
                        overlay,
                        tolerance,
                        size: egui::vec2(zoom_width, height),
                    };
                    self.zoomed(ui, &tokens, l, &zoom);
                }
                let mut image = egui::Image::new((self.texture.id(), texture_size * scale));
                if let Some(tint) = tokens.color.image_tint {
                    image = image.tint(tint);
                }
                ui.add(image.sense(sense))
            })
            .inner;
        let mapping = FrameMapping {
            rect: response.rect,
            sensor: self.sensor,
        };
        if let Some(overlay) = overlay {
            let painter = ui.painter_at(response.rect);
            Canvas {
                painter: &painter,
                tokens: &tokens,
                mapper: Mapper::frame(response.rect, self.sensor),
            }
            .guidance(&overlay, tolerance);
        }
        let mut cursor_position = None;
        let selected = cursor
            .and_then(|cursor| self.select(ui, &response, &mapping, cursor, &mut cursor_position));
        let name = l.t("polar-polar-alignment-frame");
        let caption = overlay_caption(overlay, l);
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Image, response.enabled(), name);
            info.current_text_value = Some(cursor_position.map_or_else(
                || caption.to_owned(),
                |[x, y]| {
                    tr!(
                        l,
                        "polar-selection-cursor",
                        caption = caption,
                        x = format!("{x:.0}"),
                        y = format!("{y:.0}")
                    )
                },
            ));
            info
        });
        if overlay.is_some_and(|overlay| overlay.correction.is_some()) {
            ui.label(caption);
        }
        if sense.is_focusable() {
            ui.label(l.t("polar-select-star-by-clicking-move-cursor-with"));
        }
        selected
    }
}

/// The zoomed view: what to show and how large.
struct Zoom {
    region: tppa_view::Region,
    overlay: PolarOverlayDto,
    tolerance: Option<f64>,
    size: egui::Vec2,
}

impl DisplayFrame {
    /// The frame cropped to the correction region and scaled to fill the pane (`PART_MiniCanvas`).
    fn zoomed(&self, ui: &mut egui::Ui, tokens: &Tokens, l: Language, zoom: &Zoom) {
        // The box takes the shape of the crop, so the picture fills it and no bar is left.
        let region = zoom.region.clipped(self.sensor);
        let (rect, response) = ui.allocate_exact_size(region.box_in(zoom.size), Sense::hover());
        let painter = ui.painter_at(rect);
        let radius = egui::CornerRadius::same(tokens.shape.radius_control);
        painter.rect_filled(rect, radius, tokens.color.viewport);
        let mapper = Mapper::fit(region, rect);
        if let Some((target, uv)) = mapper.visible_image(region, self.sensor) {
            painter.image(self.texture.id(), target, uv, tokens.color.texture_tint());
        }
        Canvas {
            painter: &painter,
            tokens,
            mapper,
        }
        .guidance(&zoom.overlay, zoom.tolerance);
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(tokens.shape.line, tokens.color.line_subtle),
            StrokeKind::Inside,
        );
        let name = l.t("polar-correction-region");
        response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, response.enabled(), name));
    }
}

impl DisplayFrame {
    /// Pick another reference star by click or from the keyboard cursor. `position` receives the
    /// cursor while the frame has focus.
    fn select(
        &self,
        ui: &egui::Ui,
        response: &egui::Response,
        mapping: &FrameMapping,
        cursor: &mut Option<[f64; 2]>,
        position: &mut Option<[f64; 2]>,
    ) -> Option<PolarReferenceStarRequest> {
        let tokens = crate::theme::tokens(ui.ctx());
        let initial = self.frame.overlay.map_or_else(
            || {
                [
                    f64::from(self.sensor[0]) / 2.0,
                    f64::from(self.sensor[1]) / 2.0,
                ]
            },
            |overlay| overlay.reference_star_px,
        );
        let current = cursor.get_or_insert(initial);
        let selected = if response.clicked() {
            response
                .interact_pointer_pos()
                .and_then(|point| mapping.on_sensor(point))
        } else {
            None
        };
        if let Some(point) = selected {
            *current = [point.x, point.y];
        }
        if response.has_focus() {
            let accept = focus_cursor(ui, response, mapping, current, &tokens);
            *position = Some(*current);
            if accept {
                return Some(PolarReferenceStarRequest {
                    x: current[0],
                    y: current[1],
                });
            }
        }
        selected
    }
}

fn focus_cursor(
    ui: &egui::Ui,
    response: &egui::Response,
    mapping: &FrameMapping,
    current: &mut [f64; 2],
    tokens: &crate::theme::tokens::Tokens,
) -> bool {
    // Arrow keys move the reference while Tab still leaves the frame.
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            response.id,
            egui::EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            },
        );
    });
    focus_ring(ui, response);
    let accept = adjust_cursor(ui, current, mapping.sensor);
    let at = mapping.on_screen(*current);
    let painter = ui.painter_at(response.rect);
    painter.line_segment(
        [at - egui::vec2(8.0, 0.0), at + egui::vec2(8.0, 0.0)],
        Stroke::new(tokens.shape.emphasis, tokens.color.focus),
    );
    painter.line_segment(
        [at - egui::vec2(0.0, 8.0), at + egui::vec2(0.0, 8.0)],
        Stroke::new(tokens.shape.emphasis, tokens.color.focus),
    );
    accept
}

fn overlay_caption(overlay: Option<PolarOverlayDto>, l: Language) -> &'static str {
    match overlay {
        Some(overlay) if overlay.correction.is_some() => {
            l.t("polar-reference-star-ring-altitude-solid")
        }
        Some(_) => l.t("polar-reference-star-marked-with-ring"),
        None => l.t("polar-no-correction-overlay-yet"),
    }
}

fn adjust_cursor(ui: &egui::Ui, position: &mut [f64; 2], sensor: [u32; 2]) -> bool {
    ui.input_mut(|input| {
        let step = if input.modifiers.shift { 16.0 } else { 2.0 };
        let modifiers = if input.modifiers.shift {
            Modifiers::SHIFT
        } else {
            Modifiers::NONE
        };
        for (key, axis, sign) in [
            (Key::ArrowLeft, 0, -1.0),
            (Key::ArrowRight, 0, 1.0),
            (Key::ArrowUp, 1, -1.0),
            (Key::ArrowDown, 1, 1.0),
        ] {
            if input.consume_key(modifiers, key) {
                position[axis] += sign * step;
            }
        }
        for axis in 0..2 {
            position[axis] = position[axis].clamp(0.0, f64::from(sensor[axis].saturating_sub(1)));
        }
        input.consume_key(Modifiers::NONE, Key::Enter)
    })
}

pub(super) struct FrameMapping {
    pub(super) rect: egui::Rect,
    pub(super) sensor: [u32; 2],
}

impl FrameMapping {
    pub(super) fn on_screen(&self, [x, y]: [f64; 2]) -> egui::Pos2 {
        egui::pos2(
            self.rect.left() + (x / f64::from(self.sensor[0])) as f32 * self.rect.width(),
            self.rect.top() + (y / f64::from(self.sensor[1])) as f32 * self.rect.height(),
        )
    }

    pub(super) fn on_sensor(&self, point: egui::Pos2) -> Option<PolarReferenceStarRequest> {
        let x =
            f64::from((point.x - self.rect.left()) / self.rect.width()) * f64::from(self.sensor[0]);
        let y =
            f64::from((point.y - self.rect.top()) / self.rect.height()) * f64::from(self.sensor[1]);
        ((0.0..f64::from(self.sensor[0])).contains(&x)
            && (0.0..f64::from(self.sensor[1])).contains(&y))
        .then_some(PolarReferenceStarRequest { x, y })
    }
}
