// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Christian Wöhrle
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e src/public-api.js

//! Native atlas layer compositor. The same painter runs in the workstation
//! and in the offscreen software-adapter tests.
#![allow(clippy::cast_possible_truncation)] // Convert to egui's f32 logical pixels at the draw boundary.
use crate::{Point, Projection, View, j2000, landscape::Horizon, reference_lines::Plane};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, vec2};
use std::collections::HashSet;

/// Neutral or red-only multiplication for photographic textures.
#[must_use]
pub fn texture_tint(night: bool) -> Color32 {
    if night { Color32::RED } else { Color32::WHITE }
}

/// Layer category for projection and picking.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind {
    /// Point source.
    Star,
    /// Deep sky catalogue object.
    Deep,
    /// Solar system body or comet.
    Solar,
}

/// An object with an identity in the host application's result set.
pub struct Object {
    /// Index in the catalogue slice.
    pub index: usize,
    /// Label, usually the preferred designation.
    pub name: String,
    /// Current J2000 position.
    pub point: Point,
    /// Rendering class.
    pub kind: Kind,
    /// Apparent magnitude where available.
    pub magnitude: Option<f64>,
    /// Apparent diameter in arcminutes.
    pub size: Option<f64>,
}

/// Astronomical camera footprint.
#[derive(Clone, Copy)]
pub struct Frame {
    /// Panel centre.
    pub center: Point,
    /// Width and height in degrees.
    pub degrees: [f64; 2],
    /// Camera angle north through east.
    pub rotation: f64,
}

/// Appearance shared by the sky and its overlays.
#[derive(Clone, Copy)]
pub struct Ink {
    /// Night light mode.
    pub night: bool,
    /// UI accent.
    pub accent: Color32,
    /// Secondary text colour.
    pub muted: Color32,
    /// Label height.
    pub font: f32,
}

/// A single atlas frame. The host owns asynchronous data and texture lifetimes.
pub struct Scene<'a> {
    /// Camera.
    pub view: View,
    /// Palette.
    pub ink: Ink,
    /// Catalogue entries, including moving objects.
    pub objects: &'a [Object],
    /// Constellation segments, equatorial.
    pub lines: &'a [[Point; 2]],
    /// Show equatorial grid and reference circles.
    pub grid: bool,
    /// Draw object labels.
    pub labels: bool,
    /// Optional local foreground.
    pub horizon: Option<&'a Horizon>,
    /// Selected direction.
    pub selected: Option<Point>,
    /// Reported telescope position.
    pub mount: Option<Point>,
    /// Camera and mosaic overlays.
    pub frames: &'a [Frame],
}

/// Local projection and clipping boundary for one paint pass.
pub struct Canvas<'a> {
    /// Clipped painter.
    pub painter: Painter,
    /// Viewport in screen coordinates.
    pub rect: Rect,
    /// Prepared camera.
    pub projection: Projection,
    scene: &'a Scene<'a>,
}

impl Scene<'_> {
    /// Paint layers in sky order, returning the closest visible pick at the pointer.
    pub fn draw(
        &self,
        painter: &Painter,
        rect: Rect,
        pointer: Option<Pos2>,
        survey: impl FnOnce(&Canvas<'_>),
        foreground: impl FnOnce(&Canvas<'_>),
    ) -> Option<usize> {
        let canvas = Canvas {
            painter: painter.with_clip_rect(rect),
            rect,
            projection: Projection::new(self.view)?,
            scene: self,
        };
        let sky = canvas.color(5, 11, 23);
        canvas.painter.rect_filled(rect, 0., sky);
        crate::milky_way::draw(&canvas, self.ink.night);
        survey(&canvas);
        if self.grid {
            canvas.grid();
        }
        for &line in self.lines {
            if let Some([a, b]) = crate::constellations::clip(line, |p| canvas.visible(p)) {
                canvas.segment(a, b, Stroke::new(1_f32, canvas.color(69, 100, 137)));
            }
        }
        let pick = canvas.objects(pointer);
        canvas.foreground();
        foreground(&canvas);
        canvas.overlays();
        pick
    }
}

impl Canvas<'_> {
    /// Convert a projected pixel location to the canvas.
    #[must_use]
    pub fn screen(&self, [x, y]: [f64; 2]) -> Pos2 {
        self.rect.min + vec2(x as f32, y as f32)
    }
    fn color(&self, r: u8, g: u8, b: u8) -> Color32 {
        if self.scene.ink.night {
            Color32::from_rgb(r.max(g).max(b), 0, 0)
        } else {
            Color32::from_rgb(r, g, b)
        }
    }
    fn visible(&self, p: Point) -> bool {
        self.scene.horizon.is_none_or(|h| h.visible(p))
    }
    fn point(&self, p: Point) -> Option<Pos2> {
        self.projection.project(p).map(|pos| self.screen(pos))
    }
    fn segment(&self, a: Point, b: Point, stroke: Stroke) {
        if let (Some(a), Some(b)) = (self.point(a), self.point(b))
            && Rect::from_two_pos(a, b).intersects(self.rect)
        {
            self.painter.line_segment([a, b], stroke);
        }
    }
    fn path(
        &self,
        range: std::ops::RangeInclusive<i32>,
        sample: impl Fn(f64) -> Point,
        stroke: Stroke,
    ) {
        let mut last = None;
        for i in range {
            let next = sample(f64::from(i));
            if let Some(start) = last {
                self.segment(start, next, stroke);
            }
            last = Some(next);
        }
    }
    fn grid(&self) {
        let grid = Stroke::new(0.8_f32, self.color(32, 48, 66));
        let view = self.scene.view;
        let spacing = [0.1, 0.25, 0.5, 1., 2., 5., 10., 15., 30.]
            .into_iter()
            .find(|step| *step >= view.fov / 10.)
            .unwrap_or(30.);
        let dec = (view.center.dec_deg / spacing).round() * spacing;
        let ra = (view.center.ra_deg / spacing).round() * spacing;
        // A field crossing a pole contains every right ascension. Sampling
        // just the local meridians would leave a narrow fan on one side.
        let polar = self
            .point(j2000(0., 90_f64.copysign(view.center.dec_deg)))
            .is_some_and(|p| self.rect.contains(p));
        for n in -10..=10 {
            let shift = f64::from(n) * spacing;
            if (dec + shift).abs() <= 90. {
                self.path(-45..=45, |i| j2000(ra + i * 4., dec + shift), grid);
            }
            if !polar && shift.abs() < 180. {
                self.path(-30..=30, |i| j2000(ra + shift, i * 3.), grid);
            }
        }
        if polar {
            for hour in 0..24 {
                self.path(-30..=30, |i| j2000(f64::from(hour) * 15., i * 3.), grid);
            }
        }
        for (plane, color) in [
            (Plane::Ecliptic, self.color(140, 106, 65)),
            (Plane::Galactic, self.color(72, 101, 135)),
        ] {
            self.path(
                0..=180,
                |i| plane.point(i * 2., 0.),
                Stroke::new(1_f32, color),
            );
        }
    }
    fn objects(&self, pointer: Option<Pos2>) -> Option<usize> {
        let mut pick = None;
        let mut closest = 18.;
        let mut labels = Vec::new();
        for kind in [Kind::Star, Kind::Deep, Kind::Solar] {
            for object in self.scene.objects.iter().filter(|o| o.kind == kind) {
                let Some(pos) = self.point(object.point).filter(|p| self.rect.contains(*p)) else {
                    continue;
                };
                if !self.visible(object.point) {
                    continue;
                }
                let color = match kind {
                    Kind::Star => self.color(217, 227, 243),
                    Kind::Deep => self.color(110, 208, 198),
                    Kind::Solar => self.color(251, 194, 111),
                };
                let mag = object.magnitude.unwrap_or(8.);
                let radius = match kind {
                    Kind::Star => (3.3 - mag as f32 * 0.34).clamp(0.8, 4.),
                    Kind::Deep => object
                        .size
                        .and_then(|m| self.projection.extent(m / 60.))
                        .map_or(4., |r| (r as f32 / 2.).clamp(3., 120.)),
                    Kind::Solar => 4.,
                };
                if kind == Kind::Deep {
                    self.painter
                        .circle_stroke(pos, radius, Stroke::new(1.2_f32, color));
                } else {
                    self.painter.circle_filled(pos, radius, color);
                }
                if let Some(cursor) = pointer
                    && cursor.distance(pos) < closest
                {
                    closest = cursor.distance(pos);
                    pick = Some(object.index);
                }
                if self.scene.labels
                    && (kind != Kind::Star || mag < 5. || self.scene.view.fov < 10.)
                {
                    labels.push((kind, mag, pos + vec2(radius + 11., 0.), color, &object.name));
                }
            }
        }
        labels.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.total_cmp(&b.1)));
        let mut used = HashSet::new();
        for (_, _, pos, color, name) in labels {
            let font = FontId::proportional(self.scene.ink.font);
            let galley = self.painter.layout_no_wrap(name.clone(), font, color);
            let bounds = align(pos, galley.size());
            if !self.rect.contains_rect(bounds) {
                continue;
            }
            let [left, right] = [bounds.left(), bounds.right()].map(|x| (x / 12.).floor() as i32);
            let [top, bottom] = [bounds.top(), bounds.bottom()].map(|y| (y / 8.).floor() as i32);
            let cells = || (top..=bottom).flat_map(|y| (left..=right).map(move |x| (x, y)));
            if cells().any(|key| used.contains(&key)) {
                continue;
            }
            used.extend(cells());
            self.painter.galley(bounds.min, galley, color);
        }
        pick
    }
    fn foreground(&self) {
        let Some(h) = self.scene.horizon else {
            return;
        };
        let view = self.scene.view;
        let mut mesh = egui::Mesh::default();
        let color = self.color(24, 34, 37);
        let point = |x: u32, y: u32| self.projection.unproject([f64::from(x), f64::from(y)]);
        let [w, height] = view.canvas;
        for x in (0..w).step_by(4) {
            let mut start = None;
            for y in (0..height).step_by(6).chain([height]) {
                if y < height && !h.visible(point(x, y)) {
                    start.get_or_insert(y);
                } else if let Some(first) = start.take() {
                    mesh.add_colored_rect(
                        Rect::from_min_max(
                            self.screen([f64::from(x), f64::from(first)]),
                            self.screen([f64::from(x + 4), f64::from(y)]),
                        ),
                        color,
                    );
                }
            }
        }
        self.painter.add(mesh);
    }
    /// Thin outline of another field, beside the frames that are planned.
    #[allow(clippy::cast_possible_truncation)]
    pub fn outline(&self, frame: Frame) {
        let axes = self.projection.axes(
            frame.center,
            frame.degrees[1],
            frame.degrees[0],
            frame.rotation,
        );
        if let (Some(origin), Some(axes)) = (self.point(frame.center), axes) {
            let [up, right] = axes.map(|[x, y]| vec2(x as f32, y as f32));
            self.painter.add(egui::Shape::closed_line(
                vec![
                    origin + up - right,
                    origin + up + right,
                    origin - up + right,
                    origin - up - right,
                ],
                Stroke::new(1_f32, self.scene.ink.muted),
            ));
        }
    }

    /// Dashed sensor footprint at the live mount position, independent of planned panels.
    #[allow(clippy::cast_possible_truncation)]
    pub fn sensor(&self, frame: Frame) {
        let Some(origin) = self.point(frame.center) else {
            return;
        };
        let Some(axes) = self.projection.axes(
            frame.center,
            frame.degrees[1],
            frame.degrees[0],
            frame.rotation,
        ) else {
            return;
        };
        let [up, right] = axes.map(|[x, y]| vec2(x as f32, y as f32));
        let path = [
            origin + up - right,
            origin + up + right,
            origin - up + right,
            origin - up - right,
            origin + up - right,
        ];
        let stroke = Stroke::new(2_f32, self.color(255, 157, 99));
        for edge in path.windows(2) {
            if edge[0].distance(edge[1]) > self.rect.size().length() * 8. {
                self.painter.line_segment([edge[0], edge[1]], stroke);
            } else {
                self.painter
                    .extend(egui::Shape::dashed_line(edge, stroke, 8., 5.));
            }
        }
    }

    fn overlays(&self) {
        let ink = self.scene.ink;
        if let Some(h) = self.scene.horizon {
            for (az, name) in [(0., "N"), (90., "E"), (180., "S"), (270., "W")] {
                if let Some(pos) = self.point(h.direction(az, h.altitude(az))) {
                    self.painter.text(
                        pos,
                        Align2::CENTER_BOTTOM,
                        name,
                        FontId::proportional(ink.font),
                        ink.muted,
                    );
                }
            }
        }
        for (i, frame) in self.scene.frames.iter().enumerate() {
            let Some([vertical, horizontal]) = self.projection.axes(
                frame.center,
                frame.degrees[1],
                frame.degrees[0],
                frame.rotation,
            ) else {
                continue;
            };
            if let Some(origin) = self.point(frame.center) {
                let [up, right] = [vertical, horizontal].map(|[a, b]| vec2(a as f32, b as f32));
                self.painter.add(egui::Shape::closed_line(
                    vec![
                        origin + up - right,
                        origin + up + right,
                        origin - up + right,
                        origin - up - right,
                    ],
                    Stroke::new(1.5_f32, ink.accent),
                ));
                if self.scene.frames.len() > 1 {
                    // Separate panel numbers from catalogue labels and bright survey pixels.
                    let radius = ink.font * if i >= 99 { 1.25 } else { 0.9 };
                    self.painter
                        .circle_filled(origin, radius, self.color(5, 11, 23));
                    self.painter
                        .circle_stroke(origin, radius, Stroke::new(1_f32, ink.accent));
                    self.painter.text(
                        origin,
                        Align2::CENTER_CENTER,
                        (i + 1).to_string(),
                        FontId::proportional(ink.font),
                        ink.accent,
                    );
                }
            }
        }
        if let Some(pos) = self.scene.selected.and_then(|p| self.point(p)) {
            self.painter
                .circle_stroke(pos, 11., Stroke::new(1.8_f32, ink.accent));
        }
        if let Some(pos) = self.scene.mount.and_then(|p| self.point(p)) {
            for dir in [vec2(15., 0.), vec2(0., 15.)] {
                self.painter.line_segment(
                    [pos - dir, pos + dir],
                    Stroke::new(2_f32, self.color(255, 157, 99)),
                );
            }
        }
    }
}

fn align(pos: Pos2, size: egui::Vec2) -> Rect {
    Align2::LEFT_CENTER.anchor_size(pos, size)
}
