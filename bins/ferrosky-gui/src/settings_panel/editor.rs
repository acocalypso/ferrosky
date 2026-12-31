// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Rows of profile settings that take effect at once: a name with its explanation on the left
//! and one control on the right. A text is taken when its field loses the focus or on Enter,
//! everything else as soon as it is chosen.

pub(super) mod hubs;

use super::Context;
use super::form::{resolve, validate};
use super::patch::set_path;
use super::sheet::{self, Section, Sheet};
use crate::i18n::tr;
use crate::path_picker::{self, Picker};
use crate::theme::{
    self,
    components::{
        Button, Check, FieldWidth, Severity, TitleLevel, focus_ring, input, status_text, title,
    },
};
use crate::ui_preferences::Language;
use eframe::egui::{self, Align, Layout, RichText, vec2};
use ferrosky_proto::{CameraCapabilitiesDto, NumericCapsDto};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The widest a page of settings gets.
pub(crate) const PAGE_WIDTH: f32 = 720.0;

/// A changed setting.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Edit {
    pub(super) pointer: String,
    pub(super) value: Value,
}

/// A text that is being typed, or was refused.
struct Draft {
    text: String,
    /// The text was refused: it stays visible with its error until it is typed again.
    refused: bool,
    /// The last frame that drew the field.
    pass: u64,
    /// How the text becomes a value; `None` for a text the daemon refused.
    kind: Option<Kind>,
}

/// An [`Entry`] that outlives the frame, for a text whose field left the screen.
#[derive(Clone)]
struct Kind {
    definition: Value,
    clears: bool,
    lines: Lines,
}

/// The editable profile document.
pub(super) struct Editor {
    pub(super) schema: Value,
    pub(super) document: Value,
    drafts: BTreeMap<String, Draft>,
    errors: BTreeMap<String, String>,
    folder: Picker,
    /// What can be combined to one device.
    pub(super) known: hubs::Known,
}

/// How a typed text becomes a value.
#[derive(Clone, Copy)]
struct Entry<'a> {
    definition: &'a Value,
    /// An empty text clears the setting.
    clears: bool,
    /// Several lines of horizon points.
    lines: Lines,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lines {
    One,
    Horizon,
}

/// The unit, width and placeholder of a text field.
#[derive(Clone, Copy, Default)]
struct Look<'a> {
    unit: Option<&'a str>,
    width: FieldWidth,
    hint: &'a str,
    secret: bool,
}

impl Editor {
    pub(super) fn new(schema: Value, document: Value) -> Self {
        Self {
            schema,
            document,
            drafts: BTreeMap::new(),
            errors: BTreeMap::new(),
            folder: Picker::default(),
            known: hubs::Known::default(),
        }
    }

    /// The daemon refused the value of `pointer`: show what was typed and why it was refused.
    pub(super) fn refuse(
        &mut self,
        pointer: &str,
        value: &Value,
        error: String,
        language: Language,
    ) {
        self.errors.insert(pointer.to_owned(), error);
        let text = match (lines(pointer), value) {
            (Lines::One, _) => plain_text(value, language),
            (_, Value::Null) => None,
            (lines, _) => Some(lines.text(value, language)),
        };
        if let Some(text) = text {
            self.drafts.insert(
                pointer.to_owned(),
                Draft {
                    text,
                    refused: true,
                    pass: 0,
                    kind: None,
                },
            );
        }
    }

    /// Whether a text is being typed (Ctrl+Z then belongs to the text field).
    pub(super) fn typing(&self) -> bool {
        self.drafts.values().any(|draft| !draft.refused)
    }

    /// Draw a page of settings and return what was changed.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        sheet: &Sheet,
        context: Context<'_>,
    ) -> Vec<Edit> {
        let language = context.language;
        let mut edits = Vec::new();
        for section in sheet.main {
            self.section(ui, section, context, &mut edits);
        }
        if sheet.more.iter().any(|section| self.used(section, context)) {
            ui.add_space(theme::space(ui).inline);
            egui::CollapsingHeader::new(language.t("profile-more"))
                .id_salt("profile-more")
                .show_unindented(ui, |ui| {
                    for section in sheet.more {
                        self.section(ui, section, context, &mut edits);
                    }
                });
        }
        edits
    }

    fn used(&self, section: &Section, context: Context<'_>) -> bool {
        section
            .rows
            .iter()
            .any(|pointer| self.shown(pointer, context))
    }

    /// Whether the setting has an effect with the other settings and the connected camera.
    fn shown(&self, pointer: &str, context: Context<'_>) -> bool {
        sheet::applies(pointer, &self.document)
            && sheet::need(pointer).is_none_or(|need| need.met(context.camera))
    }

    /// Take the texts whose field left the screen while it had the focus.
    pub(super) fn flush(&mut self, pass: u64, language: Language) -> Vec<Edit> {
        let gone: Vec<String> = self
            .drafts
            .iter()
            .filter(|(_, draft)| draft.pass < pass)
            .map(|(pointer, _)| pointer.clone())
            .collect();
        let mut edits = Vec::new();
        for pointer in gone {
            let Some(draft) = self.drafts.remove(&pointer) else {
                continue;
            };
            self.errors.remove(&pointer);
            let Some(kind) = draft.kind.filter(|_| !draft.refused) else {
                continue;
            };
            let entry = Entry {
                definition: &kind.definition,
                clears: kind.clears,
                lines: kind.lines,
            };
            let Ok(value) = entry.value(&draft.text, language) else {
                continue;
            };
            if self.document.pointer(&pointer).unwrap_or(&Value::Null) == &value {
                continue;
            }
            // Filters, combined devices and the backlash method are saved as a whole.
            match ["/filters", "/hubs", "/autofocus/backlash"]
                .into_iter()
                .find(|whole| pointer.starts_with(&format!("{whole}/")))
            {
                None => edits.push(Edit { pointer, value }),
                Some(whole) => {
                    let at = edits.iter().position(|edit| edit.pointer == whole);
                    let mut next = match at {
                        Some(at) => edits.remove(at).value,
                        None => self.document.pointer(whole).cloned().unwrap_or_default(),
                    };
                    put(&mut next, &pointer[whole.len()..], value);
                    edits.push(Edit {
                        pointer: whole.to_owned(),
                        value: next,
                    });
                }
            }
        }
        edits
    }

    fn section(
        &mut self,
        ui: &mut egui::Ui,
        section: &Section,
        context: Context<'_>,
        edits: &mut Vec<Edit>,
    ) {
        if !self.used(section, context) {
            return;
        }
        if let Some(heading) = section.title {
            ui.add_space(theme::space(ui).stack);
            title(ui, TitleLevel::Section, context.language.t(heading));
        }
        let mut first = true;
        for pointer in section.rows {
            if !self.shown(pointer, context) {
                continue;
            }
            if !std::mem::take(&mut first) {
                ui.separator();
            }
            let edit = ui
                .push_id(egui::Id::unique(*pointer), |ui| {
                    self.row(ui, pointer, context)
                })
                .inner;
            edits.extend(edit);
        }
    }

    /// One setting.
    fn row(&mut self, ui: &mut egui::Ui, pointer: &str, context: Context<'_>) -> Option<Edit> {
        let language = context.language;
        let row = sheet::row(pointer);
        let name = row.map_or(pointer, |row| language.t(row.name));
        let help = row.and_then(|row| row.help).map(|help| language.t(help));
        let unit = row.and_then(|row| row.unit).map(|unit| {
            if unit.starts_with("profile-") {
                language.t(unit)
            } else {
                unit
            }
        });
        let edit = match pointer {
            "/filters" => self.filters(ui, language),
            "/autofocus/backlash" => self.backlash(ui, name, language),
            "/imaging/directory" => self.directory(ui, name, help, context.local, language),
            _ if pointer.starts_with("/imaging/nameTemplates/") => {
                self.file_name(ui, pointer, name, language)
            }
            "/site/horizon" => {
                let edit = self.block(ui, pointer, (name, help), Lines::Horizon, language);
                if ui
                    .add(Button::secondary(language.t("import-open-horizon")))
                    .clicked()
                {
                    crate::nina_import::request_open(ui.ctx());
                }
                edit
            }
            "/hubs" => self.hubs(ui, help, language),
            _ => self.simple(ui, pointer, name, help, unit, context),
        };
        if let Some(error) = self.errors.get(pointer) {
            status_text(ui, Severity::Danger, error);
        }
        edit.inspect(|edit| {
            self.errors.remove(&edit.pointer);
        })
    }

    fn simple(
        &mut self,
        ui: &mut egui::Ui,
        pointer: &str,
        name: &str,
        help: Option<&str>,
        unit: Option<&str>,
        context: Context<'_>,
    ) -> Option<Edit> {
        let language = context.language;
        let (definition, nullable) = definition(&self.schema, pointer)?;
        let mut definition = definition.clone();
        let range = range(pointer, context.camera);
        if let Some(range) = range {
            definition["minimum"] = range.min.into();
            definition["maximum"] = range.max.into();
        }
        let range = range.map(|range| {
            tr!(
                language,
                "profile-camera-range",
                min = range.min.to_string(),
                max = range.max.to_string()
            )
        });
        let help = range.as_deref().or(help);
        let current = self
            .document
            .pointer(pointer)
            .cloned()
            .unwrap_or_else(|| definition["default"].clone());
        if definition["x-ferrosky-secret"] == true {
            return self.secret(ui, pointer, name, &current, language);
        }
        if definition["type"] == "boolean" {
            let mut on = current == true;
            let changed = ui.add(Check::new(&mut on, name)).changed();
            if let Some(help) = help {
                ui.small(help);
            }
            return changed.then(|| Edit {
                pointer: pointer.to_owned(),
                value: on.into(),
            });
        }
        let options = options(pointer, &definition, nullable, &current, context);
        let value = labelled(ui, name, help, |ui, label| {
            if options.is_empty() {
                let entry = Entry {
                    definition: &definition,
                    clears: nullable || pointer == "/dome/radiusMm",
                    lines: Lines::One,
                };
                let numeric = is_numeric(&definition);
                let look = Look {
                    unit,
                    width: if numeric {
                        FieldWidth::Narrow
                    } else {
                        FieldWidth::Default
                    },
                    hint: if entry.clears && numeric {
                        language.t("profile-default")
                    } else {
                        ""
                    },
                    secret: false,
                };
                self.text(ui, pointer, entry, look, label, language)
            } else {
                choose(ui, pointer, &options, &current, label)
            }
        })?;
        if pointer == "/dome/radiusMm" && value.is_null() {
            return Some(Edit {
                pointer: "/dome".to_owned(),
                value,
            });
        }
        Some(Edit {
            pointer: pointer.to_owned(),
            value,
        })
    }

    /// A text field for `pointer`. Returns the new value once it is complete and valid.
    fn text(
        &mut self,
        ui: &mut egui::Ui,
        pointer: &str,
        entry: Entry<'_>,
        look: Look<'_>,
        label: Option<egui::Id>,
        language: Language,
    ) -> Option<Value> {
        let current = self.document.pointer(pointer).unwrap_or(&Value::Null);
        let stored = entry.lines.text(current, language);
        let mut text = self
            .drafts
            .get(pointer)
            .map_or_else(|| stored.clone(), |draft| draft.text.clone());
        let tokens = theme::tokens(ui.ctx());
        let ink = tokens.color.ink_muted;
        let pad = tokens.space.inline;
        let unit = look.unit.map(|unit| {
            ui.painter().layout_no_wrap(
                unit.to_owned(),
                egui::TextStyle::Body.resolve(ui.style()),
                ink,
            )
        });
        let id = ui.make_persistent_id((pointer, "text"));
        let response = if entry.lines == Lines::One {
            let mut edit = input(ui, &mut text, look.width, look.hint)
                .id(id)
                .password(look.secret);
            if is_numeric(entry.definition) {
                edit = edit.align(egui::Align2::RIGHT_CENTER);
            }
            if let Some(unit) = &unit {
                let mut margin = crate::theme::components::INPUT_MARGIN;
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "a unit is a few characters wide"
                )]
                {
                    margin.right = (unit.size().x + 1.5 * pad) as i8;
                }
                edit = edit.margin(margin);
            }
            ui.add(edit)
        } else {
            egui::ScrollArea::vertical()
                .max_height(tokens.size.control_height * 6.0)
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .id(id)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .desired_rows(4),
                    )
                })
                .inner
        };
        if let Some(unit) = unit {
            let at = egui::pos2(
                response.rect.right() - pad - unit.size().x,
                response.rect.center().y - unit.size().y / 2.0,
            );
            ui.painter().galley(at, unit, ink);
        }
        let response = match label {
            Some(label) => response.labelled_by(label),
            None => response,
        };
        focus_ring(ui, &response);
        let pass = ui.ctx().cumulative_pass_nr();
        if response.changed() {
            self.errors.remove(pointer);
            self.drafts.insert(
                pointer.to_owned(),
                Draft {
                    text,
                    refused: false,
                    pass,
                    kind: Some(entry.keep()),
                },
            );
        } else if let Some(draft) = self.drafts.get_mut(pointer) {
            draft.pass = pass;
        }
        if !response.lost_focus() {
            return None;
        }
        let draft = self.drafts.remove(pointer)?;
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) || draft.text == stored {
            self.errors.remove(pointer);
            return None;
        }
        match entry.value(&draft.text, language) {
            Ok(value) => (&value != current).then_some(value),
            Err(error) => {
                self.errors.insert(pointer.to_owned(), error);
                self.drafts.insert(
                    pointer.to_owned(),
                    Draft {
                        refused: true,
                        ..draft
                    },
                );
                None
            }
        }
    }

    /// Several lines below the name.
    fn block(
        &mut self,
        ui: &mut egui::Ui,
        pointer: &str,
        (name, help): (&str, Option<&str>),
        lines: Lines,
        language: Language,
    ) -> Option<Edit> {
        let (definition, nullable) = definition(&self.schema, pointer)?;
        let definition = definition.clone();
        let label = ui.label(RichText::new(name).strong()).id;
        if let Some(help) = help {
            ui.small(help);
        }
        let entry = Entry {
            definition: &definition,
            clears: nullable,
            lines,
        };
        self.text(ui, pointer, entry, Look::default(), Some(label), language)
            .map(|value| Edit {
                pointer: pointer.to_owned(),
                value,
            })
    }

    /// A key that is stored but never shown.
    fn secret(
        &mut self,
        ui: &mut egui::Ui,
        pointer: &str,
        name: &str,
        current: &Value,
        language: Language,
    ) -> Option<Edit> {
        let stored = current["set"] == true;
        let definition = json!({"type": "string"});
        labelled(ui, name, None, |ui, label| {
            let clear = stored
                && ui
                    .add(Button::quiet(language.t("settings-clear")))
                    .clicked();
            let entry = Entry {
                definition: &definition,
                clears: false,
                lines: Lines::One,
            };
            let look = Look {
                hint: language.t(if stored {
                    "profile-secret-stored"
                } else {
                    "settings-enter-value"
                }),
                secret: true,
                ..Look::default()
            };
            let typed = self.text(ui, pointer, entry, look, label, language);
            if clear {
                Some(Value::Null)
            } else {
                typed.filter(|value| value.as_str().is_some_and(|text| !text.is_empty()))
            }
        })
        .map(|value| Edit {
            pointer: pointer.to_owned(),
            value,
        })
    }

    /// The folder for new images; the native chooser works only on the daemon's own computer.
    fn directory(
        &mut self,
        ui: &mut egui::Ui,
        name: &str,
        help: Option<&str>,
        local: bool,
        language: Language,
    ) -> Option<Edit> {
        let pointer = "/imaging/directory";
        if !local {
            return self.block_text(ui, pointer, name, help, language);
        }
        let stored = self
            .document
            .pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let mut text = self
            .drafts
            .get(pointer)
            .map_or_else(|| stored.clone(), |draft| draft.text.clone());
        let hint = language.t("profile-default-folder");
        self.folder.field(
            ui,
            language,
            name,
            &mut text,
            path_picker::Kind::Folder,
            hint,
        );
        let typing = ui.memory(egui::Memory::focused).is_some();
        let pass = ui.ctx().cumulative_pass_nr();
        if text == stored || ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.drafts.remove(pointer);
            return None;
        }
        if typing && !self.folder.busy() {
            self.drafts.insert(
                pointer.to_owned(),
                Draft {
                    text,
                    refused: false,
                    pass,
                    kind: Some(Kind {
                        definition: json!({"type": "string"}),
                        clears: true,
                        lines: Lines::One,
                    }),
                },
            );
            return None;
        }
        self.drafts.remove(pointer);
        let text = text.trim();
        Some(Edit {
            pointer: pointer.to_owned(),
            value: if text.is_empty() {
                Value::Null
            } else {
                text.into()
            },
        })
    }

    /// A long text below its name.
    fn block_text(
        &mut self,
        ui: &mut egui::Ui,
        pointer: &str,
        name: &str,
        help: Option<&str>,
        language: Language,
    ) -> Option<Edit> {
        let (definition, nullable) = definition(&self.schema, pointer)?;
        let definition = definition.clone();
        let label = ui.label(RichText::new(name).strong()).id;
        let entry = Entry {
            definition: &definition,
            clears: nullable,
            lines: Lines::One,
        };
        let look = Look {
            width: FieldWidth::Wide,
            ..Look::default()
        };
        let value = self.text(ui, pointer, entry, look, Some(label), language);
        if let Some(help) = help {
            ui.small(help);
        }
        value.map(|value| Edit {
            pointer: pointer.to_owned(),
            value,
        })
    }

    /// A file name built from blocks, with an example.
    fn file_name(
        &mut self,
        ui: &mut egui::Ui,
        pointer: &str,
        name: &str,
        language: Language,
    ) -> Option<Edit> {
        let typed = self.block_text(ui, pointer, name, None, language);
        let stored = self
            .document
            .pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or("");
        let template = self
            .drafts
            .get(pointer)
            .map_or(stored, |draft| draft.text.as_str())
            .to_owned();
        let suffix = match self
            .document
            .pointer("/imaging/fileFormat")
            .and_then(Value::as_str)
        {
            Some("xisf") => ".xisf",
            Some("tiff") => ".tiff",
            _ => ".fits",
        };
        ui.small(tr!(
            language,
            "profile-name-example",
            name = format!("{}{suffix}", example(&template, pointer))
        ));
        let mut added = None;
        ui.horizontal_wrapped(|ui| {
            for (block, label, _) in BLOCKS {
                if ui
                    .add(Button::secondary(language.t(label)).min_width(0.0))
                    .clicked()
                {
                    added = Some(*block);
                }
            }
        });
        if let Some(block) = added {
            let mut next = template;
            if !next.is_empty() && !next.ends_with(['/', '_', '-', ' ']) && block != "/" {
                next.push('_');
            }
            next.push_str(block);
            self.drafts.remove(pointer);
            return Some(Edit {
                pointer: pointer.to_owned(),
                value: next.into(),
            });
        }
        typed
    }

    /// The backlash method with the steps it needs.
    fn backlash(&mut self, ui: &mut egui::Ui, name: &str, language: Language) -> Option<Edit> {
        let pointer = "/autofocus/backlash";
        let current = self
            .document
            .pointer(pointer)
            .cloned()
            .unwrap_or_else(|| json!({"mode": "disabled"}));
        let methods = [
            (json!("disabled"), language.t("profile-backlash-off")),
            (json!("overshoot"), language.t("profile-backlash-overshoot")),
            (json!("offset"), language.t("profile-backlash-offset")),
        ];
        let mode = labelled(ui, name, None, |ui, label| {
            choose(ui, "backlash-mode", &methods, &current["mode"], label)
        });
        let edit = |value| {
            Some(Edit {
                pointer: pointer.to_owned(),
                value,
            })
        };
        if let Some(mode) = mode {
            return edit(match mode.as_str() {
                Some("overshoot") => json!({"mode": mode, "steps": 100, "approach": "inward"}),
                Some("offset") => json!({"mode": mode, "inwardSteps": 0, "outwardSteps": 0}),
                _ => json!({"mode": "disabled"}),
            });
        }
        let steps: &[(&str, &str)] = match current["mode"].as_str() {
            Some("overshoot") => &[("steps", "profile-backlash-steps")],
            Some("offset") => &[
                ("inwardSteps", "profile-backlash-inward"),
                ("outwardSteps", "profile-backlash-outward"),
            ],
            _ => &[],
        };
        let definition = json!({"type": "integer", "minimum": 0});
        for (key, label) in steps {
            let changed = labelled(ui, language.t(label), None, |ui, label| {
                let entry = Entry {
                    definition: &definition,
                    clears: false,
                    lines: Lines::One,
                };
                let look = Look {
                    unit: Some(language.t("profile-unit-steps")),
                    width: FieldWidth::Narrow,
                    ..Look::default()
                };
                self.text(
                    ui,
                    &format!("{pointer}/{key}"),
                    entry,
                    look,
                    label,
                    language,
                )
            });
            if let Some(value) = changed {
                let mut next = current.clone();
                next[*key] = value;
                return edit(next);
            }
        }
        for (key, _) in steps {
            if let Some(error) = self.errors.get(&format!("{pointer}/{key}")) {
                status_text(ui, Severity::Danger, error);
            }
        }
        if current["mode"] == "overshoot" {
            let directions = [
                (json!("inward"), language.t("profile-backlash-end-inward")),
                (json!("outward"), language.t("profile-backlash-end-outward")),
            ];
            let changed = labelled(
                ui,
                language.t("profile-backlash-approach"),
                None,
                |ui, label| {
                    choose(
                        ui,
                        "backlash-approach",
                        &directions,
                        &current["approach"],
                        label,
                    )
                },
            );
            if let Some(value) = changed {
                let mut next = current;
                next["approach"] = value;
                return edit(next);
            }
        }
        None
    }

    /// The filters of the wheel: name, focus offset and autofocus exposure.
    #[allow(clippy::too_many_lines, reason = "one table with its buttons")]
    fn filters(&mut self, ui: &mut egui::Ui, language: Language) -> Option<Edit> {
        let pointer = "/filters";
        let mut filters = self
            .document
            .pointer(pointer)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut order: Vec<usize> = (0..filters.len()).collect();
        order.sort_by_key(|index| filters[*index]["slot"].as_u64());
        let text = json!({"type": "string", "minLength": 1});
        let steps = json!({"type": "integer"});
        let seconds = json!({"type": "number", "exclusiveMinimum": 0});
        let columns = [
            (
                "name",
                &text,
                FieldWidth::Narrow,
                false,
                "profile-filter-name",
            ),
            (
                "focusOffsetSteps",
                &steps,
                FieldWidth::Narrow,
                false,
                "profile-filter-offset",
            ),
            (
                "autofocus/exposureS",
                &seconds,
                FieldWidth::Narrow,
                true,
                "profile-filter-autofocus",
            ),
        ];
        let mut changed = false;
        let space = theme::space(ui);
        if !filters.is_empty() {
            egui::ScrollArea::horizontal().show(ui, |ui| {
                egui::Grid::new("profile-filters")
                    .num_columns(columns.len() + 2)
                    .spacing([space.stack, space.inline])
                    .show(ui, |ui| {
                        ui.small(language.t("profile-filter-slot"));
                        let heads = columns.map(|column| ui.small(language.t(column.4)).id);
                        ui.end_row();
                        for index in order {
                            let slot = filters[index]["slot"].as_u64().unwrap_or(0) + 1;
                            ui.label(slot.to_string());
                            for ((key, definition, width, clears, _), head) in
                                columns.into_iter().zip(heads)
                            {
                                let entry = Entry {
                                    definition,
                                    clears,
                                    lines: Lines::One,
                                };
                                let look = Look {
                                    width,
                                    hint: if clears {
                                        language.t("profile-default")
                                    } else {
                                        ""
                                    },
                                    ..Look::default()
                                };
                                let at = format!("{pointer}/{index}/{key}");
                                let value = self.text(ui, &at, entry, look, Some(head), language);
                                if let Some(value) = value {
                                    let path: Vec<String> =
                                        key.split('/').map(str::to_owned).collect();
                                    set_path(&mut filters[index], &path, value);
                                    changed = true;
                                }
                            }
                            let remove = Button::quiet(language.t("profile-filter-remove"))
                                .accessible_name(tr!(
                                    language,
                                    "profile-filter-remove-named",
                                    name = filters[index]["name"].as_str().unwrap_or("")
                                ));
                            if ui.add(remove).clicked() {
                                filters[index] = Value::Null;
                                changed = true;
                            }
                            ui.end_row();
                        }
                    });
            });
        }
        for (at, error) in self.errors.range(format!("{pointer}/")..) {
            if at.starts_with("/filters/") {
                status_text(ui, Severity::Danger, error);
            }
        }
        if ui
            .add(Button::secondary(language.t("profile-filter-add")))
            .clicked()
        {
            let slot = (0..=filters.len() as u64)
                .find(|slot| !filters.iter().any(|f| f["slot"].as_u64() == Some(*slot)))
                .unwrap_or(0);
            filters.push(json!({
                "id": ferrosky_proto::Uuid::new_v4(),
                "name": tr!(language, "profile-filter-new", number = slot + 1),
                "slot": slot,
                "focusOffsetSteps": 0,
            }));
            changed = true;
        }
        let removed = filters.iter().any(Value::is_null);
        if removed {
            filters.retain(|filter| !filter.is_null());
            self.drafts.retain(|at, _| !at.starts_with("/filters/"));
            self.errors.retain(|at, _| !at.starts_with("/filters/"));
        }
        changed.then(|| Edit {
            pointer: pointer.to_owned(),
            value: filters.into(),
        })
    }
}

impl Lines {
    /// The stored value as the user edits it.
    fn text(self, value: &Value, language: Language) -> String {
        match (self, value) {
            (Lines::Horizon, Value::Array(points)) => points
                .iter()
                .map(|point| {
                    format!(
                        "{} {}",
                        number_text(&point["azimuthDeg"], language),
                        number_text(&point["altitudeDeg"], language)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
            (_, value) => plain_text(value, language).unwrap_or_default(),
        }
    }
}

/// How the text of a setting is written.
fn lines(pointer: &str) -> Lines {
    match pointer {
        "/site/horizon" => Lines::Horizon,
        _ => Lines::One,
    }
}

/// Set a value inside lists and objects; `pointer` is relative to `root`.
fn put(root: &mut Value, pointer: &str, value: Value) {
    if let Some(at) = root.pointer_mut(pointer) {
        *at = value;
    } else if let Some((parent, name)) = pointer.rsplit_once('/') {
        match root.pointer_mut(parent) {
            Some(parent) if parent.is_object() => parent[name] = value,
            Some(parent) if parent.is_null() => *parent = json!({ name: value }),
            Some(_) => {}
            None => put(root, parent, json!({ name: value })),
        }
    }
}

impl Entry<'_> {
    fn keep(&self) -> Kind {
        Kind {
            definition: self.definition.clone(),
            clears: self.clears,
            lines: self.lines,
        }
    }

    /// The typed text as a value.
    fn value(&self, text: &str, language: Language) -> Result<Value, String> {
        let text = text.trim();
        if text.is_empty() && self.clears {
            return Ok(Value::Null);
        }
        let value = match self.lines {
            Lines::Horizon => horizon(text, language)?,
            Lines::One if has(self.definition, "integer") => {
                text.parse::<i64>()
                    .map(Value::from)
                    .map_err(|_| language.t("settings-enter-whole-number").to_owned())?
            }
            Lines::One if has(self.definition, "number") => {
                parse_number(text, language).map(Value::from)?
            }
            Lines::One => text.into(),
        };
        validate(self.definition, &value, language)?;
        Ok(value)
    }
}

fn parse_number(text: &str, language: Language) -> Result<f64, String> {
    let text = text.trim();
    let plain = if language == Language::English && has_thousands(text) {
        text.replace(',', "")
    } else {
        text.replace(',', ".")
    };
    plain
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| language.t("settings-enter-finite-number").to_owned())
}

/// Whether the commas group thousands, as in "1,000" or "12,500.5".
fn has_thousands(text: &str) -> bool {
    let whole = text.trim_start_matches(['-', '+']);
    let whole = whole.split_once('.').map_or(whole, |(whole, _)| whole);
    let mut groups = whole.split(',');
    let first = groups.next().unwrap_or_default();
    let digits = |group: &str| group.bytes().all(|byte| byte.is_ascii_digit());
    let mut rest = groups.peekable();
    rest.peek().is_some()
        && matches!(first.len(), 1..=3)
        && first != "0"
        && digits(first)
        && rest.all(|group| group.len() == 3 && digits(group))
}

/// One point per line: azimuth and altitude. `#` starts a comment, as in horizon files.
fn horizon(text: &str, language: Language) -> Result<Value, String> {
    let mut points = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() || line.trim().starts_with('#') {
            continue;
        }
        let mut numbers = line.split_whitespace().map(|n| parse_number(n, language));
        match (numbers.next(), numbers.next(), numbers.next()) {
            (Some(Ok(azimuth)), Some(Ok(altitude)), None)
                if (0.0..=360.0).contains(&azimuth) && (-90.0..=90.0).contains(&altitude) =>
            {
                points.push(json!({"azimuthDeg": azimuth, "altitudeDeg": altitude}));
            }
            _ => return Err(tr!(language, "profile-horizon-line", line = index + 1)),
        }
    }
    Ok(points.into())
}

fn number_text(value: &Value, language: Language) -> String {
    let text = match value.as_f64() {
        // Whole numbers without a decimal part.
        Some(number) if value.is_f64() && number.fract() == 0.0 && number.abs() < 1e15 => {
            format!("{number:.0}")
        }
        _ => value.to_string(),
    };
    if language == Language::German {
        text.replace('.', ",")
    } else {
        text
    }
}

/// Numbers and texts as the user edits them; `None` for anything else.
fn plain_text(value: &Value, language: Language) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(_) => Some(number_text(value, language)),
        _ => None,
    }
}

pub(super) fn has(definition: &Value, name: &str) -> bool {
    let kind = &definition["type"];
    kind == name
        || kind
            .as_array()
            .is_some_and(|kinds| kinds.iter().any(|kind| kind == name))
}

fn is_numeric(definition: &Value) -> bool {
    has(definition, "integer") || has(definition, "number")
}

/// The schema of `pointer` and whether the setting can be left empty.
pub(super) fn definition<'a>(schema: &'a Value, pointer: &str) -> Option<(&'a Value, bool)> {
    let mut at = schema;
    let mut nullable = false;
    for key in pointer.split('/').skip(1) {
        let (parent, _, _) = resolve(schema, at);
        let (_, empty, _) = resolve(schema, parent["properties"].get(key)?);
        at = &parent["properties"][key];
        nullable = empty;
    }
    let (definition, _, _) = resolve(schema, at);
    Some((definition, nullable))
}

/// The options of a setting with a fixed list, else nothing.
pub(super) fn options<'a>(
    pointer: &str,
    definition: &Value,
    nullable: bool,
    current: &Value,
    context: Context<'a>,
) -> Vec<(Value, &'a str)> {
    let language = context.language;
    if pointer.ends_with("amera/readoutMode") {
        let modes = context.camera.map(|camera| camera.readout_modes.as_slice());
        return std::iter::once((Value::Null, language.t("capture-camera-default")))
            .chain(
                modes
                    .unwrap_or_default()
                    .iter()
                    .enumerate()
                    .map(|(at, mode)| (json!(at), crate::capture::readout_name(mode, language))),
            )
            .collect();
    }
    if pointer.ends_with("amera/binning") || pointer.ends_with("internal/binning") {
        return BINNING
            .iter()
            .filter(|(factor, _)| {
                current == factor
                    || match context.camera {
                        Some(camera) => camera
                            .binning_modes
                            .iter()
                            .any(|b| u64::from(*b) == *factor),
                        None => *factor <= 4,
                    }
            })
            .map(|(factor, name)| (json!(factor), *name))
            .collect();
    }
    if pointer.ends_with("/bayerOverride") {
        return std::iter::once((Value::Null, language.t("profile-automatic")))
            .chain(["RGGB", "BGGR", "GRBG", "GBRG"].map(|name| (json!(name.to_lowercase()), name)))
            .collect();
    }
    if pointer == "/gnss/baud" {
        return std::iter::once((json!(0), language.t("profile-automatic")))
            .chain(BAUD.iter().map(|(rate, name)| (json!(rate), *name)))
            .collect();
    }
    let named = sheet::choices(pointer);
    let mut options: Vec<(Value, &'a str)> = named
        .iter()
        .map(|choice| (json!(choice.value), language.t(choice.name)))
        .collect();
    // Values without a name of their own (hash algorithms) show as they are written.
    for value in definition["enum"].as_array().into_iter().flatten() {
        if !value.is_null()
            && !sheet::refused(pointer, value)
            && !options.iter().any(|(known, _)| known == value)
        {
            let name = HASHES
                .iter()
                .find(|(id, _)| value == id)
                .map_or("?", |(_, name)| *name);
            options.push((value.clone(), name));
        }
    }
    if nullable && !options.is_empty() {
        options.insert(0, (Value::Null, language.t("profile-none")));
    }
    options
}

/// The values the connected camera takes for `pointer`.
fn range<'a>(
    pointer: &str,
    camera: Option<&'a CameraCapabilitiesDto>,
) -> Option<&'a NumericCapsDto> {
    let camera = camera?;
    match sheet::need(pointer)? {
        sheet::Need::Gain => Some(&camera.gain),
        sheet::Need::Offset => Some(&camera.offset),
        _ => None,
    }
}

const BINNING: &[(u64, &str)] = &[
    (1, "1x1"),
    (2, "2x2"),
    (3, "3x3"),
    (4, "4x4"),
    (5, "5x5"),
    (6, "6x6"),
    (7, "7x7"),
    (8, "8x8"),
    (16, "16x16"),
];

/// The rates of `ferrosky_profile::GNSS_BAUD_RATES`.
const BAUD: &[(u32, &str)] = &[
    (2400, "2400"),
    (4800, "4800"),
    (9600, "9600"),
    (19_200, "19200"),
    (38_400, "38400"),
    (57_600, "57600"),
    (115_200, "115200"),
    (230_400, "230400"),
];

const HASHES: &[(&str, &str)] = &[
    ("sha1", "SHA-1"),
    ("sha256", "SHA-256"),
    ("sha512", "SHA-512"),
    ("sha3-256", "SHA3-256"),
    ("sha3-512", "SHA3-512"),
];

/// The blocks of a file name: the text they add, their message id and an example.
pub(super) const BLOCKS: &[(&str, &str, &str)] = &[
    ("{date12}", "profile-block-night", "2026-12-22"),
    ("{target}", "profile-block-target", "M31"),
    ("{type}", "profile-block-type", "LIGHT"),
    ("{filter}", "profile-block-filter", "L"),
    ("{exposureS}s", "profile-block-exposure", "180.00s"),
    ("{gain}", "profile-block-gain", "100"),
    ("{sensorTempC}", "profile-block-temperature", "-10.00"),
    ("{binning}", "profile-block-binning", "1x1"),
    ("{datetime}", "profile-block-time", "2026-12-22_23-40-05"),
    ("{frame:04}", "profile-block-number", "0042"),
    ("{camera}", "profile-block-camera", "ASI2600MM Pro"),
    ("/", "profile-block-folder", "/"),
];

/// `template` with example values; unknown blocks stay as they are.
fn example(template: &str, pointer: &str) -> String {
    let kind = match pointer.rsplit('/').next() {
        Some("dark") => "DARK",
        Some("flat") => "FLAT",
        Some("bias") => "BIAS",
        Some("snapshot") => "SNAPSHOT",
        _ => "LIGHT",
    };
    let mut name = template.replace("{type}", kind);
    for (block, _, value) in BLOCKS {
        name = name.replace(block, value);
    }
    name.replace("{exposureS}", "180.00")
        .replace("{frame}", "42")
        .replace("{date}", "2026-12-22")
        .replace("{time}", "23-40-05")
}

/// A list to choose from. Returns the new choice.
pub(crate) fn choose(
    ui: &mut egui::Ui,
    id: &str,
    options: &[(Value, &str)],
    current: &Value,
    label: Option<egui::Id>,
) -> Option<Value> {
    let tokens = theme::tokens(ui.ctx());
    let selected = options
        .iter()
        .find(|(value, _)| value == current)
        .map_or("", |(_, name)| *name);
    let mut chosen = None;
    let response = egui::ComboBox::from_id_salt((id, "choice"))
        .width(tokens.size.field_width[1].min(ui.available_width()))
        .selected_text(selected)
        .truncate()
        .show_ui(ui, |ui| {
            for (value, name) in options {
                if ui.selectable_label(value == current, *name).clicked() && value != current {
                    chosen = Some(value.clone());
                }
            }
        })
        .response;
    let response = match label {
        Some(label) => response.labelled_by(label),
        None => response,
    };
    focus_ring(ui, &response);
    chosen
}

/// A name with its explanation on the left and a control on the right.
pub(crate) fn labelled<R>(
    ui: &mut egui::Ui,
    name: &str,
    help: Option<&str>,
    control: impl FnOnce(&mut egui::Ui, Option<egui::Id>) -> R,
) -> R {
    let tokens = theme::tokens(ui.ctx());
    let id = ui.next_auto_id().with("name");
    let height = tokens.size.control_height;
    // A narrow page puts the control below the name.
    if ui.available_width() < 1.6 * tokens.size.field_width[1] {
        let label = ui.label(name).id;
        let result = control(ui, Some(label));
        if let Some(help) = help {
            ui.small(help);
        }
        return result;
    }
    ui.horizontal(|ui| {
        ui.set_min_height(height);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // The name is drawn after the control, so the control learns its id beforehand.
            let label = ui.ctx().data(|data| data.get_temp::<egui::Id>(id));
            let result = control(ui, label);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), height),
                Layout::top_down(Align::Min),
                |ui| {
                    if help.is_none() {
                        // A name alone stands on the line of its control.
                        let line = ui.text_style_height(&egui::TextStyle::Body);
                        ui.add_space(((height - line) / 2.0).max(0.0));
                    }
                    let label = ui.add(egui::Label::new(name).wrap()).id;
                    ui.ctx().data_mut(|data| data.insert_temp(id, label));
                    if let Some(help) = help {
                        let ink = tokens.color.ink_muted;
                        ui.add(egui::Label::new(RichText::new(help).small().color(ink)).wrap());
                    }
                },
            );
            result
        })
        .inner
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn every_profile_setting_is_on_a_page() {
        let schema = ferrosky_profile::ProfileStore::json_schema();
        let mut leaves = Vec::new();
        collect(&schema, &schema, String::new(), &mut leaves);
        let shown = sheet::tests::shown();
        // Set where they are used: the device page, "Find devices", the target list and the polar
        // alignment page.
        let elsewhere = [
            "/schemaVersion",
            "/alpacaHosts",
            "/indiServer",
            "/targetFavorites",
            // A whole project as JSON, for programs that use the API.
            "/scheduler/defaultProject",
        ];
        let missing: Vec<_> = leaves
            .iter()
            .filter(|leaf| {
                !elsewhere.contains(&leaf.as_str())
                    && !shown.contains(&leaf.as_str())
                    && !leaf.starts_with("/polarAdjuster/")
                    && !(leaf.starts_with("/devices/")
                        && (leaf.ends_with("/deviceId") || leaf.ends_with("/readOnly")))
            })
            .collect();
        assert!(missing.is_empty(), "settings without a page: {missing:?}");
        for pointer in shown {
            assert!(
                definition(&schema, pointer).is_some(),
                "{pointer} is not in the profile"
            );
        }
    }

    fn collect(root: &Value, raw: &Value, at: String, out: &mut Vec<String>) {
        let (definition, _, _) = resolve(root, raw);
        match definition["properties"].as_object() {
            Some(properties) if definition["x-ferrosky-secret"] != true && at.len() < 200 => {
                if at == "/indiServer" {
                    out.push(at);
                    return;
                }
                for (key, child) in properties {
                    collect(root, child, format!("{at}/{key}"), out);
                }
            }
            _ => out.push(at),
        }
    }

    #[test]
    fn typed_texts_become_values_of_the_setting() {
        let number = json!({"type": "number", "exclusiveMinimum": 0});
        let whole = json!({"type": ["integer", "null"], "minimum": 0});
        let entry = |definition, clears, lines| Entry {
            definition,
            clears,
            lines,
        };
        let german = Language::German;
        let one = entry(&number, false, Lines::One);
        assert_eq!(one.value("0,75", german), Ok(json!(0.75)));
        assert!(one.value("0", german).is_err());
        assert!(one.value("", german).is_err());
        assert_eq!(one.lines.text(&json!(0.75), german), "0,75");
        assert_eq!(one.lines.text(&json!(800.0), german), "800");
        let optional = entry(&whole, true, Lines::One);
        assert_eq!(optional.value("", german), Ok(Value::Null));
        assert!(optional.value("1,5", german).is_err());
        let points = json!({"type": "array"});
        let lines = entry(&points, false, Lines::Horizon);
        let value = lines.value("0 10\n90 25,5\n", german).unwrap();
        assert_eq!(value[1], json!({"azimuthDeg": 90.0, "altitudeDeg": 25.5}));
        assert_eq!(lines.lines.text(&value, german), "0 10\n90 25,5");
        assert!(lines.value("0 10 20", german).is_err());
        let closed = lines.value("# my garden\n0 13\n360 13", german).unwrap();
        assert_eq!(closed[1]["azimuthDeg"], json!(360.0));
        let error = lines.value("0 13\n361 13", german).unwrap_err();
        assert!(error.contains("Zeile 2"), "{error}");
    }

    struct Operated {
        editor: Editor,
        edits: Vec<Edit>,
        /// The row is on the page.
        shown: bool,
    }

    /// One row of the settings of a new profile, as a page draws it.
    fn drawn(pointer: &'static str, language: Language) -> Harness<'static, Operated> {
        let document = serde_json::to_value(ferrosky_profile::Settings::default()).unwrap();
        let mut editor = Editor::new(ferrosky_profile::ProfileStore::json_schema(), document);
        // Without an answer the editor of combined devices keeps saying that it searches.
        editor.known = hubs::Known::Found(vec![(
            ferrosky_proto::DeviceKindDto::SafetyMonitor,
            hubs::tests::device("sim:safety:0", "Rain sensor"),
        )]);
        let mut themed = false;
        let mut harness = Harness::builder().with_size([700.0, 700.0]).build_ui_state(
            move |ui, state: &mut Operated| {
                if !std::mem::replace(&mut themed, true) {
                    crate::theme::Theme::Dark.apply(ui.ctx());
                    ui.ctx().request_repaint();
                    return;
                }
                let context = Context {
                    connected: true,
                    local: false,
                    language,
                    camera: None,
                };
                if state.shown {
                    let edit = state.editor.row(ui, pointer, context);
                    state.edits.extend(edit);
                }
                let left = state.editor.flush(ui.ctx().cumulative_pass_nr(), language);
                state.edits.extend(left);
            },
            Operated {
                editor,
                edits: Vec::new(),
                shown: true,
            },
        );
        harness.run();
        harness
    }

    /// Why the daemon would refuse the edits.
    fn refusals(edits: &[Edit]) -> Vec<String> {
        let mut document = serde_json::to_value(ferrosky_profile::Settings::default()).unwrap();
        // The other lengths of a dome are measured against its radius.
        put(&mut document, "/dome/radiusMm", json!(100_000.0));
        for edit in edits {
            put(&mut document, &edit.pointer, edit.value.clone());
        }
        match serde_json::from_value::<ferrosky_profile::Settings>(document) {
            Err(error) => vec![error.to_string()],
            Ok(settings) => settings
                .validate()
                .into_iter()
                .filter(|v| {
                    edits
                        .iter()
                        .any(|edit| v.pointer.starts_with(&edit.pointer))
                })
                .map(|v| format!("{}: {}", v.pointer, v.message))
                .collect(),
        }
    }

    fn write(harness: &mut Harness<'static, Operated>, role: Role, text: &str) {
        harness.get_by_role(role).focus();
        harness.run();
        harness.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        harness.run();
        harness.get_by_role(role).type_text(text);
        harness.run();
    }

    /// Operates every setting of every page as a user does and asks the daemon's own rules about
    /// the result.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one branch per kind of control")]
    fn every_setting_can_be_changed_to_a_value_the_daemon_takes() {
        let schema = ferrosky_profile::ProfileStore::json_schema();
        let mut wrong = Vec::new();
        for pointer in sheet::tests::shown() {
            let language = Language::German;
            let mut harness = drawn(pointer, language);
            let (definition, _) = definition(&schema, pointer).unwrap();
            let mut check = |edits: &[Edit], what: &str| {
                if edits.is_empty() {
                    wrong.push(format!("{pointer} {what}: nothing changed"));
                }
                for refusal in refusals(edits) {
                    wrong.push(format!("{pointer} {what}: {refusal}"));
                }
            };
            if pointer == "/hubs" {
                harness.get_by_role(Role::ComboBox).click();
                harness.run();
                harness.get_by_label("Rain sensor").click();
                harness.run();
                check(&harness.state().edits, "add");
            } else if pointer == "/filters" {
                harness
                    .get_by_label(language.t("profile-filter-add"))
                    .click();
                harness.run();
                check(&harness.state().edits, "add");
            } else if harness.query_by_role(Role::CheckBox).is_some() {
                harness.get_by_role(Role::CheckBox).click();
                harness.run();
                check(&harness.state().edits, "toggle");
            } else if harness.query_by_role(Role::ComboBox).is_some() {
                let context = Context {
                    connected: true,
                    local: false,
                    language,
                    camera: None,
                };
                let nullable = super::definition(&schema, pointer).unwrap().1;
                let mut names: Vec<String> =
                    options(pointer, definition, nullable, &Value::Null, context)
                        .into_iter()
                        .map(|(_, name)| name.to_owned())
                        .collect();
                if pointer == "/autofocus/backlash" {
                    names = ["profile-backlash-overshoot", "profile-backlash-offset"]
                        .map(|id| language.t(id).to_owned())
                        .to_vec();
                }
                for name in names {
                    if name == "?" {
                        check(&[], "an option without a name");
                    }
                    let mut harness = drawn(pointer, language);
                    if harness.get_by_role(Role::ComboBox).value().as_deref() == Some(&*name) {
                        continue;
                    }
                    harness.get_by_role(Role::ComboBox).click();
                    harness.run();
                    harness
                        .get_by_role_and_label(Role::Button, &name)
                        .scroll_to_me();
                    harness.run();
                    harness.get_by_role_and_label(Role::Button, &name).click();
                    harness.run();
                    check(&harness.state().edits, &name);
                }
            } else if lines(pointer) == Lines::Horizon {
                write(
                    &mut harness,
                    Role::MultilineTextInput,
                    "0 13\n90,5 20\n360 13",
                );
                // Leaving the page must not lose what was typed.
                harness.state_mut().shown = false;
                harness.run();
                check(&harness.state().edits, "text");
            } else if definition["x-ferrosky-secret"] == true {
                write(&mut harness, Role::PasswordInput, "abc-123");
                harness.key_press(egui::Key::Tab);
                harness.run();
                check(&harness.state().edits, "key");
            } else if is_numeric(definition) {
                let limit = |name: &str| definition[name].as_f64();
                let start = definition["default"].as_f64().unwrap_or(0.0);
                let largest = limit("maximum").or(limit("exclusiveMaximum").map(|max| max - 1.0));
                let good = match largest {
                    // A value that is at its maximum already goes down.
                    Some(max) if start >= max => limit("minimum").unwrap_or(max - 1.0),
                    Some(max) => max,
                    None => start + 1.0,
                };
                write(
                    &mut harness,
                    Role::TextInput,
                    &number_text(&json!(good), language),
                );
                harness.key_press(egui::Key::Tab);
                harness.run();
                check(&harness.state().edits, "largest value");
                for (name, by) in [("minimum", -1.0), ("maximum", 1.0)] {
                    let Some(edge) = limit(name) else { continue };
                    let mut harness = drawn(pointer, language);
                    write(
                        &mut harness,
                        Role::TextInput,
                        &number_text(&json!(edge + by), language),
                    );
                    harness.key_press(egui::Key::Tab);
                    harness.run();
                    let state = harness.state();
                    if !state.edits.is_empty() || !state.editor.errors.contains_key(pointer) {
                        wrong.push(format!("{pointer}: {} is not refused", edge + by));
                    }
                }
            } else {
                let text = if pointer.starts_with("/imaging/nameTemplates/") {
                    "{date}/{target}_{frame:04}"
                } else {
                    "abc"
                };
                write(&mut harness, Role::TextInput, text);
                harness.key_press(egui::Key::Tab);
                harness.run();
                check(&harness.state().edits, "text");
            }
        }
        assert!(wrong.is_empty(), "{}\n{}", wrong.len(), wrong.join("\n"));
    }

    #[test]
    fn leaving_the_page_keeps_a_filter_name_and_backlash_steps() {
        let mut harness = drawn("/filters", Language::English);
        let filters = json!([{"id": "0190b5a0-0000-7000-8000-000000000001", "name": "L",
            "slot": 0, "focusOffsetSteps": 0}]);
        harness.state_mut().editor.document["filters"] = filters;
        harness.run();
        let name = harness.get_all_by_role(Role::TextInput).next().unwrap();
        name.focus();
        harness.run();
        let name = harness.get_all_by_role(Role::TextInput).next().unwrap();
        name.type_text("um");
        harness.run();
        harness.state_mut().shown = false;
        harness.run();
        let edits = &harness.state().edits;
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].pointer, "/filters");
        assert!(edits[0].value[0]["name"].as_str().unwrap().contains("um"));

        let mut harness = drawn("/autofocus/backlash", Language::English);
        harness.state_mut().editor.document["autofocus"]["backlash"] =
            json!({"mode": "overshoot", "steps": 100, "approach": "inward"});
        harness.run();
        write(&mut harness, Role::TextInput, "250");
        harness.state_mut().shown = false;
        harness.run();
        let edits = &harness.state().edits;
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].value["steps"], 250);
        assert_eq!(edits[0].value["mode"], "overshoot");
    }

    #[test]
    fn a_refused_horizon_stays_as_it_was_typed() {
        let mut harness = drawn("/site/horizon", Language::English);
        let points = json!([{"azimuthDeg": 0.0, "altitudeDeg": 13.0}]);
        harness.state_mut().editor.refuse(
            "/site/horizon",
            &points,
            "no".to_owned(),
            Language::English,
        );
        harness.run();
        let text = harness.get_by_role(Role::MultilineTextInput).value();
        assert_eq!(text.as_deref(), Some("0 13"));
        harness.get_by_label("no");
    }

    #[test]
    fn the_example_uses_every_block() {
        assert_eq!(
            example(
                "{date12}/{type}/{target}_{exposureS}s_{frame:04}",
                "/x/light"
            ),
            "2026-12-22/LIGHT/M31_180.00s_0042"
        );
        let all: String = BLOCKS.iter().map(|(block, _, _)| *block).collect();
        assert!(!example(&all, "/x/light").contains('{'));
    }
}
