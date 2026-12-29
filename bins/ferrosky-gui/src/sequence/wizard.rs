// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guided "new sequence": targets, an exposure plan (typed or from a preset) and a few
//! options. The daemon's sequence builder turns them into an ordinary sequence, which then
//! opens in the editor like any other.

use crate::theme::components::{Severity, status_text};
use eframe::egui::{self, RichText};
use ferrosky_proto::Uuid;
use ferrosky_sequencer::build::{
    Acquisition, BuildOptions, CoolingOptions, ExposurePlan, PlanRow, SequenceSpec,
};

use super::inspector::TargetDraft;
use super::model;
use super::net::Entry;
use crate::i18n::tr;
use crate::network::Target;
use crate::theme::{Palette, Theme};
use crate::ui_preferences::Language;

/// What the flow asks the panel to do.
pub(super) enum Action {
    Search(String),
    /// Build and load this sequence.
    Build(Box<SequenceSpec>, String),
    /// Store the plan as a preset.
    SavePreset(String, ExposurePlan),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Targets,
    Plan,
    Options,
}

/// One plan row as typed.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RowDraft {
    pub(super) filter: String,
    pub(super) exposure: String,
    pub(super) count: String,
    pub(super) gain: String,
    pub(super) offset: String,
    pub(super) binning: String,
}

impl Default for RowDraft {
    fn default() -> Self {
        Self {
            filter: String::new(),
            exposure: "300".into(),
            count: "10".into(),
            gain: String::new(),
            offset: String::new(),
            binning: String::new(),
        }
    }
}

impl RowDraft {
    fn from_row(row: &PlanRow) -> Self {
        let text = |value: Option<String>| value.unwrap_or_default();
        Self {
            filter: row.filter.clone().unwrap_or_default(),
            exposure: format!("{}", row.exposure_s),
            count: row.count.to_string(),
            gain: text(row.gain.map(|value| value.to_string())),
            offset: text(row.offset.map(|value| value.to_string())),
            binning: text(row.binning.map(|value| value.to_string())),
        }
    }

    /// The builder row, or the first input error.
    pub(super) fn row(&self, language: Language) -> Result<PlanRow, String> {
        fn optional<T: std::str::FromStr>(
            text: &str,
            field: &str,
            language: Language,
        ) -> Result<Option<T>, String> {
            let text = text.trim();
            if text.is_empty() {
                return Ok(None);
            }
            text.parse()
                .map(Some)
                .map_err(|_| tr!(language, "sequence-error-whole-number", field = field))
        }
        let exposure_s = crate::theme::components::parse_number(&self.exposure)
            .filter(|value: &f64| *value > 0.0 && *value <= 3600.0)
            .ok_or_else(|| language.t("sequence-error-exposure").to_owned())?;
        let count: u32 = self
            .count
            .trim()
            .parse()
            .ok()
            .filter(|value| (1..=10_000).contains(value))
            .ok_or_else(|| language.t("sequence-error-frame-count").to_owned())?;
        let binning: Option<u32> = optional(&self.binning, "binning", language)?;
        if binning == Some(0) {
            return Err(language.t("sequence-error-binning").to_owned());
        }
        let filter = self.filter.trim();
        Ok(PlanRow {
            filter: (!filter.is_empty()).then(|| filter.to_owned()),
            exposure_s,
            count,
            gain: optional(&self.gain, "gain", language)?,
            offset: optional(&self.offset, "offset", language)?,
            binning,
        })
    }
}

/// Flow state.
#[allow(clippy::struct_excessive_bools, reason = "independent option switches")]
pub(super) struct Wizard {
    pub(super) open: bool,
    page: Page,
    pub(super) append: Option<bool>,
    pub(super) name: String,
    pub(super) targets: Vec<TargetDraft>,
    pub(super) draft: TargetDraft,
    query: String,
    pub(super) searching: bool,
    results: Option<Result<Vec<Target>, String>>,
    pub(super) rows: Vec<RowDraft>,
    preset: Option<Uuid>,
    preset_name: String,
    pub(super) options: BuildOptions,
    cooling: bool,
    cooling_c: f64,
    autofocus_every: bool,
    autofocus_frames: u32,
    dither: bool,
    dither_frames: u32,
}

impl Default for Wizard {
    fn default() -> Self {
        Self {
            open: false,
            page: Page::default(),
            append: None,
            name: String::new(),
            targets: Vec::new(),
            draft: TargetDraft::default(),
            query: String::new(),
            searching: false,
            results: None,
            rows: vec![RowDraft::default()],
            preset: None,
            preset_name: String::new(),
            options: BuildOptions {
                meridian_flip: true,
                park_at_end: true,
                ..BuildOptions::default()
            },
            cooling: false,
            cooling_c: -10.0,
            autofocus_every: false,
            autofocus_frames: 30,
            dither: false,
            dither_frames: 3,
        }
    }
}

impl Wizard {
    pub(super) fn open(&mut self) {
        self.open = true;
        self.append = None;
        self.page = Page::Targets;
    }

    pub(super) fn results(&mut self, query: &str, result: Result<Vec<Target>, String>) {
        self.searching = false;
        if query == self.query.trim() {
            self.results = Some(result);
        }
    }

    /// The exposure plan, or the first row error.
    pub(super) fn plan(&self, language: Language) -> Result<ExposurePlan, String> {
        if self.rows.is_empty() {
            return Err(language.t("sequence-error-no-rows").to_owned());
        }
        let rows = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                row.row(language).map_err(|error| {
                    tr!(
                        language,
                        "sequence-row-error",
                        row = index + 1,
                        error = error
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ExposurePlan { rows })
    }

    /// The builder input, or the first error.
    pub(super) fn spec(&self, language: Language) -> Result<SequenceSpec, String> {
        if self.targets.is_empty() {
            return Err(language.t("sequence-error-no-targets").to_owned());
        }
        let plan = self.plan(language)?;
        let targets = self
            .targets
            .iter()
            .map(|target| target.spec(plan.clone(), language))
            .collect::<Result<Vec<_>, _>>()?;
        let mut options = self.options.clone();
        options.cooling = self.cooling.then_some(CoolingOptions {
            target_c: self.cooling_c,
            duration_s: None,
        });
        options.warm_at_end = self.cooling && options.warm_at_end;
        options.autofocus.after_exposures = self.autofocus_every.then_some(self.autofocus_frames);
        options.dither_every = self.dither.then_some(self.dither_frames);
        Ok(SequenceSpec { targets, options })
    }

    pub(super) fn show(
        &mut self,
        ctx: &egui::Context,
        theme: Theme,
        saved_targets: &[Entry],
        presets: &[(Entry, ExposurePlan)],
        can_replace: &Result<(), String>,
        language: Language,
    ) -> Option<Action> {
        if !self.open {
            return None;
        }
        let palette = theme.palette();
        let mut action = None;
        let modal = crate::theme::components::Dialog::new(
            "sequence-new",
            crate::theme::components::DialogSize::Large,
            language.t(if self.append.is_some() {
                "atlas-mosaic-title"
            } else {
                "sequence-new-sequence"
            }),
        )
        .show(ctx, |ui, first_frame| {
            crate::theme::components::Dialog::scroll_body(ui, |ui| {
                ui.horizontal(|ui| {
                    for (page, id) in [
                        (Page::Targets, "sequence-wizard-tab-targets"),
                        (Page::Plan, "sequence-wizard-tab-exposures"),
                        (Page::Options, "sequence-wizard-tab-options"),
                    ] {
                        if crate::theme::tab(ui, theme, self.page == page, language.t(id)).clicked()
                        {
                            self.page = page;
                        }
                    }
                });
                ui.separator();
                if let Some(append) = &mut self.append {
                    ui.checkbox(append, language.t("atlas-append"));
                    if *append {
                        ui.weak(language.t("atlas-append-note"));
                    }
                }
                match self.page {
                    Page::Targets => {
                        action = self.targets_page(ui, palette, saved_targets, language);
                    }
                    Page::Plan => action = self.plan_page(ui, palette, presets, language),
                    Page::Options => self.options_page(ui, language),
                }
                ui.separator();
                if let Err(error) = &self.spec(language) {
                    status_text(ui, Severity::Danger, RichText::new(error).small());
                }
                if let Err(reason) = can_replace {
                    ui.label(RichText::new(reason).small().color(palette.muted));
                }
            });
            let (built, cancel) = self.nav_row(ui, can_replace, first_frame, language);
            action = built.or(action.take());
            cancel
        });
        if modal.inner {
            self.open = false;
        }
        if modal.close_requested {
            self.open = false;
        }
        action
    }

    /// The fixed row below the scrolled page: Cancel (the safe action), Back, Next and Create.
    /// Returns the build action and whether Cancel was pressed.
    fn nav_row(
        &mut self,
        ui: &mut egui::Ui,
        can_replace: &Result<(), String>,
        first_frame: bool,
        language: Language,
    ) -> (Option<Action>, bool) {
        use crate::theme::components::Button;
        let spec = self.spec(language);
        let mut action = None;
        let mut cancel = false;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let create = ui
                .add_enabled(
                    spec.is_ok() && can_replace.is_ok(),
                    Button::primary(language.t(if self.append == Some(true) {
                        "atlas-append-action"
                    } else {
                        "sequence-create-open"
                    })),
                )
                .on_hover_text(language.t("sequence-replaces-active-sequence-you-can-change"));
            if create.clicked()
                && let Ok(spec) = spec
            {
                let name = if self.name.trim().is_empty() {
                    self.targets
                        .iter()
                        .map(|target| target.name.trim())
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    self.name.trim().to_owned()
                };
                action = Some(Action::Build(Box::new(spec), name));
                self.open = false;
            }
            if self.page != Page::Options
                && ui
                    .add(Button::secondary(language.t("sequence-next")))
                    .clicked()
            {
                self.page = match self.page {
                    Page::Targets => Page::Plan,
                    _ => Page::Options,
                };
            }
            if self.page != Page::Targets
                && ui
                    .add(Button::secondary(language.t("sequence-back")))
                    .clicked()
            {
                self.page = match self.page {
                    Page::Options => Page::Plan,
                    _ => Page::Targets,
                };
            }
            let safe = ui.add(Button::secondary(language.t("common-cancel")));
            if first_frame {
                safe.request_focus();
            }
            cancel = safe.clicked();
        });
        (action, cancel)
    }

    #[allow(clippy::too_many_lines, reason = "one page layout, top to bottom")]
    fn targets_page(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        saved: &[Entry],
        language: Language,
    ) -> Option<Action> {
        let mut action = None;
        if self.targets.is_empty() {
            ui.label(
                RichText::new(language.t("sequence-add-objects-image-in-order-they-should"))
                    .color(palette.muted),
            );
        }
        let mut remove = None;
        for (index, target) in self.targets.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}. {}", index + 1, target.name)).strong());
                ui.label(
                    RichText::new(format!("{}  {}", target.ra, target.dec))
                        .small()
                        .monospace()
                        .color(palette.muted),
                );
                if !target.rotation.trim().is_empty() {
                    ui.label(
                        RichText::new(tr!(
                            language,
                            "sequence-target-rotation",
                            angle = target.rotation.trim()
                        ))
                        .small(),
                    );
                }
                if ui
                    .add(crate::theme::components::Button::secondary(
                        language.t("sequence-remove"),
                    ))
                    .clicked()
                {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            self.targets.remove(index);
        }
        ui.add_space(crate::theme::space(ui).inline);
        ui.label(RichText::new(language.t("sequence-find-in-catalogue")).strong());
        ui.horizontal(|ui| {
            let field = ui.add(crate::theme::components::input(
                ui,
                &mut self.query,
                crate::theme::components::FieldWidth::Wide,
                language.t("sequence-m-42-ngc-7000"),
            ));
            let enter = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            let query = self.query.trim().to_owned();
            if (ui
                .add_enabled(
                    !query.is_empty() && !self.searching,
                    egui::Button::new(language.t("sequence-search")),
                )
                .clicked()
                || enter)
                && !query.is_empty()
            {
                self.searching = true;
                action = Some(Action::Search(query));
            }
            if self.searching {
                ui.spinner();
            }
        });
        match &self.results {
            Some(Ok(results)) if results.is_empty() => {
                ui.label(
                    RichText::new(language.t("sequence-no-object-found")).color(palette.muted),
                );
            }
            Some(Ok(results)) => {
                let mut chosen = None;
                for target in results.iter().take(8) {
                    let Some(coordinates) = &target.coordinates else {
                        continue;
                    };
                    let text = format!(
                        "{}   {}   {}  {}",
                        target.name,
                        target.object_type,
                        model::format_ra(coordinates.ra_deg),
                        model::format_dec(coordinates.dec_deg)
                    );
                    if ui
                        .add(
                            egui::Button::new(text)
                                .min_size(egui::vec2(ui.available_width(), 32.0)),
                        )
                        .clicked()
                    {
                        chosen =
                            Some((target.name.clone(), coordinates.ra_deg, coordinates.dec_deg));
                    }
                }
                if let Some((name, ra, dec)) = chosen {
                    self.draft.name = name;
                    self.draft.set_position(ra, dec);
                }
            }
            Some(Err(error)) => {
                status_text(ui, Severity::Danger, error);
            }
            None => {}
        }
        if !saved.is_empty() {
            let mut chosen = None;
            egui::ComboBox::from_label(language.t("sequence-target-library"))
                .selected_text(language.t("sequence-choose-saved-target"))
                .show_ui(ui, |ui| {
                    for entry in saved {
                        if ui.selectable_label(false, &entry.name).clicked() {
                            chosen = Some(entry.clone());
                        }
                    }
                });
            if let Some(entry) = chosen {
                self.draft = TargetDraft::from_library(&entry.data);
                if self.draft.name.is_empty() {
                    self.draft.name = entry.name;
                }
            }
        }
        ui.add_space(crate::theme::space(ui).inline);
        self.draft.show(ui, true, language);
        let valid = self.draft.params(language).is_ok() && self.draft.rotation(language).is_ok();
        if ui
            .add_enabled(
                valid,
                egui::Button::new(language.t("sequence-add-list")).min_size(egui::vec2(0.0, 40.0)),
            )
            .clicked()
        {
            self.targets.push(std::mem::take(&mut self.draft));
        }
        action
    }

    #[allow(clippy::too_many_lines, reason = "one page layout with the row table")]
    fn plan_page(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        presets: &[(Entry, ExposurePlan)],
        language: Language,
    ) -> Option<Action> {
        let mut action = None;
        ui.label(
            RichText::new(language.t("sequence-every-target-gets-these-exposures-leave"))
                .color(palette.muted),
        );
        if !presets.is_empty() {
            let current = self
                .preset
                .and_then(|id| presets.iter().find(|(entry, _)| entry.id == id))
                .map_or(language.t("sequence-use-preset"), |(entry, _)| {
                    entry.name.as_str()
                });
            let mut chosen = None;
            egui::ComboBox::from_label(language.t("sequence-exposure-preset"))
                .selected_text(current)
                .show_ui(ui, |ui| {
                    for (entry, plan) in presets {
                        let label = if entry.built_in {
                            tr!(
                                language,
                                "sequence-built-in-entry",
                                name = entry.name.as_str()
                            )
                        } else {
                            entry.name.clone()
                        };
                        if ui
                            .selectable_label(self.preset == Some(entry.id), label)
                            .clicked()
                        {
                            chosen = Some((entry.id, plan.clone()));
                        }
                    }
                });
            if let Some((id, plan)) = chosen {
                self.preset = Some(id);
                self.rows = plan.rows.iter().map(RowDraft::from_row).collect();
            }
        }
        let mut remove = None;
        egui::Grid::new("plan-rows")
            .num_columns(7)
            .spacing([
                crate::theme::space(ui).inline,
                crate::theme::space(ui).inline / 2.0,
            ])
            .show(ui, |ui| {
                // Each header has the width of its field, so the columns line up.
                let unit = crate::theme::tokens(ui.ctx()).size.field_width[0];
                for (header, width) in [
                    (language.t("sequence-filter"), unit / 2.0),
                    (language.t("sequence-exposure-s"), unit),
                    (language.t("guide-log-frames"), unit / 2.0),
                    (language.t("sequence-gain"), unit / 2.0),
                    (language.t("sequence-offset"), unit / 2.0),
                    (language.t("guide-log-binning"), unit / 2.0),
                    ("", 0.0),
                ] {
                    ui.add_sized(
                        [width, 0.0],
                        egui::Label::new(RichText::new(header).small().strong()).wrap(),
                    );
                }
                ui.end_row();
                for (index, row) in self.rows.iter_mut().enumerate() {
                    ui.push_id(index, |ui| {
                        ui.add(crate::theme::components::input(
                            ui,
                            &mut row.filter,
                            crate::theme::components::FieldWidth::Compact,
                            "L",
                        ));
                    });
                    for (text, width) in [
                        (
                            &mut row.exposure,
                            crate::theme::components::FieldWidth::Narrow,
                        ),
                        (
                            &mut row.count,
                            crate::theme::components::FieldWidth::Compact,
                        ),
                        (&mut row.gain, crate::theme::components::FieldWidth::Compact),
                        (
                            &mut row.offset,
                            crate::theme::components::FieldWidth::Compact,
                        ),
                        (
                            &mut row.binning,
                            crate::theme::components::FieldWidth::Compact,
                        ),
                    ] {
                        ui.add(crate::theme::components::input(ui, text, width, ""));
                    }
                    if ui
                        .add(crate::theme::components::Button::secondary(
                            language.t("sequence-remove"),
                        ))
                        .clicked()
                    {
                        remove = Some(index);
                    }
                    ui.end_row();
                }
            });
        if self.rows.is_empty() {
            ui.label(RichText::new(language.t("sequence-no-rows")).color(palette.muted));
        }
        if let Some(index) = remove {
            self.rows.remove(index);
            self.preset = None;
        }
        for (index, row) in self.rows.iter().enumerate() {
            if let Err(error) = row.row(language) {
                status_text(
                    ui,
                    Severity::Danger,
                    RichText::new(tr!(
                        language,
                        "sequence-row-error",
                        row = index + 1,
                        error = error
                    ))
                    .small(),
                );
            }
        }
        ui.horizontal(|ui| {
            if ui.button(language.t("sequence-add-row")).clicked() {
                let next = self.rows.last().cloned().unwrap_or_default();
                self.rows.push(RowDraft {
                    filter: String::new(),
                    ..next
                });
            }
            if ui
                .button(language.t("sequence-lrgb"))
                .on_hover_text(language.t("sequence-one-row-per-l-r-g-b-filter"))
                .clicked()
            {
                let base = self.rows.first().cloned().unwrap_or_default();
                self.rows = ["L", "R", "G", "B"]
                    .into_iter()
                    .map(|filter| RowDraft {
                        filter: filter.into(),
                        ..base.clone()
                    })
                    .collect();
                self.preset = None;
            }
        });
        ui.horizontal(|ui| {
            ui.add(
                crate::theme::components::input(
                    ui,
                    &mut self.preset_name,
                    crate::theme::components::FieldWidth::Default,
                    language.t("sequence-preset-name"),
                )
                .char_limit(super::MAX_NAME),
            );
            let plan = self.plan(language);
            if ui
                .add_enabled(
                    plan.is_ok() && !self.preset_name.trim().is_empty(),
                    egui::Button::new(language.t("sequence-save-as-preset")),
                )
                .clicked()
                && let Ok(plan) = plan
            {
                action = Some(Action::SavePreset(self.preset_name.trim().to_owned(), plan));
            }
        });
        action
    }

    fn options_page(&mut self, ui: &mut egui::Ui, language: Language) {
        if self.append != Some(true) {
            ui.horizontal(|ui| {
                ui.label(language.t("sequence-name"));
                ui.add(
                    crate::theme::components::input(
                        ui,
                        &mut self.name,
                        crate::theme::components::FieldWidth::Default,
                        "",
                    )
                    .char_limit(super::MAX_NAME),
                );
            });
            ui.add_space(crate::theme::space(ui).inline);
        }
        let options = &mut self.options;
        egui::ComboBox::from_label(language.t("sequence-find-each-target"))
            .selected_text(acquisition_label(options.acquisition, language))
            .show_ui(ui, |ui| {
                for acquisition in [Acquisition::Center, Acquisition::Slew, Acquisition::None] {
                    ui.selectable_value(
                        &mut options.acquisition,
                        acquisition,
                        acquisition_label(acquisition, language),
                    );
                }
            });
        ui.add_space(crate::theme::space(ui).inline);
        ui.label(RichText::new(language.t("sequence-focus-guiding")).strong());
        ui.checkbox(
            &mut options.autofocus.at_target_start,
            language.t("sequence-autofocus-at-every-target"),
        );
        ui.horizontal(|ui| {
            ui.checkbox(
                &mut self.autofocus_every,
                language.t("sequence-autofocus-every"),
            );
            ui.add_enabled(
                self.autofocus_every,
                crate::theme::components::number_drag(&mut self.autofocus_frames).range(1..=1000),
            );
            ui.label(language.t("sequence-frames"));
        });
        ui.checkbox(
            &mut options.autofocus.after_filter_change,
            language.t("sequence-autofocus-after-filter-change"),
        );
        ui.checkbox(
            &mut options.start_guiding,
            language.t("sequence-guide-during-exposures"),
        );
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.dither, language.t("sequence-dither-every"));
            ui.add_enabled(
                self.dither,
                crate::theme::components::number_drag(&mut self.dither_frames).range(1..=100),
            );
            ui.label(language.t("sequence-frames"));
        });
        ui.checkbox(
            &mut options.meridian_flip,
            language.t("sequence-meridian-flip-when-needed"),
        );
        if options.meridian_flip {
            ui.weak(language.t("sequence-meridian-flip-window"));
        }
        ui.add_space(crate::theme::space(ui).inline);
        if self.append == Some(true) {
            return;
        }
        ui.label(RichText::new(language.t("sequence-start-end")).strong());
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.cooling, language.t("sequence-cool-camera"));
            ui.add_enabled(
                self.cooling,
                crate::theme::components::number_drag(&mut self.cooling_c)
                    .range(-100.0..=50.0)
                    .suffix(" °C"),
            );
        });
        ui.checkbox(
            &mut options.unpark_at_start,
            language.t("sequence-unpark-mount-at-start"),
        );
        ui.checkbox(
            &mut options.park_at_end,
            language.t("sequence-park-mount-at-end"),
        );
        ui.add_enabled(
            self.cooling,
            egui::Checkbox::new(
                &mut options.warm_at_end,
                language.t("sequence-warm-camera-at-end"),
            ),
        );
    }
}

fn acquisition_label(acquisition: Acquisition, language: Language) -> &'static str {
    match acquisition {
        Acquisition::Center => language.t("sequence-slew-center-with-plate-solving"),
        Acquisition::Slew => language.t("sequence-slew-only"),
        Acquisition::None => language.t("sequence-do-not-move-telescope"),
    }
}
