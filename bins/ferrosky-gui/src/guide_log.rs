// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guide log viewer (Guiding area): log files, sessions and sections with their statistics,
//! and the RA/Dec error and pulse charts of one section with dither and settle markers.
//!
//! Layout follows G3: the section summary on top, the charts as the main view, header details
//! below (advanced mode only).

use crate::i18n::tr;
use crate::plot_series::{SeriesStyle, add_series};
use crate::theme::components::{
    Banner, Button, Card, Chip, DeviceRow, Glyph, Readout, ReadoutState, Severity, Status,
    TitleLevel, status_text, title,
};
use crate::theme::{Palette, Theme, tokens};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use egui_plot::{
    Bar, BarChart, HoverPosition, Legend, LineStyle, MarkerShape, Plot, Points, VLine,
};
use ferrosky_client::Client;
use ferrosky_proto::{
    GuideLogDto, GuideLogEventKindDto, GuideLogFileDto, GuideLogSampleDto, GuideLogSamplesDto,
    GuideLogSamplesQuery, GuideLogSectionDto, GuideLogSectionKindDto, GuideLogSourceDto,
    GuideLogStatsDto, PulseDirectionDto,
};

/// Rows requested per section; the daemon downsamples longer sections (largest excursion per
/// bucket, dropped frames kept).
const MAX_SAMPLES: u32 = 4000;

pub(super) enum Request {
    List,
    Open(String),
    Samples {
        name: String,
        session: u32,
        section: u32,
    },
}

pub(super) enum Update {
    Listed(Result<Vec<GuideLogFileDto>, String>),
    Opened(String, Result<GuideLogDto, String>),
    Samples((String, u32, u32), Result<GuideLogSamplesDto, String>),
}

impl Request {
    pub(super) async fn execute(self, client: &Client) -> Update {
        match self {
            Self::List => Update::Listed(
                client
                    .guider_logs()
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e)),
            ),
            Self::Open(name) => {
                let result = client
                    .guider_log(&name)
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e));
                Update::Opened(name, result)
            }
            Self::Samples {
                name,
                session,
                section,
            } => {
                let query = GuideLogSamplesQuery {
                    section: Some(section),
                    max: Some(MAX_SAMPLES),
                    ..GuideLogSamplesQuery::default()
                };
                let result = client
                    .guider_log_samples(&name, session, &query)
                    .await
                    .map_err(|e| crate::i18n::client_error_text(&e));
                Update::Samples((name, session, section), result)
            }
        }
    }
}

/// Display options of the charts.
#[derive(Clone, Copy)]
#[allow(clippy::struct_excessive_bools, reason = "independent view toggles")]
struct ViewOptions {
    arcsec: bool,
    pulses: bool,
    markers: bool,
    advanced: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            arcsec: true,
            pulses: true,
            markers: true,
            advanced: false,
        }
    }
}

#[derive(Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent request flags, as in the other panels"
)]
pub(super) struct Panel {
    files: Option<Vec<GuideLogFileDto>>,
    list_pending: bool,
    list_requested: bool,
    file: Option<String>,
    log: Option<GuideLogDto>,
    log_pending: bool,
    selection: Option<(u32, u32)>,
    samples: Option<GuideLogSamplesDto>,
    samples_pending: bool,
    error: Option<String>,
    /// Read the open file again once the list is there.
    reread: bool,
    view: ViewOptions,
    reset_view: bool,
}

impl Panel {
    /// Forget everything (new daemon connection).
    pub(super) fn clear(&mut self) {
        let view = self.view;
        *self = Self {
            view,
            ..Self::default()
        };
    }

    /// The first request when the view opens.
    pub(super) fn initial_request(&mut self) -> Option<Request> {
        if self.list_requested || self.list_pending {
            return None;
        }
        self.list_requested = true;
        self.list_pending = true;
        Some(Request::List)
    }

    pub(super) fn apply(&mut self, update: Update) -> Option<Request> {
        match update {
            Update::Listed(result) => {
                self.list_pending = false;
                match result {
                    Ok(files) => {
                        self.files = Some(files);
                        self.error = None;
                    }
                    Err(error) => {
                        self.error = Some(error);
                        return None;
                    }
                }
                if !std::mem::take(&mut self.reread) {
                    return None;
                }
                let name = self.file.clone()?;
                self.log_pending = true;
                Some(Request::Open(name))
            }
            Update::Opened(name, result) => {
                if self.file.as_deref() != Some(name.as_str()) {
                    return None;
                }
                self.log_pending = false;
                match result {
                    Ok(log) => {
                        // open the last guiding section (the most recent one)
                        let pick = log.sessions.iter().rev().find_map(|s| {
                            s.sections
                                .iter()
                                .rev()
                                .find(|x| x.kind == GuideLogSectionKindDto::Guiding)
                                .map(|x| (s.index, x.index))
                        });
                        // Reading a file again keeps the section on screen.
                        let shown = self.selection.filter(|&(session, section)| {
                            log.sessions
                                .get(session as usize)
                                .is_some_and(|s| s.sections.len() > section as usize)
                        });
                        let pick = shown.or(pick);
                        self.log = Some(log);
                        self.error = None;
                        pick.and_then(|(session, section)| self.select(session, section))
                    }
                    Err(error) => {
                        self.error = Some(error);
                        None
                    }
                }
            }
            Update::Samples((name, session, section), result) => {
                if self.file.as_deref() != Some(name.as_str())
                    || self.selection != Some((session, section))
                {
                    return None;
                }
                self.samples_pending = false;
                match result {
                    Ok(samples) => {
                        self.samples = Some(samples);
                        self.reset_view = true;
                        self.error = None;
                    }
                    Err(error) => self.error = Some(error),
                }
                None
            }
        }
    }

    fn open(&mut self, name: &str) -> Request {
        self.file = Some(name.to_owned());
        self.log = None;
        self.selection = None;
        self.samples = None;
        self.log_pending = true;
        Request::Open(name.to_owned())
    }

    fn select(&mut self, session: u32, section: u32) -> Option<Request> {
        let name = self.file.clone()?;
        self.selection = Some((session, section));
        self.samples = None;
        self.samples_pending = true;
        Some(Request::Samples {
            name,
            session,
            section,
        })
    }

    fn selected_section(&self) -> Option<&GuideLogSectionDto> {
        let (session, section) = self.selection?;
        self.log
            .as_ref()?
            .sessions
            .get(session as usize)?
            .sections
            .get(section as usize)
    }

    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        ready: bool,
        language: Language,
    ) -> Option<Request> {
        let palette = theme.palette();
        let mut request = None;
        egui::Panel::left("guide-log-files")
            .resizable(true)
            .default_size(285.0)
            .show(ui, |ui| {
                // A panel is as wide as its content, so short rows would shrink it.
                ui.take_available_width();
                egui::ScrollArea::vertical()
                    .id_salt("guide-log-list")
                    .show(ui, |ui| {
                        request = self.file_list(ui, palette, ready, language);
                        if let Some(r) = self.section_list(ui, palette, language) {
                            request = Some(r);
                        }
                    });
            });
        egui::CentralPanel::default().show(ui, |ui| {
            if let Some(error) = &self.error {
                Banner::new(Severity::Danger, error).show(ui);
            }
            egui::ScrollArea::vertical()
                .id_salt("guide-log-main")
                .show(ui, |ui| self.section_view(ui, theme, language));
        });
        request
    }

    fn file_list(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        ready: bool,
        language: Language,
    ) -> Option<Request> {
        let mut request = None;
        // Wrapped: in a narrow list the refresh action moves below the title instead of over it.
        ui.horizontal_wrapped(|ui| {
            title(ui, TitleLevel::Section, language.t("guide-log-title"));
            let refresh = ui.add_enabled(
                ready && !self.list_pending,
                Button::secondary(language.t("guide-log-refresh")),
            );
            if refresh.clicked() {
                self.list_pending = true;
                self.reread = self.file.is_some();
                request = Some(Request::List);
            }
        });
        ui.add_space(tokens(ui.ctx()).space.inline / 2.0);
        match &self.files {
            None if self.list_pending => {
                ui.spinner();
            }
            None if !ready => {
                ui.label(
                    RichText::new(language.t("guide-log-connect-to-load")).color(palette.muted),
                );
            }
            None => {
                ui.label(
                    RichText::new(language.t("guide-log-refresh-to-load")).color(palette.muted),
                );
            }
            Some(files) if files.is_empty() => {
                ui.label(RichText::new(language.t("guide-log-empty")).color(palette.muted));
            }
            Some(files) => {
                let mut open = None;
                for file in files {
                    let selected = self.file.as_deref() == Some(file.name.as_str());
                    let source = match file.source {
                        GuideLogSourceDto::Internal => "Ferrosky",
                        GuideLogSourceDto::Phd2 => "PHD2",
                    };
                    let title = file_title(file, language);
                    let meta = format!("{source}, {}", language.size(file.size_bytes));
                    let mut row = DeviceRow::new(Glyph::Guider, &title, &meta, Status::Running)
                        .selected(selected);
                    if file.active {
                        row = row.state_words(language.t("guide-log-live"));
                    } else {
                        row = row.without_state();
                    }
                    let response = row.show(ui).on_hover_text(&file.name);
                    let missing = self.log.is_none() && !self.log_pending;
                    if response.clicked() && (!selected || missing) {
                        open = Some(file.name.clone());
                    }
                }
                if let Some(name) = open {
                    request = Some(self.open(&name));
                }
            }
        }
        request
    }

    fn section_list(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
    ) -> Option<Request> {
        self.file.as_ref()?;
        ui.add_space(tokens(ui.ctx()).space.stack);
        ui.separator();
        title(ui, TitleLevel::Section, language.t("guide-log-sessions"));
        if self.log_pending {
            ui.spinner();
            return None;
        }
        let log = self.log.as_ref()?;
        if log.sessions.is_empty() {
            ui.label(RichText::new(language.t("guide-log-no-sessions")).color(palette.muted));
            return None;
        }
        let mut pick = None;
        for session in &log.sessions {
            let title = format!(
                "{}, {}",
                session
                    .enabled_at
                    .as_deref()
                    .map_or(language.t("guide-log-session"), |t| {
                        t.get(..16).unwrap_or(t)
                    })
                    .replace('T', " "),
                session
                    .app_version
                    .as_deref()
                    .unwrap_or(language.t("guide-log-unknown-writer"))
            );
            egui::CollapsingHeader::new(title)
                .id_salt(("guide-log-session", session.index))
                .default_open(true)
                .show(ui, |ui| {
                    if session.sections.is_empty() {
                        ui.label(
                            RichText::new(language.t("guide-log-no-sections")).color(palette.muted),
                        );
                    }
                    for section in &session.sections {
                        let selected = self.selection == Some((session.index, section.index));
                        let response = ui.add_sized(
                            [ui.available_width(), 0.0],
                            egui::Button::selectable(selected, section_title(section, language))
                                .wrap(),
                        );
                        let missing = self.samples.is_none() && !self.samples_pending;
                        if response.clicked() && (!selected || missing) {
                            pick = Some((session.index, section.index));
                        }
                    }
                });
        }
        if log.skipped_lines > 0 {
            ui.label(
                RichText::new(tr!(
                    language,
                    "guide-log-skipped-lines",
                    count = log.skipped_lines
                ))
                .small()
                .color(palette.muted),
            );
        }
        pick.and_then(|(session, section)| self.select(session, section))
    }

    fn section_view(&mut self, ui: &mut egui::Ui, theme: Theme, language: Language) {
        let palette = theme.palette();
        let Some(section) = self.selected_section().cloned() else {
            let text = if self.log_pending {
                language.t("guide-log-loading")
            } else if self.file.is_none() {
                language.t("guide-log-choose-log")
            } else {
                language.t("guide-log-choose-section")
            };
            Card::new().show(ui, |ui| ui.label(RichText::new(text).color(palette.muted)));
            return;
        };
        let scale = section.header.pixel_scale_arcsec;
        ui.horizontal_wrapped(|ui| {
            title(ui, TitleLevel::Area, &section_title(&section, language));
            if !section.complete {
                ui.add(Chip::new(
                    Status::NeedsYou,
                    language.t("guide-log-incomplete"),
                ));
            }
        });
        ui.horizontal_wrapped(|ui| {
            if section.kind == GuideLogSectionKindDto::Guiding {
                ui.selectable_value(&mut self.view.arcsec, false, "px");
                ui.add_enabled_ui(scale.is_some(), |ui| {
                    ui.selectable_value(&mut self.view.arcsec, true, "arcsec")
                        .on_disabled_hover_text(language.t("guide-log-no-pixel-scale"));
                });
                ui.toggle_value(&mut self.view.pulses, language.t("guide-log-pulses"));
                ui.toggle_value(&mut self.view.markers, language.t("guide-log-markers"));
            }
            ui.toggle_value(&mut self.view.advanced, language.t("guide-log-advanced"));
            if section.kind == GuideLogSectionKindDto::Guiding
                && ui
                    .add_enabled(
                        self.samples.is_some(),
                        Button::quiet(language.t("guide-log-reset-zoom")),
                    )
                    .clicked()
            {
                self.reset_view = true;
            }
        });
        if section.kind == GuideLogSectionKindDto::Guiding && scale.is_none() {
            status_text(ui, Severity::Info, language.t("guide-log-no-pixel-scale"));
        }
        ui.add_space(tokens(ui.ctx()).space.inline);
        let arcsec = self.view.arcsec && scale.is_some();
        match section.kind {
            GuideLogSectionKindDto::Guiding => {
                if let Some(stats) = &section.stats {
                    Card::new()
                        .title(language.t("guide-log-session-statistics"))
                        .show(ui, |ui| {
                            statistics(ui, stats, arcsec, language);
                        });
                }
                ui.add_space(tokens(ui.ctx()).space.stack);
                if self.samples_pending {
                    ui.label(language.t("guide-log-loading-frames"));
                } else if let Some(samples) = &self.samples {
                    let reset = std::mem::take(&mut self.reset_view);
                    charts(ui, samples, self.view, arcsec, theme, reset, language);
                }
                if let Some(stats) = &section.stats {
                    ui.add_space(tokens(ui.ctx()).space.stack);
                    egui::CollapsingHeader::new(language.t("guide-log-detailed-statistics")).show(
                        ui,
                        |ui| {
                            detailed_statistics(ui, stats, arcsec, palette, language);
                        },
                    );
                }
            }
            GuideLogSectionKindDto::Calibration => {
                calibration_view(ui, &section, theme, language);
            }
        }
        if self.view.advanced {
            ui.add_space(tokens(ui.ctx()).space.stack);
            header_details(ui, &section, palette, language);
        }
    }
}

fn file_title(file: &GuideLogFileDto, language: Language) -> String {
    match &file.night {
        Some(night) => tr!(language, "guide-log-night", night = night.as_str()),
        None => file.name.clone(),
    }
}

fn clock(t: Option<&str>) -> &str {
    t.and_then(|t| t.get(11..16)).unwrap_or("?")
}

fn section_title(s: &GuideLogSectionDto, language: Language) -> String {
    let span = format!(
        "{}-{}",
        clock(s.started_at.as_deref()),
        if s.ended_at.is_some() {
            clock(s.ended_at.as_deref())
        } else {
            "..."
        }
    );
    match s.kind {
        GuideLogSectionKindDto::Calibration => tr!(
            language,
            "guide-log-section-calibration",
            time = clock(s.started_at.as_deref())
        ),
        GuideLogSectionKindDto::Guiding => {
            let title = tr!(language, "guide-log-section-guiding", span = span);
            match &s.stats {
                Some(stats) => match stats.rms_total_arcsec {
                    Some(rms) => format!("{title}, {} arcsec", language.decimal(rms, 2)),
                    None => format!("{title}, {} px", language.decimal(stats.rms_total_px, 2)),
                },
                None => title,
            }
        }
    }
}

fn statistics(ui: &mut egui::Ui, stats: &GuideLogStatsDto, arcsec: bool, language: Language) {
    let unit = if arcsec { "arcsec" } else { "px" };
    let metric = |px, angular| if arcsec { angular } else { Some(px) };
    let rms = [
        (
            language.t("guiding-total-rms"),
            metric(stats.rms_total_px, stats.rms_total_arcsec),
        ),
        ("RA RMS", metric(stats.rms_ra_px, stats.rms_ra_arcsec)),
        ("Dec RMS", metric(stats.rms_dec_px, stats.rms_dec_arcsec)),
    ];
    let space = tokens(ui.ctx()).space;
    let columns = if ui.available_width() >= 4.0 * 120.0 {
        4
    } else {
        2
    };
    egui::Grid::new("guide-log-rms")
        .num_columns(columns)
        .spacing([space.section, space.stack])
        .show(ui, |ui| {
            for (index, (label, metric)) in rms.into_iter().enumerate() {
                let formatted = metric.map_or_else(|| "-".to_owned(), |v| language.decimal(v, 2));
                ui.add(Readout::new(label, &formatted).unit(unit));
                if (index + 1) % columns == 0 {
                    ui.end_row();
                }
            }
            let state = if stats.dropped_frames > 0 {
                ReadoutState::Warning
            } else {
                ReadoutState::Normal
            };
            ui.add(
                Readout::new(language.t("guide-log-frames"), &stats.frames.to_string())
                    .note(&tr!(
                        language,
                        "guide-log-frames-lost",
                        count = stats.dropped_frames
                    ))
                    .state(state),
            );
            ui.end_row();
        });
}

fn detailed_statistics(
    ui: &mut egui::Ui,
    stats: &GuideLogStatsDto,
    arcsec: bool,
    palette: Palette,
    language: Language,
) {
    let unit = if arcsec { "arcsec" } else { "px" };
    let drift_unit = if arcsec { "arcsec/min" } else { "px/min" };
    let metric = |px, angular| if arcsec { angular } else { Some(px) };
    let ra_drift = if arcsec {
        stats.ra_drift_arcsec_per_min
    } else {
        stats.ra_drift_px_per_min
    };
    let dec_drift = if arcsec {
        stats.dec_drift_arcsec_per_min
    } else {
        stats.dec_drift_px_per_min
    };
    let drift = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |v| language.signed(v, 2));
    let value = |v: Option<f64>| v.map_or_else(|| "-".to_owned(), |v| language.decimal(v, 2));
    let metrics = [
        (
            language.t("guide-log-peak-ra"),
            value(metric(stats.peak_ra_px, stats.peak_ra_arcsec)),
            unit,
        ),
        (
            language.t("guide-log-peak-dec"),
            value(metric(stats.peak_dec_px, stats.peak_dec_arcsec)),
            unit,
        ),
        (
            language.t("guide-log-ra-drift"),
            drift(ra_drift),
            drift_unit,
        ),
        (
            language.t("guide-log-dec-drift"),
            drift(dec_drift),
            drift_unit,
        ),
        (
            language.t("guide-log-duration"),
            language.decimal(stats.duration_s / 60.0, 1),
            "min",
        ),
        (
            language.t("guide-log-polar-error"),
            value(stats.polar_alignment_error_arcmin),
            "arcmin",
        ),
    ];
    let space = tokens(ui.ctx()).space;
    egui::Grid::new("guide-log-detailed-stats")
        .num_columns(2)
        .spacing([space.section, space.stack])
        .show(ui, |ui| {
            for (index, (label, value, unit)) in metrics.iter().enumerate() {
                ui.add(Readout::new(label, value).unit(unit));
                if index % 2 == 1 {
                    ui.end_row();
                }
            }
            let state = if stats.oscillation_alert {
                ReadoutState::Warning
            } else {
                ReadoutState::Normal
            };
            ui.add(
                Readout::new(
                    language.t("guide-log-ra-oscillation"),
                    &language.decimal(stats.oscillation_index, 2),
                )
                .state(state),
            );
            ui.end_row();
        });
    ui.label(
        RichText::new(tr!(
            language,
            "guide-log-frame-summary",
            used = stats.included_frames,
            settling = stats.settling_frames,
            dithers = stats.dithers
        ))
        .small()
        .color(palette.muted),
    );
}

/// The chart's title and numeric summary are available without pointer hover.
fn chart_description(response: &egui::Response, description: &str) {
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, description));
}

/// Signed pulse: West and North positive.
fn signed(duration: i32, direction: Option<PulseDirectionDto>) -> f64 {
    let d = f64::from(duration);
    match direction {
        Some(PulseDirectionDto::East | PulseDirectionDto::South) => -d,
        Some(_) => d,
        None => 0.0,
    }
}

#[derive(Clone, Copy)]
enum PulseAxis {
    Ra,
    Dec,
}

impl PulseAxis {
    fn signed_pulse(self, row: &GuideLogSampleDto) -> f64 {
        match self {
            Self::Ra => signed(row.ra_duration_ms, row.ra_direction),
            Self::Dec => signed(row.dec_duration_ms, row.dec_direction),
        }
    }
}

/// Shared settings of the linked charts of one section.
struct Charts<'a> {
    rows: Vec<&'a GuideLogSampleDto>,
    link: egui::Id,
    reset: bool,
    palette: Palette,
    theme: Theme,
    language: Language,
}

impl Charts<'_> {
    fn plot(&self, id: &str, height: f32) -> Plot<'static> {
        let language = self.language;
        let plot = Plot::new(id)
            .height(height)
            .legend(Legend::default())
            .x_axis_formatter(move |mark, _| language.axis(mark))
            .y_axis_formatter(move |mark, _| language.axis(mark))
            .link_axis(self.link, [true, false])
            .link_cursor(self.link, [true, false])
            .allow_scroll(true)
            .allow_zoom(true)
            .allow_drag(true);
        if self.reset { plot.reset() } else { plot }
    }

    fn error_chart(
        &self,
        ui: &mut egui::Ui,
        samples: &GuideLogSamplesDto,
        arcsec: bool,
        markers: bool,
    ) {
        let factor = if arcsec {
            samples.pixel_scale_arcsec.unwrap_or(1.0)
        } else {
            1.0
        };
        let series = |f: fn(&GuideLogSampleDto) -> Option<f64>| -> Vec<[f64; 2]> {
            self.rows
                .iter()
                .filter_map(|s| f(s).map(|v| [s.time_s, v * factor]))
                .collect()
        };
        let drops: Vec<[f64; 2]> = samples
            .samples
            .iter()
            .filter(|s| s.dropped)
            .map(|s| [s.time_s, 0.0])
            .collect();
        let unit = if arcsec { "arcsec" } else { "px" };
        let height = (ui.available_height() * 0.55).clamp(220.0, 420.0);
        let palette = self.palette;
        let language = self.language;
        let chart = self
            .plot("guide-log-error", height)
            .y_axis_label(tr!(self.language, "guide-log-error-axis", unit = unit))
            .label_formatter(move |hover| Some(error_label(language, unit, hover)))
            .show(ui, |plot| {
                add_series(
                    plot,
                    "RA",
                    series(|s| s.ra_raw_px),
                    SeriesStyle::new(self.theme, 0),
                );
                add_series(
                    plot,
                    "Dec",
                    series(|s| s.dec_raw_px),
                    SeriesStyle::new(self.theme, 1),
                );
                if !drops.is_empty() {
                    plot.points(
                        Points::new(self.language.t("guide-log-star-lost"), drops)
                            .shape(MarkerShape::Cross)
                            .radius(5.0_f32)
                            .color(palette.danger),
                    );
                }
                if markers {
                    for event in &samples.events {
                        let (name, style, color) = match event.kind {
                            GuideLogEventKindDto::Dither => (
                                self.language.t("guide-log-dither"),
                                LineStyle::Solid,
                                palette.muted,
                            ),
                            GuideLogEventKindDto::SettleDone => (
                                self.language.t("guide-log-settled"),
                                LineStyle::dashed_dense(),
                                palette.muted,
                            ),
                            GuideLogEventKindDto::SettleFailed => (
                                self.language.t("guide-log-settle-failed"),
                                LineStyle::dotted_dense(),
                                palette.danger,
                            ),
                            _ => continue,
                        };
                        plot.vline(
                            VLine::new(name, event.time_s)
                                .style(style)
                                .color(color.gamma_multiply(0.7)),
                        );
                    }
                }
            });
        chart_description(
            &chart.response,
            &tr!(
                self.language,
                "guide-log-error-description",
                unit = unit,
                frames = self.rows.len()
            ),
        );
    }

    fn pulse_chart(&self, ui: &mut egui::Ui) {
        let width = self
            .rows
            .windows(2)
            .map(|w| w[1].time_s - w[0].time_s)
            .filter(|d| *d > 0.0)
            .fold(f64::INFINITY, f64::min);
        let width = if width.is_finite() { width * 0.8 } else { 1.0 };
        let ra = SeriesStyle::new(self.theme, 0);
        let dec = SeriesStyle::new(self.theme, 1);
        let chart = self
            .plot("guide-log-pulses", 150.0)
            .y_axis_label(self.language.t("guide-log-pulse-axis"))
            .x_axis_label(self.language.t("guide-log-time-axis"))
            .show(ui, |plot| {
                for (name, axis, width, style) in [
                    (
                        self.language.t("guide-log-ra-pulse"),
                        PulseAxis::Ra,
                        width,
                        ra,
                    ),
                    (
                        self.language.t("guide-log-dec-pulse"),
                        PulseAxis::Dec,
                        width / 2.0,
                        dec,
                    ),
                ] {
                    let points: Vec<_> = self
                        .rows
                        .iter()
                        .filter_map(|row| {
                            let pulse = axis.signed_pulse(row);
                            (pulse != 0.0).then_some([row.time_s, pulse])
                        })
                        .collect();
                    let bars: Vec<_> = points
                        .iter()
                        .map(|[time, pulse]| Bar::new(*time, *pulse).width(width).fill(style.color))
                        .collect();
                    plot.bar_chart(BarChart::new(name, bars).color(style.color));
                    plot.points(
                        Points::new(name, points)
                            .shape(style.marker)
                            .color(style.color)
                            .radius(3.0_f32),
                    );
                }
            });
        chart_description(
            &chart.response,
            self.language.t("guide-log-pulse-description"),
        );
    }

    fn snr_chart(&self, ui: &mut egui::Ui) {
        let snr: Vec<_> = self
            .rows
            .iter()
            .filter_map(|s| s.snr.map(|v| [s.time_s, v]))
            .collect();
        let count = snr.len();
        let chart = self
            .plot("guide-log-snr", 110.0)
            .y_axis_label("SNR")
            .show(ui, |plot| {
                add_series(plot, "SNR", snr, SeriesStyle::new(self.theme, 2));
            });
        chart_description(
            &chart.response,
            &tr!(self.language, "guide-log-snr-description", count = count),
        );
    }
}

fn charts(
    ui: &mut egui::Ui,
    samples: &GuideLogSamplesDto,
    view: ViewOptions,
    arcsec: bool,
    theme: Theme,
    reset: bool,
    language: Language,
) {
    let palette = theme.palette();
    if samples.samples.is_empty() {
        ui.label(RichText::new(language.t("guide-log-no-frames")).color(palette.muted));
        return;
    }
    if samples.downsampled {
        ui.label(
            RichText::new(tr!(
                language,
                "guide-log-downsampled",
                shown = samples.samples.len(),
                total = samples.total_samples
            ))
            .small()
            .color(palette.muted),
        );
    }
    let charts = Charts {
        rows: samples.samples.iter().filter(|s| !s.dropped).collect(),
        link: ui.scope_id().with("guide-log-x"),
        reset,
        palette,
        theme,
        language,
    };
    charts.error_chart(ui, samples, arcsec, view.markers);
    if view.pulses {
        ui.add_space(tokens(ui.ctx()).space.inline);
        charts.pulse_chart(ui);
    }
    if view.advanced {
        ui.add_space(tokens(ui.ctx()).space.inline);
        charts.snr_chart(ui);
    }
    ui.label(
        RichText::new(language.t("guide-log-chart-help"))
            .small()
            .color(palette.muted),
    );
}

/// Time and error under the pointer, with the name of the curve when it is on one.
fn error_label(language: Language, unit: &str, hover: &HoverPosition<'_>) -> String {
    let (name, point) = match hover {
        HoverPosition::NearDataPoint {
            plot_name,
            position,
            ..
        } => (*plot_name, position),
        HoverPosition::Elsewhere { position } => ("", position),
    };
    let text = format!(
        "t = {} s\n{} {unit}",
        language.decimal(point.x, 1),
        language.decimal(point.y, 2)
    );
    if name.is_empty() {
        text
    } else {
        format!("{name}\n{text}")
    }
}

fn calibration_view(ui: &mut egui::Ui, s: &GuideLogSectionDto, theme: Theme, language: Language) {
    let palette = theme.palette();
    if let Some(outcome) = &s.outcome {
        ui.label(outcome);
    }
    for r in &s.calibration_results {
        ui.label(tr!(
            language,
            "guide-log-calibration-result",
            direction = r.direction.as_str(),
            angle = r
                .angle_deg
                .map_or("?".to_owned(), |a| format!("{}°", language.decimal(a, 1))),
            rate = r.rate_px_per_s.map_or("?".to_owned(), |v| format!(
                "{} px/s",
                language.decimal(v, 2)
            )),
            parity = r.parity.as_deref().unwrap_or("?")
        ));
    }
    if s.calibration_steps.is_empty() {
        ui.label(RichText::new(language.t("guide-log-no-calibration-steps")).color(palette.muted));
        return;
    }
    ui.add_space(tokens(ui.ctx()).space.inline);
    let mut by_direction: Vec<(String, Vec<[f64; 2]>)> = Vec::new();
    for step in &s.calibration_steps {
        match by_direction.iter_mut().find(|(d, _)| *d == step.direction) {
            Some((_, points)) => points.push([step.dx, step.dy]),
            None => {
                by_direction.push((step.direction.clone(), vec![[0.0, 0.0], [step.dx, step.dy]]));
            }
        }
    }
    let chart = Plot::new("guide-log-calibration")
        .height(260.0)
        .data_aspect(1.0)
        .legend(Legend::default())
        .x_axis_label("dx (px)")
        .y_axis_label("dy (px)")
        .x_axis_formatter(move |mark, _| language.axis(mark))
        .y_axis_formatter(move |mark, _| language.axis(mark))
        .show(ui, |plot| {
            for (index, (direction, points)) in by_direction.into_iter().enumerate() {
                add_series(plot, &direction, points, SeriesStyle::new(theme, index));
            }
        });
    chart_description(
        &chart.response,
        &tr!(
            language,
            "guide-log-calibration-description",
            steps = s.calibration_steps.len()
        ),
    );
}

#[allow(clippy::too_many_lines, reason = "one line per value")]
fn header_details(ui: &mut egui::Ui, s: &GuideLogSectionDto, palette: Palette, language: Language) {
    let h = &s.header;
    egui::CollapsingHeader::new(language.t("guide-log-equipment"))
        .default_open(true)
        .show(ui, |ui| {
            egui::Grid::new("guide-log-header")
                .num_columns(2)
                .spacing([
                    tokens(ui.ctx()).space.section,
                    tokens(ui.ctx()).space.inline / 2.0,
                ])
                .striped(true)
                .show(ui, |ui| {
                    let mut row = |label: &str, value: Option<String>| {
                        if let Some(value) = value {
                            ui.label(RichText::new(label).color(palette.muted));
                            ui.label(value);
                            ui.end_row();
                        }
                    };
                    row(language.t("guide-log-profile"), h.equipment_profile.clone());
                    row(language.t("guide-log-camera"), h.camera.clone());
                    row(language.t("guide-log-mount"), h.mount.clone());
                    row(
                        language.t("guide-log-pixel-scale"),
                        h.pixel_scale_arcsec
                            .map(|v| format!("{} arcsec/px", language.decimal(v, 2))),
                    );
                    row(
                        language.t("guide-log-focal-length"),
                        h.focal_length_mm.map(|v| format!("{v:.0} mm")),
                    );
                    row(
                        language.t("guide-log-binning"),
                        h.binning.map(|v| v.to_string()),
                    );
                    row(
                        language.t("guide-log-exposure"),
                        h.exposure_ms.map(|v| format!("{v:.0} ms")),
                    );
                    for (label, algo) in [
                        (language.t("guide-log-ra-algorithm"), &h.ra_algorithm),
                        (language.t("guide-log-dec-algorithm"), &h.dec_algorithm),
                    ] {
                        row(
                            label,
                            algo.as_ref().map(|a| {
                                if a.summary.is_empty() {
                                    a.name.clone()
                                } else {
                                    format!("{}, {}", a.name, a.summary)
                                }
                            }),
                        );
                    }
                    row(
                        language.t("guide-log-dec-guide-mode"),
                        h.dec_guide_mode.clone(),
                    );
                    row(
                        language.t("guide-log-max-pulse"),
                        h.max_ra_duration_ms
                            .zip(h.max_dec_duration_ms)
                            .map(|(r, d)| format!("{r:.0} / {d:.0} ms")),
                    );
                    row(
                        language.t("guide-log-pointing"),
                        h.ra_hours.zip(h.dec_deg).map(|(ra, dec)| {
                            format!(
                                "RA {} h, Dec {}°",
                                language.decimal(ra, 2),
                                language.signed(dec, 1)
                            )
                        }),
                    );
                    row(
                        language.t("guide-log-alt-az"),
                        h.altitude_deg.zip(h.azimuth_deg).map(|(alt, az)| {
                            format!(
                                "{}° / {}°",
                                language.decimal(alt, 1),
                                language.decimal(az, 1)
                            )
                        }),
                    );
                    row(language.t("guide-log-pier-side"), h.pier_side.clone());
                    row(
                        language.t("guide-log-lock-position"),
                        h.lock_position.as_ref().map(|p| {
                            format!(
                                "{} / {}",
                                language.decimal(p.x, 2),
                                language.decimal(p.y, 2)
                            )
                        }),
                    );
                    row(
                        language.t("guide-log-star-hfd"),
                        h.hfd_px.map(|v| format!("{} px", language.decimal(v, 2))),
                    );
                });
        });
    egui::CollapsingHeader::new(language.t("guide-log-raw-header"))
        .default_open(false)
        .show(ui, |ui| {
            for line in &h.lines {
                ui.label(RichText::new(line).monospace().small());
            }
        });
}

#[cfg(test)]
mod visual;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulse_signs_and_titles() {
        assert!((signed(100, Some(PulseDirectionDto::West)) - 100.0).abs() < f64::EPSILON);
        assert!((signed(100, Some(PulseDirectionDto::South)) + 100.0).abs() < f64::EPSILON);
        assert!(signed(100, None).abs() < f64::EPSILON);
        assert_eq!(clock(Some("2026-09-23T21:31:00")), "21:31");
    }

    #[test]
    fn stale_responses_are_ignored() {
        let mut panel = Panel::default();
        assert!(matches!(panel.initial_request(), Some(Request::List)));
        assert!(panel.initial_request().is_none());
        let _ = panel.open("a.txt");
        assert!(
            panel
                .apply(Update::Opened("b.txt".into(), Err("x".into())))
                .is_none()
        );
        assert!(panel.log_pending);
        assert!(panel.error.is_none());
    }
}
