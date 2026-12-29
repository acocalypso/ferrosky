// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Settings of the selected node: common run settings, the parameter form generated from the
//! registry schema, and the target fields of a target block.

use crate::theme::components::{FieldWidth, Severity, input, status_text};
use eframe::egui::{self, RichText};
use ferrosky_proto::Uuid;
use ferrosky_sequencer::{
    ErrorBehavior, Node,
    build::{ExposurePlan, J2000, TargetSpec},
    editor::NodePatch,
    registry::ItemType,
    registry::LintIssue,
    runtime::{NodeState, NodeStatus},
};
use serde_json::{Map, Value, json};

use super::model;
use crate::i18n::tr;
use crate::settings_panel::form::Form;
use crate::theme::Theme;
use crate::ui_preferences::Language;

/// Draft of one node's settings.
pub(super) struct Inspector {
    node: Uuid,
    /// Definition the draft was built from; a different one rebuilds a clean draft.
    source: Node,
    form: Form,
    attempts: u16,
    error_behavior: ErrorBehavior,
    target: Option<TargetDraft>,
}

/// Name, coordinates and rotation of a target block, as typed.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct TargetDraft {
    pub(super) name: String,
    pub(super) ra: String,
    pub(super) dec: String,
    pub(super) rotation: String,
    // Preserve each imported angle independently while its displayed text is unchanged.
    pub(super) imported: Option<(f64, f64)>,
}

impl TargetDraft {
    pub(super) fn set_position(&mut self, ra: f64, dec: f64) {
        self.ra = model::format_ra(ra);
        self.dec = model::format_dec(dec);
        self.imported = Some((ra, dec));
    }

    /// Name and coordinates of a target block. Its rotation lives on the rotate step.
    pub(super) fn from_params(params: &Map<String, Value>) -> Self {
        let target = params.get("target");
        let coordinate = |key: &str| {
            target
                .and_then(|target| target.get(key))
                .and_then(Value::as_f64)
        };
        Self {
            name: params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            imported: coordinate("raDeg").zip(coordinate("decDeg")),
            ra: coordinate("raDeg").map_or_default(model::format_ra),
            dec: coordinate("decDeg").map_or_default(model::format_dec),
            rotation: String::new(),
        }
    }

    /// A target library entry: the builder's target shape (`coordinates`, `rotationDeg`), or a
    /// target block's parameters.
    pub(super) fn from_library(data: &Value) -> Self {
        let Some(object) = data.as_object() else {
            return Self::default();
        };
        let mut draft = Self::from_params(object);
        if let Some(coordinates) = object.get("coordinates")
            && let (Some(ra), Some(dec)) = (
                coordinates.get("raDeg").and_then(Value::as_f64),
                coordinates.get("decDeg").and_then(Value::as_f64),
            )
        {
            draft.set_position(ra, dec);
        }
        if let Some(rotation) = object.get("rotationDeg").and_then(Value::as_f64) {
            draft.rotation = format!("{rotation}");
        }
        draft
    }

    fn coordinates(&self, language: Language) -> Result<(String, f64, f64), String> {
        let name = self.name.trim();
        if name.is_empty() {
            return Err(language.t("sequence-error-target-name").to_owned());
        }
        let ra = self
            .imported
            .map(|pair| pair.0)
            .filter(|value| self.ra == model::format_ra(*value))
            .or_else(|| model::parse_ra(&self.ra))
            .filter(|value| (0.0..360.0).contains(value))
            .ok_or_else(|| language.t("sequence-error-right-ascension").to_owned())?;
        let dec = self
            .imported
            .map(|pair| pair.1)
            .filter(|value| self.dec == model::format_dec(*value))
            .or_else(|| model::parse_dec(&self.dec))
            .filter(|value| (-90.0..=90.0).contains(value))
            .ok_or_else(|| language.t("sequence-error-declination").to_owned())?;
        Ok((name.to_owned(), ra, dec))
    }

    /// Parameters of a target block (name and J2000 coordinates), or the first input error.
    pub(super) fn params(&self, language: Language) -> Result<Map<String, Value>, String> {
        let (name, ra, dec) = self.coordinates(language)?;
        let mut params = Map::new();
        params.insert("name".into(), json!(name));
        params.insert(
            "target".into(),
            json!({"raDeg": ra, "decDeg": dec, "epoch": "j2000"}),
        );
        Ok(params)
    }

    /// Sky position angle, if one was entered.
    pub(super) fn rotation(&self, language: Language) -> Result<Option<f64>, String> {
        let rotation = self.rotation.trim();
        if rotation.is_empty() {
            return Ok(None);
        }
        crate::theme::components::parse_number(rotation)
            .filter(|value: &f64| (0.0..360.0).contains(value))
            .map(Some)
            .ok_or_else(|| language.t("sequence-error-rotation").to_owned())
    }

    /// The builder's target with `plan`; also the data of a target library entry.
    pub(super) fn spec(
        &self,
        plan: ExposurePlan,
        language: Language,
    ) -> Result<TargetSpec, String> {
        let (name, ra_deg, dec_deg) = self.coordinates(language)?;
        Ok(TargetSpec {
            name,
            coordinates: Some(J2000 { ra_deg, dec_deg }),
            rotation_deg: self.rotation(language)?,
            plan,
        })
    }

    /// A new target block that centers on the target and, with a rotation, also rotates the
    /// camera, like the sequence builder's default acquisition.
    pub(super) fn block(&self, language: Language) -> Result<Node, String> {
        let mut block = Node::new(model::TARGET_KIND);
        block.params = self.params(language)?;
        let step = match self.rotation(language)? {
            Some(angle) => {
                let mut step = Node::new("plateSolve.centerAndRotate");
                step.params.insert("positionAngleDeg".into(), json!(angle));
                step
            }
            None => Node::new("plateSolve.center"),
        };
        block.items.push(step);
        Ok(block)
    }

    /// Show the fields with inline errors; the rotation only when `rotation` is set.
    pub(super) fn show(&mut self, ui: &mut egui::Ui, rotation: bool, language: Language) {
        egui::Grid::new("target-fields")
            .num_columns(2)
            .spacing([
                crate::theme::space(ui).inline,
                crate::theme::space(ui).inline,
            ])
            .show(ui, |ui| {
                let label = ui.label(language.t("sequence-name"));
                ui.add(
                    input(ui, &mut self.name, FieldWidth::Default, "").char_limit(super::MAX_NAME),
                )
                .labelled_by(label.id);
                ui.end_row();
                let label = ui.label(language.t("sequence-right-ascension"));
                ui.add(input(
                    ui,
                    &mut self.ra,
                    FieldWidth::Default,
                    language.t("targets-e-g-05-35-17-3-hours"),
                ))
                .labelled_by(label.id);
                ui.end_row();
                let label = ui.label(language.t("sequence-declination"));
                ui.add(input(
                    ui,
                    &mut self.dec,
                    FieldWidth::Default,
                    language.t("targets-e-g-05-23-28-degrees"),
                ))
                .labelled_by(label.id);
                ui.end_row();
                if rotation {
                    let label = ui
                        .label(language.t("sequence-rotation-2"))
                        .on_hover_text(language.t("sequence-sky-position-angle-frame-east-north"));
                    ui.add(input(
                        ui,
                        &mut self.rotation,
                        FieldWidth::Default,
                        language.t("sequence-optional"),
                    ))
                    .labelled_by(label.id);
                    ui.end_row();
                }
            });
        let t = crate::theme::tokens(ui.ctx());
        ui.label(
            RichText::new(language.t("targets-coordinate-format-help"))
                .small()
                .color(t.color.ink_muted),
        );
        let typed = !self.ra.trim().is_empty() || !self.dec.trim().is_empty();
        let error = self
            .params(language)
            .err()
            .or_else(|| self.rotation(language).err().filter(|_| rotation));
        if typed && let Some(error) = error {
            status_text(ui, Severity::Danger, RichText::new(error).small());
        }
    }
}

/// Result of one inspector frame.
pub(super) enum Outcome {
    None,
    /// Apply this patch to the node.
    Patch(NodePatch),
    /// Save the target fields to the target library.
    SaveTarget(TargetSpec),
    /// Pick another object for this target block.
    ChooseTarget,
}

impl Inspector {
    pub(super) fn new(node: &Node, item: Option<&ItemType>) -> Self {
        let target_block = node.kind == model::TARGET_KIND;
        let mut schema = item.map_or_else(
            || json!({"type": "object"}),
            |item| item.params_schema.clone(),
        );
        if target_block && let Some(properties) = schema["properties"].as_object_mut() {
            // Name, coordinates and rotation have their own fields.
            properties.remove("name");
            properties.remove("target");
        }
        Self {
            node: node.id,
            source: without_children(node),
            form: Form::for_params(&schema, &Value::Object(node.params.clone())),
            attempts: node.attempts,
            error_behavior: node.error_behavior,
            target: target_block.then(|| TargetDraft::from_params(&node.params)),
        }
    }

    pub(super) fn node(&self) -> Uuid {
        self.node
    }

    /// Whether the draft was built from this definition of the node.
    pub(super) fn matches(&self, node: &Node) -> bool {
        self.node == node.id && self.source == without_children(node)
    }

    pub(super) fn dirty(&self) -> bool {
        self.form.dirty()
            || self.attempts != self.source.attempts
            || self.error_behavior != self.source.error_behavior
            || self
                .target
                .as_ref()
                .is_some_and(|draft| *draft != TargetDraft::from_params(&self.source.params))
    }

    /// The patch of all edited settings, or the first input error.
    pub(super) fn patch(&self, language: Language) -> Result<NodePatch, String> {
        let mut params = match self.form.changes(language)? {
            Value::Object(changes) => changes,
            _ => Map::new(),
        };
        if let Some(draft) = &self.target
            && *draft != TargetDraft::from_params(&self.source.params)
        {
            params.extend(draft.params(language)?);
        }
        Ok(NodePatch {
            enabled: None,
            attempts: (self.attempts != self.source.attempts).then_some(self.attempts),
            error_behavior: (self.error_behavior != self.source.error_behavior)
                .then_some(self.error_behavior),
            params: (!params.is_empty()).then_some(params),
        })
    }

    /// Render the settings. `editable` carries the reason when edits are not possible now.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_lines, reason = "one inspector layout, top to bottom")]
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        theme: Theme,
        item: Option<&ItemType>,
        state: Option<&NodeState>,
        editable: &Result<(), String>,
        daemon_error: Option<&str>,
        issues: &[LintIssue],
        language: Language,
    ) -> Outcome {
        let palette = theme.palette();
        let mut outcome = Outcome::None;
        let display = item.map_or_else(
            || self.source.kind.clone(),
            |item| super::labels::item(item, language).to_owned(),
        );
        let name = self
            .source
            .params
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .map_or(display, str::to_owned);
        ui.label(RichText::new(name).strong())
            .on_hover_text(&self.source.kind);
        if let Some(state) = state {
            let status = super::tree_view::status_text(state.status, language);
            let line = if state.attempt > 0 {
                tr!(
                    language,
                    "sequence-status-attempt",
                    status = status,
                    attempt = state.attempt
                )
            } else {
                status.to_owned()
            };
            if state.status == NodeStatus::Failed {
                status_text(ui, Severity::Danger, RichText::new(line).strong());
            } else {
                ui.label(RichText::new(line).strong().color(palette.accent));
            }
            for text in [state.detail.as_deref(), state.error.as_deref()]
                .into_iter()
                .flatten()
            {
                ui.label(RichText::new(text).small());
            }
        }
        if let Some(ferrosky_sequencer::registry::Availability::Unavailable { reason }) =
            item.map(|item| &item.availability)
        {
            status_text(ui, Severity::Danger, RichText::new(reason).small());
        }
        if model::structural(&self.source.kind) {
            ui.add_space(crate::theme::space(ui).inline);
            ui.label(RichText::new(area_help(&self.source.kind, language)).color(palette.muted));
            return outcome;
        }
        if let Err(reason) = &editable {
            ui.add_space(crate::theme::space(ui).inline / 2.0);
            ui.label(RichText::new(reason).small().color(palette.muted));
        }
        ui.separator();
        ui.add_enabled_ui(editable.is_ok(), |ui| {
            egui::ScrollArea::vertical()
                .id_salt(("sequence-inspector", self.node))
                .auto_shrink([false, true])
                .max_height(ui.available_height() - 64.0)
                .show(ui, |ui| {
                    // Server messages can wrap to many lines. Keep them inside
                    // the scrolling region so Apply and Discard stay reachable.
                    for issue in issues {
                        let text = match &issue.param {
                            // The form says so next to the field.
                            Some(_) if missing(issue) => continue,
                            Some(param) => format!("{param}: {}", issue.message),
                            None => issue.message.clone(),
                        };
                        status_text(ui, Severity::Danger, RichText::new(text).small());
                    }
                    if let Some(error) = daemon_error {
                        status_text(ui, Severity::Danger, RichText::new(error).small());
                    }
                    if let Some(target) = &mut self.target {
                        ui.label(RichText::new(language.t("sequence-target")).strong());
                        target.show(ui, false, language);
                        ui.label(
                            RichText::new(
                                language.t("sequence-rotation-setting-center-rotate-step"),
                            )
                            .small()
                            .color(palette.muted),
                        );
                        let save = ui
                            .horizontal_wrapped(|ui| {
                                if ui
                                    .add_enabled(
                                        editable.is_ok(),
                                        egui::Button::new(language.t("sequence-choose-target")),
                                    )
                                    .clicked()
                                {
                                    outcome = Outcome::ChooseTarget;
                                }
                                ui.add_enabled(
                                    target.params(language).is_ok(),
                                    egui::Button::new(language.t("sequence-save-target-library")),
                                )
                                .clicked()
                            })
                            .inner;
                        if save && let Ok(spec) = target.spec(ExposurePlan::default(), language) {
                            outcome = Outcome::SaveTarget(spec);
                        }
                        ui.separator();
                    }
                    if self.form.is_empty() && self.target.is_none() {
                        ui.label(
                            RichText::new(language.t("sequence-this-item-has-no-settings"))
                                .color(palette.muted),
                        );
                    } else {
                        let errors: Vec<(String, String)> = issues
                            .iter()
                            .filter_map(|issue| {
                                let param = issue.param.as_ref()?;
                                let text = if missing(issue) {
                                    language.t("sequence-setting-missing").to_owned()
                                } else {
                                    issue.message.clone()
                                };
                                Some((format!("/{param}"), text))
                            })
                            .collect();
                        self.form.show(ui, palette, &errors, language);
                    }
                    ui.add_space(crate::theme::space(ui).inline);
                    egui::CollapsingHeader::new(language.t("sequence-when-it-fails"))
                        .id_salt("sequence-failure")
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(language.t("sequence-attempts"));
                                ui.add(
                                    crate::theme::components::number_drag(&mut self.attempts)
                                        .range(1..=100),
                                );
                            });
                            egui::ComboBox::from_label(language.t("sequence-then"))
                                .selected_text(behavior_label(self.error_behavior, language))
                                .show_ui(ui, |ui| {
                                    for behavior in [
                                        ErrorBehavior::Abort,
                                        ErrorBehavior::Continue,
                                        ErrorBehavior::SkipContainer,
                                        ErrorBehavior::SkipToEnd,
                                    ] {
                                        ui.selectable_value(
                                            &mut self.error_behavior,
                                            behavior,
                                            behavior_label(behavior, language),
                                        );
                                    }
                                });
                        });
                });
        });
        let patch = self.patch(language);
        let patch_error = patch.as_ref().err().cloned();
        let dirty = self.dirty();
        ui.horizontal(|ui| {
            let apply = ui.add_enabled(
                editable.is_ok() && self.dirty() && patch.is_ok(),
                crate::theme::components::Button::primary(language.t("sequence-apply")),
            );
            let apply = match &patch {
                Err(error) if self.dirty() => apply.on_disabled_hover_text(error),
                _ => apply,
            };
            if apply.clicked()
                && let Ok(patch) = patch
            {
                outcome = Outcome::Patch(patch);
            }
            if ui
                .add_enabled(
                    self.dirty(),
                    egui::Button::new(language.t("sequence-discard")),
                )
                .clicked()
            {
                self.form.discard();
                self.attempts = self.source.attempts;
                self.error_behavior = self.source.error_behavior;
                if self.target.is_some() {
                    self.target = Some(TargetDraft::from_params(&self.source.params));
                }
            }
        });
        // Why Apply is off, in words under the buttons and not only on hover.
        if let (Some(error), true) = (&patch_error, dirty) {
            status_text(ui, Severity::Danger, error);
        }
        outcome
    }
}

fn without_children(node: &Node) -> Node {
    Node {
        items: Vec::new(),
        conditions: Vec::new(),
        triggers: Vec::new(),
        ..node.clone()
    }
}

/// The daemon says that a required setting is empty.
fn missing(issue: &LintIssue) -> bool {
    issue.message.starts_with("missing parameter")
}

fn behavior_label(behavior: ErrorBehavior, language: Language) -> &'static str {
    match behavior {
        ErrorBehavior::Abort => language.t("sequence-stop-sequence-2"),
        ErrorBehavior::Continue => language.t("sequence-continue-with-next-item"),
        ErrorBehavior::SkipContainer => language.t("sequence-skip-rest-this-block"),
        ErrorBehavior::SkipToEnd => language.t("sequence-go-sequence-end"),
    }
}

fn area_help(kind: &str, language: Language) -> &'static str {
    match kind {
        "container.startArea" => language.t("sequence-runs-once-before-targets-cool-camera"),
        "container.targetArea" => language.t("sequence-holds-targets-their-exposures-use-add"),
        "container.endArea" => language.t("sequence-runs-at-end-also-after-failure-park-warm"),
        _ => language.t("sequence-sequence-itself"),
    }
}
