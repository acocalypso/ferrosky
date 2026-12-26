// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Options.xaml
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/TPAPAVM.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Converters/ClipToScaleConverter.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Converters/ErrorDetailToClipPathSegmentCollectionConverter.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Converters/PointToCircleParameterConverter.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Converters/AddToDoubleConverter.cs
// Copyright (c) the nina.plugin.polaralignment authors

//! The TPPA-style polar alignment view: the frame cropped and zoomed to the correction region,
//! the altitude, azimuth and total error lines, the target rings, the error gauge and the table
//! of current and initial errors with the direction in words.
//!
//! This ports the presentation of the `TPAPAVM` data template (`Options.xaml`) and its
//! converters. The solver geometry comes from the daemon ([`PolarOverlayDto`]); the view only
//! maps it to the screen. The lines carry three styles (altitude solid, azimuth dashed, total
//! thick) so the Night theme, which has red only, keeps them apart by stroke and luminance.

use super::Language;
use crate::i18n::tr;
use crate::theme::components::{Banner, Severity};
use crate::theme::tokens::Tokens;
use eframe::egui::{
    self, Align2, CornerRadius, FontId, Margin, Painter, Pos2, Rect, RichText, Sense, Shape,
    Stroke, StrokeKind, Vec2,
};
use ferrosky_proto::polar::{
    PolarCorrectionDto, PolarMeasurementEvent, PolarMeasurementStatus, PolarOverlayDto,
};

/// Margin around the error lines that stays visible in the zoomed view, in sensor pixels
/// (`ErrorDetailToClipPathSegmentCollectionConverter`: the clip grows by 100 px each side).
pub(super) const CROP_MARGIN_PX: f64 = 100.0;

/// Half length of the cross that marks the starting point, in sensor pixels (`AddToDoubleConverter`
/// parameters of the "X Starting point" lines).
pub(super) const START_CROSS_PX: f64 = 10.0;

/// Radii of the target rings in arcseconds: 30 arcsec solid, 1 arcmin dashed, 5 arcmin dotted
/// (`PointToCircleParameterConverter` parameters of the three "Destination Circle" ellipses).
pub(super) const RING_ARCSEC: [f64; 3] = [30.0, 60.0, 300.0];

/// The outer zone of the gauge, in arcminutes: the 5 arcmin ring.
pub(super) const FAR_ARCMIN: f64 = 5.0;

/// The smallest plate scale the ring conversion accepts ("Prevent zero" in the converter).
const MIN_SCALE: f64 = 0.001;

/// An axis-aligned region of the sensor, in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Region {
    pub(super) min: [f64; 2],
    pub(super) max: [f64; 2],
}

impl Region {
    pub(super) fn width(self) -> f64 {
        self.max[0] - self.min[0]
    }

    pub(super) fn height(self) -> f64 {
        self.max[1] - self.min[1]
    }

    /// The part of the region over a `sensor` frame. The 100 px margin of the crop means nothing
    /// where there is no picture; every error line lies on the frame. The region itself when it
    /// misses the frame.
    pub(super) fn clipped(self, sensor: [u32; 2]) -> Self {
        let clipped = Self {
            min: [self.min[0].max(0.0), self.min[1].max(0.0)],
            max: [
                self.max[0].min(f64::from(sensor[0])),
                self.max[1].min(f64::from(sensor[1])),
            ],
        };
        if clipped.width() > 0.0 && clipped.height() > 0.0 {
            clipped
        } else {
            self
        }
    }

    /// The largest box of this region's aspect ratio that fits into `room`, so the crop fills it
    /// without a letterbox.
    pub(super) fn box_in(self, room: Vec2) -> Vec2 {
        let aspect = (self.width() / self.height().max(1.0)) as f32;
        if room.x / room.y.max(1.0) > aspect {
            egui::vec2(room.y * aspect, room.y)
        } else {
            egui::vec2(room.x, room.x / aspect.max(f32::EPSILON))
        }
    }

    fn centre(self) -> [f64; 2] {
        [
            f64::midpoint(self.min[0], self.max[0]),
            f64::midpoint(self.min[1], self.max[1]),
        ]
    }
}

/// The region of the frame the zoomed view shows: the bounding box of the four correction points
/// grown by [`CROP_MARGIN_PX`] (`ErrorDetailToClipPathSegmentCollectionConverter`).
pub(super) fn crop_region(correction: &PolarCorrectionDto) -> Region {
    let points = [
        correction.origin,
        correction.altitude,
        correction.azimuth,
        correction.total,
    ];
    let axis = |index: usize| {
        points
            .iter()
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), point| {
                (low.min(point[index]), high.max(point[index]))
            })
    };
    let (min_x, max_x) = axis(0);
    let (min_y, max_y) = axis(1);
    Region {
        min: [min_x - CROP_MARGIN_PX, min_y - CROP_MARGIN_PX],
        max: [max_x + CROP_MARGIN_PX, max_y + CROP_MARGIN_PX],
    }
}

/// Sensor pixels to screen points: `screen = origin + pixel * scale`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Mapper {
    origin: Pos2,
    /// Screen points per sensor pixel.
    pub(super) scale: f32,
}

impl Mapper {
    /// The whole frame drawn into `rect`.
    pub(super) fn frame(rect: Rect, sensor: [u32; 2]) -> Self {
        Self {
            origin: rect.min,
            scale: rect.width() / sensor[0].max(1) as f32,
        }
    }

    /// `region` fitted uniformly into `rect` and centred (`ClipToScaleConverter` takes the
    /// smaller of the two ratios, the canvas sits in a uniform `Viewbox`).
    pub(super) fn fit(region: Region, rect: Rect) -> Self {
        let scale = (f64::from(rect.width()) / region.width().max(1.0))
            .min(f64::from(rect.height()) / region.height().max(1.0)) as f32;
        let [cx, cy] = region.centre();
        let centre = rect.center();
        Self {
            origin: egui::pos2(centre.x - cx as f32 * scale, centre.y - cy as f32 * scale),
            scale,
        }
    }

    pub(super) fn to_screen(self, [x, y]: [f64; 2]) -> Pos2 {
        egui::pos2(
            self.origin.x + x as f32 * self.scale,
            self.origin.y + y as f32 * self.scale,
        )
    }

    /// The part of the frame inside `region` and `sensor`, as a screen rectangle and the matching
    /// texture coordinates. `None` when the region misses the frame.
    pub(super) fn visible_image(self, region: Region, sensor: [u32; 2]) -> Option<(Rect, Rect)> {
        let (width, height) = (f64::from(sensor[0]), f64::from(sensor[1]));
        let x0 = region.min[0].max(0.0);
        let y0 = region.min[1].max(0.0);
        let x1 = region.max[0].min(width);
        let y1 = region.max[1].min(height);
        (x1 > x0 && y1 > y0).then(|| {
            (
                Rect::from_min_max(self.to_screen([x0, y0]), self.to_screen([x1, y1])),
                Rect::from_min_max(
                    egui::pos2((x0 / width) as f32, (y0 / height) as f32),
                    egui::pos2((x1 / width) as f32, (y1 / height) as f32),
                ),
            )
        })
    }
}

/// One error line as two sensor points.
pub(super) type Segment = [[f64; 2]; 2];

/// The line segments of the three error series, as the XAML canvas draws them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ErrorLines {
    /// Origin to target.
    pub(super) total: Segment,
    /// Origin to the altitude-only point and from the azimuth-only point to the target.
    pub(super) altitude: [Segment; 2],
    /// Altitude-only point to the target and origin to the azimuth-only point.
    pub(super) azimuth: [Segment; 2],
    /// The two strokes of the cross at the starting point.
    pub(super) start_cross: [Segment; 2],
}

pub(super) fn error_lines(correction: &PolarCorrectionDto) -> ErrorLines {
    let [ox, oy] = correction.origin;
    let half = START_CROSS_PX;
    ErrorLines {
        total: [correction.origin, correction.total],
        altitude: [
            [correction.origin, correction.altitude],
            [correction.azimuth, correction.total],
        ],
        azimuth: [
            [correction.altitude, correction.total],
            [correction.origin, correction.azimuth],
        ],
        start_cross: [
            [[ox - half, oy - half], [ox + half, oy + half]],
            [[ox - half, oy + half], [ox + half, oy - half]],
        ],
    }
}

/// Ring radii in sensor pixels for [`RING_ARCSEC`] at `arcsec_per_px`.
pub(super) fn ring_radii_px(arcsec_per_px: f64) -> [f64; 3] {
    let scale = arcsec_per_px.max(MIN_SCALE);
    RING_ARCSEC.map(|arcsec| arcsec / scale)
}

/// A move of the mount axis in the picture: left or right for azimuth, up or down for altitude.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Move {
    Up,
    Down,
    Left,
    Right,
}

impl Move {
    /// Arrow direction on the screen.
    pub(super) fn arrow(self) -> Vec2 {
        match self {
            Self::Up => egui::vec2(0.0, -1.0),
            Self::Down => egui::vec2(0.0, 1.0),
            Self::Left => egui::vec2(-1.0, 0.0),
            Self::Right => egui::vec2(1.0, 0.0),
        }
    }
}

/// How to move the mount axis for a signed altitude error (`CurrentMountAxisAltitudeErrorDirection`):
/// a positive error needs a move down in the northern hemisphere and up in the southern one.
pub(super) fn altitude_move(error: f64, northern: bool) -> Option<(Move, &'static str)> {
    let down = (error > 0.0) == northern;
    if error == 0.0 || !error.is_finite() {
        None
    } else if down {
        Some((Move::Down, "polar-move-down"))
    } else {
        Some((Move::Up, "polar-move-up"))
    }
}

/// How to move the mount axis for a signed azimuth error (`CurrentMountAxisAzimuthErrorDirection`):
/// a positive error needs a move left (west in the north, east in the south), a negative one right.
pub(super) fn azimuth_move(error: f64, northern: bool) -> Option<(Move, &'static str)> {
    if error == 0.0 || !error.is_finite() {
        return None;
    }
    Some(match (error > 0.0, northern) {
        (true, true) => (Move::Left, "polar-move-left-west"),
        (true, false) => (Move::Left, "polar-move-left-east"),
        (false, true) => (Move::Right, "polar-move-right-east"),
        (false, false) => (Move::Right, "polar-move-right-west"),
    })
}

/// Where a total error lies against the tolerance and the 5 arcmin ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Zone {
    Within,
    Near,
    Far,
}

pub(super) fn zone(total_arcmin: f64, tolerance_arcmin: f64) -> Zone {
    if total_arcmin <= tolerance_arcmin {
        Zone::Within
    } else if total_arcmin <= FAR_ARCMIN {
        Zone::Near
    } else {
        Zone::Far
    }
}

/// The three error series, each with its own stroke so no hue is needed to tell them apart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Series {
    Altitude,
    Azimuth,
    Total,
}

impl Series {
    fn stroke(self, tokens: &Tokens) -> Stroke {
        match self {
            Self::Altitude => Stroke::new(tokens.shape.emphasis, tokens.color.chart[0]),
            Self::Azimuth => Stroke::new(tokens.shape.emphasis, tokens.color.chart[1]),
            Self::Total => Stroke::new(tokens.shape.focus, tokens.color.chart[2]),
        }
    }

    fn dash(self) -> Option<(f32, f32)> {
        (self == Self::Azimuth).then_some((8.0, 5.0))
    }
}

/// Draw a polyline with a contrasting halo so it reads on a bright or a dark frame.
fn halo_line(
    painter: &Painter,
    tokens: &Tokens,
    points: &[Pos2],
    stroke: Stroke,
    dash: Option<(f32, f32)>,
) {
    let halo = Stroke::new(stroke.width + 2.0 * tokens.shape.line, tokens.color.raised);
    for style in [halo, stroke] {
        match dash {
            Some((dash, gap)) => painter.extend(Shape::dashed_line(points, style, dash, gap)),
            None => {
                painter.add(Shape::line(points.to_vec(), style));
            }
        }
    }
}

fn circle_points(centre: Pos2, radius: f32) -> Vec<Pos2> {
    const STEPS: usize = 96;
    (0..=STEPS)
        .map(|step| {
            let angle = step as f32 / STEPS as f32 * std::f32::consts::TAU;
            centre + radius * egui::vec2(angle.cos(), angle.sin())
        })
        .collect()
}

/// What the lines are drawn onto.
pub(super) struct Canvas<'a> {
    pub(super) painter: &'a Painter,
    pub(super) tokens: &'a Tokens,
    pub(super) mapper: Mapper,
}

impl Canvas<'_> {
    fn point(&self, point: [f64; 2]) -> Pos2 {
        self.mapper.to_screen(point)
    }

    fn series(&self, series: Series, segments: &[Segment]) {
        for [from, to] in segments {
            halo_line(
                self.painter,
                self.tokens,
                &[self.point(*from), self.point(*to)],
                series.stroke(self.tokens),
                series.dash(),
            );
        }
    }

    fn rings(&self, centre: [f64; 2], arcsec_per_px: f64, tolerance_arcmin: Option<f64>) {
        let centre = self.point(centre);
        let marker = Stroke::new(self.tokens.shape.emphasis, self.tokens.color.marker);
        let styles = [None, Some((9.0, 3.0)), Some((2.0, 4.0))];
        for (radius, dash) in ring_radii_px(arcsec_per_px).into_iter().zip(styles) {
            let radius = radius as f32 * self.mapper.scale;
            if radius >= 2.0 {
                halo_line(
                    self.painter,
                    self.tokens,
                    &circle_points(centre, radius),
                    marker,
                    dash,
                );
            }
        }
        if let Some(tolerance) = tolerance_arcmin {
            let radius =
                (tolerance * 60.0 / arcsec_per_px.max(MIN_SCALE)) as f32 * self.mapper.scale;
            if radius >= 2.0 {
                halo_line(
                    self.painter,
                    self.tokens,
                    &circle_points(centre, radius),
                    Stroke::new(self.tokens.shape.focus, self.tokens.color.success),
                    None,
                );
            }
        }
    }

    /// Draw the correction in the order of the XAML canvas: total line, rings, start cross,
    /// altitude lines, azimuth lines.
    pub(super) fn guidance(&self, overlay: &PolarOverlayDto, tolerance_arcmin: Option<f64>) {
        let Some(correction) = overlay.correction else {
            self.reference_star(overlay.reference_star_px);
            return;
        };
        let lines = error_lines(&correction);
        self.series(Series::Total, &[lines.total]);
        if let Some(scale) = overlay.arcsec_per_px {
            self.rings(correction.total, scale, tolerance_arcmin);
        }
        let cross = Stroke::new(self.tokens.shape.focus, self.tokens.color.marker);
        for [from, to] in lines.start_cross {
            let (from, to) = (self.point(from), self.point(to));
            // The cross keeps a readable size when the whole frame is shown small.
            let middle = from.lerp(to, 0.5);
            let half = (to - from) / 2.0;
            let length = half.length().max(f32::EPSILON);
            let half =
                half * (length.clamp(self.tokens.space.inline, self.tokens.space.stack) / length);
            halo_line(
                self.painter,
                self.tokens,
                &[middle - half, middle + half],
                cross,
                None,
            );
        }
        self.series(Series::Altitude, &lines.altitude);
        self.series(Series::Azimuth, &lines.azimuth);
    }

    /// The tracked star before a correction is known: a ring.
    fn reference_star(&self, star: [f64; 2]) {
        let marker = Stroke::new(self.tokens.shape.emphasis, self.tokens.color.marker);
        self.painter
            .circle_stroke(self.point(star), self.tokens.space.stack, marker);
    }
}

/// Paint a swatch of a series stroke for legends.
fn swatch(ui: &mut egui::Ui, tokens: &Tokens, series: Series) {
    let size = egui::vec2(tokens.text.body * 2.0, tokens.text.body);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    halo_line(
        &ui.painter_at(rect),
        tokens,
        &[rect.left_center(), rect.right_center()],
        series.stroke(tokens),
        series.dash(),
    );
}

/// Format an arcminute value with two decimals.
fn arcmin(l: Language, value: f64) -> String {
    tr!(l, "polar-error-value", value = l.decimal(value, 2))
}

/// The error gauge, the table of errors and the warnings for one measurement, stacked.
pub(super) fn readout(ui: &mut egui::Ui, l: Language, measurement: &PolarMeasurementEvent) {
    gauge_view(ui, l, measurement);
    table_view(ui, l, measurement);
}

/// The three signed errors when the measurement is usable.
fn errors(measurement: &PolarMeasurementEvent) -> Option<[f64; 3]> {
    Some([
        measurement.azimuth_error_arcmin?,
        measurement.altitude_error_arcmin?,
        measurement.total_error_arcmin?,
    ])
}

/// The total error against the tolerance; nothing while the measurement is unusable.
pub(super) fn gauge_view(ui: &mut egui::Ui, l: Language, measurement: &PolarMeasurementEvent) {
    if let Some([_, _, total]) = errors(measurement) {
        let tokens = crate::theme::tokens(ui.ctx());
        gauge(ui, &tokens, l, total, measurement);
    }
}

/// The table of current and initial errors with the directions, or why there is none, and the
/// warnings about the reference sweep.
pub(super) fn table_view(ui: &mut egui::Ui, l: Language, measurement: &PolarMeasurementEvent) {
    if let Some(errors) = errors(measurement) {
        let tokens = crate::theme::tokens(ui.ctx());
        table(ui, &tokens, l, measurement, errors);
    } else {
        let (severity, message) = match measurement.status {
            PolarMeasurementStatus::Unstable => (
                Severity::Warning,
                l.t("polar-last-measurement-was-unstable"),
            ),
            PolarMeasurementStatus::CaptureFailed => (
                Severity::Warning,
                l.t("polar-last-frame-could-not-be-captured-solved"),
            ),
            PolarMeasurementStatus::Valid => (Severity::Info, l.t("polar-waiting-measurement")),
        };
        Banner::new(severity, message).show(ui);
    }
    warnings(ui, l, measurement);
}

/// Below this width the images, the gauge and the table are stacked instead of side by side.
const SIDE_BY_SIDE_MIN_WIDTH: f32 = 620.0;

/// Whether `ui` is wide enough for the images on the left and the table on the right.
pub(super) fn side_by_side(ui: &egui::Ui) -> bool {
    ui.available_width() >= SIDE_BY_SIDE_MIN_WIDTH
}

/// Column widths of the short-window layout: the zoomed region, the table and, when there is
/// room for it beside them, the whole frame.
pub(super) fn compact_widths(ui: &egui::Ui) -> (f32, f32, Option<f32>) {
    let gap = ui.spacing().item_spacing.x;
    let available = ui.available_width();
    let zoom = (available * 0.40).clamp(240.0, 400.0);
    let table = (available * 0.36).clamp(330.0, 460.0);
    let frame = available - zoom - table - 2.0 * gap;
    if frame >= MIN_INLINE_FRAME_WIDTH {
        (zoom, table, Some(frame))
    } else {
        (zoom, available - zoom - gap, None)
    }
}

/// The narrowest whole-frame canvas worth placing beside the table.
const MIN_INLINE_FRAME_WIDTH: f32 = 250.0;

/// Width of the table column beside the images.
pub(super) fn side_width(ui: &egui::Ui) -> f32 {
    (ui.available_width() * 0.36).clamp(260.0, 360.0)
}

fn warnings(ui: &mut egui::Ui, l: Language, measurement: &PolarMeasurementEvent) {
    for (condition, warning) in [
        (
            measurement.initial_error_large || measurement.initial_error_huge,
            l.t("polar-initial-polar-error-was-large"),
        ),
        (
            measurement.declination_spread_large,
            l.t("polar-declination-changed-during-reference"),
        ),
        (
            measurement.near_east_west,
            l.t("polar-reference-pointing-close-east-west"),
        ),
        (
            measurement.turn_mismatch_deg.is_some(),
            l.t("polar-turn-mismatch"),
        ),
    ] {
        if condition {
            Banner::new(Severity::Warning, warning).show(ui);
        }
    }
}

fn zone_text(l: Language, zone: Zone) -> &'static str {
    match zone {
        Zone::Within => l.t("polar-gauge-within-tolerance"),
        Zone::Near => l.t("polar-gauge-above-tolerance"),
        Zone::Far => l.t("polar-gauge-far-from-target"),
    }
}

/// The total error on a bar from zero to the 5 arcmin ring: the zone up to the tolerance is solid,
/// the zone up to 5 arcmin is lightly filled, the rest is empty; the marker is a triangle.
fn gauge(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    l: Language,
    total: f64,
    measurement: &PolarMeasurementEvent,
) {
    let tolerance = measurement.tolerance_arcmin;
    let range = FAR_ARCMIN.max(tolerance * 2.0);
    let zone = zone(total, tolerance);
    let summary = tr!(
        l,
        "polar-gauge-summary",
        total = arcmin(l, total),
        zone = zone_text(l, zone),
        tolerance = arcmin(l, tolerance)
    );
    // The table's total cell already names the zone, so a short window drops this line.
    if !super::presentation::compact(ui.ctx()) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(l.t("polar-error-against-tolerance")).strong());
            ui.label(summary.as_str());
        });
    }
    let height = tokens.text.body * 1.25;
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(
            width,
            height + tokens.text.caption * 1.4 + tokens.space.inline,
        ),
        Sense::hover(),
    );
    let bar = Rect::from_min_size(rect.min, egui::vec2(width, height));
    let x_at = |value: f64| bar.left() + (value / range).clamp(0.0, 1.0) as f32 * bar.width();
    let painter = ui.painter_at(rect);
    let (tolerance_x, far_x) = (x_at(tolerance), x_at(FAR_ARCMIN));
    let radius = CornerRadius::same(tokens.shape.radius_control);
    painter.rect_filled(bar, radius, tokens.color.raised);
    painter.rect_filled(
        Rect::from_min_max(bar.left_top(), egui::pos2(far_x, bar.bottom())),
        radius,
        tokens.color.selection,
    );
    painter.rect_filled(
        Rect::from_min_max(bar.left_top(), egui::pos2(tolerance_x, bar.bottom())),
        radius,
        tokens.color.success,
    );
    painter.rect_stroke(
        bar,
        radius,
        Stroke::new(tokens.shape.line, tokens.color.line),
        StrokeKind::Inside,
    );
    for x in [tolerance_x, far_x] {
        painter.line_segment(
            [egui::pos2(x, bar.top()), egui::pos2(x, bar.bottom())],
            Stroke::new(tokens.shape.line, tokens.color.line),
        );
    }
    marker(
        &painter,
        tokens,
        egui::pos2(x_at(total), bar.top()),
        bar.bottom(),
    );
    let font = FontId::proportional(tokens.text.caption);
    let label_y = bar.bottom() + tokens.space.inline;
    painter.text(
        egui::pos2(tolerance_x, label_y),
        Align2::CENTER_TOP,
        tr!(
            l,
            "polar-gauge-tolerance-tick",
            value = l.decimal(tolerance, 2)
        ),
        font.clone(),
        tokens.color.ink_muted,
    );
    painter.text(
        egui::pos2(bar.right(), label_y),
        Align2::RIGHT_TOP,
        arcmin(l, range),
        font,
        tokens.color.ink_muted,
    );
    response.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(
            egui::Role::ProgressIndicator,
            true,
            l.t("polar-error-against-tolerance"),
        );
        info.current_text_value = Some(tr!(
            l,
            "polar-gauge-summary",
            total = arcmin(l, total),
            zone = zone_text(l, zone),
            tolerance = arcmin(l, tolerance)
        ));
        info.value = Some(total);
        info
    });
}

/// A triangle over the bar and a line through it, haloed so it shows on every zone.
fn marker(painter: &Painter, tokens: &Tokens, top: Pos2, bottom: f32) {
    let half = tokens.space.inline;
    let tip = egui::pos2(top.x, top.y + half * 1.5);
    let triangle = vec![
        egui::pos2(top.x - half, top.y - half * 0.5),
        egui::pos2(top.x + half, top.y - half * 0.5),
        tip,
    ];
    painter.add(Shape::convex_polygon(
        triangle,
        tokens.color.ink,
        Stroke::new(tokens.shape.line, tokens.color.ground),
    ));
    halo_line(
        painter,
        tokens,
        &[tip, egui::pos2(top.x, bottom)],
        Stroke::new(tokens.shape.emphasis, tokens.color.ink),
        None,
    );
}

/// One column per error: azimuth, altitude, total.
fn table(
    ui: &mut egui::Ui,
    tokens: &Tokens,
    l: Language,
    measurement: &PolarMeasurementEvent,
    [azimuth, altitude, total]: [f64; 3],
) {
    let northern = measurement.northern;
    let columns = [
        (
            Series::Azimuth,
            l.t("polar-azimuth"),
            azimuth,
            measurement.initial_azimuth_error_arcmin,
            azimuth_move(azimuth, northern),
            measurement.azimuth_turns,
        ),
        (
            Series::Altitude,
            l.t("polar-altitude"),
            altitude,
            measurement.initial_altitude_error_arcmin,
            altitude_move(altitude, northern),
            measurement.altitude_turns,
        ),
        (
            Series::Total,
            l.t("polar-total-error"),
            total,
            measurement.initial_total_error_arcmin,
            None,
            None,
        ),
    ];
    let compact = super::presentation::compact(ui.ctx());
    let inline = tokens.space.inline as i8;
    let margin = Margin::symmetric(inline, if compact { inline / 2 } else { inline });
    let value_size = if compact {
        tokens.text.section
    } else {
        tokens.text.title
    };
    // The total cell reports the run of measurements inside the tolerance, else the zone.
    let total_words = if measurement.consecutive_below_tolerance > 0 {
        tr!(
            l,
            "polar-samples-within-tolerance",
            count = measurement.consecutive_below_tolerance
        )
    } else {
        zone_text(l, zone(total, measurement.tolerance_arcmin)).to_owned()
    };
    ui.scope(|ui| {
        // The cells are read-only: rows are as tall as their text, not as a touch target.
        ui.spacing_mut().interact_size.y = value_size * 1.3;
        if compact {
            ui.spacing_mut().item_spacing.y = tokens.space.inline / 2.0;
        }
        for (series, title, current, initial, direction, turns) in columns {
            egui::Frame::new()
                .stroke(Stroke::new(tokens.shape.line, tokens.color.line_subtle))
                .corner_radius(CornerRadius::same(tokens.shape.radius_control))
                .inner_margin(margin)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        swatch(ui, tokens, series);
                        ui.label(RichText::new(title).strong());
                        ui.label(
                            RichText::new(arcmin(l, current.abs()))
                                .size(value_size)
                                .strong()
                                .color(tokens.color.ink),
                        );
                        let initial = match initial {
                            Some(initial) => tr!(
                                l,
                                "polar-initial-value",
                                value = l.decimal(initial.abs(), 2)
                            ),
                            None => l.t("polar-initial-unknown").to_owned(),
                        };
                        ui.label(
                            RichText::new(initial)
                                .size(tokens.text.caption)
                                .color(tokens.color.ink_muted),
                        );
                        ui.end_row();
                        let (arrow, words) = match (series, direction) {
                            (Series::Total, _) => (None, total_words.as_str()),
                            (_, Some((arrow, key))) => (Some(arrow), l.t(key)),
                            (_, None) => (None, l.t("polar-on-target")),
                        };
                        ui.horizontal(|ui| direction_words(ui, tokens, arrow, words));
                        if let Some(turns) = super::knobs::turns_left(turns, l) {
                            ui.end_row();
                            ui.label(RichText::new(turns).strong().color(tokens.color.ink));
                        }
                    });
                });
        }
    });
}

/// The arrow and the words next to a value: how to move the axis, or where the total error lies.
fn direction_words(ui: &mut egui::Ui, tokens: &Tokens, arrow: Option<Move>, words: &str) {
    if let Some(arrow) = arrow {
        let size = egui::vec2(tokens.text.body * 1.5, tokens.text.body);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let half = arrow.arrow() * (size.y * 0.5);
        ui.painter().arrow(
            rect.center() - half,
            half * 2.0,
            Stroke::new(tokens.shape.emphasis, tokens.color.ink),
        );
    }
    ui.label(RichText::new(words).color(tokens.color.ink));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_preferences::Language;

    fn correction() -> PolarCorrectionDto {
        PolarCorrectionDto {
            origin: [138.0, 76.0],
            altitude: [166.0, 66.0],
            azimuth: [145.0, 106.0],
            total: [173.0, 96.0],
        }
    }

    #[test]
    fn crop_grows_the_bounding_box_by_a_hundred_pixels() {
        let region = crop_region(&correction());
        assert_eq!(region.min, [38.0, -34.0]);
        assert_eq!(region.max, [273.0, 206.0]);
        assert!((region.width() - 235.0).abs() < f64::EPSILON);
        assert!((region.height() - 240.0).abs() < f64::EPSILON);
    }

    #[test]
    fn crop_is_clipped_to_the_frame_and_its_box_has_the_same_shape() {
        let region = Region {
            min: [-100.0, 50.0],
            max: [300.0, 250.0],
        };
        let clipped = region.clipped([200, 400]);
        assert_eq!(clipped.min, [0.0, 50.0]);
        assert_eq!(clipped.max, [200.0, 250.0]);
        let size = clipped.box_in(egui::vec2(400.0, 100.0));
        assert!((size.x - 100.0).abs() < 1e-3 && (size.y - 100.0).abs() < 1e-3);
        let size = clipped.box_in(egui::vec2(60.0, 300.0));
        assert!((size.x - 60.0).abs() < 1e-3 && (size.y - 60.0).abs() < 1e-3);
    }

    #[test]
    fn region_is_fitted_uniformly_and_centred() {
        let region = Region {
            min: [100.0, 0.0],
            max: [300.0, 100.0],
        };
        let rect = Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(100.0, 100.0));
        let mapper = Mapper::fit(region, rect);
        // The wider side decides: 100 points for 200 pixels.
        assert!((mapper.scale - 0.5).abs() < f32::EPSILON);
        assert_eq!(mapper.to_screen([200.0, 50.0]), rect.center());
        assert_eq!(mapper.to_screen([100.0, 50.0]), egui::pos2(10.0, 70.0));
    }

    #[test]
    fn only_the_part_over_the_sensor_is_textured() {
        let region = crop_region(&correction());
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(235.0, 240.0));
        let mapper = Mapper::fit(region, rect);
        let (screen, uv) = mapper.visible_image(region, [320, 192]).unwrap();
        // The region starts above the sensor, so the picture starts 34 pixels down.
        assert!((screen.top() - 34.0 * mapper.scale).abs() < 1e-3);
        assert!((uv.top()).abs() < f32::EPSILON);
        assert!((uv.left() - 38.0 / 320.0).abs() < 1e-6);
        assert!((uv.right() - 273.0 / 320.0).abs() < 1e-6);
        assert!((uv.bottom() - 1.0).abs() < f32::EPSILON);
        let away = Region {
            min: [400.0, 0.0],
            max: [500.0, 50.0],
        };
        assert!(mapper.visible_image(away, [320, 192]).is_none());
    }

    #[test]
    fn error_lines_follow_the_xaml_canvas() {
        let c = correction();
        let lines = error_lines(&c);
        assert_eq!(lines.total, [c.origin, c.total]);
        assert_eq!(
            lines.altitude,
            [[c.origin, c.altitude], [c.azimuth, c.total]]
        );
        assert_eq!(
            lines.azimuth,
            [[c.altitude, c.total], [c.origin, c.azimuth]]
        );
        assert_eq!(
            lines.start_cross,
            [
                [[128.0, 66.0], [148.0, 86.0]],
                [[128.0, 86.0], [148.0, 66.0]]
            ]
        );
    }

    #[test]
    fn rings_scale_with_the_plate_scale() {
        assert_eq!(ring_radii_px(2.0), [15.0, 30.0, 150.0]);
        // A zero scale is held at the converter's floor instead of dividing by zero.
        assert!(ring_radii_px(0.0)[0].is_finite());
    }

    #[test]
    fn directions_follow_the_sign_and_the_hemisphere() {
        assert_eq!(altitude_move(0.4, true).unwrap().0, Move::Down);
        assert_eq!(altitude_move(-0.4, true).unwrap().0, Move::Up);
        assert_eq!(altitude_move(0.4, false).unwrap().0, Move::Up);
        assert_eq!(altitude_move(-0.4, false).unwrap().0, Move::Down);
        assert_eq!(azimuth_move(0.4, true).unwrap().1, "polar-move-left-west");
        assert_eq!(azimuth_move(0.4, false).unwrap().1, "polar-move-left-east");
        assert_eq!(azimuth_move(-0.4, true).unwrap().1, "polar-move-right-east");
        assert_eq!(
            azimuth_move(-0.4, false).unwrap().1,
            "polar-move-right-west"
        );
        assert!(altitude_move(0.0, true).is_none() && azimuth_move(f64::NAN, true).is_none());
    }

    #[test]
    fn directions_are_worded_in_both_languages() {
        let words = |l: Language, key| l.t(key);
        assert_eq!(words(Language::English, "polar-move-up"), "Move up");
        assert_eq!(
            words(Language::English, "polar-move-left-west"),
            "Move left (west)"
        );
        assert_eq!(
            words(Language::German, "polar-move-right-east"),
            "Nach rechts (Osten) bewegen"
        );
        assert_eq!(
            words(Language::German, "polar-move-down"),
            "Nach unten bewegen"
        );
    }

    #[test]
    fn zones_split_at_the_tolerance_and_five_arcminutes() {
        assert_eq!(zone(0.5, 1.0), Zone::Within);
        assert_eq!(zone(1.0, 1.0), Zone::Within);
        assert_eq!(zone(3.0, 1.0), Zone::Near);
        assert_eq!(zone(5.5, 1.0), Zone::Far);
    }
}
