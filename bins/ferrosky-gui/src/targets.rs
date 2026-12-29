// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Catalogue search and target coordinates shared by Targets and the sequence editor.

use crate::theme::components::{Severity, status_text};
use eframe::egui::{self, RichText};
use ferrosky_client::TargetFavorite;
use ferrosky_proto::{Coordinates, EpochDto};
use ferrosky_sequencer::build::{ExposurePlan, J2000, TargetSpec};

use crate::i18n::tr;
use crate::network::Target;
use crate::theme::{Palette, components::Button};
use crate::ui_preferences::Language;

/// A named position with optional sequence framing.
#[derive(Clone)]
pub(crate) struct Selection {
    pub(crate) name: String,
    pub(crate) coordinates: Coordinates,
    pub(crate) rotation_deg: Option<f64>,
}

/// Prefix of the message ids for the kinds of the catalogue (`Galaxy pair` is
/// `object-galaxy-pair`).
pub(crate) const KIND_PREFIX: &str = "object-";

/// The kind of a catalogue object in the language of the user.
pub(crate) fn kind_name(kind: &str, language: Language) -> Option<&'static str> {
    let key: String = kind
        .chars()
        .map(|c| match c {
            ' ' => '-',
            c => c.to_ascii_lowercase(),
        })
        .collect();
    language.t_dynamic(KIND_PREFIX, &key)
}

impl Selection {
    /// Convert a legacy favourite to a reusable J2000 target.
    pub(crate) fn from_favourite(favourite: &TargetFavorite) -> Self {
        Self {
            name: favourite.name.clone(),
            coordinates: Coordinates {
                ra_deg: favourite.ra_deg,
                dec_deg: favourite.dec_deg,
                epoch: EpochDto::J2000,
            },
            rotation_deg: favourite.rotation_deg,
        }
    }

    /// The sequence library's target format.
    pub(crate) fn spec(self) -> TargetSpec {
        TargetSpec {
            name: self.name,
            coordinates: Some(J2000 {
                ra_deg: self.coordinates.ra_deg,
                dec_deg: self.coordinates.dec_deg,
            }),
            rotation_deg: self.rotation_deg,
            plan: ExposurePlan::default(),
        }
    }
}

/// What a name search leaves out.
#[derive(Clone, Copy, Default)]
pub(crate) struct Filter {
    /// Only objects that stand well while it is dark tonight.
    pub(crate) tonight: bool,
    /// Faintest surface brightness in magnitudes per square arcsecond.
    pub(crate) surface: Option<f64>,
}

impl Filter {
    /// Returns whether the user changed something.
    fn show(&mut self, ui: &mut egui::Ui, language: Language) -> bool {
        let mut changed = ui
            .checkbox(&mut self.tonight, language.t("targets-tonight-only"))
            .on_hover_text(language.t("targets-tonight-only-help"))
            .changed();
        let mut limited = self.surface.is_some();
        if ui
            .checkbox(&mut limited, language.t("targets-surface-only"))
            .changed()
        {
            self.surface = limited.then_some(SURFACE);
            changed = true;
        }
        if let Some(limit) = &mut self.surface {
            changed |= crate::theme::components::Field::new(language.t("targets-surface"))
                .help(language.t("targets-surface-help"))
                .number(ui, limit, 10.0..=30.0, Some("mag/arcsec²"))
                .changed();
        }
        changed
    }
}

/// One reply-correlated name search.
pub(crate) struct Search {
    pub(crate) id: u64,
    pub(crate) query: String,
    pub(crate) filter: Filter,
}

/// Matches asked for in one search by name.
pub(crate) const MATCHES: usize = 20;
/// First limit of the surface brightness; the middle of the catalogue is at 23.3.
const SURFACE: f64 = 22.5;

/// User intent emitted by the shared catalogue widget.
pub(crate) enum Action {
    Search(Search),
    Select(Box<Target>),
}

/// Independent search state for a workspace or dialog.
#[derive(Default)]
pub(crate) struct Picker {
    query: String,
    filter: Filter,
    request_id: u64,
    pending: Option<Search>,
    results: Option<Result<Vec<Target>, String>>,
    selected: Option<String>,
}

impl Picker {
    /// Another source provided the target: no row is the chosen one any more.
    pub(crate) fn deselect(&mut self) {
        self.selected = None;
    }

    /// Accept only the latest request for the current text.
    pub(crate) fn apply(&mut self, id: u64, result: Result<Vec<Target>, String>) {
        if self
            .pending
            .as_ref()
            .is_some_and(|request| request.id == id)
            && self
                .pending
                .take()
                .is_some_and(|request| request.query == self.query.trim())
        {
            self.results = Some(result);
        }
    }

    fn start(&mut self) -> Search {
        self.request_id = self.request_id.wrapping_add(1);
        let query = self.query.trim().to_owned();
        self.pending = Some(Search {
            id: self.request_id,
            query: query.clone(),
            filter: self.filter,
        });
        self.results = None;
        Search {
            id: self.request_id,
            query,
            filter: self.filter,
        }
    }

    /// Render a named search, its current state, and accessible result rows. In a `dialog` the
    /// list is short and offers only objects with coordinates.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        language: Language,
        enabled: bool,
        dialog: bool,
    ) -> Option<Action> {
        let label = ui.label(language.t("targets-object-name-catalogue-number"));
        let mut submit = false;
        // The page gives the field its full width; a dialog keeps the usual one.
        let button = language.t("targets-search");
        let text = crate::theme::tokens(ui.ctx()).text.body;
        let beside = ui
            .painter()
            .layout_no_wrap(
                button.to_owned(),
                egui::FontId::proportional(text),
                palette.muted,
            )
            .size()
            .x
            + text * 4.0;
        ui.horizontal_wrapped(|ui| {
            let field = crate::theme::components::input(
                ui,
                &mut self.query,
                crate::theme::components::FieldWidth::Default,
                language.t("sequence-m-42-ngc-7000"),
            );
            let field = if dialog {
                field
            } else {
                field.desired_width(ui.available_width() - beside)
            };
            let input = ui.add(field).labelled_by(label.id);
            if input.changed() {
                self.pending = None;
                self.results = None;
            }
            let ready = enabled && self.pending.is_none() && !self.query.trim().is_empty();
            let enter = input.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            submit = ui.add_enabled(ready, Button::secondary(button)).clicked() || (enter && ready);
        });
        // The page only: a dialog also plans for other nights.
        if !dialog && self.filter.show(ui, language) {
            self.pending = None;
            self.results = None;
            submit |= enabled && !self.query.trim().is_empty();
        }
        if submit {
            return Some(Action::Search(self.start()));
        }
        if self.pending.is_some() {
            ui.label(RichText::new(language.t("targets-searching-catalogue")).color(palette.muted));
            return None;
        }
        let mut selected = None;
        match &self.results {
            Some(Ok(results)) if results.is_empty() => {
                ui.label(
                    RichText::new(language.t("targets-no-matches-check-name-enter-coordinates"))
                        .color(palette.muted),
                );
            }
            Some(Ok(results)) => {
                // The page scrolls as a whole and shows every match.
                egui::ScrollArea::vertical()
                    .id_salt("target-results")
                    .max_height(if dialog { 172.0 } else { f32::INFINITY })
                    .show(ui, |ui| {
                        for target in results {
                            let current = self.selected.as_deref() == Some(target.id.as_str());
                            let kind = kind_name(&target.object_type, language);
                            let label = format!(
                                "{} ({})",
                                target.name,
                                kind.unwrap_or(&target.object_type)
                            );
                            let button = egui::Button::selectable(current, label).min_size(
                                egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                            );
                            if ui
                                .add_enabled(!dialog || target.coordinates.is_some(), button)
                                .clicked()
                            {
                                selected = Some(target.clone());
                            }
                        }
                    });
            }
            Some(Err(error)) => {
                status_text(ui, Severity::Danger, error);
            }
            None => {}
        }
        if self
            .results
            .as_ref()
            .is_some_and(|results| results.as_ref().is_ok_and(|r| r.len() == MATCHES))
        {
            ui.label(
                RichText::new(tr!(language, "targets-first-matches", count = MATCHES))
                    .color(palette.muted),
            );
        }
        selected.map(|target| {
            self.selected = Some(target.id.clone());
            Action::Select(Box::new(target))
        })
    }
}

/// Sexagesimal or decimal value: "05 35 17.3", "05:35:17.3", "5h35m17.3s", "5.588", "5,588".
fn sexagesimal(text: &str) -> Option<(bool, f64)> {
    let text = text.trim();
    let negative = text.starts_with(['-', '\u{2212}']);
    let cleaned: String = text
        .trim_start_matches(['-', '\u{2212}', '+'])
        .chars()
        .map(|c| match c {
            ',' => '.',
            'h' | 'H' | 'm' | 'M' | 's' | 'S' | 'd' | 'D' | ':' | '\'' | '"' | '\u{b0}'
            | '\u{2032}' | '\u{2033}' => ' ',
            c => c,
        })
        .collect();
    let parts = cleaned
        .split_whitespace()
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let value = match parts.as_slice() {
        [whole] => *whole,
        [whole, minutes] if (0.0..60.0).contains(minutes) => whole + minutes / 60.0,
        [whole, minutes, seconds]
            if (0.0..60.0).contains(minutes) && (0.0..60.0).contains(seconds) =>
        {
            whole + minutes / 60.0 + seconds / 3600.0
        }
        _ => return None,
    };
    (value.is_finite() && value >= 0.0).then_some((negative, value))
}

/// Right ascension in degrees: read as hours, or as degrees when a degree mark or "d" says so.
pub(crate) fn parse_ra(text: &str) -> Option<f64> {
    let (negative, value) = sexagesimal(text)?;
    let hours = text.contains(['h', 'H']);
    let degrees = !hours && text.contains(['d', 'D', '\u{b0}']);
    let ra = if degrees { value } else { value * 15.0 };
    (!negative && ra < 360.0).then_some(ra)
}

/// Declination in degrees (-90..=90).
pub(crate) fn parse_dec(text: &str) -> Option<f64> {
    let (negative, degrees) = sexagesimal(text)?;
    let degrees = if negative { -degrees } else { degrees };
    (-90.0..=90.0).contains(&degrees).then_some(degrees)
}

#[cfg(test)]
mod tests {
    use super::{Picker, parse_dec, parse_ra};

    #[test]
    fn coordinates_take_a_decimal_comma_and_degrees() {
        let close = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-9);
        assert!(close(parse_ra("5,5"), 82.5));
        assert!(close(parse_ra("5d"), 5.0));
        assert!(close(parse_ra("83,82\u{b0}"), 83.82));
        assert!(close(parse_ra("5h"), 75.0));
        assert!(close(parse_dec("-5,39"), -5.39));
        assert!(close(parse_dec("\u{2212}5 30"), -5.5));
        for wrong in ["360d", "24", "5 -3", "5 61", "-1", ""] {
            assert_eq!(parse_ra(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn picker_ignores_outdated_reply_even_for_identical_query() {
        let mut picker = Picker {
            query: "M 42".to_owned(),
            ..Picker::default()
        };
        let earlier = picker.start();
        let current = picker.start();
        picker.apply(earlier.id, Err("outdated error".to_owned()));
        assert!(picker.results.is_none());
        assert_eq!(picker.pending.as_ref().unwrap().id, current.id);
        picker.apply(current.id, Ok(Vec::new()));
        assert!(matches!(picker.results, Some(Ok(results)) if results.is_empty()));
        assert!(picker.pending.is_none());
    }
}
