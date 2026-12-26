// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The sequence tree: rows with selection, collapse, drag and drop, a context menu and the
//! run-state overlay. The view only reports [`Action`]s; the panel turns them into edits.

use std::collections::HashMap;
use std::fmt::Write as _;

use eframe::egui::{self, RichText};
use ferrosky_proto::Uuid;
use ferrosky_sequencer::runtime::{NodeState, NodeStatus};

use super::model::{DropZone, Role, Row};
use super::palette::NewItem;
use crate::theme::components::{self, Severity};
use crate::theme::{Palette, Theme};
use crate::ui_preferences::Language;

fn node_glyph(row: &Row) -> components::Glyph {
    use components::Glyph;
    match row.kind.split('.').next() {
        Some("camera" | "imaging") => Glyph::Camera,
        Some("mount") => Glyph::Mount,
        Some("autofocus" | "focuser") => Glyph::Focuser,
        Some("guider" | "plateSolve") => Glyph::Guider,
        Some("filterWheel") => Glyph::FilterWheel,
        Some("rotator" | "trigger") => Glyph::Rotator,
        Some("condition") => Glyph::Switch,
        _ => Glyph::Idle,
    }
}

/// Drag payload of an existing node.
#[derive(Clone, Copy, Debug)]
pub(super) struct MoveNode(pub(super) Uuid);

/// Something the user did in the tree.
#[derive(Clone, Debug)]
pub(super) enum Action {
    Select(Uuid),
    ToggleCollapse(Uuid),
    /// A node or a palette item was dropped on a row.
    Drop {
        target: Uuid,
        zone: DropZone,
        payload: Payload,
    },
    /// A context-menu command on a node.
    Command(Uuid, Command),
}

/// What was dropped.
#[derive(Clone, Debug)]
pub(super) enum Payload {
    Node(Uuid),
    Kind(String),
}

/// Context-menu and keyboard commands on the selected node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Command {
    MoveUp,
    MoveDown,
    MoveInto,
    MoveOut,
    Duplicate,
    Delete,
    ToggleEnabled,
    Skip,
}

impl Command {
    pub(super) fn label(self, language: Language) -> &'static str {
        match self {
            Self::MoveUp => language.t("sequence-move-up"),
            Self::MoveDown => language.t("sequence-move-down"),
            Self::MoveInto => language.t("sequence-into-block-above"),
            Self::MoveOut => language.t("sequence-out-block"),
            Self::Duplicate => language.t("sequence-duplicate"),
            Self::Delete => language.t("sequence-delete"),
            Self::ToggleEnabled => language.t("sequence-enable-disable"),
            Self::Skip => language.t("sequence-skip-now"),
        }
    }

    pub(super) fn shortcut(self, language: Language) -> &'static str {
        match self {
            Self::MoveUp => language.t("sequence-shortcut-move-up"),
            Self::MoveDown => language.t("sequence-shortcut-move-down"),
            Self::MoveInto => language.t("sequence-shortcut-move-into"),
            Self::MoveOut => language.t("sequence-shortcut-move-out"),
            Self::Duplicate => language.t("sequence-shortcut-duplicate"),
            Self::Delete => language.t("sequence-shortcut-delete"),
            Self::ToggleEnabled => language.t("sequence-shortcut-toggle"),
            Self::Skip => "",
        }
    }
}

/// What the tree needs from the panel to render.
pub(super) struct Context<'a> {
    pub(super) rows: &'a [Row],
    pub(super) selection: Option<Uuid>,
    pub(super) statuses: &'a HashMap<Uuid, NodeState>,
    /// Catalogue findings by node.
    pub(super) lint: &'a HashMap<Uuid, Vec<ferrosky_sequencer::registry::LintIssue>>,
    /// Commands available for a row; `None` when the row cannot be edited, with the reason.
    pub(super) commands: &'a dyn Fn(Uuid) -> Result<Vec<Command>, String>,
    /// Whether nodes may be dragged and dropped at all right now.
    pub(super) can_drop: bool,
    pub(super) theme: Theme,
    pub(super) language: Language,
    /// Scroll so that this row index is visible.
    pub(super) scroll_to: Option<usize>,
}

/// Render the rows and return the actions of this frame.
pub(super) fn show(ui: &mut egui::Ui, context: &Context<'_>) -> Vec<Action> {
    let mut actions = Vec::new();
    let palette = context.theme.palette();
    let row_height = crate::theme::tokens(ui.ctx()).size.tree_row;
    let previous_spacing = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.;
    let mut area = egui::ScrollArea::vertical()
        .id_salt("sequence-tree")
        .auto_shrink([false, false]);
    if let Some(index) = context.scroll_to {
        let viewport = ui.available_height().max(row_height);
        let spacing = ui.spacing().item_spacing.y;
        // Precision loss is irrelevant for any realistic row count.
        #[allow(clippy::cast_precision_loss)]
        let top = index as f32 * (row_height + spacing);
        let current = ui
            .ctx()
            .data(|data| data.get_temp::<f32>(egui::Id::unique("sequence-tree-offset")))
            .unwrap_or(0.0);
        let offset = if top < current {
            top
        } else if top + row_height > current + viewport {
            top + row_height - viewport
        } else {
            current
        };
        area = area.vertical_scroll_offset(offset.max(0.0));
    }
    let output = area.show_rows(ui, row_height, context.rows.len(), |ui, range| {
        for row in &context.rows[range] {
            row_ui(ui, context, row, palette, &mut actions);
        }
    });
    ui.spacing_mut().item_spacing.y = previous_spacing;
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("sequence-tree-offset"),
            output.state.clamped_offset().y,
        );
    });
    actions
}

#[allow(
    clippy::too_many_lines,
    reason = "one row layout: background, content, drag, menu"
)]
fn row_ui(
    ui: &mut egui::Ui,
    context: &Context<'_>,
    row: &Row,
    palette: Palette,
    actions: &mut Vec<Action>,
) {
    let language = context.language;
    let tokens = crate::theme::tokens(ui.ctx());
    let width = ui.available_width();
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, tokens.size.tree_row),
        egui::Sense::click_and_drag(),
    );
    let selected = context.selection == Some(row.id);
    let commands = (context.commands)(row.id);
    let movable = commands.as_ref().is_ok_and(|commands| {
        commands.contains(&Command::MoveUp) || commands.contains(&Command::Delete)
    });
    let status = context.statuses.get(&row.id);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &row.name));

    let c = &tokens.color;
    let running = status.is_some_and(|s| s.status == NodeStatus::Running);
    let fill = if selected {
        c.selection
    } else if response.hovered() {
        c.hover
    } else if row.structural {
        c.raised
    } else {
        c.surface
    };
    let ink = if selected { c.on_selection } else { c.ink };
    let muted = if selected { ink } else { c.ink_muted };
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, tokens.shape.radius_control, fill);
    if selected || running {
        let bar = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(tokens.shape.emphasis * 2., rect.height()),
        );
        painter.rect_filled(bar, tokens.shape.radius_control, c.accent);
    }
    components::focus_ring(ui, &response);
    let pad = tokens.space.inline;
    let slot = tokens.size.tree_row;
    let step = tokens.size.control_icon;
    // Keep room for the label even in deeply nested documents.
    #[allow(clippy::cast_precision_loss)]
    let indent =
        (row.depth.min(24) as f32 * step).min((width - tokens.size.field_width[1] - slot).max(0.));
    let mark = egui::Rect::from_min_size(
        rect.min + egui::vec2(pad + indent, 0.),
        egui::Vec2::splat(slot),
    );
    let center = mark.center();
    if row.depth > 0 && indent >= step {
        let joint = center - egui::vec2(step, 0.);
        let stroke = egui::Stroke::new(tokens.shape.line, if selected { muted } else { c.line });
        let mut x = joint.x - step;
        for depth in (1..row.depth.min(24)).rev() {
            if x < rect.left() + pad {
                break;
            }
            if row.guides & (1 << depth) != 0 {
                painter.vline(x, rect.y_range(), stroke);
            }
            x -= step;
        }
        let continues = row.guides & (1 << row.depth.min(30)) != 0;
        let end = if continues { rect.bottom() } else { joint.y };
        painter.vline(joint.x, rect.top()..=end, stroke);
        painter.hline(joint.x..=center.x - step / 2., joint.y, stroke);
    }
    if row.has_children && !row.collapsed {
        painter.vline(
            center.x,
            center.y + pad..=rect.bottom(),
            egui::Stroke::new(tokens.shape.line, if selected { muted } else { c.line }),
        );
    }
    let toggled = if row.has_children {
        let label = if row.collapsed {
            language.t("sequence-expand-right")
        } else {
            language.t("sequence-collapse-left")
        };
        let toggle = ui.interact(
            mark,
            ui.scope_id().with(("expand", row.id)),
            egui::Sense::click(),
        );
        toggle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        let color = if toggle.hovered() || selected {
            ink
        } else {
            c.accent
        };
        let d = tokens.space.inline / 2.;
        let points = if row.collapsed {
            [
                egui::vec2(-d / 2., -d),
                egui::vec2(d / 2., 0.),
                egui::vec2(-d / 2., d),
            ]
        } else {
            [
                egui::vec2(-d, -d / 2.),
                egui::vec2(0., d / 2.),
                egui::vec2(d, -d / 2.),
            ]
        };
        for pair in points.windows(2) {
            painter.line_segment(
                [center + pair[0], center + pair[1]],
                egui::Stroke::new(tokens.shape.emphasis, color),
            );
        }
        components::focus_ring(ui, &toggle);
        toggle.on_hover_text(label).clicked()
    } else {
        let icon = egui::Rect::from_center_size(center, egui::Vec2::splat(tokens.text.label));
        components::paint_glyph(&painter, icon, node_glyph(row), muted);
        false
    };
    // A child UI cannot expand the virtual row. Lay out runtime state first
    // so a long custom target name cannot displace the failure indicator.
    let mut inner = rect;
    inner.min.x = mark.right();
    inner.max.x = (rect.right() - pad).max(inner.min.x);
    let mut line = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(row.id)
            .max_rect(inner)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
    );
    line.shrink_clip_rect(inner);
    line.spacing_mut().item_spacing.x = pad;
    line.spacing_mut().interact_size.y = slot;
    row_state(&mut line, context, row, palette, status);
    if !row.summary.is_empty() {
        let remaining = line.available_width().max(0.);
        let limit = remaining * 0.4;
        line.allocate_ui_with_layout(
            egui::vec2(limit, slot),
            egui::Layout::right_to_left(egui::Align::Center),
            |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&row.summary).monospace().color(muted))
                        .selectable(false)
                        .truncate(),
                );
            },
        );
    }
    let text_area = line.available_rect_before_wrap();
    if text_area.is_positive() {
        let mut text = line.new_child(
            egui::UiBuilder::new()
                .max_rect(text_area)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        text.shrink_clip_rect(text_area);
        let label = |text| egui::Label::new(text).selectable(false).truncate();
        let tag = role_tag(row.role, row.structural, language);
        if let Some(tag) = tag
            && text.available_width() > tokens.size.field_width[0]
        {
            text.add(label(
                RichText::new(tag)
                    .small()
                    .strong()
                    .color(if selected { ink } else { c.accent }),
            ));
        }
        let mut name = RichText::new(&row.name).color(ink);
        if row.structural || row.has_children {
            name = name.strong();
        }
        if !row.effective {
            name = name.color(muted).strikethrough();
        }
        text.add(label(name));
        if let Some(kind) = &row.kind_name {
            text.add(label(RichText::new(kind).small().color(muted)));
        }
        if row.structural && !row.has_children {
            text.add(label(
                RichText::new(language.t("sequence-empty-drop-items-here"))
                    .small()
                    .italics()
                    .color(muted),
            ));
        }
    }
    if toggled {
        actions.push(Action::ToggleCollapse(row.id));
    } else if response.clicked() || response.secondary_clicked() {
        actions.push(Action::Select(row.id));
    }
    if response.double_clicked() && row.has_children {
        actions.push(Action::ToggleCollapse(row.id));
    }

    let mut tip = format!("{}\n{}", row.name, row.kind);
    if !row.summary.is_empty() {
        tip.push('\n');
        tip.push_str(&row.summary);
    }
    if let Some(state) = status {
        if let Some(error) = &state.error {
            tip.push('\n');
            tip.push_str(error);
        }
        if let Some(detail) = &state.detail {
            tip.push('\n');
            tip.push_str(detail);
        }
    }
    let response = response.on_hover_text(tip);

    // Drag and drop.
    if movable && context.can_drop {
        response.dnd_set_drag_payload(MoveNode(row.id));
    }
    if context.can_drop {
        drop_target(ui, &response, row, palette, actions);
    }

    // Context menu.
    response.context_menu(|ui| {
        ui.label(RichText::new(&row.name).strong());
        match &commands {
            Ok(commands) if !commands.is_empty() => {
                for command in commands {
                    let button = egui::Button::new(command.label(language))
                        .shortcut_text(command.shortcut(language));
                    if ui.add(button).clicked() {
                        actions.push(Action::Command(row.id, *command));
                        ui.close();
                    }
                }
            }
            Ok(_) => {
                ui.label(
                    RichText::new(language.t("sequence-this-area-part-every-sequence-cannot-be"))
                        .small(),
                );
            }
            Err(reason) => {
                ui.label(RichText::new(reason).small());
            }
        }
    });
}

fn drop_target(
    ui: &egui::Ui,
    response: &egui::Response,
    row: &Row,
    palette: Palette,
    actions: &mut Vec<Action>,
) {
    let node = response
        .dnd_hover_payload::<MoveNode>()
        .map(|payload| payload.0);
    let kind = response.dnd_hover_payload::<NewItem>();
    if node.is_none() && kind.is_none() {
        return;
    }
    let Some(pointer) = ui.ctx().pointer_interact_pos() else {
        return;
    };
    let rect = response.rect;
    let fraction = (pointer.y - rect.top()) / rect.height();
    let container = row.role == Role::Container || row.staged;
    let zone = if row.structural || (container && (0.3..0.7).contains(&fraction)) {
        DropZone::Into
    } else if fraction < 0.5 {
        DropZone::Before
    } else {
        DropZone::After
    };
    if zone == DropZone::Into && !container {
        return;
    }
    let shape = crate::theme::tokens(ui.ctx()).shape;
    let stroke = egui::Stroke::new(shape.emphasis, palette.accent);
    match zone {
        DropZone::Into => {
            ui.painter().rect_stroke(
                rect.shrink(shape.emphasis / 2.0),
                shape.radius_control,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        DropZone::Before => {
            ui.painter().hline(rect.x_range(), rect.top(), stroke);
        }
        DropZone::After => {
            ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
        }
    }
    let payload = if let Some(node) = response.dnd_release_payload::<MoveNode>() {
        Some(Payload::Node(node.0))
    } else {
        response
            .dnd_release_payload::<NewItem>()
            .map(|item| Payload::Kind(item.0.clone()))
    };
    if let Some(payload) = payload {
        actions.push(Action::Drop {
            target: row.id,
            zone,
            payload,
        });
    }
}

fn row_state(
    ui: &mut egui::Ui,
    context: &Context<'_>,
    row: &Row,
    palette: Palette,
    status: Option<&NodeState>,
) {
    let language = context.language;
    if let Some(state) = status {
        status_badge(ui, palette, state, language);
    }
    if !row.enabled {
        ui.add(
            egui::Label::new(
                RichText::new(language.t("sequence-off"))
                    .small()
                    .color(palette.muted),
            )
            .selectable(false),
        );
    }
    if let Some(issues) = context.lint.get(&row.id)
        && row.effective
        && !issues.is_empty()
    {
        let text = issues
            .iter()
            .map(|issue| issue.message.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        row_flag(ui, Severity::Warning, language.t("sequence-check-settings")).on_hover_text(text);
    }
    if let Some(reason) = &row.unavailable
        && row.effective
    {
        row_flag(ui, Severity::Danger, language.t("sequence-cannot-run"))
            .on_hover_text(reason.as_str());
    }
}

fn role_tag(role: Role, structural: bool, language: Language) -> Option<&'static str> {
    if structural {
        return None;
    }
    Some(match role {
        Role::Container => language.t("sequence-block"),
        Role::Instruction => return None,
        Role::Condition => language.t("sequence-while"),
        Role::Trigger => language.t("sequence-when"),
    })
}

/// Text status of a node: the label carries the meaning, colour only supports it.
pub(super) fn status_text(status: NodeStatus, language: Language) -> &'static str {
    match status {
        NodeStatus::Running => language.t("sequence-running"),
        NodeStatus::Finished => language.t("sequence-done"),
        NodeStatus::Failed => language.t("sequence-failed"),
        NodeStatus::Skipped => language.t("sequence-skipped"),
        NodeStatus::Disabled => language.t("sequence-disabled"),
    }
}

/// Small, strong, non-selectable row label with its severity glyph (the row stays clickable).
fn row_flag(ui: &mut egui::Ui, severity: Severity, text: &str) -> egui::Response {
    let tokens = crate::theme::tokens(ui.ctx());
    let color = severity.color(&tokens.color);
    components::glyph(ui, severity.glyph(), tokens.text.caption, color);
    ui.add(egui::Label::new(RichText::new(text).small().strong().color(color)).selectable(false))
}

fn status_badge(ui: &mut egui::Ui, palette: Palette, state: &NodeState, language: Language) {
    let tokens = crate::theme::tokens(ui.ctx());
    let (color, glyph) = match state.status {
        NodeStatus::Running => (palette.accent, Some(components::Glyph::Running)),
        NodeStatus::Failed => (palette.danger, Some(components::Glyph::Danger)),
        _ => (palette.muted, None),
    };
    if let Some(glyph) = glyph {
        components::glyph(ui, glyph, tokens.text.caption, color);
    }
    let mut text = status_text(state.status, language).to_owned();
    if state.attempt > 1 {
        let _ = write!(text, " ({})", state.attempt);
    }
    // The position within a row of exposures, such as `3/40`.
    if let Some(position) = state.detail.as_deref().filter(|detail| {
        state.status == NodeStatus::Running && detail.starts_with(|ch: char| ch.is_ascii_digit())
    }) {
        let _ = write!(text, " {position}");
    }
    let label = RichText::new(text).small().strong().color(color);
    let response = ui.add(egui::Label::new(label).selectable(false));
    if let Some(detail) = state.detail.as_deref().or(state.error.as_deref()) {
        response.on_hover_text(detail);
    }
}
