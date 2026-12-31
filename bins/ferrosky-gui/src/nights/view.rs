// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! One night drawn: totals, what the time went into, the targets, the course of the values, the
//! frames to look at and the events.

use crate::capture::night::{GRID_FADE, Value, report_chart, time_marks, time_text, zone_offset};
use crate::i18n::tr;
use crate::platform::{card_gap, duration_text, local_time, muted, when};
use crate::plot_series::SeriesStyle;
use crate::theme::components::{Card, Readout, Severity, TitleLevel, status_text, title};
use crate::theme::{self, Theme};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use egui_plot::{GridInput, Line, Plot, Polygon};
use ferrosky_proto::{
    FrameTypeDto, ImageStatsDto, ImageSummary, NightDetails, NightFrame, NightTarget, NightUse,
    ReportCloseReason, ReportEvent, ReportTarget, SessionReport, Timestamp, Uuid,
};

/// Rows of a long table before it is cut.
const ROWS: usize = 50;
/// Earlier nights of a target.
const EARLIER: usize = 10;
/// Narrowest window part that carries the picture and the curve beside each other.
const PAIR: f32 = 700.0;
/// Narrowest one with the tables below them.
const PAIR_TABLES: f32 = 960.0;

/// The night on the screen.
pub(crate) struct Shown {
    report: SessionReport,
    /// Frames in the form the chart of the pictures page draws.
    images: Vec<ImageSummary>,
    pictures: Vec<Option<egui::ColorImage>>,
    textures: Vec<Option<egui::TextureHandle>>,
    value: Value,
}

impl Shown {
    pub(super) fn new(report: SessionReport, pictures: Vec<Option<egui::ColorImage>>) -> Self {
        let images: Vec<ImageSummary> = report.details.as_deref().map_or_else(Vec::new, |d| {
            d.frames.iter().map(|f| image(f, &report)).collect()
        });
        let value = Value::ALL
            .into_iter()
            .find(|value| images.iter().any(|image| value.of(image).is_some()))
            .unwrap_or(Value::Hfr);
        Self {
            textures: vec![None; pictures.len()],
            report,
            images,
            pictures,
            value,
        }
    }

    pub(super) fn report(&self) -> &SessionReport {
        &self.report
    }

    /// Name offered for the saved page.
    pub(super) fn file_name(&self) -> String {
        local_time(self.report.opened_at.0, "night-%Y-%m-%d-%H%M.html")
    }

    pub(super) fn show(&mut self, ui: &mut egui::Ui, theme: Theme, l: Language) {
        let id = self.report.id;
        egui::ScrollArea::vertical()
            .id_salt(("night-report", id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.head(ui, l);
                let Some(details) = self.report.details.as_deref() else {
                    card_gap(ui);
                    muted(ui, l.t("nights-old"));
                    self.targets(ui, theme, l);
                    self.events(ui, l);
                    return;
                };
                if !details.spans.is_empty() {
                    card_gap(ui);
                    course(ui, &self.report, details, l);
                }
                self.targets(ui, theme, l);
                self.values(ui, theme, l);
                self.suspects(ui, l);
                self.events(ui, l);
                self.devices(ui, l);
            });
    }

    fn head(&self, ui: &mut egui::Ui, l: Language) {
        let report = &self.report;
        let length = seconds(report.closed_at) - seconds(report.opened_at);
        muted(
            ui,
            format!(
                "{} - {} ({}), {}",
                when(report.opened_at),
                clock(report.closed_at),
                duration_text(length),
                close_reason(report.close_reason, l),
            ),
        );
        if let Some(error) = &report.sequence_error {
            status_text(ui, Severity::Danger, error);
        }
        let details = report.details.as_deref();
        let mut figures = vec![
            ("nights-lights", report.totals.lights.to_string(), None),
            (
                "nights-exposure",
                duration_text(report.totals.exposure_s),
                None,
            ),
        ];
        if let Some(share) = details.and_then(|d| d.yield_share) {
            figures.push(("nights-yield", l.decimal(share * 100.0, 0), Some("%")));
        }
        if let Some(hfr) = report.totals.median_hfr_px {
            figures.push(("nights-hfr", l.decimal(hfr, 2), Some("px")));
        }
        if let Some(fwhm) = details.and_then(|d| d.quality.fwhm_px) {
            figures.push(("nights-fwhm", l.decimal(fwhm.median, 2), Some("px")));
        }
        if let Some(rms) = report.guiding.rms_total {
            let unit = if report.guiding.unit == "arcsec" {
                "″"
            } else {
                "px"
            };
            figures.push(("nights-guiding", l.decimal(rms, 2), Some(unit)));
        }
        let focus = report.autofocus;
        if focus.runs + focus.failed > 0 {
            figures.push(("nights-focus", focus.runs.to_string(), None));
        }
        let failed = tr!(l, "nights-failed", failed = focus.failed);
        let gap = theme::space(ui).section;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (label, value, unit) in &figures {
                let mut readout = Readout::new(l.t(label), value);
                if let Some(unit) = unit {
                    readout = readout.unit(unit);
                }
                if *label == "nights-focus" && focus.failed > 0 {
                    readout = readout.note(&failed);
                }
                ui.add(readout);
            }
        });
    }

    fn targets(&mut self, ui: &mut egui::Ui, theme: Theme, l: Language) {
        let Self {
            report,
            pictures,
            textures,
            ..
        } = self;
        for (index, target) in report.targets.iter().enumerate() {
            card_gap(ui);
            let label = target_name(report, index, l);
            Card::new().title(&label).fill_width().show(ui, |ui| {
                let details = report.details.as_ref().and_then(|d| d.targets.get(index));
                if let Some(details) = details {
                    muted(ui, target_line(details, l));
                }
                if let (Some(slot), Some(texture)) =
                    (pictures.get_mut(index), textures.get_mut(index))
                    && let Some(pixels) = slot.take()
                {
                    *texture = Some(ui.ctx().load_texture(
                        format!("night-{}-{index}", report.id),
                        pixels,
                        egui::TextureOptions::LINEAR,
                    ));
                }
                let texture = textures.get(index).and_then(Option::as_ref);
                let curve = details.filter(|d| d.altitude.len() > 1);
                if let (Some(texture), Some(curve)) = (texture, curve)
                    && ui.available_width() >= PAIR_TABLES
                {
                    ui.columns(2, |columns| {
                        picture(&mut columns[0], texture, l);
                        filters(&mut columns[0], target, details, index, l);
                        altitude(&mut columns[1], curve, index, theme, l);
                        earlier(&mut columns[1], curve, index, l);
                    });
                    return;
                }
                match (texture, curve) {
                    (Some(texture), Some(curve)) if ui.available_width() >= PAIR => {
                        ui.columns(2, |columns| {
                            picture(&mut columns[0], texture, l);
                            altitude(&mut columns[1], curve, index, theme, l);
                        });
                    }
                    (texture, curve) => {
                        if let Some(texture) = texture {
                            picture(ui, texture, l);
                        }
                        if let Some(curve) = curve {
                            altitude(ui, curve, index, theme, l);
                        }
                    }
                }
                filters(ui, target, details, index, l);
                if let Some(details) = details {
                    earlier(ui, details, index, l);
                }
            });
        }
    }

    fn values(&mut self, ui: &mut egui::Ui, theme: Theme, l: Language) {
        let images = &self.images;
        let known: Vec<Value> = Value::ALL
            .into_iter()
            .filter(|value| images.iter().filter(|i| value.of(i).is_some()).count() > 1)
            .collect();
        if known.is_empty() {
            return;
        }
        card_gap(ui);
        Card::new()
            .title(l.t("nights-values"))
            .fill_width()
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for value in known {
                        ui.selectable_value(&mut self.value, value, value.name(l));
                    }
                });
                report_chart(ui, images, self.value, theme, l);
            });
    }

    fn suspects(&self, ui: &mut egui::Ui, l: Language) {
        let Some(details) = self.report.details.as_deref() else {
            return;
        };
        if details.frames.is_empty() {
            return;
        }
        let suspects: Vec<&NightFrame> = details
            .frames
            .iter()
            .filter(|frame| frame.blurred || frame.few_stars)
            .collect();
        card_gap(ui);
        Card::new()
            .title(l.t("nights-suspects"))
            .fill_width()
            .show(ui, |ui| {
                if suspects.is_empty() {
                    status_text(ui, Severity::Success, l.t("nights-suspects-none"));
                    return;
                }
                muted(ui, l.t("nights-suspects-hint"));
                table(ui, "night-suspects", |ui| {
                    header(
                        ui,
                        l,
                        &[
                            "nights-time",
                            "nights-target",
                            "nights-filter",
                            "nights-hfr-short",
                            "nights-stars",
                            "nights-why",
                        ],
                    );
                    for frame in suspects.iter().take(ROWS) {
                        ui.label(clock(frame.at));
                        cell(ui, &target_name(&self.report, frame.target as usize, l));
                        ui.label(frame.filter.as_deref().unwrap_or("-"));
                        ui.label(optional(frame.hfr_px, 2, " px", l));
                        ui.label(optional(frame.stars.map(f64::from), 0, "", l));
                        let why = match (frame.blurred, frame.few_stars) {
                            (true, true) => "nights-why-both",
                            (true, false) => "nights-why-blurred",
                            _ => "nights-why-stars",
                        };
                        cell(ui, l.t(why));
                        ui.end_row();
                    }
                });
                more(ui, suspects.len(), l);
            });
    }

    fn events(&self, ui: &mut egui::Ui, l: Language) {
        // Good autofocus runs stand in the figures and in the course of the night.
        let events = &self.report.timeline;
        if events.is_empty() {
            return;
        }
        card_gap(ui);
        Card::new()
            .title(l.t("nights-events"))
            .fill_width()
            .show(ui, |ui| {
                for event in events.iter().take(ROWS) {
                    let mut line = format!("{}  {}", clock(event.at), l.t(event_name(event)));
                    let detail = event.detail();
                    if !detail.is_empty() {
                        line.push_str(": ");
                        line.push_str(detail);
                    }
                    ui.add(egui::Label::new(line).wrap());
                }
                more(ui, events.len(), l);
            });
    }

    fn devices(&self, ui: &mut egui::Ui, l: Language) {
        let Some(details) = self.report.details.as_deref() else {
            return;
        };
        if details.devices.is_empty() {
            return;
        }
        card_gap(ui);
        Card::new()
            .title(l.t("nights-devices"))
            .fill_width()
            .show(ui, |ui| {
                if let Some(profile) = &details.profile {
                    muted(ui, tr!(l, "nights-profile", name = profile.as_str()));
                }
                let names: Vec<&str> = details.devices.iter().map(|d| d.name.as_str()).collect();
                ui.add(egui::Label::new(names.join(", ")).wrap());
            });
    }
}

/// One row per target and use: when it ran and how long in all. Rows instead of colours, so the
/// red light of the night hides nothing.
fn course(ui: &mut egui::Ui, report: &SessionReport, details: &NightDetails, l: Language) {
    let (Some(first), Some(last)) = (details.spans.first(), details.spans.last()) else {
        return;
    };
    let span = (
        seconds(first.from),
        seconds(last.to).max(seconds(first.from) + 1.0),
    );
    let total: f64 = details.time.iter().map(|time| time.seconds).sum();
    let of = |spans: &mut dyn Iterator<Item = &ferrosky_proto::NightSpan>| {
        spans
            .map(|s| (seconds(s.from), seconds(s.to)))
            .collect::<Vec<_>>()
    };
    let mut lanes: Vec<Lane> = Vec::new();
    for index in 0..report.targets.len() {
        let pieces = of(&mut details.spans.iter().filter(|s| {
            s.kind == NightUse::Exposure && s.target.is_some_and(|t| t as usize == index)
        }));
        if !pieces.is_empty() {
            lanes.push(Lane {
                name: target_name(report, index, l),
                seconds: report.targets[index].exposure_s,
                pieces,
                count: report.targets[index].frames,
                exposure: true,
            });
        }
    }
    for time in &details.time {
        if time.kind == NightUse::Exposure || time.seconds < 1.0 {
            continue;
        }
        lanes.push(Lane {
            name: l.t(use_name(time.kind)).to_owned(),
            seconds: time.seconds,
            pieces: of(&mut details.spans.iter().filter(|s| s.kind == time.kind)),
            count: time.count,
            exposure: false,
        });
    }
    Card::new()
        .title(l.t("nights-course"))
        .fill_width()
        .show(ui, |ui| {
            for lane in &lanes {
                lane.show(ui, span, total, l);
            }
            hours(ui, span);
            muted(ui, l.t("nights-course-hint"));
        });
}

/// One row of the course of the night.
struct Lane {
    name: String,
    seconds: f64,
    count: u32,
    /// From and to, seconds.
    pieces: Vec<(f64, f64)>,
    exposure: bool,
}

/// Widths of the name and the figures beside the band.
fn lane_widths(ui: &egui::Ui) -> (f32, f32) {
    let all = ui.available_width();
    ((all * 0.24).clamp(110.0, 230.0), 150.0)
}

impl Lane {
    fn show(&self, ui: &mut egui::Ui, span: (f64, f64), total: f64, l: Language) {
        let t = theme::tokens(ui.ctx());
        let (left, right) = lane_widths(ui);
        let height = ui.text_style_height(&egui::TextStyle::Body) + t.space.inline / 2.0;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::hover(),
        );
        let share = 100.0 * self.seconds / total.max(1.0);
        let share = if share < 0.95 {
            "< 1".to_owned()
        } else {
            l.decimal(share, 0)
        };
        let figures = format!("{}, {share} %", duration_text(self.seconds));
        let words = if self.count == 0 {
            format!("{}: {figures}", self.name)
        } else {
            let mean = duration_text(self.seconds / f64::from(self.count));
            tr!(
                l,
                "nights-lane",
                name = self.name.as_str(),
                figures = figures.as_str(),
                count = self.count,
                mean = mean
            )
        };
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
        let text = |ui: &egui::Ui, text: &str, width: f32, color| {
            egui::WidgetText::from(RichText::new(text).color(color)).into_galley(
                ui,
                Some(egui::TextWrapMode::Truncate),
                width,
                egui::TextStyle::Body,
            )
        };
        let gap = t.space.inline;
        let galley = text(ui, &self.name, left - gap, t.color.ink);
        let top = rect.center().y - galley.size().y / 2.0;
        ui.painter()
            .galley(egui::pos2(rect.left(), top), galley, t.color.ink);
        let galley = text(ui, &figures, right - gap, t.color.ink_muted);
        let at = egui::pos2(rect.right() - galley.size().x, top);
        ui.painter().galley(at, galley, t.color.ink_muted);
        let band = band(rect, left, right).shrink2(egui::vec2(0.0, 3.0));
        ui.painter().rect_filled(band, 0.0, t.color.viewport);
        let color = if self.exposure {
            t.color.accent
        } else {
            t.color.ink_muted
        };
        for &(from, to) in &self.pieces {
            let (from, to) = (place(from, span, band), place(to, span, band));
            let piece = egui::Rect::from_x_y_ranges(from..=to.max(from + 1.0), band.y_range());
            ui.painter().rect_filled(piece, 0.0, color);
        }
        response.on_hover_text(words);
    }
}

fn band(row: egui::Rect, left: f32, right: f32) -> egui::Rect {
    egui::Rect::from_x_y_ranges(
        row.left() + left..=(row.right() - right).max(row.left() + left + 1.0),
        row.y_range(),
    )
}

fn place(at: f64, span: (f64, f64), band: egui::Rect) -> f32 {
    band.left() + ((at - span.0) / (span.1 - span.0)) as f32 * band.width()
}

/// The hours below the rows.
fn hours(ui: &mut egui::Ui, span: (f64, f64)) {
    let t = theme::tokens(ui.ctx());
    let (left, right) = lane_widths(ui);
    let height = ui.text_style_height(&egui::TextStyle::Small) + t.space.inline;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let band = band(rect, left, right);
    let font = egui::TextStyle::Small.resolve(ui.style());
    let mut free = f32::NEG_INFINITY;
    for mark in time_marks(span, zone_offset(span.0)) {
        let x = place(mark.value, span, band);
        let text = time_text(mark.value, &(f64::NEG_INFINITY..=f64::INFINITY));
        let galley = ui
            .painter()
            .layout_no_wrap(text, font.clone(), t.color.ink_muted);
        let from = x - galley.size().x / 2.0;
        ui.painter().vline(
            x,
            band.top()..=band.top() + 4.0,
            egui::Stroke::new(t.shape.line, t.color.line),
        );
        if from >= free {
            free = from + galley.size().x + t.space.inline;
            ui.painter()
                .galley(egui::pos2(from, band.top() + 5.0), galley, t.color.ink);
        }
    }
}

fn picture(ui: &mut egui::Ui, texture: &egui::TextureHandle, l: Language) {
    let t = theme::tokens(ui.ctx());
    let size = texture.resolution_vec2();
    let room = egui::vec2(ui.available_width(), t.size.plot_height);
    let scale = (room.x / size.x).min(room.y / size.y);
    let image = egui::Image::new(egui::load::SizedTexture::new(texture.id(), size * scale))
        .tint(t.color.texture_tint());
    crate::theme::components::named(ui.add(image), l.t("nights-picture"));
    muted(ui, l.t("nights-picture"));
}

/// Altitude of the target and the Moon, the time of the exposures marked.
fn altitude(ui: &mut egui::Ui, target: &NightTarget, index: usize, theme: Theme, l: Language) {
    let t = theme::tokens(ui.ctx());
    let curve = &target.altitude;
    let offset = zone_offset(seconds(curve[0].at));
    let main = SeriesStyle::new(theme, 0);
    let moon = SeriesStyle::new(theme, 1);
    let (from, to) = (seconds(target.first_at), seconds(target.last_at));
    let plot = Plot::new(("night-altitude", index))
        .height(t.size.plot_height * 0.75)
        .allow_scroll(false)
        .allow_zoom(false)
        .allow_drag(false)
        .allow_boxed_zoom(false)
        .allow_axis_zoom_drag(false)
        .show_x(false)
        .show_y(false)
        .include_y(0.0)
        .include_y(90.0)
        .set_margin_fraction(egui::vec2(0.02, 0.0))
        .x_grid_spacer(move |input: GridInput| time_marks(input.bounds, offset))
        .x_axis_formatter(|mark, range| time_text(mark.value, range))
        .grid_spacing(GRID_FADE)
        .y_axis_formatter(move |mark, _| format!("{}°", l.axis(mark)))
        .label_formatter(|_| None)
        .show(ui, |plot| {
            plot.polygon(
                Polygon::new("", vec![[from, 0.0], [to, 0.0], [to, 90.0], [from, 90.0]])
                    .fill_color(main.color.gamma_multiply(0.15))
                    .stroke(egui::Stroke::NONE),
            );
            // The Moon below the horizon has no line, also not between two rises.
            for up in curve.split(|p| p.moon_deg.is_none_or(|deg| deg < 0.0)) {
                let points: Vec<[f64; 2]> = up
                    .iter()
                    .filter_map(|p| p.moon_deg.map(|deg| [seconds(p.at), deg]))
                    .collect();
                if !points.is_empty() {
                    plot.line(Line::new("", points).color(moon.color).style(moon.line));
                }
            }
            let points: Vec<[f64; 2]> = curve
                .iter()
                .map(|p| [seconds(p.at), p.target_deg])
                .collect();
            plot.line(Line::new("", points).color(main.color).width(2.5));
        });
    let has_moon = curve
        .iter()
        .any(|p| p.moon_deg.is_some_and(|deg| deg >= 0.0));
    let text = l.t(if has_moon {
        "nights-altitude-moon"
    } else {
        "nights-altitude"
    });
    plot.response
        .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, text));
    muted(ui, text);
}

fn filters(
    ui: &mut egui::Ui,
    target: &ReportTarget,
    details: Option<&NightTarget>,
    index: usize,
    l: Language,
) {
    let all = |name: &str| {
        details
            .and_then(|d| {
                d.total_by_filter
                    .iter()
                    .find(|(known, _)| known.eq_ignore_ascii_case(name))
            })
            .map_or_else(|| "-".to_owned(), |(_, seconds)| duration_text(*seconds))
    };
    table(ui, ("night-filters", index), |ui| {
        header(
            ui,
            l,
            &[
                "nights-filter",
                "nights-frames",
                "nights-exposure",
                "nights-hfr-short",
                "nights-stars",
                "nights-all",
            ],
        );
        for filter in &target.filters {
            ui.label(filter.filter.as_deref().unwrap_or("-"));
            ui.label(filter.frames.to_string());
            ui.label(duration_text(filter.exposure_s));
            ui.label(optional(filter.median_hfr_px, 2, " px", l));
            ui.label(optional(filter.median_stars, 0, "", l));
            ui.label(all(filter.filter.as_deref().unwrap_or_default()));
            ui.end_row();
        }
        ui.strong(l.t("nights-total"));
        ui.label(target.frames.to_string());
        ui.label(duration_text(target.exposure_s));
        ui.label("");
        ui.label("");
        ui.label(details.map_or_else(|| "-".to_owned(), |d| duration_text(d.total_exposure_s)));
        ui.end_row();
    });
}

fn earlier(ui: &mut egui::Ui, target: &NightTarget, index: usize, l: Language) {
    if target.history.is_empty() {
        return;
    }
    title(ui, TitleLevel::Section, l.t("nights-earlier"));
    table(ui, ("night-earlier", index), |ui| {
        header(
            ui,
            l,
            &[
                "nights-night",
                "nights-frames",
                "nights-exposure",
                "nights-hfr-short",
            ],
        );
        for night in target.history.iter().take(EARLIER) {
            ui.label(local_time(night.opened_at.0, "%Y-%m-%d"));
            ui.label(night.frames.to_string());
            ui.label(duration_text(night.exposure_s));
            ui.label(optional(night.median_hfr_px, 2, " px", l));
            ui.end_row();
        }
    });
}

/// A table that scrolls sideways when the window is narrow.
fn table(
    ui: &mut egui::Ui,
    id: impl std::hash::Hash + std::fmt::Debug,
    rows: impl FnOnce(&mut egui::Ui),
) {
    let id = egui::Id::unique(id);
    let gap = theme::space(ui).section;
    egui::ScrollArea::horizontal()
        .id_salt(id)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            egui::Grid::new(id)
                .striped(true)
                .spacing(egui::vec2(gap, ui.spacing().item_spacing.y))
                .show(ui, rows);
        });
}

fn header(ui: &mut egui::Ui, l: Language, names: &[&'static str]) {
    let color = theme::tokens(ui.ctx()).color.ink_muted;
    for name in names {
        ui.label(RichText::new(l.t(name)).small().color(color));
    }
    ui.end_row();
}

fn cell(ui: &mut egui::Ui, text: &str) {
    ui.add(egui::Label::new(text).extend());
}

fn more(ui: &mut egui::Ui, count: usize, l: Language) {
    if count > ROWS {
        muted(ui, tr!(l, "nights-more", count = count - ROWS));
    }
}

fn optional(value: Option<f64>, digits: usize, unit: &str, l: Language) -> String {
    value.map_or_else(
        || "-".to_owned(),
        |value| format!("{}{unit}", l.decimal(value, digits)),
    )
}

fn target_name(report: &SessionReport, index: usize, l: Language) -> String {
    report
        .targets
        .get(index)
        .and_then(|target| target.name.clone())
        .unwrap_or_else(|| l.t("nights-no-target").to_owned())
}

fn target_line(target: &NightTarget, l: Language) -> String {
    let mut parts = vec![format!(
        "{} - {}",
        clock(target.first_at),
        clock(target.last_at)
    )];
    if let (Some(ra), Some(dec)) = (target.ra_deg, target.dec_deg) {
        parts.push(tr!(
            l,
            "nights-coordinates",
            ra = l.decimal(ra / 15.0, 3),
            dec = l.decimal(dec, 2)
        ));
    }
    if let Some(angle) = target.position_angle_deg {
        parts.push(tr!(l, "nights-angle", angle = l.decimal(angle, 0)));
    }
    parts.join(", ")
}

/// A frame of the report in the form of a picture of the list.
fn image(frame: &NightFrame, report: &SessionReport) -> ImageSummary {
    ImageSummary {
        id: Uuid::nil(),
        captured_at: frame.at,
        type_: FrameTypeDto::Light,
        exposure_s: frame.exposure_s,
        filter: frame.filter.clone(),
        target_name: report
            .targets
            .get(frame.target as usize)
            .and_then(|target| target.name.clone()),
        camera_name: None,
        width_px: 0,
        height_px: 0,
        binning: 1,
        gain: None,
        offset: None,
        sensor_temperature_c: frame.sensor_c,
        saved: true,
        file_name: None,
        stats: frame.background.map(|median| ImageStatsDto {
            mean: median,
            median,
            stdev: 0.0,
            mad: 0.0,
            min: 0.0,
            max: 0.0,
        }),
        star_count: frame.stars,
        hfr_px: frame.hfr_px,
        fwhm_px: frame.fwhm_px,
        eccentricity: frame.eccentricity,
        view_rotated: false,
        guiding_rms_arcsec: frame.guiding_arcsec,
    }
}

fn seconds(at: Timestamp) -> f64 {
    at.0.as_second() as f64
}

fn clock(at: Timestamp) -> String {
    local_time(at.0, "%H:%M")
}

fn close_reason(reason: ReportCloseReason, l: Language) -> &'static str {
    l.t(match reason {
        ReportCloseReason::SequenceFinished => "platform-close-finished",
        ReportCloseReason::SequenceFailed => "platform-close-failed",
        ReportCloseReason::SequenceStopped => "platform-close-stopped",
        ReportCloseReason::Manual => "platform-close-manual",
        ReportCloseReason::Dawn => "platform-close-dawn",
    })
}

fn use_name(kind: NightUse) -> &'static str {
    match kind {
        NightUse::Exposure => "nights-exposure",
        NightUse::Unsafe => "nights-use-unsafe",
        NightUse::Offline => "nights-use-offline",
        NightUse::Flip => "nights-use-flip",
        NightUse::Autofocus => "nights-use-autofocus",
        NightUse::Centering => "nights-use-centering",
        NightUse::Guiding => "nights-use-guiding",
        NightUse::Calibration => "nights-use-calibration",
        NightUse::Devices => "nights-use-devices",
        NightUse::Waiting => "nights-use-waiting",
        NightUse::Other => "nights-use-other",
    }
}

fn event_name(event: &ReportEvent) -> &'static str {
    match event.kind.as_str() {
        "autofocus" => "nights-event-autofocus",
        "flip" if event.flipped() => "nights-event-flip",
        "flip" => "nights-event-flip-failed",
        "recenterFailed" => "nights-event-recenter",
        "diskLow" => "nights-event-disk",
        "domeReopened" => "nights-event-dome",
        "guidingLost" => "nights-event-star",
        "deviceLost" => "nights-event-device",
        "safetyUnsafe" => "nights-use-unsafe",
        "imageSaveFailed" => "nights-event-save",
        "interrupted" => "nights-event-interrupted",
        _ => "nights-event-error",
    }
}
