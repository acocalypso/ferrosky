// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The Rig filter-wheel page.

use super::finish;
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Check, Glyph, Readout, dashed_rect, focus_ring, paint_glyph},
};
use crate::ui_preferences::Language;
use eframe::egui::{self, RichText};
use ferrosky_client::Client;
use ferrosky_proto::{FilterDto, FilterSelectRequest};

/// Draft focus-offset choice and the tile that was just pressed.
#[derive(Default)]
pub(super) struct Panel {
    skip_focus_offset: bool,
    pressed: Option<i32>,
}

/// What the filter wheel page did this frame.
#[derive(Default)]
pub(super) struct Output {
    /// The next command.
    pub(super) request: Option<Request>,
}

/// Select a slot and optionally adjust the focuser by the profile's offset delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Request {
    slot: i32,
    apply_focus_offset: bool,
}

impl Request {
    /// Select the filter through the daemon.
    pub(super) async fn execute(self, client: &Client) -> Result<(), String> {
        let request = FilterSelectRequest {
            filter: None,
            slot: Some(self.slot),
            apply_focus_offset: Some(self.apply_focus_offset),
        };
        let job = client
            .filter_wheel_select(&request)
            .await
            .map_err(|e| crate::i18n::client_error_text(&e))?;
        finish(client, job).await
    }
}

impl Panel {
    /// Draw the filter in the beam, one tile per slot and the focus offset switch.
    pub(super) fn show(
        &mut self,
        ui: &mut egui::Ui,
        filters: Option<&[FilterDto]>,
        language: Language,
        enabled: bool,
        acquisition: bool,
    ) -> Output {
        let mut output = Output::default();
        let Some(filters) = filters else {
            ui.label(language.t("devices-filter-list-unavailable"));
            return output;
        };
        if filters.is_empty() {
            ui.label(language.t("devices-no-filter-slots-reported"));
            return output;
        }
        if enabled {
            self.pressed = None;
        }
        let current = filters.iter().find(|filter| filter.current);
        ui.add(Readout::new(
            language.t("devices-in-beam"),
            current.map_or(language.t("devices-unknown"), |filter| filter.name.as_str()),
        ));
        let tokens = theme::tokens(ui.ctx());
        ui.add_space(tokens.space.inline);
        let mut apply_focus_offset = !self.skip_focus_offset;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(tokens.space.inline, tokens.space.inline);
            for filter in filters {
                let loading = self.pressed == Some(filter.slot);
                if tile(ui, filter, enabled, loading, language) && !filter.current {
                    self.pressed = Some(filter.slot);
                    output.request = Some(Request {
                        slot: filter.slot,
                        apply_focus_offset,
                    });
                }
            }
        });
        if acquisition {
            ui.label(
                RichText::new(language.t("devices-filter-paused")).color(tokens.color.ink_muted),
            );
        }
        ui.add_enabled_ui(enabled, |ui| {
            let label = language.t("devices-apply-focus-offset");
            ui.add(Check::new(&mut apply_focus_offset, label));
        });
        self.skip_focus_offset = !apply_focus_offset;
        output
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "one painter for a tile: label, mark and caption"
)]
/// One filter tile: the name, the slot number and the focus offset. The filter in the beam is
/// the selected tile and does nothing when pressed. Returns whether it was pressed.
fn tile(
    ui: &mut egui::Ui,
    filter: &FilterDto,
    enabled: bool,
    loading: bool,
    language: Language,
) -> bool {
    let t = theme::tokens(ui.ctx());
    let c = &t.color;
    let width = t.size.primary_min_width;
    let height = t.size.control_height * 1.6;
    let sense = if loading || !enabled || filter.current {
        egui::Sense::focusable_noninteractive()
    } else {
        egui::Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), sense);
    let offset = format!("{:+}", filter.focus_offset_steps);
    let slot = filter.slot.saturating_add(1);
    let name = tr!(
        language,
        "devices-filter-tile",
        name = filter.name.as_str(),
        slot = slot,
        offset = offset.as_str()
    );
    let selected = filter.current;
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, enabled && !loading, selected, &name)
    });
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let radius = egui::CornerRadius::same(t.shape.radius_control);
        let active = enabled && !loading;
        let fill = if selected {
            c.selection
        } else if active && response.hovered() {
            c.hover
        } else {
            c.raised
        };
        painter.rect_filled(rect, radius, fill);
        let stroke_color = if selected {
            c.ink
        } else if !active {
            c.disabled_line
        } else if response.hovered() {
            c.ink
        } else {
            c.line
        };
        let stroke = egui::Stroke::new(
            if selected {
                t.shape.emphasis
            } else {
                t.shape.line
            },
            stroke_color,
        );
        if !active && !selected && t.is_night() {
            dashed_rect(painter, rect.shrink(stroke.width / 2.0), stroke);
        } else {
            painter.rect_stroke(rect, radius, stroke, egui::StrokeKind::Inside);
        }
        let ink = if !active && !selected {
            c.disabled_ink
        } else if selected {
            c.on_selection
        } else {
            c.ink
        };
        let muted = if !active && !selected {
            c.disabled_ink
        } else if selected {
            c.on_selection
        } else {
            c.ink_muted
        };
        let pad = t.space.inline;
        let mark = t.text.label;
        let name_width =
            (rect.width() - 2.0 * pad - if selected || loading { mark + pad } else { 0.0 })
                .max(0.0);
        let title = ui.painter().layout(
            filter.name.clone(),
            egui::FontId::proportional(t.text.label),
            ink,
            name_width,
        );
        let top = rect.top() + pad;
        painter.galley(egui::Pos2::new(rect.left() + pad, top), title, ink);
        if selected {
            paint_glyph(
                painter,
                egui::Rect::from_min_size(
                    egui::Pos2::new(rect.right() - pad - mark, top),
                    egui::Vec2::splat(mark),
                ),
                Glyph::Success,
                ink,
            );
        } else if loading {
            paint_glyph(
                painter,
                egui::Rect::from_min_size(
                    egui::Pos2::new(rect.right() - pad - mark, top),
                    egui::Vec2::splat(mark),
                ),
                Glyph::Running,
                ink,
            );
        }
        let caption = egui::FontId::monospace(t.text.caption);
        let y = rect.bottom() - pad - t.text.caption;
        let slot_text = painter.layout_no_wrap(slot.to_string(), caption.clone(), muted);
        let offset_text = painter.layout_no_wrap(offset, caption, muted);
        let rule_x = rect.left() + pad + slot_text.size().x + pad;
        painter.line_segment(
            [
                egui::Pos2::new(rule_x, y),
                egui::Pos2::new(rule_x, y + t.text.caption),
            ],
            egui::Stroke::new(
                t.shape.line,
                if selected {
                    c.on_selection
                } else {
                    c.line_subtle
                },
            ),
        );
        painter.galley(egui::Pos2::new(rect.left() + pad, y), slot_text, muted);
        painter.galley(egui::Pos2::new(rule_x + pad, y), offset_text, muted);
    }
    focus_ring(ui, &response);
    response.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_window::BuildCtxOnly;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};

    fn filters() -> Vec<FilterDto> {
        ["L", "R", "G", "B", "Ha"]
            .into_iter()
            .zip(0..)
            .map(|(name, slot)| FilterDto {
                id: name.to_owned(),
                name: name.to_owned(),
                slot,
                focus_offset_steps: 0,
                current: slot == 0,
            })
            .collect()
    }

    #[test]
    fn focus_offset_label_uses_the_row_width_at_810_by_550() {
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            let filters = filters();
            let mut panel = Panel::default();
            let mut ready = false;
            let mut harness = Harness::builder()
                .with_size([810.0, 550.0])
                .build_ctx(move |ctx| {
                    if !ready {
                        theme.apply(ctx);
                        ready = true;
                        ctx.request_repaint();
                        return;
                    }
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        let _ = panel.show(ui, Some(&filters), Language::English, true, false);
                    });
                });
            harness.run();
            let rect = harness.get_by_label("Apply focus offset").rect();
            assert!(
                rect.width() > 100.0,
                "{theme:?}: label row is {} pt wide",
                rect.width()
            );
            let minimum = theme.tokens().size.hit_min;
            assert!(rect.height() >= minimum, "{theme:?}: {rect:?}");
        }
    }

    #[test]
    fn thirty_filters_wrap_inside_the_window_and_a_tile_press_selects_its_slot() {
        let filters: Vec<FilterDto> = (0..30)
            .map(|slot| FilterDto {
                id: format!("f{slot}"),
                name: format!("Filter {slot}"),
                slot,
                focus_offset_steps: slot * 10,
                current: slot == 0,
            })
            .collect();
        let mut panel = Panel::default();
        let mut requested = None;
        let mut ready = false;
        let mut harness = Harness::builder()
            .with_size([810.0, 900.0])
            .build_ctx(|ctx| {
                if !ready {
                    Theme::Day.apply(ctx);
                    ready = true;
                    ctx.request_repaint();
                    return;
                }
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    if let Some(request) = panel
                        .show(ui, Some(&filters), Language::English, true, false)
                        .request
                    {
                        requested = Some(request);
                    }
                });
            });
        harness.run();
        let last = harness.get_by_label("Filter 29, slot 30, focus offset +290");
        assert!(last.rect().right() <= 810.0, "{:?}", last.rect());
        last.click();
        harness.run();
        drop(harness);
        assert_eq!(
            requested,
            Some(Request {
                slot: 29,
                apply_focus_offset: true
            })
        );
    }
}
