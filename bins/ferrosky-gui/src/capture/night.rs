// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Course of the night: star size, star count, background and guiding of every light frame.

use crate::i18n::{client_error_text, tr};
use crate::plot_series::SeriesStyle;
use crate::theme::{
    self, Theme,
    components::{Button, Severity, status_text},
};
use crate::ui_preferences::Language;
use eframe::egui;
use egui_plot::{GridInput, GridMark, MarkerShape, Plot, PlotPoint, Points};
use ferrosky_client::Client;
use ferrosky_proto::{FrameTypeDto, ImageListQuery, ImageSummary, Uuid};
use jiff::{Timestamp, ToSpan, tz::TimeZone};
use std::time::{Duration, Instant};

/// Pictures per request, the most the daemon returns.
const PAGE: u32 = 500;
/// A night of 20 s exposures; older pictures of it are left out.
const PAGES: usize = 4;
/// Shortest time between two requests, for series of short exposures.
const INTERVAL: Duration = Duration::from_secs(5);
/// Shortest distance of the value marks in the plot's own shortest step.
const VALUE_STEP: f64 = 4.0;
/// Distance in points at which a grid line would have its full strength: never, the points matter.
pub(crate) const GRID_FADE: egui::Rangef = egui::Rangef {
    min: 8.0,
    max: 2500.0,
};
/// Part of the time axis at its end where a time has no room.
const EDGE: f64 = 0.035;
/// Shortest value axis as a part of the value, so that noise looks like noise.
const LEAST_SPAN: f64 = 0.1;
/// Radius of a point and of the ring around the chosen one.
const POINT: f32 = 3.5;
const RING: f32 = 8.0;

/// Distances of the time marks, in seconds.
const TIME_STEPS: [f64; 8] = [
    60.0, 300.0, 600.0, 1800.0, 3600.0, 7200.0, 10_800.0, 21_600.0,
];

/// One shape per filter: at night all colours are red.
const MARKERS: [MarkerShape; 8] = [
    MarkerShape::Circle,
    MarkerShape::Diamond,
    MarkerShape::Square,
    MarkerShape::Up,
    MarkerShape::Cross,
    MarkerShape::Down,
    MarkerShape::Plus,
    MarkerShape::Asterisk,
];

/// A value that has its own plot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    Hfr,
    Stars,
    Background,
    Guiding,
}

impl Value {
    pub(crate) const ALL: [Self; 4] = [Self::Hfr, Self::Stars, Self::Background, Self::Guiding];

    pub(crate) fn of(self, image: &ImageSummary) -> Option<f64> {
        match self {
            Self::Hfr => image.hfr_px,
            Self::Stars => image.star_count.map(f64::from),
            Self::Background => image.stats.as_ref().map(|stats| stats.median),
            Self::Guiding => image.guiding_rms_arcsec,
        }
    }

    pub(crate) fn name(self, l: Language) -> &'static str {
        match self {
            Self::Hfr => l.t("capture-night-hfr"),
            Self::Stars => l.t("focus-stars"),
            Self::Background => l.t("capture-night-background"),
            Self::Guiding => l.t("capture-night-guiding"),
        }
    }

    fn text(self, value: f64, l: Language) -> String {
        match self {
            Self::Hfr => format!("{} px", l.decimal(value, 2)),
            Self::Stars => l.decimal(value, 0),
            Self::Background => format!("{} ADU", l.decimal(value, 0)),
            Self::Guiding => format!("{}″", l.decimal(value, 2)),
        }
    }
}

/// The local noon before `at`: the start of its night.
fn night_start(at: Timestamp, zone: &TimeZone) -> Timestamp {
    let local = at.to_zoned_datetime(zone.clone());
    let noon = |day: jiff::civil::Date| day.at(12, 0, 0, 0).to_zoned_datetime(zone.clone());
    let day = local.date();
    let day = if local.hour() < 12 {
        day.checked_sub(1.day()).unwrap_or(day)
    } else {
        day
    };
    noon(day).map_or(at, |noon| noon.timestamp())
}

/// The light frames of the newest night, oldest first.
pub(super) async fn load(client: &Client) -> Result<Vec<ImageSummary>, String> {
    let mut items: Vec<ImageSummary> = Vec::new();
    let mut query = ImageListQuery {
        type_: Some(FrameTypeDto::Light),
        limit: Some(PAGE),
        ..ImageListQuery::default()
    };
    for _ in 0..PAGES {
        let page = client
            .images(&query)
            .await
            .map_err(|error| client_error_text(&error))?;
        items.extend(page.items);
        let Some(start) = items
            .first()
            .map(|newest| night_start(newest.captured_at.0, &TimeZone::system()))
        else {
            break;
        };
        let all = items.len();
        items.retain(|image| image.captured_at.0 >= start);
        query.cursor = page.next_cursor;
        if items.len() < all || query.cursor.is_none() {
            break;
        }
    }
    items.reverse();
    Ok(items)
}

/// State of the view.
pub(super) struct Night {
    /// Oldest first; `None` until the first answer.
    items: Option<Vec<ImageSummary>>,
    error: Option<String>,
    pending: bool,
    stale: bool,
    next: Instant,
    /// The view was drawn since the last tick.
    drawn: bool,
    latest: Option<Uuid>,
    shown: [bool; 4],
    /// Picture chosen with the buttons; the newest without one.
    picked: Option<Uuid>,
}

impl Default for Night {
    fn default() -> Self {
        Self {
            items: None,
            error: None,
            pending: false,
            stale: true,
            next: Instant::now(),
            drawn: false,
            latest: None,
            shown: [true, true, false, false],
            picked: None,
        }
    }
}

impl Night {
    /// Pictures were saved or deleted.
    pub(super) fn refresh(&mut self) {
        self.stale = true;
    }

    /// Whether to ask the daemon now.
    pub(super) fn due(&mut self, latest: Option<Uuid>, now: Instant) -> bool {
        // The analysis of a new picture ends some time after the exposure.
        let unfinished = self.items.as_ref().is_some_and(|items| {
            items.last().is_some_and(|newest| {
                newest.stats.is_none()
                    && Timestamp::now().duration_since(newest.captured_at.0)
                        < jiff::SignedDuration::from_hours(1)
            })
        });
        let wanted = self.stale || self.latest != latest || unfinished;
        if !std::mem::take(&mut self.drawn) || self.pending || !wanted || now < self.next {
            return false;
        }
        self.latest = latest;
        self.stale = false;
        self.pending = true;
        self.next = now + INTERVAL;
        true
    }

    pub(super) fn apply(&mut self, result: Result<Vec<ImageSummary>, String>) {
        self.pending = false;
        match result {
            Ok(items) => {
                self.items = Some(items);
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }

    fn show_error(&mut self, ui: &mut egui::Ui, l: Language) {
        let Some(error) = &self.error else { return };
        let text = tr!(l, "capture-night-unavailable", error = error.as_str());
        status_text(ui, Severity::Danger, text);
        if ui
            .add(Button::secondary(l.t("capture-retry-history")))
            .clicked()
        {
            self.stale = true;
            self.next = Instant::now();
        }
    }

    /// Draw the view. Returns the picture to open.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, theme: Theme, l: Language) -> Option<Uuid> {
        self.drawn = true;
        self.show_error(ui, l);
        let Some(items) = &self.items else {
            if self.error.is_none() {
                ui.ctx().request_repaint();
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(l.t("capture-night-loading"));
                });
            }
            return None;
        };
        let Some((first, last)) = items.first().zip(items.last()) else {
            ui.label(l.t("capture-night-empty"));
            return None;
        };
        let filters = filters(items);
        // A value nobody measured has no switch.
        let known = Value::ALL.map(|value| items.iter().any(|image| value.of(image).is_some()));
        ui.horizontal_wrapped(|ui| {
            for ((value, shown), known) in Value::ALL.into_iter().zip(&mut self.shown).zip(known) {
                if known {
                    ui.checkbox(shown, value.name(l));
                }
            }
        });
        let at = items
            .iter()
            .position(|image| Some(image.id) == self.picked)
            .unwrap_or(items.len() - 1);
        let mut opened = None;
        ui.horizontal_wrapped(|ui| {
            for (step, name) in [
                (at.checked_sub(1), l.t("capture-night-previous")),
                (
                    Some(at + 1).filter(|next| *next < items.len()),
                    l.t("capture-night-next"),
                ),
            ] {
                let button = ui.add_enabled(step.is_some(), Button::secondary(name));
                if button.clicked() {
                    self.picked = step.map(|step| items[step].id);
                }
            }
            if ui
                .add(Button::secondary(l.t("capture-night-open")))
                .clicked()
            {
                opened = Some(items[at].id);
            }
        });
        // Filled in after the plots, which know the picture under the pointer.
        let line = ui.painter().add(egui::Shape::Noop);
        let details = ui.allocate_response(
            egui::vec2(
                ui.available_width(),
                ui.text_style_height(&egui::TextStyle::Body) * 2.0,
            ),
            egui::Sense::hover(),
        );
        legend(ui, &filters, theme, l);

        let values: Vec<Value> = Value::ALL
            .into_iter()
            .zip(self.shown)
            .zip(known)
            .filter_map(|((value, shown), known)| (shown && known).then_some(value))
            .collect();
        let mut pointed = None;
        if values.is_empty() {
            ui.label(l.t(if known.contains(&true) {
                "capture-night-choose"
            } else {
                "capture-night-no-values"
            }));
        } else {
            let seconds = |image: &ImageSummary| image.captured_at.0.as_second() as f64;
            let chart = Chart {
                items,
                filters: &filters,
                // One picture, or a few within a minute, still get a readable axis.
                span: (seconds(first) - 60.0, seconds(last) + 60.0),
                chosen: items[at].id,
                theme,
                language: l,
            };
            let output = chart.plots(ui, &values);
            pointed = output.0;
            opened = opened.or(output.1);
        }

        let image = pointed.map_or(&items[at], |index| &items[index]);
        let text = describe(image, l);
        let ink = theme::tokens(ui.ctx()).color.ink;
        let galley = ui.painter().layout(
            text.clone(),
            egui::TextStyle::Body.resolve(ui.style()),
            ink,
            details.rect.width(),
        );
        ui.painter()
            .set(line, egui::Shape::galley(details.rect.min, galley, ink));
        details.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &text));
        opened
    }

    #[cfg(test)]
    pub(super) fn count(&self) -> usize {
        self.items.as_ref().map_or(0, Vec::len)
    }

    #[cfg(test)]
    pub(super) fn show_all_values(&mut self) {
        self.shown = [true; 4];
    }
}

/// One value of the light frames of a past night over time, oldest first, with the filters below.
pub(crate) fn report_chart(
    ui: &mut egui::Ui,
    items: &[ImageSummary],
    value: Value,
    theme: Theme,
    l: Language,
) {
    let Some((first, last)) = items.first().zip(items.last()) else {
        return;
    };
    let filters = filters(items);
    legend(ui, &filters, theme, l);
    let seconds = |image: &ImageSummary| image.captured_at.0.as_second() as f64;
    let chart = Chart {
        items,
        filters: &filters,
        span: (seconds(first) - 60.0, seconds(last) + 60.0),
        chosen: Uuid::nil(),
        theme,
        language: l,
    };
    let height = theme::tokens(ui.ctx()).size.plot_height;
    let (pointed, _) = chart.plot(ui, value, height);
    let hint = pointed.map_or_else(|| chart.summary(value), |index| describe(&items[index], l));
    crate::platform::muted(ui, hint);
}

/// Filter names in the order of their first picture, so a filter keeps its look all night.
fn filters(items: &[ImageSummary]) -> Vec<Option<&str>> {
    let mut filters = Vec::new();
    for image in items {
        let filter = image.filter.as_deref();
        if !filters.contains(&filter) {
            filters.push(filter);
        }
    }
    filters
}

/// Colour and shape of a filter.
fn look(theme: Theme, index: usize) -> (egui::Color32, MarkerShape) {
    (
        SeriesStyle::new(theme, index).color,
        MARKERS[index % MARKERS.len()],
    )
}

/// One line with everything known about a picture.
fn describe(image: &ImageSummary, l: Language) -> String {
    let time = crate::platform::local_time(image.captured_at.0, "%H:%M:%S");
    let mut parts = vec![time];
    parts.extend(image.target_name.clone());
    parts.extend(image.filter.clone());
    parts.push(format!("{} s", l.decimal(image.exposure_s, 1)));
    for value in Value::ALL {
        if let Some(number) = value.of(image) {
            parts.push(format!("{} {}", value.name(l), value.text(number, l)));
        }
    }
    parts.join(", ")
}

/// The filters with their marks.
fn legend(ui: &mut egui::Ui, filters: &[Option<&str>], theme: Theme, l: Language) {
    if filters == [None] {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for (index, filter) in filters.iter().enumerate() {
            let (color, shape) = look(theme, index);
            ui.horizontal(|ui| {
                let side = ui.text_style_height(&egui::TextStyle::Body);
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(side), egui::Sense::hover());
                let line = theme::tokens(ui.ctx()).shape.emphasis;
                mark(ui.painter(), rect.center(), shape, color, line);
                ui.label(filter.unwrap_or(l.t("capture-night-no-filter")));
            });
        }
    });
}

/// The same shapes as in the plots.
fn mark(
    painter: &egui::Painter,
    at: egui::Pos2,
    shape: MarkerShape,
    color: egui::Color32,
    line: f32,
) {
    let r = POINT * 1.4;
    let stroke = egui::Stroke::new(line, color);
    let polygon = |points: &[(f32, f32)]| {
        let points = points.iter().map(|&(x, y)| at + egui::vec2(x, y) * r);
        painter.add(egui::Shape::convex_polygon(
            points.collect(),
            color,
            egui::Stroke::NONE,
        ));
    };
    let cross = |ends: &[(f32, f32)]| {
        for &(x, y) in ends {
            let end = egui::vec2(x, y) * r;
            painter.line_segment([at - end, at + end], stroke);
        }
    };
    match shape {
        MarkerShape::Diamond => polygon(&[(0.0, -1.0), (1.0, 0.0), (0.0, 1.0), (-1.0, 0.0)]),
        MarkerShape::Square => polygon(&[(-0.8, -0.8), (0.8, -0.8), (0.8, 0.8), (-0.8, 0.8)]),
        MarkerShape::Up => polygon(&[(0.0, -1.0), (0.9, 0.6), (-0.9, 0.6)]),
        MarkerShape::Down => polygon(&[(0.0, 1.0), (-0.9, -0.6), (0.9, -0.6)]),
        MarkerShape::Cross => cross(&[(0.7, 0.7), (0.7, -0.7)]),
        MarkerShape::Plus => cross(&[(1.0, 0.0), (0.0, 1.0)]),
        MarkerShape::Asterisk => cross(&[(0.0, 1.0), (0.87, 0.5), (0.87, -0.5)]),
        _ => {
            painter.circle_filled(at, r, color);
        }
    }
}

/// Marks at full minutes and hours of local time, at most about eight.
pub(crate) fn time_marks(bounds: (f64, f64), offset_s: f64) -> Vec<GridMark> {
    let span = bounds.1 - bounds.0;
    let step_size = TIME_STEPS
        .into_iter()
        .find(|step| span / step <= 8.0)
        .unwrap_or(86_400.0);
    let first = ((bounds.0 + offset_s) / step_size).ceil() * step_size - offset_s;
    (0..32)
        .map(|n| first + f64::from(n) * step_size)
        .take_while(|value| *value <= bounds.1)
        .map(|value| GridMark { value, step_size })
        .collect()
}

/// Offset of the local time to UTC at `at_s`, seconds.
pub(crate) fn zone_offset(at_s: f64) -> f64 {
    Timestamp::from_second(at_s as i64).map_or(0.0, |at| {
        f64::from(TimeZone::system().to_offset(at).seconds())
    })
}

/// Local time of a mark, unless it is so near the end that half of it would be cut off.
pub(crate) fn time_text(at_s: f64, range: &std::ops::RangeInclusive<f64>) -> String {
    if range.end() - at_s < (range.end() - range.start()) * EDGE {
        return String::new();
    }
    Timestamp::from_second(at_s.round() as i64).map_or_else(
        |_| String::new(),
        |at| crate::platform::local_time(at, "%H:%M"),
    )
}

/// Marks at round numbers, far enough apart that every one gets its number.
fn value_marks(bounds: (f64, f64), shortest: f64) -> Vec<GridMark> {
    let least = shortest * VALUE_STEP;
    let power = 10_f64.powf(least.log10().floor());
    let step_size = [1.0, 2.0, 5.0, 10.0]
        .map(|n| n * power)
        .into_iter()
        .find(|step| *step >= least)
        .unwrap_or(least);
    let first = (bounds.0 / step_size).ceil();
    (0..32)
        .map(|n| (first + f64::from(n)) * step_size)
        .take_while(|value| *value <= bounds.1)
        .map(|value| GridMark { value, step_size })
        .collect()
}

/// What all plots of the view share.
struct Chart<'a> {
    items: &'a [ImageSummary],
    filters: &'a [Option<&'a str>],
    span: (f64, f64),
    chosen: Uuid,
    theme: Theme,
    language: Language,
}

impl Chart<'_> {
    /// Draw the plots below each other. Returns the picture under the pointer and the clicked one.
    fn plots(&self, ui: &mut egui::Ui, values: &[Value]) -> (Option<usize>, Option<Uuid>) {
        let t = theme::tokens(ui.ctx());
        let gap = ui.spacing().item_spacing.y;
        let title = ui.text_style_height(&egui::TextStyle::Small) + gap;
        let room = ui.available_height() / values.len() as f32 - title - gap;
        let height = room.clamp(t.size.thumb * 1.25, t.size.plot_height * 1.5);
        let mut result = (None, None);
        egui::ScrollArea::vertical()
            .id_salt("capture-night-plots")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for value in values {
                    let output = self.plot(ui, *value, height);
                    result = (result.0.or(output.0), result.1.or(output.1));
                }
            });
        result
    }

    /// The value axis: all numbers, and never less than a part of the value.
    fn value_span(&self, value: Value) -> (f64, f64) {
        let (low, high) = self.extremes(value);
        let room = ((high.abs() * LEAST_SPAN - (high - low)) / 2.0).max(0.0);
        (low - room, high + room)
    }

    fn extremes(&self, value: Value) -> (f64, f64) {
        self.items
            .iter()
            .filter_map(|image| value.of(image))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), number| {
                (low.min(number), high.max(number))
            })
    }

    /// Draw one value. Returns the picture under the pointer and the clicked one.
    fn plot(&self, ui: &mut egui::Ui, value: Value, height: f32) -> (Option<usize>, Option<Uuid>) {
        let l = self.language;
        let t = theme::tokens(ui.ctx());
        let name = value.name(l);
        ui.label(egui::RichText::new(name).small());
        let offset = zone_offset(self.span.0);
        let (low, high) = self.value_span(value);
        let mut pointed = None;
        let mut opened = None;
        let plot = Plot::new(("capture-night", name))
            .height(height)
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_drag(false)
            .allow_boxed_zoom(false)
            .allow_axis_zoom_drag(false)
            .show_x(false)
            .show_y(false)
            .include_x(self.span.0)
            .include_x(self.span.1)
            .include_y(low)
            .include_y(high)
            // The same width in every plot, so equal times are below each other.
            .y_axis_min_width(t.size.hit_min * 1.4)
            .set_margin_fraction(egui::vec2(0.02, 0.12))
            .x_grid_spacer(move |input: GridInput| time_marks(input.bounds, offset))
            .x_axis_formatter(|mark, range| time_text(mark.value, range))
            .grid_spacing(GRID_FADE)
            .y_grid_spacer(|input: GridInput| value_marks(input.bounds, input.base_step_size))
            .y_axis_formatter(move |mark, _| l.axis(mark))
            .label_formatter(|_| None)
            .show(ui, |plot| {
                let mut places = Vec::new();
                for (index, filter) in self.filters.iter().enumerate() {
                    let points: Vec<(usize, [f64; 2])> = self
                        .items
                        .iter()
                        .enumerate()
                        .filter(|(_, image)| image.filter.as_deref() == *filter)
                        .filter_map(|(at, image)| {
                            let time = image.captured_at.0.as_second() as f64;
                            value.of(image).map(|number| (at, [time, number]))
                        })
                        .collect();
                    let xy: Vec<[f64; 2]> = points.iter().map(|(_, point)| *point).collect();
                    let (color, shape) = look(self.theme, index);
                    plot.points(Points::new("", xy).color(color).shape(shape).radius(POINT));
                    places.extend(points);
                }
                let transform = *plot.transform();
                let pointer = plot.response().hover_pos();
                pointed = pointer.and_then(|pointer| {
                    places
                        .iter()
                        .map(|(at, [x, y])| {
                            let place = transform.position_from_point(&PlotPoint::new(*x, *y));
                            (*at, place.distance(pointer))
                        })
                        .filter(|(_, distance)| *distance <= t.size.hit_min)
                        .min_by(|a, b| a.1.total_cmp(&b.1))
                        .map(|(at, _)| at)
                });
                if plot.response().clicked() {
                    opened = pointed.map(|at| self.items[at].id);
                }
                let ringed = pointed.map_or(self.chosen, |at| self.items[at].id);
                if let Some((_, point)) = places.iter().find(|(at, _)| self.items[*at].id == ringed)
                {
                    plot.points(
                        Points::new("", vec![*point])
                            .color(t.color.marker)
                            .filled(false)
                            .radius(RING),
                    );
                }
            });
        if pointed.is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let summary = self.summary(value);
        plot.response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Image, true, name);
            info.current_text_value = Some(summary.clone());
            info
        });
        (pointed, opened)
    }

    /// The plot in words: number of pictures, smallest, largest and newest value.
    fn summary(&self, value: Value) -> String {
        let l = self.language;
        let numbers: Vec<f64> = self.items.iter().filter_map(|i| value.of(i)).collect();
        let (low, high) = self.extremes(value);
        tr!(
            l,
            "capture-night-summary",
            count = numbers.len(),
            low = value.text(low, l),
            high = value.text(high, l),
            last = value.text(numbers.last().copied().unwrap_or_default(), l)
        )
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    /// A light frame `minutes` after 20:00 UTC.
    pub(crate) fn picture(minutes: i64, filter: &str, hfr: f64) -> ImageSummary {
        let start: Timestamp = "2026-12-24T20:00:00Z".parse().unwrap();
        serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(),
            "capturedAt": (start + minutes.minutes()).to_string(),
            "type": "light", "exposureS": 300.0, "filter": filter, "targetName": "NGC 7000",
            "widthPx": 3000, "heightPx": 2000, "binning": 1, "saved": true,
            "stats": { "mean": 812.4, "median": 790.0 + hfr * 10.0, "stdev": 55.1, "mad": 21.0,
                "min": 500.0, "max": 65535.0 },
            "starCount": 900 - minutes, "hfrPx": hfr,
        }))
        .unwrap()
    }

    #[test]
    fn a_night_starts_at_the_noon_before() {
        let zone = TimeZone::fixed(jiff::tz::offset(1));
        let start = |at: &str| night_start(at.parse().unwrap(), &zone).to_string();
        assert_eq!(start("2026-12-24T20:00:00Z"), "2026-12-24T11:00:00Z");
        assert_eq!(start("2026-12-25T04:00:00Z"), "2026-12-24T11:00:00Z");
        assert_eq!(start("2026-12-25T11:00:00Z"), "2026-12-25T11:00:00Z");
    }

    #[test]
    fn value_marks_are_round_and_far_enough_apart() {
        // One point is 0.01, so 32 points are 0.32.
        let marks = value_marks((1.9, 3.6), 0.08);
        let values: Vec<f64> = marks.iter().map(|mark| mark.value).collect();
        assert_eq!(values, [2.0, 2.5, 3.0, 3.5]);
    }

    #[test]
    fn time_marks_stand_at_full_local_hours() {
        // 20:10 to 03:10 UTC in a zone half an hour ahead.
        let marks = time_marks((72_600.0, 97_800.0), 1800.0);
        assert_eq!(marks.len(), 7);
        for mark in &marks {
            assert_eq!((mark.value + 1800.0) % 3600.0, 0.0);
        }
        assert!(time_marks((0.0, 120.0), 0.0).len() >= 2);
    }

    #[test]
    fn it_asks_only_while_it_is_on_the_screen_and_something_changed() {
        let mut night = Night::default();
        let now = Instant::now() + INTERVAL;
        assert!(!night.due(None, now), "not drawn");
        night.drawn = true;
        assert!(night.due(None, now));
        night.apply(Ok(vec![picture(0, "Ha", 2.0)]));
        night.drawn = true;
        assert!(!night.due(None, now + INTERVAL), "nothing new");
        night.drawn = true;
        assert!(!night.due(Some(Uuid::now_v7()), now), "too soon");
        night.drawn = true;
        assert!(night.due(Some(Uuid::now_v7()), now + INTERVAL));
    }

    #[test]
    fn the_buttons_step_through_the_night_and_open_a_picture() {
        let mut night = Night::default();
        let items = vec![
            picture(0, "Ha", 2.0),
            picture(6, "OIII", 2.5),
            picture(12, "Ha", 3.0),
        ];
        let middle = items[1].id;
        night.apply(Ok(items));
        let mut harness = Harness::builder()
            .with_size(egui::vec2(760.0, 460.0))
            .build_ui_state(
                |ui, (night, opened): &mut (Night, Option<Uuid>)| {
                    Theme::Dark.apply(ui.ctx());
                    if let Some(id) = night.show(ui, Theme::Dark, Language::English) {
                        *opened = Some(id);
                    }
                },
                (night, None),
            );
        harness.run_steps(3);
        // Nobody guided, so there is no switch for it.
        assert!(harness.query_by_label("Guiding RMS").is_none());
        harness.get_by_label("Previous picture").click();
        harness.run_steps(3);
        assert!(harness.query_by_label_contains("OIII, 300").is_some());
        harness.get_by_label("Open picture").click();
        harness.run_steps(3);
        assert_eq!(harness.state().1, Some(middle));
    }

    #[test]
    fn a_click_on_a_point_opens_its_picture() {
        let mut night = Night::default();
        let items = vec![picture(0, "Ha", 2.0), picture(60, "Ha", 3.0)];
        let last = items[1].id;
        night.apply(Ok(items));
        let mut harness = Harness::builder()
            .with_size(egui::vec2(760.0, 460.0))
            .build_ui_state(
                |ui, (night, opened): &mut (Night, Option<Uuid>)| {
                    Theme::Dark.apply(ui.ctx());
                    if let Some(id) = night.show(ui, Theme::Dark, Language::English) {
                        *opened = Some(id);
                    }
                },
                (night, None),
            );
        harness.run_steps(3);
        let plot = harness
            .get_by_role_and_label(egui::accesskit::Role::Image, "HFR")
            .rect();
        // The last picture has the largest value: top right.
        let at = egui::pos2(plot.right() - 24.0, plot.top() + 14.0);
        harness.hover_at(at);
        harness.run_steps(2);
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            harness.run_steps(2);
        }
        assert_eq!(harness.state().1, Some(last));
    }
}
