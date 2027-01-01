// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The rail: the night phases in the order they happen, with a mark on what runs, the plugins with a
//! page of their own, and Settings in the footer.

use super::{Action, Area, Nav, Phases, status_word};
use crate::plugins::PluginKey;
use crate::theme::components::{Glyph, Status, focus_ring, paint_glyph};
use crate::theme::{self, Tokens};
use crate::ui_preferences::Language;
use eframe::egui::{
    self, Align, CornerRadius, Layout, Pos2, Rect, Role, Sense, Stroke, StrokeKind, TextStyle,
    TextWrapMode, Vec2, WidgetInfo, WidgetText, vec2,
};

/// Stable id of the rail row for `area` (tests and focus moves use it).
pub(crate) fn row_id(area: Area) -> egui::Id {
    egui::Id::unique(("ferrosky.rail", area))
}

/// Draw the rail. `collapsed` shows icons and state marks only, with the names in tooltips and the
/// accessible names.
pub(crate) fn show(
    ui: &mut egui::Ui,
    nav: Nav,
    phases: Phases,
    plugins: &[(PluginKey, String)],
    language: Language,
    collapsed: bool,
) -> Option<Action> {
    let t = theme::tokens(ui.ctx());
    let modifier = super::modifier(ui.ctx(), language);
    move_focus(ui, plugins);
    let mut action = None;
    // On a short window the rows touch, so they keep the full hit size.
    let short = short_window(ui.ctx(), &t);
    ui.spacing_mut().item_spacing.y = if short { 0.0 } else { t.space.inline / 2.0 };
    let gap = ui.spacing().item_spacing.y;
    let rows = (Area::rail().count() + plugins.len()) as f32 + 1.0;
    let line = if short { t.shape.line } else { t.space.inline };
    let lines = if plugins.is_empty() { 1.0 } else { 2.0 };
    let height = ((ui.available_height() - lines * (line + gap) - (rows + 1.0) * gap) / rows)
        .clamp(t.size.hit_min, t.size.rail_row);
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        if row(
            ui,
            &t,
            Area::Settings,
            Area::Settings.label(language),
            None,
            nav.area == Area::Settings,
            language,
            collapsed,
            (modifier, height),
        ) {
            action = Some(Action::Open(Area::Settings));
        }
        ui.add(egui::Separator::default().spacing(line));
        ui.with_layout(Layout::top_down(Align::Min), |ui| {
            // The theme draws the bar at rest, so an overflowing rail is visibly scrollable.
            egui::ScrollArea::vertical()
                .id_salt("night-phases")
                .show(ui, |ui| {
                    for area in Area::rail() {
                        if row(
                            ui,
                            &t,
                            area,
                            area.label(language),
                            area.phase()
                                .map(|i| phases[i])
                                .filter(|status| marked(*status)),
                            nav.area == area,
                            language,
                            collapsed,
                            (modifier, height),
                        ) {
                            action = Some(Action::Open(area));
                        }
                    }
                    if !plugins.is_empty() {
                        ui.add(egui::Separator::default().spacing(line));
                    }
                    for (key, name) in plugins {
                        let area = Area::Plugin(*key);
                        if row(
                            ui,
                            &t,
                            area,
                            name,
                            None,
                            nav.area == area,
                            language,
                            collapsed,
                            (modifier, height),
                        ) {
                            action = Some(Action::Open(area));
                        }
                    }
                });
        });
    });
    action
}

/// Only what runs or broke gets a mark; everything else would be noise.
fn marked(status: Status) -> bool {
    matches!(status, Status::Running | Status::Failed)
}

/// The window is shorter than the short class threshold.
pub(crate) fn short_window(ctx: &egui::Context, t: &Tokens) -> bool {
    ctx.content_rect().height() < t.size.short_below
}

fn move_focus(ui: &egui::Ui, plugins: &[(PluginKey, String)]) {
    if !ui.memory(|memory| memory.is_above_modal_layer(ui.layer_id())) {
        return;
    }
    let mut order = Area::rail()
        .chain(plugins.iter().map(|(key, _)| Area::Plugin(*key)))
        .chain([Area::Settings]);
    let Some(index) = order
        .clone()
        .position(|area| ui.memory(|memory| memory.has_focus(row_id(area))))
    else {
        return;
    };
    let next = ui.input_mut(|input| {
        if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
            Some(index + 1)
        } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
            index.checked_sub(1)
        } else {
            None
        }
    });
    if let Some(area) = next.and_then(|index| order.nth(index)) {
        ui.memory_mut(|memory| {
            memory.request_focus(row_id(area));
            // egui would take the same key for a second step.
            memory.move_focus(egui::FocusDirection::None);
        });
    }
}

/// One rail row; returns whether it was activated (click, Enter or Space).
#[allow(clippy::too_many_arguments)]
fn row(
    ui: &mut egui::Ui,
    t: &Tokens,
    area: Area,
    label: &str,
    status: Option<Status>,
    selected: bool,
    language: Language,
    collapsed: bool,
    (modifier, height): (&str, f32),
) -> bool {
    let c = &t.color;
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
    let response = ui.interact(rect, row_id(area), Sense::click());
    if response.gained_focus() {
        response.scroll_to_me(Some(Align::Center));
    }
    // Shortcuts and phase links can change selection without moving keyboard focus.
    // Reveal it once per selection or resize, then leave manual scrolling alone.
    if area != Area::Settings {
        let key = response.id.with("rail-viewport");
        let view = (selected, ui.clip_rect().height(), height);
        let changed = ui.data_mut(|data| {
            let previous = data.get_temp::<(bool, f32, f32)>(key);
            data.insert_temp(key, view);
            previous != Some(view)
        });
        if selected && changed && !ui.clip_rect().contains_rect(rect) {
            response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
        }
    }
    let name = match status {
        Some(status) => format!("{label}, {}", status_word(status, language)),
        None => label.to_owned(),
    };
    let plugin = matches!(area, Area::Plugin(_));
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, selected, &name));
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        paint_row_background(painter, t, rect, selected, response.hovered());
        let ink = if selected { c.accent } else { c.ink };
        let gap = t.space.inline;
        let mark_size = t.text.label;
        let icon = if collapsed {
            t.size
                .control_icon
                .min((rect.width() - mark_size - gap * 1.5).max(t.text.label))
        } else {
            t.size.control_icon
        }
        .min(height - gap);
        let x = if collapsed && status.is_none() {
            rect.center().x
        } else if collapsed {
            rect.left() + gap / 2.0 + icon / 2.0
        } else {
            rect.left() + gap + icon / 2.0
        };
        let centre = Pos2::new(x, rect.center().y);
        tool_icon(
            painter,
            area,
            centre,
            icon,
            Stroke::new(t.shape.emphasis, ink),
        );
        if let Some(status) = status {
            let inset = if collapsed { gap / 2.0 } else { gap };
            let at = Pos2::new(rect.right() - inset - mark_size / 2.0, rect.center().y);
            let mark = Rect::from_center_size(at, Vec2::splat(mark_size));
            paint_glyph(painter, mark, status.glyph(), status.color(c));
        }
        if !collapsed {
            let left = x + icon / 2.0 + gap;
            let galley = WidgetText::from(label).into_galley(
                ui,
                Some(if plugin {
                    TextWrapMode::Truncate
                } else {
                    TextWrapMode::Wrap
                }),
                (rect.right() - left - mark_size - gap * 2.0).max(0.0),
                TextStyle::Body,
            );
            painter.galley(
                Pos2::new(left, rect.center().y - galley.size().y / 2.0),
                galley,
                ink,
            );
        }
    }
    let response = if plugin {
        // No shortcut, and the row may cut a long name.
        response.on_hover_text(name)
    } else if collapsed {
        response.on_hover_text(format!("{name} ({})", area.shortcut(modifier)))
    } else {
        response.on_hover_text(area.shortcut(modifier))
    };
    focus_ring(ui, &response);
    response.clicked()
}

fn paint_row_background(
    painter: &egui::Painter,
    t: &Tokens,
    rect: Rect,
    selected: bool,
    hovered: bool,
) {
    let c = &t.color;
    let radius = CornerRadius::same(t.shape.radius_control);
    if selected {
        painter.rect_filled(
            rect,
            radius,
            if t.is_night() { c.selection } else { c.raised },
        );
        if t.is_night() {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(t.shape.emphasis, c.ink),
                StrokeKind::Inside,
            );
        } else {
            let bar = Rect::from_min_size(rect.min, vec2(t.shape.emphasis * 1.5, rect.height()));
            painter.rect_filled(bar, 0.0, c.accent);
        }
    } else if hovered {
        painter.rect_filled(rect, radius, c.hover);
    }
}

fn tool_icon(painter: &egui::Painter, area: Area, centre: Pos2, mark_size: f32, stroke: Stroke) {
    let glyph = match area {
        Area::Rig => Glyph::Mount,
        Area::Focus => Glyph::Focuser,
        Area::Guiding => Glyph::GuideCamera,
        Area::Capture => Glyph::Camera,
        Area::Calibration => Glyph::FlatPanel,
        Area::Targets => Glyph::Guider,
        Area::Tonight
        | Area::Polar
        | Area::Atlas
        | Area::Sequence
        | Area::Plugin(_)
        | Area::Settings => {
            let r = mark_size / 2.0 - stroke.width;
            let point = |x, y| centre + vec2(x, y) * r;
            match area {
                Area::Tonight => {
                    painter.circle_stroke(centre, r, stroke);
                    painter.line_segment([centre, point(0., -0.7)], stroke);
                    painter.line_segment([centre, point(0.6, 0.3)], stroke);
                }
                // The pole and the axis that misses it.
                Area::Polar => {
                    painter.circle_stroke(centre, r, stroke);
                    painter.line_segment([point(-0.45, 0.), point(0.45, 0.)], stroke);
                    painter.line_segment([point(0., -0.45), point(0., 0.45)], stroke);
                    painter.circle_filled(point(0.45, -0.45), stroke.width, stroke.color);
                }
                Area::Sequence => {
                    for y in [-0.8, 0., 0.8] {
                        painter.circle_filled(point(-0.9, y), stroke.width, stroke.color);
                        painter.line_segment([point(-0.4, y), point(1., y)], stroke);
                    }
                }
                // A plug, as in the web interface.
                Area::Plugin(_) => {
                    for x in [-0.35, 0.35] {
                        painter.line_segment([point(x, -1.), point(x, -0.4)], stroke);
                    }
                    let body = [
                        (-0.7, -0.4),
                        (0.7, -0.4),
                        (0.6, 0.2),
                        (0., 0.55),
                        (-0.6, 0.2),
                    ];
                    let body = body.map(|(x, y)| point(x, y)).to_vec();
                    painter.add(egui::Shape::closed_line(body, stroke));
                    painter.line_segment([point(0., 0.55), point(0., 1.)], stroke);
                }
                Area::Atlas => {
                    for axis in [Vec2::X, Vec2::Y] {
                        for sign in [-1., 1.] {
                            let tip = centre + axis * r * sign;
                            for side in [-1., 1.] {
                                painter.line_segment(
                                    [tip, centre + (axis * sign + axis.rot90() * side) * r * 0.3],
                                    stroke,
                                );
                            }
                        }
                    }
                }
                _ => {
                    painter.circle_stroke(centre, r * 0.7, stroke);
                    painter.circle_filled(centre, stroke.width, stroke.color);
                    for i in 0_u8..8 {
                        let dir = Vec2::angled(f32::from(i) * std::f32::consts::FRAC_PI_4);
                        painter.line_segment([centre + dir * r * 0.7, centre + dir * r], stroke);
                    }
                }
            }
            return;
        }
    };
    paint_glyph(
        painter,
        Rect::from_center_size(centre, Vec2::splat(mark_size)),
        glyph,
        stroke.color,
    );
}
