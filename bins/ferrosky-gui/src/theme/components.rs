// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Shared components: one of each, drawn from the resolved [`Tokens`].
//!
//! Every component covers normal, hover, focus (the single focus ring), pressed, selected where
//! it applies, disabled (`ui.add_enabled`) and error where it applies, and reports an AccessKit
//! role and name. Components never carry user-facing literals: callers pass translated text.

use super::fonts::style;
use super::tokens::{self, Colors, Tokens};
use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Layout, Pos2, Rect, Response, RichText, Role, Sense,
    Shape, Stroke, StrokeKind, TextStyle, TextWrapMode, Ui, Vec2, Widget, WidgetInfo, WidgetText,
    vec2,
};

fn t(ui: &Ui) -> Tokens {
    super::tokens(ui.ctx())
}

// ---------------------------------------------------------------------------------------------
// Glyphs

/// Small drawn marks that carry status beside colour and text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Glyph {
    /// Circle with an "i".
    Info,
    /// Circle with a tick.
    Success,
    /// Triangle with an exclamation mark.
    Warning,
    /// Octagon with a cross.
    Danger,
    /// Empty ring: not started.
    Idle,
    /// Filled square: running.
    Running,
    /// Ring with a slash: offline.
    Offline,
    /// Camera body with a lens.
    Camera,
    /// Camera with a crosshair over the lens.
    GuideCamera,
    /// Mount head on legs.
    Mount,
    /// Focuser tube with a draw tube.
    Focuser,
    /// Wheel with four filter cells.
    FilterWheel,
    /// Circular arrow.
    Rotator,
    /// Dome with a slit.
    Dome,
    /// Panel with an inner light area.
    FlatPanel,
    /// Crosshair ring.
    Guider,
    /// Shield.
    SafetyMonitor,
    /// Toggle switch.
    Switch,
    /// Cloud.
    Weather,
    /// Right-pointing chevron.
    Chevron,
    /// Filled triangle pointing up.
    ArrowUp,
    /// Filled triangle pointing down.
    ArrowDown,
    /// Filled triangle pointing left.
    ArrowLeft,
    /// Filled triangle pointing right.
    ArrowRight,
    /// Arrow into a tray: something new to download.
    Download,
}

impl Glyph {
    /// The mark of a device kind.
    pub(crate) fn of_device(kind: ferrosky_proto::DeviceKindDto) -> Self {
        use ferrosky_proto::DeviceKindDto as Kind;
        match kind {
            Kind::Camera => Self::Camera,
            Kind::GuideCamera => Self::GuideCamera,
            Kind::Mount => Self::Mount,
            Kind::Focuser => Self::Focuser,
            Kind::FilterWheel => Self::FilterWheel,
            Kind::Rotator => Self::Rotator,
            Kind::Dome => Self::Dome,
            Kind::FlatDevice => Self::FlatPanel,
            Kind::Guider => Self::Guider,
            Kind::SafetyMonitor => Self::SafetyMonitor,
            Kind::Switch => Self::Switch,
            Kind::Weather => Self::Weather,
        }
    }
}

/// Paint `glyph` centred in `rect` with `color`.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one painter per mark keeps the geometry of every glyph in one place"
)]
pub(crate) fn paint_glyph(painter: &egui::Painter, rect: Rect, glyph: Glyph, color: Color32) {
    let side = rect.width().min(rect.height());
    let c = rect.center();
    let w = (side / 10.0).clamp(1.5, 2.5);
    let stroke = Stroke::new(w, color);
    let r = side / 2.0 - w;
    match glyph {
        Glyph::Info => {
            painter.circle_stroke(c, r, stroke);
            painter.line_segment([c + vec2(0.0, -r * 0.05), c + vec2(0.0, r * 0.5)], stroke);
            painter.circle_filled(c + vec2(0.0, -r * 0.42), w * 0.7, color);
        }
        Glyph::Success => {
            painter.circle_stroke(c, r, stroke);
            painter.add(Shape::line(
                vec![
                    c + vec2(-r * 0.45, 0.0),
                    c + vec2(-r * 0.1, r * 0.35),
                    c + vec2(r * 0.5, -r * 0.35),
                ],
                stroke,
            ));
        }
        Glyph::Warning => {
            let top = c + vec2(0.0, -r);
            let left = c + vec2(-r * 1.05, r * 0.85);
            let right = c + vec2(r * 1.05, r * 0.85);
            painter.add(Shape::closed_line(vec![top, right, left], stroke));
            painter.line_segment([c + vec2(0.0, -r * 0.35), c + vec2(0.0, r * 0.25)], stroke);
            painter.circle_filled(c + vec2(0.0, r * 0.55), w * 0.7, color);
        }
        Glyph::Danger => {
            let points = (0..8)
                .map(|i| {
                    #[allow(clippy::cast_precision_loss)]
                    let angle =
                        std::f32::consts::FRAC_PI_8 + i as f32 * std::f32::consts::FRAC_PI_4;
                    c + vec2(angle.cos(), angle.sin()) * r
                })
                .collect();
            painter.add(Shape::closed_line(points, stroke));
            let d = r * 0.38;
            painter.line_segment([c + vec2(-d, -d), c + vec2(d, d)], stroke);
            painter.line_segment([c + vec2(-d, d), c + vec2(d, -d)], stroke);
        }
        Glyph::Idle => {
            painter.circle_stroke(c, r, stroke);
        }
        Glyph::Running => {
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(r * 1.4)), 1.0, color);
        }
        Glyph::Offline => {
            painter.circle_stroke(c, r, stroke);
            let d = r * 0.7;
            painter.line_segment([c + vec2(-d, d), c + vec2(d, -d)], stroke);
        }
        Glyph::Camera | Glyph::GuideCamera => {
            let body = Rect::from_center_size(c + vec2(0.0, r * 0.1), vec2(r * 2.0, r * 1.4));
            painter.rect_stroke(body, 2.0, stroke, StrokeKind::Middle);
            painter.line_segment(
                [c + vec2(-r * 0.4, -r * 0.6), c + vec2(r * 0.4, -r * 0.6)],
                stroke,
            );
            painter.circle_stroke(c + vec2(0.0, r * 0.1), r * 0.38, stroke);
            if glyph == Glyph::GuideCamera {
                let m = c + vec2(0.0, r * 0.1);
                painter.line_segment([m + vec2(-r * 0.6, 0.0), m + vec2(r * 0.6, 0.0)], stroke);
                painter.line_segment([m + vec2(0.0, -r * 0.6), m + vec2(0.0, r * 0.6)], stroke);
            }
        }
        Glyph::Mount => {
            painter.circle_stroke(c + vec2(0.0, -r * 0.5), r * 0.38, stroke);
            painter.line_segment([c + vec2(0.0, -r * 0.1), c + vec2(0.0, r * 0.35)], stroke);
            painter.line_segment([c + vec2(0.0, r * 0.35), c + vec2(-r * 0.75, r)], stroke);
            painter.line_segment([c + vec2(0.0, r * 0.35), c + vec2(r * 0.75, r)], stroke);
        }
        Glyph::Focuser => {
            let tube = Rect::from_min_max(c + vec2(-r, -r * 0.35), c + vec2(r * 0.3, r * 0.35));
            painter.rect_stroke(tube, 1.0, stroke, StrokeKind::Middle);
            painter.line_segment([c + vec2(r * 0.3, 0.0), c + vec2(r * 0.75, 0.0)], stroke);
            painter.line_segment(
                [c + vec2(r * 0.75, -r * 0.5), c + vec2(r * 0.75, r * 0.5)],
                stroke,
            );
        }
        Glyph::FilterWheel => {
            painter.circle_stroke(c, r, stroke);
            for (dx, dy) in [(-0.45, 0.0), (0.45, 0.0), (0.0, -0.45), (0.0, 0.45)] {
                painter.circle_stroke(c + vec2(dx, dy) * r, r * 0.2, stroke);
            }
        }
        Glyph::Rotator => {
            let start = -0.45_f32;
            let end = start + 4.8;
            let at = |angle: f32| c + vec2(angle.cos(), angle.sin()) * r * 0.85;
            let points = (0..=16)
                .map(|i| {
                    #[allow(clippy::cast_precision_loss)]
                    let angle = start + (end - start) * i as f32 / 16.0;
                    at(angle)
                })
                .collect();
            painter.add(Shape::line(points, stroke));
            let tip = at(end);
            painter.add(Shape::convex_polygon(
                vec![
                    tip + vec2(-r * 0.4, -r * 0.1),
                    tip + vec2(r * 0.4, -r * 0.1),
                    tip + vec2(0.0, r * 0.45),
                ],
                color,
                Stroke::NONE,
            ));
        }
        Glyph::Dome => {
            let points = (0..=12)
                .map(|i| {
                    #[allow(clippy::cast_precision_loss)]
                    let angle = std::f32::consts::PI + i as f32 * std::f32::consts::PI / 12.0;
                    c + vec2(angle.cos() * r, angle.sin() * r + r * 0.4)
                })
                .collect();
            painter.add(Shape::line(points, stroke));
            painter.line_segment([c + vec2(-r, r * 0.4), c + vec2(r, r * 0.4)], stroke);
            painter.line_segment([c + vec2(0.0, -r * 0.6), c + vec2(0.0, r * 0.4)], stroke);
        }
        Glyph::FlatPanel => {
            painter.rect_stroke(
                Rect::from_center_size(c, Vec2::splat(r * 2.0)),
                2.0,
                stroke,
                StrokeKind::Middle,
            );
            painter.rect_filled(Rect::from_center_size(c, Vec2::splat(r * 0.9)), 1.0, color);
        }
        Glyph::Guider => {
            painter.circle_stroke(c, r * 0.6, stroke);
            for d in [vec2(1.0, 0.0), vec2(0.0, 1.0)] {
                painter.line_segment([c - d * r, c + d * r], stroke);
            }
        }
        Glyph::SafetyMonitor => {
            painter.add(Shape::closed_line(
                vec![
                    c + vec2(-r * 0.8, -r * 0.8),
                    c + vec2(r * 0.8, -r * 0.8),
                    c + vec2(r * 0.8, r * 0.1),
                    c + vec2(0.0, r),
                    c + vec2(-r * 0.8, r * 0.1),
                ],
                stroke,
            ));
        }
        Glyph::Switch => {
            let pill = Rect::from_center_size(c, vec2(r * 2.0, r * 1.1));
            painter.rect_stroke(pill, r * 0.55, stroke, StrokeKind::Middle);
            painter.circle_filled(c + vec2(r * 0.45, 0.0), r * 0.3, color);
        }
        Glyph::Weather => {
            painter.circle_stroke(c + vec2(-r * 0.4, r * 0.1), r * 0.4, stroke);
            painter.circle_stroke(c + vec2(r * 0.05, -r * 0.2), r * 0.5, stroke);
            painter.circle_stroke(c + vec2(r * 0.55, r * 0.2), r * 0.3, stroke);
        }
        Glyph::Chevron => {
            painter.add(Shape::line(
                vec![
                    c + vec2(-r * 0.3, -r * 0.6),
                    c + vec2(r * 0.3, 0.0),
                    c + vec2(-r * 0.3, r * 0.6),
                ],
                stroke,
            ));
        }
        Glyph::Download => {
            painter.line_segment([c + vec2(0.0, -r), c + vec2(0.0, r * 0.4)], stroke);
            painter.add(Shape::line(
                vec![
                    c + vec2(-r * 0.5, -r * 0.1),
                    c + vec2(0.0, r * 0.4),
                    c + vec2(r * 0.5, -r * 0.1),
                ],
                stroke,
            ));
            painter.line_segment([c + vec2(-r * 0.9, r), c + vec2(r * 0.9, r)], stroke);
        }
        Glyph::ArrowUp | Glyph::ArrowDown | Glyph::ArrowLeft | Glyph::ArrowRight => {
            let (tip, a, b) = match glyph {
                Glyph::ArrowUp => (vec2(0.0, -1.0), vec2(-1.0, 0.7), vec2(1.0, 0.7)),
                Glyph::ArrowDown => (vec2(0.0, 1.0), vec2(-1.0, -0.7), vec2(1.0, -0.7)),
                Glyph::ArrowLeft => (vec2(-1.0, 0.0), vec2(0.7, -1.0), vec2(0.7, 1.0)),
                _ => (vec2(1.0, 0.0), vec2(-0.7, -1.0), vec2(-0.7, 1.0)),
            };
            painter.add(Shape::convex_polygon(
                vec![c + tip * r, c + a * r, c + b * r],
                color,
                Stroke::NONE,
            ));
        }
    }
}

/// Allocate a square of `size` and paint `glyph` in it (not focusable, no AccessKit node: the
/// text beside it carries the meaning).
pub(crate) fn glyph(ui: &mut Ui, glyph: Glyph, size: f32, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_glyph(ui.painter(), rect, glyph, color);
    }
    response
}

/// Severity of a banner, a card emphasis or a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    /// Neutral information (ink plus the info glyph).
    Info,
    /// Something finished well.
    Success,
    /// Needs attention soon.
    Warning,
    /// Failed or stopped.
    Danger,
}

impl Severity {
    /// The colour role of this severity.
    pub(crate) fn color(self, c: &Colors) -> Color32 {
        match self {
            Self::Info => c.info,
            Self::Success => c.success,
            Self::Warning => c.warning,
            Self::Danger => c.danger,
        }
    }

    /// The glyph of this severity.
    pub(crate) fn glyph(self) -> Glyph {
        match self {
            Self::Info => Glyph::Info,
            Self::Success => Glyph::Success,
            Self::Warning => Glyph::Warning,
            Self::Danger => Glyph::Danger,
        }
    }
}

/// Inline status message in the flow of a form or list: the severity glyph, then `text` in the
/// severity colour, wrapping beside the glyph. The words carry the meaning; glyph and colour
/// repeat it, so the state never relies on colour alone (D2). Styling on `text` (`small`,
/// `strong`) is kept; the glyph matches its line height.
pub(crate) fn status_text(ui: &mut Ui, severity: Severity, text: impl Into<RichText>) -> Response {
    let t = t(ui);
    let color = severity.color(&t.color);
    let text: RichText = text.into();
    let size = ui.fonts_mut(|fonts| text.font_height(fonts, ui.style()));
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = t.space.inline / 2.0;
        glyph(ui, severity.glyph(), size, color);
        ui.add(egui::Label::new(text.color(color)).wrap())
    })
    .inner
}

/// Progress bar with the control radius (never the pill, which turns a small fraction into a
/// circle) and a body-height track. `text` is drawn inside the bar when given; without it the
/// bar shows the percentage.
pub(crate) fn progress(ui: &mut Ui, fraction: f32, text: Option<&str>) -> Response {
    progress_width(ui, fraction, text, None)
}

/// [`progress`] with an explicit width, for bars inside a row.
pub(crate) fn progress_width(
    ui: &mut Ui,
    fraction: f32,
    text: Option<&str>,
    width: Option<f32>,
) -> Response {
    let t = t(ui);
    let mut bar = egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
        .corner_radius(t.shape.radius_control)
        .desired_height(t.text.caption + t.space.inline);
    bar = match text {
        Some(text) => bar.text(text),
        None => bar.show_percentage(),
    };
    if let Some(width) = width {
        bar = bar.desired_width(width);
    }
    ui.add(bar)
}

/// Thin progress bar without text for chrome that has no room for a label (Tonight, job
/// list). Same radius as [`progress`].
pub(crate) fn progress_thin(ui: &mut Ui, fraction: f32, width: Option<f32>) -> Response {
    let t = t(ui);
    // egui draws a dot for zero; nothing done shows an empty track.
    let fill = if fraction > 0.0 {
        t.color.accent
    } else {
        Color32::TRANSPARENT
    };
    let mut bar = egui::ProgressBar::new(fraction.clamp(0.0, 1.0))
        .corner_radius(t.shape.radius_control)
        .fill(fill)
        .desired_height(t.space.inline);
    if let Some(width) = width {
        bar = bar.desired_width(width);
    }
    ui.add(bar)
}

// ---------------------------------------------------------------------------------------------
// Focus ring

/// Whether the last input came from the keyboard, so focus rings show (focus-visible).
fn modality_id() -> Id {
    Id::unique("ferrosky.focus.keyboard")
}

fn ringed_id() -> Id {
    Id::unique("ferrosky.focus.ringed")
}

/// Track whether focus should be visible: keyboard navigation turns rings on, a pointer press
/// turns them off. Call once at the start of every frame.
pub(crate) fn track_focus_modality(ctx: &egui::Context) {
    let change = ctx.input(|input| {
        let mut change = None;
        for event in &input.events {
            match event {
                egui::Event::Key {
                    key:
                        egui::Key::Tab
                        | egui::Key::ArrowUp
                        | egui::Key::ArrowDown
                        | egui::Key::ArrowLeft
                        | egui::Key::ArrowRight
                        | egui::Key::Escape,
                    pressed: true,
                    ..
                } => {
                    change = Some(true);
                }
                egui::Event::PointerButton { pressed: true, .. } | egui::Event::Touch { .. } => {
                    change = Some(false);
                }
                _ => {}
            }
        }
        change
    });
    if let Some(keyboard) = change {
        ctx.data_mut(|data| data.insert_temp(modality_id(), keyboard));
    }
}

/// Whether focus rings are visible now.
pub(crate) fn focus_visible(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(modality_id()))
        .unwrap_or(false)
}

fn paint_ring(painter: &egui::Painter, rect: Rect, t: &Tokens) {
    let s = &t.shape;
    let outset = s.focus_gap + s.focus / 2.0;
    let radius = f32::from(s.radius_control) + outset;
    // Radii are small whole numbers, so the cast cannot truncate.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let radius = CornerRadius::same(radius.round().clamp(0.0, 255.0) as u8);
    painter.rect_stroke(
        rect.expand(outset),
        radius,
        Stroke::new(s.focus, t.color.focus),
        StrokeKind::Middle,
    );
}

/// The one focus ring: 3 pt in the focus role with a 2 pt gap, drawn when `response` has
/// keyboard focus. Every component calls it; [`paint_native_focus`] covers egui's own widgets.
pub(crate) fn focus_ring(ui: &Ui, response: &Response) {
    if response.has_focus() && focus_visible(ui.ctx()) {
        let tokens = t(ui);
        let painter = ui.ctx().layer_painter(response.layer_id);
        paint_ring(&painter, response.rect, &tokens);
        let pass = ui.ctx().cumulative_pass_nr();
        ui.ctx()
            .data_mut(|data| data.insert_temp(ringed_id(), (response.id, pass)));
    }
}

/// Draw the focus ring around a focused native egui widget (buttons, check boxes, sliders,
/// text fields) unless a component already drew it this frame. Call once at the end of a frame.
pub(crate) fn paint_native_focus(ctx: &egui::Context) {
    if !focus_visible(ctx) {
        return;
    }
    let Some(focused) = ctx.memory(egui::Memory::focused) else {
        return;
    };
    let pass = ctx.cumulative_pass_nr();
    let ringed = ctx.data(|data| data.get_temp::<(Id, u64)>(ringed_id()));
    if ringed == Some((focused, pass)) {
        return;
    }
    if let Some(response) = ctx.read_response(focused) {
        let tokens = super::tokens(ctx);
        paint_ring(
            &ctx.layer_painter(response.layer_id),
            response.rect,
            &tokens,
        );
    }
}

pub(crate) fn dashed_rect(painter: &egui::Painter, rect: Rect, stroke: Stroke) {
    let points = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    painter.extend(Shape::dashed_line(&points, stroke, 4.0, 3.0));
}

fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    tokens::mix(b, amount, a)
}

/// A galley wrapped at `width` with every line centred.
fn centred_galley(
    ui: &Ui,
    text: &str,
    style: TextStyle,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    let job = WidgetText::from(text).into_layout_job(
        ui.style(),
        egui::FontSelection::Style(style),
        Align::Center,
    );
    let mut job = std::sync::Arc::unwrap_or_clone(job);
    job.wrap.max_width = width;
    job.halign = Align::Center;
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

fn text_galley(
    ui: &Ui,
    text: &str,
    style: TextStyle,
    wrap: TextWrapMode,
    width: f32,
) -> std::sync::Arc<egui::Galley> {
    WidgetText::from(text).into_galley(ui, Some(wrap), width, style)
}

// ---------------------------------------------------------------------------------------------
// Button

/// Role of a button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ButtonKind {
    /// The one main action of a view.
    Primary,
    /// Ordinary actions.
    Secondary,
    /// Actions that stop hardware or delete data.
    Danger,
    /// Low-emphasis actions in toolbars and rows.
    Quiet,
}

/// Button with every state; use with `ui.add` or `ui.add_enabled`.
#[must_use = "add it with `ui.add`"]
pub(crate) struct Button {
    kind: ButtonKind,
    text: String,
    glyph: Option<Glyph>,
    loading: bool,
    min_width: f32,
    width: Option<f32>,
    max_width: f32,
    min_height: f32,
    accessible_name: Option<String>,
    focusable: bool,
    pad_x: Option<f32>,
    active: bool,
}

impl Button {
    /// A button of `kind` labelled `text`.
    pub(crate) fn new(kind: ButtonKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            glyph: None,
            loading: false,
            min_width: 0.0,
            width: None,
            max_width: f32::INFINITY,
            min_height: 0.0,
            accessible_name: None,
            focusable: true,
            pad_x: None,
            active: false,
        }
    }

    /// The one main action of a view.
    pub(crate) fn primary(text: impl Into<String>) -> Self {
        Self::new(ButtonKind::Primary, text)
    }

    /// An ordinary action.
    pub(crate) fn secondary(text: impl Into<String>) -> Self {
        Self::new(ButtonKind::Secondary, text)
    }

    /// A stop or delete action: at least `button.danger.min` in both directions.
    pub(crate) fn danger(text: impl Into<String>) -> Self {
        Self::new(ButtonKind::Danger, text)
    }

    /// A low-emphasis action.
    pub(crate) fn quiet(text: impl Into<String>) -> Self {
        Self::new(ButtonKind::Quiet, text)
    }

    /// Lead the label with `glyph`.
    pub(crate) fn glyph(mut self, glyph: Glyph) -> Self {
        self.glyph = Some(glyph);
        self
    }

    /// Show the work in progress; the button does not take clicks while loading.
    pub(crate) fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// At least `width` points wide.
    pub(crate) fn min_width(mut self, width: f32) -> Self {
        self.min_width = width;
        self
    }

    /// Exactly `width` points wide (never below the kind's minimum); a label that does not fit
    /// wraps onto centred lines and the button grows in height instead of overflowing.
    pub(crate) fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// At most `width` points wide; a longer label is cut with an ellipsis and stays complete in
    /// the accessible name.
    pub(crate) fn max_width(mut self, width: f32) -> Self {
        self.max_width = width;
        self
    }

    /// At least `height` points high.
    pub(crate) fn min_height(mut self, height: f32) -> Self {
        self.min_height = height;
        self
    }

    /// Horizontal padding in points instead of the theme's, for a button in a cell of fixed
    /// size whose label must stay on one line (the Stop cell of the direction pad).
    pub(crate) fn padding_x(mut self, padding: f32) -> Self {
        self.pad_x = Some(padding);
        self
    }

    /// Leave the button out of the Tab order; a composite widget that owns the keyboard
    /// handling (the direction pad) is the one stop instead. Pressing and holding still work.
    pub(crate) fn skip_tab(mut self) -> Self {
        self.focusable = false;
        self
    }

    /// Paint the button as pressed or selected (the chosen entry of a row of choices, or a
    /// button held down from the keyboard).
    pub(crate) fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Name for screen readers when it should say more than the label (for example the state
    /// of what the button stops).
    pub(crate) fn accessible_name(mut self, name: impl Into<String>) -> Self {
        self.accessible_name = Some(name.into());
        self
    }
}

/// Fill, boundary and text colour of a button in one state.
struct Look {
    fill: Color32,
    stroke: Stroke,
    text: Color32,
    dashed: bool,
}

fn button_look(kind: ButtonKind, t: &Tokens, enabled: bool, hovered: bool, pressed: bool) -> Look {
    use tokens::primitive::red::{R0, R8, R12, R19};
    let c = &t.color;
    let s = &t.shape;
    let night = t.is_night();
    if !enabled {
        return Look {
            fill: Color32::TRANSPARENT,
            stroke: if kind == ButtonKind::Quiet {
                Stroke::NONE
            } else {
                Stroke::new(s.line, c.disabled_line)
            },
            text: c.disabled_ink,
            dashed: night && kind != ButtonKind::Quiet,
        };
    }
    let strong = matches!(kind, ButtonKind::Primary | ButtonKind::Danger);
    if night {
        let r = |level| tokens::red(level, t.ceiling);
        let fill = match (strong, pressed, hovered, kind) {
            (_, true, _, _) => r(R0),
            (true, false, true, _) => r(R12),
            (true, false, false, _) | (false, false, true, _) => r(R19),
            (false, false, false, ButtonKind::Quiet) => Color32::TRANSPARENT,
            (false, false, false, _) => r(R8),
        };
        let stroke = if strong || hovered || pressed {
            Stroke::new(s.emphasis, c.ink)
        } else if kind == ButtonKind::Quiet {
            Stroke::NONE
        } else {
            Stroke::new(s.line, c.line)
        };
        return Look {
            fill,
            stroke,
            text: c.ink,
            dashed: false,
        };
    }
    let step = if pressed {
        0.24
    } else if hovered {
        0.12
    } else {
        0.0
    };
    match kind {
        ButtonKind::Primary => Look {
            fill: mix(c.accent_fill, c.ink, step),
            stroke: Stroke::NONE,
            text: c.on_accent,
            dashed: false,
        },
        ButtonKind::Danger => Look {
            fill: mix(c.danger, c.ink, step),
            stroke: Stroke::NONE,
            text: c.on_danger,
            dashed: false,
        },
        ButtonKind::Secondary => Look {
            fill: if pressed {
                mix(c.hover, c.ink, 0.12)
            } else if hovered {
                c.hover
            } else {
                c.raised
            },
            stroke: Stroke::new(s.line, if hovered || pressed { c.ink } else { c.line }),
            text: c.ink,
            dashed: false,
        },
        ButtonKind::Quiet => Look {
            fill: if pressed {
                mix(c.hover, c.ink, 0.12)
            } else if hovered {
                c.hover
            } else {
                Color32::TRANSPARENT
            },
            stroke: Stroke::NONE,
            text: c.ink,
            dashed: false,
        },
    }
}

impl Widget for Button {
    // Measure and paint the button with the same glyph and loading-indicator offsets.
    #[allow(
        clippy::too_many_lines,
        reason = "one painter measures and draws every button kind"
    )]
    fn ui(self, ui: &mut Ui) -> Response {
        let t = t(ui);
        let strong = matches!(self.kind, ButtonKind::Primary | ButtonKind::Danger);
        let text_style = if strong {
            TextStyle::Name(style::LABEL_STRONG.into())
        } else {
            TextStyle::Button
        };
        // Danger in Night carries its glyph, because every role is the same red there.
        let glyph = self
            .glyph
            .or_else(|| (t.is_night() && self.kind == ButtonKind::Danger).then_some(Glyph::Danger));
        let glyph_size = t.text.label + 2.0;
        let mut pad = ui.spacing().button_padding;
        if let Some(padding) = self.pad_x {
            pad.x = padding;
        }
        let glyph_gap = self.pad_x.unwrap_or(t.space.inline);
        let glyph_width = glyph.map_or(0.0, |_| glyph_size + glyph_gap);
        let loading_width = if self.loading {
            glyph_size + t.space.inline
        } else {
            0.0
        };
        let min_width = match self.kind {
            ButtonKind::Primary => t.size.primary_min_width,
            ButtonKind::Danger => t.size.danger_min,
            _ => t.size.hit_min,
        }
        .max(self.min_width);
        let galley = match self.width {
            Some(width) => centred_galley(
                ui,
                &self.text,
                text_style,
                (width.max(min_width) - 2.0 * pad.x - glyph_width - loading_width).max(0.0),
            ),
            None => text_galley(
                ui,
                &self.text,
                text_style,
                if self.max_width.is_finite() {
                    TextWrapMode::Truncate
                } else {
                    TextWrapMode::Extend
                },
                (self.max_width - 2.0 * pad.x - glyph_width - loading_width).max(0.0),
            ),
        };
        let height = match self.kind {
            ButtonKind::Danger => t.size.control_height.max(t.size.danger_min),
            _ => t.size.control_height,
        }
        .max(self.min_height)
        .max(galley.size().y + 2.0 * pad.y);
        let width = self.width.map_or_else(
            || (galley.size().x + 2.0 * pad.x + glyph_width + loading_width).max(min_width),
            |width| width.max(min_width),
        );
        let sense = if self.loading {
            Sense::hover()
        } else if self.focusable {
            Sense::click()
        } else {
            Sense::CLICK | Sense::DRAG
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let enabled = ui.is_enabled() && !self.loading;
        let name = self.accessible_name.as_deref().unwrap_or(&self.text);
        response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, name));
        if ui.is_rect_visible(rect) {
            let look = button_look(
                self.kind,
                &t,
                enabled || self.loading,
                response.hovered(),
                response.is_pointer_button_down_on() || (self.active && enabled),
            );
            let painter = ui.painter();
            let radius = CornerRadius::same(t.shape.radius_control);
            painter.rect_filled(rect, radius, look.fill);
            if look.dashed {
                dashed_rect(painter, rect.shrink(look.stroke.width / 2.0), look.stroke);
            } else if look.stroke.width > 0.0 {
                painter.rect_stroke(rect, radius, look.stroke, StrokeKind::Inside);
            }
            let content = galley.size().x + glyph_width + loading_width;
            let mut x = rect.center().x - content / 2.0;
            if self.loading {
                let mark = Rect::from_min_size(
                    Pos2::new(x, rect.center().y - glyph_size / 2.0),
                    Vec2::splat(glyph_size),
                );
                if ui.style().animation_time > 0.0 {
                    egui::Spinner::new()
                        .size(glyph_size)
                        .color(look.text)
                        .paint_at(ui, mark);
                } else {
                    paint_glyph(painter, mark, Glyph::Running, look.text);
                }
                x += loading_width;
            }
            if let Some(glyph) = glyph {
                let mark = Rect::from_min_size(
                    Pos2::new(x, rect.center().y - glyph_size / 2.0),
                    Vec2::splat(glyph_size),
                );
                paint_glyph(painter, mark, glyph, look.text);
                x += glyph_width;
            }
            // `rect.min.x` is negative for a centred galley; this places either kind at `x`.
            let pos = Pos2::new(
                x - galley.rect.min.x,
                rect.center().y - galley.size().y / 2.0,
            );
            painter.galley(pos, galley, look.text);
        }
        focus_ring(ui, &response);
        response
    }
}

// ---------------------------------------------------------------------------------------------
// Title

/// Level of a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TitleLevel {
    /// The title of an area or dialog.
    Area,
    /// A section inside an area.
    Section,
}

/// Area or section title, the same everywhere.
pub(crate) fn title(ui: &mut Ui, level: TitleLevel, text: &str) -> Response {
    let t = t(ui);
    let name = match level {
        TitleLevel::Area => style::TITLE,
        TitleLevel::Section => style::SECTION,
    };
    ui.add_space(t.space.inline / 2.0);
    let response = ui.label(
        RichText::new(text)
            .text_style(TextStyle::Name(name.into()))
            .color(t.color.ink),
    );
    ui.add_space(t.space.stack);
    response
}

// ---------------------------------------------------------------------------------------------
// Field

/// Where a field's label sits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FieldLayout {
    /// Label above the input (operate register).
    #[default]
    Above,
    /// Label left of the input (configure register).
    Left,
}

/// Width class of a field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FieldWidth {
    /// Half of `Narrow`: cells of a dense table (counts, gain, offset).
    Compact,
    /// Numbers and short codes.
    Narrow,
    /// Names and values.
    #[default]
    Default,
    /// Paths and long text.
    Wide,
}

/// Space between the frame of a text input and its text.
pub(crate) const INPUT_MARGIN: egui::Margin = egui::Margin::symmetric(4, 2);

/// A number to drag or type. Typing accepts the decimal comma and the decimal point; the display
/// follows the language ([`crate::i18n::format_numbers`]).
pub(crate) fn number_drag<Num: egui::emath::Numeric>(value: &mut Num) -> egui::DragValue<'_> {
    egui::DragValue::new(value).custom_parser(parse_number)
}

/// Read a number typed by the user.
pub(crate) fn parse_number(text: &str) -> Option<f64> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            ',' => '.',
            '\u{2212}' => '-',
            c => c,
        })
        .collect();
    text.parse().ok()
}

/// Single-line text input at the control height of the density, for fields whose label sits
/// elsewhere (grids, rows, toolbars). Use [`Field`] when the label belongs to the input. The
/// placeholder in Night is dimmer than typed text, so a hint never reads as a value.
pub(crate) fn input<'a>(
    ui: &Ui,
    value: &'a mut String,
    width: FieldWidth,
    hint: &str,
) -> egui::TextEdit<'a> {
    let t = t(ui);
    let width = t.size.field_width[match width {
        FieldWidth::Compact | FieldWidth::Narrow => 0,
        FieldWidth::Default => 1,
        FieldWidth::Wide => 2,
    }] * if width == FieldWidth::Compact {
        0.5
    } else {
        1.0
    };
    text_input(ui, value, width, t.size.control_height, hint)
}

fn text_input<'a>(
    ui: &Ui,
    value: &'a mut String,
    width: f32,
    height: f32,
    hint: &str,
) -> egui::TextEdit<'a> {
    let t = t(ui);
    let hint = if t.theme == super::Theme::Night {
        RichText::new(hint).color(tokens::red(tokens::primitive::red::R56, t.ceiling))
    } else {
        RichText::new(hint)
    };
    egui::TextEdit::singleline(value)
        .desired_width(width)
        .min_size(vec2(width, height))
        .align(egui::Align2::LEFT_CENTER)
        .hint_text(hint)
}

/// A labelled input with help and error text below it.
pub(crate) struct Field<'a> {
    label: &'a str,
    help: Option<&'a str>,
    error: Option<&'a str>,
    hint: Option<&'a str>,
    layout: FieldLayout,
    width: FieldWidth,
    read_only: bool,
}

impl<'a> Field<'a> {
    /// A field labelled `label`.
    pub(crate) fn new(label: &'a str) -> Self {
        Self {
            label,
            help: None,
            error: None,
            hint: None,
            layout: FieldLayout::default(),
            width: FieldWidth::default(),
            read_only: false,
        }
    }

    /// Help text below the input.
    pub(crate) fn help(mut self, help: &'a str) -> Self {
        self.help = Some(help);
        self
    }

    /// Error text below the input; the input gets a 2 pt danger boundary.
    pub(crate) fn error(mut self, error: Option<&'a str>) -> Self {
        self.error = error;
        self
    }

    /// Placeholder shown while a text field is empty.
    pub(crate) fn hint(mut self, hint: &'a str) -> Self {
        self.hint = Some(hint);
        self
    }

    /// Label placement.
    pub(crate) fn layout(mut self, layout: FieldLayout) -> Self {
        self.layout = layout;
        self
    }

    /// Width class.
    pub(crate) fn width(mut self, width: FieldWidth) -> Self {
        self.width = width;
        self
    }

    /// Show the value without allowing edits (still focusable and selectable).
    pub(crate) fn read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    fn show(self, ui: &mut Ui, input: impl FnOnce(&mut Ui, f32, f32) -> Response) -> Response {
        let t = t(ui);
        let width = t.size.field_width[match self.width {
            FieldWidth::Compact | FieldWidth::Narrow => 0,
            FieldWidth::Default => 1,
            FieldWidth::Wide => 2,
        }] * if self.width == FieldWidth::Compact {
            0.5
        } else {
            1.0
        };
        let height = t.size.control_height;
        let label = self.label;
        let row = |ui: &mut Ui| {
            let label = ui.label(RichText::new(label).text_style(TextStyle::Button));
            input(ui, width, height).labelled_by(label.id)
        };
        let error = self.error;
        let help = self.help;
        let layout = self.layout;
        // One column for label, input, error and help, whatever the parent layout is.
        let response = ui
            .vertical(|ui| {
                ui.spacing_mut().item_spacing.y = t.space.inline / 2.0;
                let response = match layout {
                    FieldLayout::Above => row(ui),
                    FieldLayout::Left => ui.horizontal(row).inner,
                };
                if error.is_some() {
                    ui.painter().rect_stroke(
                        response.rect,
                        CornerRadius::same(t.shape.radius_control),
                        Stroke::new(t.shape.emphasis, t.color.danger),
                        StrokeKind::Outside,
                    );
                }
                if let Some(error) = error {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = t.space.inline / 2.0;
                        glyph(ui, Glyph::Danger, t.text.caption + 2.0, t.color.danger);
                        ui.label(RichText::new(error).color(t.color.danger));
                    });
                }
                if let Some(help) = help {
                    ui.label(RichText::new(help).small().color(t.color.ink_muted));
                }
                response
            })
            .inner;
        focus_ring(ui, &response);
        response
    }

    /// A single-line text input.
    pub(crate) fn text(self, ui: &mut Ui, value: &mut String) -> Response {
        self.text_options(ui, value, usize::MAX, false)
    }

    /// Single-line field with an input limit and optional secret masking.
    pub(crate) fn text_options(
        self,
        ui: &mut Ui,
        value: &mut String,
        limit: usize,
        secret: bool,
    ) -> Response {
        let read_only = self.read_only;
        let hint = self.hint.unwrap_or_default();
        self.show(ui, |ui, width, height| {
            ui.add(
                text_input(ui, value, width, height, hint)
                    .char_limit(limit)
                    .password(secret)
                    .interactive(!read_only),
            )
        })
    }

    /// A number input with an optional unit and range.
    pub(crate) fn number(
        self,
        ui: &mut Ui,
        value: &mut f64,
        range: std::ops::RangeInclusive<f64>,
        unit: Option<&str>,
    ) -> Response {
        let read_only = self.read_only;
        self.show(ui, |ui, width, height| {
            let mut drag = crate::theme::components::number_drag(value).range(range);
            if let Some(unit) = unit {
                drag = drag.suffix(format!(" {unit}"));
            }
            ui.add_enabled_ui(!read_only, |ui| ui.add_sized([width, height], drag))
                .inner
        })
    }

    /// A choice from `options` (value and its label).
    pub(crate) fn choice<T: PartialEq + Clone>(
        self,
        ui: &mut Ui,
        value: &mut T,
        options: &[(T, &str)],
    ) -> Response {
        let group = ChoiceGroup {
            heading: None,
            items: options
                .iter()
                .map(|(option, label)| ChoiceItem {
                    value: option.clone(),
                    label,
                    unavailable: None,
                })
                .collect(),
        };
        self.choice_grouped(ui, value, &[group])
    }

    /// A choice from `groups`: each group may carry a heading, and an item with a reason is
    /// shown disabled with the reason below it (for example "In use by another server").
    /// While `value` matches no item the closed field shows the `hint` as its placeholder.
    pub(crate) fn choice_grouped<T: PartialEq + Clone>(
        self,
        ui: &mut Ui,
        value: &mut T,
        groups: &[ChoiceGroup<'_, T>],
    ) -> Response {
        let label = self.label;
        let read_only = self.read_only;
        let hint = self.hint.unwrap_or_default();
        self.show(ui, |ui, width, _| {
            let tokens = t(ui);
            let selected = groups
                .iter()
                .flat_map(|group| &group.items)
                .find(|item| item.value == *value)
                .map_or(hint, |item| item.label);
            ui.add_enabled_ui(!read_only, |ui| {
                let combo = if groups.len() > 1 {
                    // egui remembers the popup rectangle. Don't reuse a short scan's
                    // viewport for a longer device list or a larger window.
                    let rows = groups
                        .iter()
                        .map(|group| {
                            group.items.len()
                                + usize::from(group.heading.is_some())
                                + group
                                    .items
                                    .iter()
                                    .filter(|item| item.unavailable.is_some())
                                    .count()
                        })
                        .sum::<usize>();
                    let screen = ui.ctx().content_rect();
                    let top = ui.next_widget_position().y;
                    let row = tokens.size.control_height;
                    let room = (top - screen.top()).max(screen.bottom() - top - row);
                    // Allow eight rows including the empty choice and group heading.
                    let height = (room - tokens.space.stack * 2.)
                        .clamp(row, (row + tokens.space.stack) * 8.);
                    egui::ComboBox::from_id_salt((label, rows, height.to_bits())).height(height)
                } else {
                    egui::ComboBox::from_id_salt(label)
                };
                combo
                    .width(width)
                    .selected_text(selected)
                    .show_ui(ui, |ui| {
                        for (index, group) in groups.iter().enumerate() {
                            if index > 0 {
                                ui.separator();
                            }
                            if let Some(heading) = group.heading {
                                ui.label(
                                    RichText::new(heading).small().color(tokens.color.ink_muted),
                                );
                            }
                            for item in &group.items {
                                let available = item.unavailable.is_none();
                                let response = ui
                                    .add_enabled_ui(available, |ui| {
                                        ui.selectable_label(*value == item.value, item.label)
                                    })
                                    .inner;
                                if let Some(reason) = item.unavailable {
                                    ui.label(
                                        RichText::new(reason).small().color(tokens.color.ink_muted),
                                    );
                                } else if response.clicked() {
                                    *value = item.value.clone();
                                }
                            }
                        }
                    })
                    .response
            })
            .inner
        })
    }
}

/// Give a control without a visible label a name for screen readers.
pub(crate) fn named(response: Response, name: &str) -> Response {
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_label(name));
    response
}

/// One item of a grouped choice.
pub(crate) struct ChoiceItem<'a, T> {
    /// The value the item selects.
    pub(crate) value: T,
    /// The visible label.
    pub(crate) label: &'a str,
    /// Why the item cannot be chosen now; `None` when it can.
    pub(crate) unavailable: Option<&'a str>,
}

/// A run of items under an optional heading.
pub(crate) struct ChoiceGroup<'a, T> {
    /// Heading above the items.
    pub(crate) heading: Option<&'a str>,
    /// The items.
    pub(crate) items: Vec<ChoiceItem<'a, T>>,
}

// ---------------------------------------------------------------------------------------------
// Card

/// Emphasis of a card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CardVariant {
    /// A plain grouping.
    #[default]
    Plain,
    /// A card that carries a status.
    Emphasis(Severity),
}

/// A raised group with an optional title.
pub(crate) struct Card<'a> {
    title: Option<&'a str>,
    variant: CardVariant,
    selected: bool,
    loading: bool,
    fill_width: bool,
}

impl<'a> Card<'a> {
    /// A plain card without a title.
    pub(crate) fn new() -> Self {
        Self {
            title: None,
            variant: CardVariant::Plain,
            selected: false,
            loading: false,
            fill_width: false,
        }
    }

    /// Stretch the card over the available width instead of hugging its content.
    pub(crate) fn fill_width(mut self) -> Self {
        self.fill_width = true;
        self
    }

    /// Title at the top of the card.
    pub(crate) fn title(mut self, title: &'a str) -> Self {
        self.title = Some(title);
        self
    }

    /// Emphasis.
    pub(crate) fn variant(mut self, variant: CardVariant) -> Self {
        self.variant = variant;
        self
    }

    /// Mark the card as the selected one.
    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Show the content as loading (disabled, with a progress mark beside the title).
    pub(crate) fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }

    /// Draw the card around `add_contents`.
    pub(crate) fn show<R>(
        self,
        ui: &mut Ui,
        add_contents: impl FnOnce(&mut Ui) -> R,
    ) -> egui::InnerResponse<R> {
        let t = t(ui);
        let c = &t.color;
        let stroke = if self.selected {
            Stroke::new(t.shape.emphasis, c.accent)
        } else {
            match self.variant {
                CardVariant::Plain => Stroke::new(t.shape.line, c.line_subtle),
                CardVariant::Emphasis(severity) => Stroke::new(t.shape.line, severity.color(c)),
            }
        };
        // Padding is a whole number of points.
        #[allow(clippy::cast_possible_truncation)]
        let padding = t.size.card_padding as i8;
        let mut prepared = egui::Frame::new()
            .fill(c.raised)
            .stroke(stroke)
            .corner_radius(CornerRadius::same(t.shape.radius_card))
            .inner_margin(egui::Margin::same(padding))
            .begin(ui);
        let inner = prepared
            .content_ui
            .vertical(|ui| {
                if self.fill_width {
                    ui.set_width(ui.available_width());
                }
                if self.title.is_some() || self.loading {
                    ui.horizontal(|ui| {
                        if let CardVariant::Emphasis(severity) = self.variant {
                            glyph(ui, severity.glyph(), t.text.section, severity.color(c));
                        }
                        if let Some(text) = self.title {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(text)
                                        .text_style(TextStyle::Name(style::SECTION.into())),
                                )
                                .wrap(),
                            );
                        }
                        if self.loading {
                            if ui.style().animation_time > 0.0 {
                                ui.add(egui::Spinner::new().size(t.text.section).color(c.ink));
                            } else {
                                glyph(ui, Glyph::Running, t.text.section, c.ink);
                            }
                        }
                    });
                    ui.add_space(t.space.inline / 2.0);
                }
                ui.add_enabled_ui(!self.loading, add_contents).inner
            })
            .inner;
        // Focus within: the boundary steps up to the control line colour.
        let focused_inside = ui
            .ctx()
            .memory(egui::Memory::focused)
            .and_then(|id| ui.ctx().read_response(id))
            .is_some_and(|r| prepared.content_ui.min_rect().contains_rect(r.rect));
        if focused_inside && !self.selected {
            prepared.frame.stroke = Stroke::new(t.shape.line, c.line);
        }
        let response = prepared.end(ui);
        egui::InnerResponse::new(inner, response)
    }
}

impl Default for Card<'_> {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------------------------
// Banner

/// Least width for a long text beside the buttons.
const BANNER_TEXT: f32 = 220.0;

/// Result of showing a banner.
pub(crate) struct BannerResponse {
    /// The banner area.
    pub(crate) response: Response,
    /// The action button was pressed.
    pub(crate) action: bool,
    /// The dismiss button was pressed.
    pub(crate) dismissed: bool,
}

/// A message in the flow of a screen: glyph, text and up to two actions.
pub(crate) struct Banner<'a> {
    severity: Severity,
    text: &'a str,
    action: Option<&'a str>,
    dismiss: Option<&'a str>,
}

impl<'a> Banner<'a> {
    /// A banner of `severity` with `text`.
    pub(crate) fn new(severity: Severity, text: &'a str) -> Self {
        Self {
            severity,
            text,
            action: None,
            dismiss: None,
        }
    }

    /// An action button (for example "Retry" or "Undo").
    pub(crate) fn action(mut self, label: &'a str) -> Self {
        self.action = Some(label);
        self
    }

    /// A dismiss button.
    pub(crate) fn dismiss(mut self, label: &'a str) -> Self {
        self.dismiss = Some(label);
        self
    }

    /// Beside the buttons too little room is left for the text: they go below it.
    fn crowded(&self, ui: &Ui, t: &Tokens) -> bool {
        let wide = |text: &str, style: TextStyle| {
            text_galley(ui, text, style, TextWrapMode::Extend, f32::INFINITY)
                .size()
                .x
        };
        let gap = ui.spacing().item_spacing.x;
        let buttons: f32 = [self.action, self.dismiss]
            .into_iter()
            .flatten()
            .map(|label| wide(label, TextStyle::Button) + 2.0 * ui.spacing().button_padding.x + gap)
            .sum();
        let text = wide(self.text, TextStyle::Body).min(BANNER_TEXT);
        buttons > 0.0 && ui.available_width() < t.size.banner_glyph + gap + text + buttons
    }

    /// Draw the banner.
    pub(crate) fn show(self, ui: &mut Ui) -> BannerResponse {
        let t = t(ui);
        let c = &t.color;
        let color = self.severity.color(c);
        // Padding is a whole number of points.
        #[allow(clippy::cast_possible_truncation)]
        let padding = t.size.banner_padding as i8;
        let mut action = false;
        let mut dismissed = false;
        let response = egui::Frame::new()
            .fill(c.raised)
            .stroke(Stroke::new(
                if t.is_night() {
                    t.shape.emphasis
                } else {
                    t.shape.line
                },
                color,
            ))
            .corner_radius(CornerRadius::same(t.shape.radius_control))
            .inner_margin(egui::Margin::same(padding))
            .show(ui, |ui| {
                let text = egui::Label::new(RichText::new(self.text).color(c.ink)).wrap();
                if self.crowded(ui, &t) {
                    ui.horizontal(|ui| {
                        glyph(ui, self.severity.glyph(), t.size.banner_glyph, color);
                        ui.add(text);
                    });
                    ui.horizontal_wrapped(|ui| {
                        if let Some(label) = self.action {
                            action = ui.add(Button::secondary(label)).clicked();
                        }
                        if let Some(label) = self.dismiss {
                            dismissed = ui.add(Button::quiet(label)).clicked();
                        }
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    glyph(ui, self.severity.glyph(), t.size.banner_glyph, color);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if let Some(label) = self.dismiss {
                            dismissed = ui.add(Button::quiet(label)).clicked();
                        }
                        if let Some(label) = self.action {
                            action = ui.add(Button::secondary(label)).clicked();
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(text);
                        });
                    });
                });
            })
            .response;
        // The text label inside carries the AccessKit name; the glyph repeats the severity.
        BannerResponse {
            response,
            action,
            dismissed,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Dialog

/// Width class of a dialog.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DialogSize {
    /// Confirmations.
    Small,
    /// Forms.
    Medium,
    /// Lists and previews.
    Large,
}

/// Result of showing a dialog.
pub(crate) struct DialogResponse<R> {
    /// What the body returned.
    pub(crate) inner: R,
    /// Escape or a backdrop click asked to close it.
    pub(crate) close_requested: bool,
}

/// A blocking dialog on `egui::Modal`: raised tone, card radius, title, body.
pub(crate) struct Dialog<'a> {
    id: Id,
    size: DialogSize,
    title: &'a str,
}

impl<'a> Dialog<'a> {
    /// A dialog with a stable `id`.
    pub(crate) fn new(
        id: impl std::hash::Hash + std::fmt::Debug,
        size: DialogSize,
        title: &'a str,
    ) -> Self {
        Self {
            id: Id::unique(id),
            size,
            title,
        }
    }

    /// Reserve room for the title and a fixed action row below a scrollable form.
    pub(crate) fn scroll_body<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
        let tokens = t(ui);
        // The dialog sits below the top bar with an outer margin and its frame padding; the title is already drawn and one action row follows the form.
        let drawn = ui.cursor().top() - ui.min_rect().top();
        let available = ui.ctx().content_rect().height()
            - crate::shell::top_bar::inset(ui.ctx())
            - 2.0 * tokens.space.region
            - tokens.space.section
            - drawn
            - tokens.size.control_height
            - 2.0 * ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical()
            .max_height(available.max(tokens.size.control_height))
            .auto_shrink([false, true])
            .show(ui, body)
            .inner
    }

    /// Keep a safe close action visible even when the form needs to scroll.
    pub(crate) fn form<R>(
        self,
        ctx: &egui::Context,
        close: &str,
        body: impl FnOnce(&mut Ui) -> R,
    ) -> DialogResponse<R> {
        let mut closed = false;
        let mut result = self.show(ctx, |ui, first| {
            let response = Self::scroll_body(ui, body);
            let button = ui.add(Button::secondary(close));
            if first {
                button.request_focus();
            }
            closed = button.clicked();
            response
        });
        result.close_requested |= closed;
        result
    }

    /// Show the dialog. `body` gets `true` on the first frame it is shown, to place the initial
    /// focus on the safe action.
    pub(crate) fn show<R>(
        self,
        ctx: &egui::Context,
        body: impl FnOnce(&mut Ui, bool) -> R,
    ) -> DialogResponse<R> {
        let t = super::tokens(ctx);
        let c = &t.color;
        let width = t.size.dialog_width[match self.size {
            DialogSize::Small => 0,
            DialogSize::Medium => 1,
            DialogSize::Large => 2,
        }];
        let pass = ctx.cumulative_pass_nr();
        let shown_id = self.id.with("shown");
        let last = ctx.data(|data| data.get_temp::<u64>(shown_id));
        let first_frame = last.is_none_or(|last| last + 1 < pass);
        ctx.data_mut(|data| data.insert_temp(shown_id, pass));
        // Padding is a whole number of points.
        #[allow(clippy::cast_possible_truncation)]
        let padding = t.space.region as i8;
        // Centre the dialog in the room below the top bar, whose STOP button stays visible.
        // An area keeps its last size and never shrinks on its own: after the window gets
        // smaller, measure the dialog again (one invisible frame) so it fits the new window.
        let screen = ctx.content_rect().size();
        let screen_id = self.id.with("screen");
        let resized = ctx
            .data(|data| data.get_temp::<egui::Vec2>(screen_id))
            .is_some_and(|last| last != screen);
        ctx.data_mut(|data| data.insert_temp(screen_id, screen));
        // The measuring frame hides the dialog's widgets, which drops keyboard focus; give it
        // back on the next frame.
        let refocus_id = self.id.with("refocus");
        if resized {
            if let Some(focused) = ctx.memory(egui::Memory::focused) {
                ctx.data_mut(|data| data.insert_temp(refocus_id, focused));
            }
        } else if let Some(focused) = ctx.data(|data| data.get_temp::<Id>(refocus_id)) {
            ctx.data_mut(|data| data.remove::<Id>(refocus_id));
            ctx.memory_mut(|memory| memory.request_focus(focused));
        }
        let area = egui::Modal::default_area(self.id)
            .anchor(
                egui::Align2::CENTER_CENTER,
                egui::vec2(0.0, crate::shell::top_bar::inset(ctx) / 2.0),
            )
            .sizing_pass(resized);
        let modal = egui::Modal::new(self.id)
            .area(area)
            .backdrop_color(Color32::from_black_alpha(if t.is_night() {
                200
            } else {
                120
            }))
            .frame(
                egui::Frame::new()
                    .fill(c.raised)
                    .stroke(Stroke::new(t.shape.line, c.line))
                    .corner_radius(CornerRadius::same(t.shape.radius_card))
                    .inner_margin(egui::Margin::same(padding)),
            )
            .show(ctx, |ui| {
                let limit = ctx.content_rect().width() - 3.0 * t.space.region;
                ui.set_width(width.min(limit.max(t.size.control_height)));
                title(ui, TitleLevel::Area, self.title);
                body(ui, first_frame)
            });
        DialogResponse {
            close_requested: modal.should_close(),
            inner: modal.inner,
        }
    }
}

/// Responses of the two dialog actions.
pub(crate) struct DialogActions {
    /// The committing action (primary or danger).
    pub(crate) commit: Response,
    /// The safe action (keep, cancel).
    pub(crate) safe: Response,
}

/// The two actions of a dialog, right-aligned in the platform order (macOS: commit last;
/// Windows and Linux: commit first). Focus starts on the safe action on the first frame.
pub(crate) fn dialog_actions(
    ui: &mut Ui,
    commit: Button,
    safe: Button,
    first_frame: bool,
) -> DialogActions {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    let (commit, safe) = ui
        .with_layout(Layout::right_to_left(Align::Center), |ui| {
            if mac {
                let commit = ui.add(commit);
                let safe = ui.add(safe);
                (commit, safe)
            } else {
                let safe = ui.add(safe);
                let commit = ui.add(commit);
                (commit, safe)
            }
        })
        .inner;
    if first_frame {
        safe.request_focus();
    }
    DialogActions { commit, safe }
}

// ---------------------------------------------------------------------------------------------
// Status chip

/// State a chip, rail row or device shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    /// Not started.
    Idle,
    /// Running now.
    Running,
    /// Finished.
    Done,
    /// Waits for the user.
    NeedsYou,
    /// Failed.
    Failed,
    /// Not connected.
    Offline,
}

impl Status {
    /// The drawn mark of this state.
    pub(crate) fn glyph(self) -> Glyph {
        match self {
            Self::Idle => Glyph::Idle,
            Self::Running => Glyph::Running,
            Self::Done => Glyph::Success,
            Self::NeedsYou => Glyph::Warning,
            Self::Failed => Glyph::Danger,
            Self::Offline => Glyph::Offline,
        }
    }

    /// The colour role of this state.
    pub(crate) fn color(self, c: &Colors) -> Color32 {
        match self {
            Self::Idle | Self::Offline => c.ink_muted,
            Self::Running => c.accent,
            Self::Done => c.success,
            Self::NeedsYou => c.warning,
            Self::Failed => c.danger,
        }
    }
}

/// Pill with a glyph and words; static or clickable.
#[must_use = "add it with `ui.add`"]
pub(crate) struct Chip<'a> {
    status: Status,
    label: &'a str,
    compact: Option<&'a str>,
    clickable: bool,
    max_width: f32,
}

impl<'a> Chip<'a> {
    /// A static chip; `label` says the state in words.
    pub(crate) fn new(status: Status, label: &'a str) -> Self {
        Self {
            status,
            label,
            compact: None,
            clickable: false,
            max_width: f32::INFINITY,
        }
    }

    /// Alternate wording if the full label would be truncated.
    pub(crate) fn compact_label(mut self, label: &'a str) -> Self {
        self.compact = Some(label);
        self
    }

    /// Make the chip a button.
    pub(crate) fn clickable(mut self, clickable: bool) -> Self {
        self.clickable = clickable;
        self
    }

    /// Limit the painted label while retaining the full accessible name.
    pub(crate) fn max_width(mut self, width: f32) -> Self {
        self.max_width = width;
        self
    }
}

impl Widget for Chip<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let t = t(ui);
        let c = &t.color;
        let glyph_size = t.text.label;
        let chrome = glyph_size + t.space.inline + 2.0 * t.space.stack;
        let layout = |label: &str| {
            text_galley(
                ui,
                label,
                TextStyle::Button,
                TextWrapMode::Truncate,
                (self.max_width - chrome).max(0.0),
            )
        };
        let mut galley = layout(self.label);
        let truncated = galley.elided;
        if truncated && let Some(short) = self.compact {
            galley = layout(short);
        }
        let height = if self.clickable {
            t.size.chip_height.max(t.size.hit_min)
        } else {
            t.size.chip_height
        };
        let width = galley.size().x + chrome;
        let sense = if self.clickable {
            Sense::click()
        } else {
            Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
        let enabled = ui.is_enabled();
        let label = self.label.to_owned();
        let clickable = self.clickable;
        response.widget_info(|| {
            WidgetInfo::labeled(
                if clickable { Role::Button } else { Role::Label },
                enabled,
                &label,
            )
        });
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let pill = Rect::from_center_size(rect.center(), vec2(width, t.size.chip_height));
            let radius = CornerRadius::same(t.shape.radius_pill);
            let hovered = self.clickable && response.hovered();
            let pressed = self.clickable && response.is_pointer_button_down_on();
            let fill = if pressed {
                mix(c.hover, c.ink, 0.12)
            } else if hovered {
                c.hover
            } else {
                c.raised
            };
            let status_color = if enabled {
                self.status.color(c)
            } else {
                c.disabled_ink
            };
            painter.rect_filled(pill, radius, fill);
            painter.rect_stroke(
                pill,
                radius,
                Stroke::new(t.shape.line, status_color),
                StrokeKind::Inside,
            );
            let mark = Rect::from_min_size(
                Pos2::new(
                    pill.left() + t.space.stack,
                    pill.center().y - glyph_size / 2.0,
                ),
                Vec2::splat(glyph_size),
            );
            paint_glyph(painter, mark, self.status.glyph(), status_color);
            let text_color = if enabled { c.ink } else { c.disabled_ink };
            painter.galley(
                Pos2::new(
                    mark.right() + t.space.inline,
                    pill.center().y - galley.size().y / 2.0,
                ),
                galley,
                text_color,
            );
        }
        focus_ring(ui, &response);
        if truncated {
            response.on_hover_text(self.label)
        } else {
            response
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tree row

/// Result of showing a tree row.
pub(crate) struct RowResponse {
    /// The row.
    pub(crate) response: Response,
    /// The caret was clicked, or Left or Right asked to collapse or expand it.
    pub(crate) toggled: bool,
}

/// One row of a tree or list: indent, caret, running mark, label and trailing text.
pub(crate) struct TreeRow<'a> {
    depth: usize,
    label: &'a str,
    state: Option<&'a str>,
    trailing: Option<&'a str>,
    expanded: Option<bool>,
    selected: bool,
    running: bool,
    dragging: bool,
}

impl<'a> TreeRow<'a> {
    /// A row at `depth` labelled `label`.
    pub(crate) fn new(depth: usize, label: &'a str) -> Self {
        Self {
            depth,
            label,
            state: None,
            trailing: None,
            expanded: None,
            selected: false,
            running: false,
            dragging: false,
        }
    }

    /// The row has children and is open (`true`) or closed (`false`).
    pub(crate) fn expanded(mut self, expanded: bool) -> Self {
        self.expanded = Some(expanded);
        self
    }

    /// The row is the selected one.
    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The row's item runs now; `state` names it in words for screen readers.
    pub(crate) fn running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }

    /// State in words, appended to the accessible name ("running", "failed").
    pub(crate) fn state(mut self, state: &'a str) -> Self {
        self.state = Some(state);
        self
    }

    /// Right-aligned secondary text.
    pub(crate) fn trailing(mut self, trailing: &'a str) -> Self {
        self.trailing = Some(trailing);
        self
    }

    /// The row is being dragged.
    pub(crate) fn dragging(mut self, dragging: bool) -> Self {
        self.dragging = dragging;
        self
    }

    /// Draw the row across the available width.
    #[allow(clippy::too_many_lines, reason = "one painter for a device row")]
    pub(crate) fn show(self, ui: &mut Ui) -> RowResponse {
        let t = t(ui);
        let height = t.size.tree_row;
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        let enabled = ui.is_enabled();
        let name = match self.state {
            Some(state) => format!("{}, {state}", self.label),
            None => self.label.to_owned(),
        };
        let selected = self.selected;
        response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, &name));
        let indent = t.space.section;
        #[allow(clippy::cast_precision_loss)]
        let left = rect.left() + t.space.inline + self.depth as f32 * indent;
        let caret = Rect::from_min_size(
            Pos2::new(left, rect.center().y - t.size.control_icon / 2.0),
            Vec2::splat(t.size.control_icon),
        );
        let mut toggled = false;
        if self.expanded.is_some() {
            if response.clicked()
                && response
                    .interact_pointer_pos()
                    .is_some_and(|pos| caret.expand(t.space.inline / 2.0).contains(pos))
            {
                toggled = true;
            }
            if response.has_focus() {
                let (left_key, right_key) = ui.input(|input| {
                    (
                        input.key_pressed(egui::Key::ArrowLeft),
                        input.key_pressed(egui::Key::ArrowRight),
                    )
                });
                toggled |= (self.expanded == Some(true) && left_key)
                    || (self.expanded == Some(false) && right_key);
            }
        }
        if ui.is_rect_visible(rect) {
            self.paint(ui, &t, rect, caret, enabled && response.hovered());
        }
        focus_ring(ui, &response);
        RowResponse { response, toggled }
    }

    fn paint(&self, ui: &Ui, t: &Tokens, rect: Rect, caret: Rect, hovered: bool) {
        let c = &t.color;
        let enabled = ui.is_enabled();
        let height = rect.height();
        {
            let painter = ui.painter();
            let radius = CornerRadius::same(t.shape.radius_control);
            let fill = if self.selected {
                c.selection
            } else if hovered || self.dragging {
                c.hover
            } else {
                Color32::TRANSPARENT
            };
            painter.rect_filled(rect, radius, fill);
            if self.selected {
                if t.is_night() {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(t.shape.emphasis, c.ink),
                        StrokeKind::Inside,
                    );
                } else {
                    let bar = Rect::from_min_size(rect.min, vec2(t.shape.emphasis * 1.5, height));
                    painter.rect_filled(bar, 0.0, c.accent);
                }
            }
            if self.dragging {
                dashed_rect(
                    painter,
                    rect.shrink(1.0),
                    Stroke::new(t.shape.line, c.accent),
                );
            }
            let ink = if !enabled {
                c.disabled_ink
            } else if self.selected {
                c.on_selection
            } else {
                c.ink
            };
            if let Some(open) = self.expanded {
                let k = caret.shrink(caret.width() * 0.3);
                let points = if open {
                    vec![k.left_top(), k.right_top(), k.center_bottom()]
                } else {
                    vec![k.left_top(), k.right_center(), k.left_bottom()]
                };
                painter.add(Shape::convex_polygon(points, ink, Stroke::NONE));
            }
            let mut x = caret.right() + t.space.inline;
            if self.running {
                let mark = Rect::from_min_size(
                    Pos2::new(x, rect.center().y - t.text.body / 2.0),
                    Vec2::splat(t.text.body),
                );
                paint_glyph(
                    painter,
                    mark,
                    Glyph::Running,
                    if enabled { c.accent } else { ink },
                );
                x = mark.right() + t.space.inline;
            }
            let trailing = self.trailing.map(|text| {
                text_galley(
                    ui,
                    text,
                    TextStyle::Small,
                    TextWrapMode::Truncate,
                    rect.width() / 3.0,
                )
            });
            let trailing_width = trailing
                .as_ref()
                .map_or(0.0, |g| g.size().x + t.space.stack);
            let label = text_galley(
                ui,
                self.label,
                TextStyle::Body,
                TextWrapMode::Truncate,
                (rect.right() - trailing_width - x - t.space.inline).max(0.0),
            );
            painter.galley(
                Pos2::new(x, rect.center().y - label.size().y / 2.0),
                label,
                ink,
            );
            if let Some(galley) = trailing {
                let muted = if self.selected { ink } else { c.ink_muted };
                painter.galley(
                    Pos2::new(
                        rect.right() - t.space.inline - galley.size().x,
                        rect.center().y - galley.size().y / 2.0,
                    ),
                    galley,
                    if enabled { muted } else { c.disabled_ink },
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Readout

/// Freshness and severity of a readout.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ReadoutState {
    /// Current and fine.
    #[default]
    Normal,
    /// Old value (no recent update).
    Stale,
    /// Outside the comfortable range.
    Warning,
    /// The source failed.
    Failed,
}

/// A live value in the mono face, large, with a small label above it.
#[must_use = "add it with `ui.add`"]
pub(crate) struct Readout<'a> {
    label: &'a str,
    value: &'a str,
    unit: Option<&'a str>,
    note: Option<&'a str>,
    state: ReadoutState,
}

impl<'a> Readout<'a> {
    /// `value` labelled `label`.
    pub(crate) fn new(label: &'a str, value: &'a str) -> Self {
        Self {
            label,
            value,
            unit: None,
            note: None,
            state: ReadoutState::Normal,
        }
    }

    /// Unit after the value.
    pub(crate) fn unit(mut self, unit: &'a str) -> Self {
        self.unit = Some(unit);
        self
    }

    /// Freshness or severity.
    pub(crate) fn state(mut self, state: ReadoutState) -> Self {
        self.state = state;
        self
    }

    /// Words below the value (for example why it is stale).
    pub(crate) fn note(mut self, note: &'a str) -> Self {
        self.note = Some(note);
        self
    }
}

impl Widget for Readout<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let t = t(ui);
        let c = t.color;
        let value_color = match self.state {
            // Readouts are large text, so the 3:1 boundary red (3.24:1) still reads.
            ReadoutState::Stale if t.is_night() => c.line,
            ReadoutState::Stale => c.ink_muted,
            _ => c.ink,
        };
        // In a wrapping row the readout must move to the next row as a whole: the row only
        // learns the width of a vertical block after it is drawn, so measure it first.
        if ui.layout().main_wrap() {
            let width = |text: RichText, style: TextStyle| {
                egui::WidgetText::from(text)
                    .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, style)
                    .size()
                    .x
            };
            let label = width(RichText::new(self.label).small(), TextStyle::Small);
            let mut value = width(
                RichText::new(self.value).text_style(TextStyle::Name(style::READOUT.into())),
                TextStyle::Body,
            );
            if let Some(unit) = self.unit {
                value += t.space.inline / 2.0 + width(RichText::new(unit), TextStyle::Body);
            }
            let row_started = ui.available_size_before_wrap().x < ui.max_rect().width() - 1.0;
            if row_started && ui.available_size_before_wrap().x < label.max(value) {
                ui.end_row();
            }
        }
        let inner = ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(RichText::new(self.label).small().color(c.ink_muted));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = t.space.inline / 2.0;
                ui.label(
                    RichText::new(self.value)
                        .text_style(TextStyle::Name(style::READOUT.into()))
                        .color(value_color),
                );
                if let Some(unit) = self.unit {
                    ui.label(RichText::new(unit).color(c.ink_muted));
                }
                match self.state {
                    ReadoutState::Warning => {
                        glyph(ui, Glyph::Warning, t.text.section, c.warning);
                    }
                    ReadoutState::Failed => {
                        glyph(ui, Glyph::Danger, t.text.section, c.danger);
                    }
                    ReadoutState::Normal | ReadoutState::Stale => {}
                }
            });
            if let Some(note) = self.note {
                ui.label(RichText::new(note).small().color(c.ink_muted));
            }
        });
        let mut name = format!("{} {}", self.label, self.value);
        if let Some(unit) = self.unit {
            name.push(' ');
            name.push_str(unit);
        }
        if let Some(note) = self.note {
            name.push_str(", ");
            name.push_str(note);
        }
        let response = inner.response;
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, &name));
        response
    }
}

// ---------------------------------------------------------------------------------------------
// Check

/// A check box with a label that wraps in the rest of the row. The whole row, at least `hit_min`
/// high, is the hit target. In a row that wraps it is as wide as its label and stands beside the
/// other controls.
#[must_use = "add it with `ui.add`"]
pub(crate) struct Check<'a> {
    checked: &'a mut bool,
    label: &'a str,
}

impl<'a> Check<'a> {
    /// A check box bound to `checked`, labelled `label`.
    pub(crate) fn new(checked: &'a mut bool, label: &'a str) -> Self {
        Self { checked, label }
    }
}

impl Widget for Check<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let t = t(ui);
        let c = &t.color;
        let icon = t.size.control_icon;
        let in_a_row = ui.layout().is_horizontal() && ui.layout().main_wrap();
        let room = if in_a_row {
            ui.max_rect().width()
        } else {
            ui.available_width()
        };
        let wrap = (room - icon - t.space.inline).max(0.0);
        let galley = text_galley(ui, self.label, TextStyle::Body, TextWrapMode::Wrap, wrap);
        let width = if in_a_row {
            icon + t.space.inline + galley.size().x
        } else {
            room
        };
        let height = t
            .size
            .hit_min
            .max(galley.size().y + t.space.inline)
            .max(icon);
        let (rect, mut response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
        if response.clicked() {
            *self.checked = !*self.checked;
            response.mark_changed();
        }
        let enabled = ui.is_enabled();
        let checked = *self.checked;
        let label = self.label;
        response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, checked, label));
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let mark = Rect::from_min_size(
                Pos2::new(rect.left(), rect.top() + (height - icon) / 2.0),
                Vec2::splat(icon),
            );
            let radius = CornerRadius::same(t.shape.radius_control.min(4));
            let hovered = enabled && response.hovered();
            let fill = if checked && enabled {
                c.accent_fill
            } else if hovered {
                c.hover
            } else {
                c.raised
            };
            painter.rect_filled(mark, radius, fill);
            if !enabled && t.is_night() {
                dashed_rect(painter, mark, Stroke::new(t.shape.line, c.disabled_line));
            } else {
                let line = if !enabled {
                    c.disabled_line
                } else if hovered {
                    c.ink
                } else {
                    c.line
                };
                painter.rect_stroke(
                    mark,
                    radius,
                    Stroke::new(t.shape.line, line),
                    StrokeKind::Inside,
                );
            }
            if checked {
                let tick = if enabled { c.on_accent } else { c.disabled_ink };
                let m = mark.center();
                let k = icon / 4.0;
                painter.add(Shape::line(
                    vec![
                        m + vec2(-k, 0.0),
                        m + vec2(-k * 0.3, k * 0.8),
                        m + vec2(k, -k * 0.7),
                    ],
                    Stroke::new(t.shape.emphasis, tick),
                ));
            }
            let ink = if enabled { c.ink } else { c.disabled_ink };
            painter.galley(
                Pos2::new(
                    mark.right() + t.space.inline,
                    rect.center().y - galley.size().y / 2.0,
                ),
                galley,
                ink,
            );
        }
        focus_ring(ui, &response);
        response
    }
}

// ---------------------------------------------------------------------------------------------
// Thumbnail tile

/// A small preview with caption lines: a texture, or a mark while it loads or failed.
///
/// The default layout is a full-width row (thumbnail left, captions right); `stacked` draws a
/// `size.thumb` wide tile with the captions below.
#[must_use = "show it with `show`"]
pub(crate) struct ThumbnailTile<'a> {
    texture: Option<&'a egui::TextureHandle>,
    captions: &'a [&'a str],
    name: &'a str,
    selected: bool,
    state: TileState,
    stacked: bool,
}

/// What the thumbnail area of a tile shows besides the texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TileState {
    Ready,
    Loading,
    Failed,
}

impl<'a> ThumbnailTile<'a> {
    /// A tile with `captions` (the first is the main line); `name` is the accessible name.
    pub(crate) fn new(captions: &'a [&'a str], name: &'a str) -> Self {
        Self {
            texture: None,
            captions,
            name,
            selected: false,
            state: TileState::Ready,
            stacked: false,
        }
    }

    /// The image to show (tinted for the theme).
    pub(crate) fn texture(mut self, texture: Option<&'a egui::TextureHandle>) -> Self {
        self.texture = texture;
        self
    }

    /// The tile is the selected one.
    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// The image is still coming.
    pub(crate) fn loading(mut self, loading: bool) -> Self {
        if loading {
            self.state = TileState::Loading;
        }
        self
    }

    /// The image could not be made (wins over loading).
    pub(crate) fn failed(mut self, failed: bool) -> Self {
        if failed {
            self.state = TileState::Failed;
        }
        self
    }

    /// Thumbnail above the captions in a `size.thumb` wide tile.
    pub(crate) fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }

    fn captions_galleys(&self, ui: &Ui, width: f32) -> Vec<std::sync::Arc<egui::Galley>> {
        self.captions
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let style = if index == 0 {
                    TextStyle::Body
                } else {
                    TextStyle::Small
                };
                text_galley(ui, text, style, TextWrapMode::Truncate, width.max(0.0))
            })
            .collect()
    }

    /// Draw the tile.
    #[allow(
        clippy::too_many_lines,
        reason = "measure and paint share the geometry"
    )]
    pub(crate) fn show(self, ui: &mut Ui) -> Response {
        let t = t(ui);
        let c = &t.color;
        let pad = t.space.inline;
        let caption_gap = t.space.inline / 2.0;
        let (size, thumb, text_x, text_width) = if self.stacked {
            let side = t.size.thumb;
            let thumb = vec2(side - 2.0 * pad, (side - 2.0 * pad) * 0.75);
            (vec2(side, 0.0), thumb, pad, side - 2.0 * pad)
        } else {
            let width = ui.available_width();
            let height = t.size.tree_row.max(t.size.hit_min);
            let thumb = vec2((height - 2.0 * pad) * 4.0 / 3.0, height - 2.0 * pad);
            let x = 2.0 * pad + thumb.x;
            (vec2(width, height), thumb, x, width - x - pad)
        };
        let galleys = self.captions_galleys(ui, text_width);
        let text_height: f32 = galleys.iter().map(|g| g.size().y + caption_gap).sum();
        let size = if self.stacked {
            vec2(size.x, 3.0 * pad + thumb.y + text_height)
        } else {
            vec2(size.x, size.y.max(text_height + 2.0 * pad))
        };
        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
        let enabled = ui.is_enabled();
        let selected = self.selected;
        let name = self.name;
        response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, name));
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let radius = CornerRadius::same(t.shape.radius_control);
            let hovered = enabled && response.hovered();
            let fill = if self.selected {
                c.selection
            } else if hovered {
                c.hover
            } else {
                Color32::TRANSPARENT
            };
            painter.rect_filled(rect, radius, fill);
            if self.selected {
                painter.rect_stroke(
                    rect,
                    radius,
                    Stroke::new(
                        t.shape.emphasis,
                        if t.is_night() { c.ink } else { c.accent },
                    ),
                    StrokeKind::Inside,
                );
            }
            let frame = Rect::from_min_size(rect.min + vec2(pad, pad), thumb);
            painter.rect_filled(frame, radius, c.viewport);
            painter.rect_stroke(
                frame,
                radius,
                Stroke::new(t.shape.line, c.line_subtle),
                StrokeKind::Inside,
            );
            if let Some(texture) = self.texture.filter(|_| self.state != TileState::Failed) {
                let natural = texture.resolution_vec2();
                let scale = (thumb.x / natural.x.max(1.0)).min(thumb.y / natural.y.max(1.0));
                let image = Rect::from_center_size(frame.center(), natural * scale);
                painter.image(
                    texture.id(),
                    image,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    c.texture_tint(),
                );
            } else if self.state == TileState::Failed {
                let mark = Rect::from_center_size(frame.center(), Vec2::splat(t.size.control_icon));
                paint_glyph(painter, mark, Glyph::Danger, c.danger);
            } else if self.state == TileState::Loading {
                let mark = Rect::from_center_size(frame.center(), Vec2::splat(t.size.control_icon));
                if ui.style().animation_time > 0.0 {
                    egui::Spinner::new()
                        .size(t.size.control_icon)
                        .color(c.ink_muted)
                        .paint_at(ui, mark);
                } else {
                    paint_glyph(painter, mark, Glyph::Running, c.ink_muted);
                }
            }
            let ink = if !enabled {
                c.disabled_ink
            } else if self.selected {
                c.on_selection
            } else {
                c.ink
            };
            let mut y = if self.stacked {
                frame.bottom() + pad
            } else {
                rect.center().y - (text_height - caption_gap) / 2.0
            };
            for (index, galley) in galleys.into_iter().enumerate() {
                let height = galley.size().y;
                let color = if index == 0 || self.selected {
                    ink
                } else {
                    c.ink_muted
                };
                painter.galley(
                    Pos2::new(rect.left() + text_x, y),
                    galley,
                    if enabled { color } else { c.disabled_ink },
                );
                y += height + caption_gap;
            }
        }
        focus_ring(ui, &response);
        response
    }
}

// ---------------------------------------------------------------------------------------------
// Device row

/// One device in the Rig list: kind mark, name, a second line with the state in words, and the
/// state mark at the right. Same geometry and selection look as [`TreeRow`].
#[must_use = "show it with `show`"]
pub(crate) struct DeviceRow<'a> {
    kind: Glyph,
    name: &'a str,
    detail: &'a str,
    status: Option<Status>,
    state_words: &'a str,
    value: &'a str,
    selected: bool,
}

impl<'a> DeviceRow<'a> {
    /// A row for a device of `kind` named `name`; `detail` says its state in words.
    pub(crate) fn new(kind: Glyph, name: &'a str, detail: &'a str, status: Status) -> Self {
        Self {
            kind,
            name,
            detail,
            status: Some(status),
            state_words: "",
            value: "",
            selected: false,
        }
    }

    /// A live value or the state in words, at the right in place of the state mark.
    pub(crate) fn value(mut self, value: &'a str) -> Self {
        self.value = value;
        self
    }

    /// The state in words for the screen reader name ("Mount, connected, EQ6-R Pro").
    pub(crate) fn state_words(mut self, words: &'a str) -> Self {
        self.state_words = words;
        self
    }

    /// Draw no state mark: nothing is chosen for this row yet.
    pub(crate) fn without_state(mut self) -> Self {
        self.status = None;
        self
    }

    /// The row is the selected one.
    pub(crate) fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Draw the row across the available width.
    #[allow(clippy::too_many_lines, reason = "one painter for a device row")]
    pub(crate) fn show(self, ui: &mut Ui) -> Response {
        let t = t(ui);
        let c = &t.color;
        let pad = t.space.inline;
        let two_lines = t.text.body + t.text.caption + t.space.inline / 2.0 + 2.0 * pad;
        let height = t.size.tree_row.max(two_lines).max(t.size.hit_min);
        let (rect, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        let enabled = ui.is_enabled();
        let selected = self.selected;
        let name = [self.name, self.state_words, self.detail, self.value]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, &name));
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let radius = CornerRadius::same(t.shape.radius_control);
            let fill = if self.selected {
                c.selection
            } else if enabled && response.hovered() {
                c.hover
            } else {
                Color32::TRANSPARENT
            };
            painter.rect_filled(rect, radius, fill);
            if self.selected {
                if t.is_night() {
                    painter.rect_stroke(
                        rect,
                        radius,
                        Stroke::new(t.shape.emphasis, c.ink),
                        StrokeKind::Inside,
                    );
                } else {
                    let bar = Rect::from_min_size(rect.min, vec2(t.shape.emphasis * 1.5, height));
                    painter.rect_filled(bar, 0.0, c.accent);
                }
            }
            let ink = if !enabled {
                c.disabled_ink
            } else if self.selected {
                c.on_selection
            } else {
                c.ink
            };
            let muted = if !enabled {
                c.disabled_ink
            } else if self.selected {
                c.on_selection
            } else {
                c.ink_muted
            };
            let icon = Rect::from_min_size(
                Pos2::new(
                    rect.left() + pad,
                    rect.center().y - t.size.control_icon / 2.0,
                ),
                Vec2::splat(t.size.control_icon),
            );
            paint_glyph(painter, icon, self.kind, ink);
            let state = Rect::from_min_size(
                Pos2::new(
                    rect.right() - pad - t.text.label,
                    rect.center().y - t.text.label / 2.0,
                ),
                Vec2::splat(t.text.label),
            );
            let x = icon.right() + pad;
            let mut right = state.left();
            let mut value = None;
            if let Some(status) = self.status {
                let state_color = if enabled {
                    status.color(c)
                } else {
                    c.disabled_ink
                };
                if self.value.is_empty() {
                    paint_glyph(painter, state, status.glyph(), state_color);
                } else {
                    let galley = text_galley(
                        ui,
                        self.value,
                        TextStyle::Small,
                        TextWrapMode::Truncate,
                        (rect.right() - pad - x) / 2.0,
                    );
                    right = rect.right() - pad - galley.size().x;
                    value = Some((galley, state_color));
                }
            }
            let width = (right - pad - x).max(0.0);
            let first = text_galley(
                ui,
                self.name,
                TextStyle::Body,
                TextWrapMode::Truncate,
                if value.is_some() {
                    // The value stands in the second line.
                    rect.right() - pad - x
                } else {
                    width
                },
            );
            let second = text_galley(
                ui,
                self.detail,
                TextStyle::Small,
                TextWrapMode::Truncate,
                width,
            );
            let gap = t.space.inline / 2.0;
            let top = rect.center().y - (first.size().y + gap + second.size().y) / 2.0;
            let second_y = top + first.size().y + gap;
            painter.galley(Pos2::new(x, top), first, ink);
            painter.galley(Pos2::new(x, second_y), second, muted);
            if let Some((value, color)) = value {
                painter.galley(Pos2::new(right, second_y), value, color);
            }
        }
        focus_ring(ui, &response);
        response
    }
}

/// Access to private drawing decisions for the theme tests.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::{ButtonKind, Color32, Tokens, button_look};

    /// Fill, boundary colour and text colour of a button in one state.
    pub(crate) fn look(
        kind: ButtonKind,
        tokens: &Tokens,
        enabled: bool,
        hovered: bool,
        pressed: bool,
    ) -> (Color32, Color32, Color32) {
        let look = button_look(kind, tokens, enabled, hovered, pressed);
        (look.fill, look.stroke.color, look.text)
    }
}
