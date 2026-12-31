// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Workstation colour, type and spacing (see `bins/ferrosky-gui/DESIGN.md`).
//!
//! The values live in [`tokens`]; [`Theme::apply`] derives egui `Style` and `Visuals` from the
//! resolved [`Tokens`] and stores them in the context, where the shared [`components`] read them.
//! Night is a monochrome red instrument: every colour it resolves has `g == 0 && b == 0`.

// The shared components land before their call sites: slices 2 to 6 of the redesign plan move
// the screens onto them, so parts are still unused outside the tests.
#[allow(dead_code)]
pub(crate) mod components;
pub(crate) mod fonts;
#[cfg(test)]
mod literal_guard;
#[cfg(test)]
mod tests;
pub(crate) mod tokens;

pub(crate) use tokens::{Density, Tokens};

use eframe::egui::{self, Color32};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU32, Ordering};

/// Semantic spacing of the theme applied last, for layout code that has a `Ui`.
pub(crate) fn space(ui: &egui::Ui) -> tokens::Spacing {
    tokens(ui.ctx()).space
}

/// Minimum edge of a control used during an exposure or guiding run (gloved hands, at night).
pub(super) const CRITICAL_TARGET: f32 = 44.0;

/// Lowest night brightness factor the Settings slider allows.
pub(super) const NIGHT_BRIGHTNESS_MIN: f32 = tokens::CEILING_MIN;

/// Night brightness factor as `f32` bits; 1.0 by default. Only [`Theme::palette`] and the image
/// viewer read it; components read the ceiling from the resolved [`Tokens`].
static NIGHT_BRIGHTNESS: AtomicU32 = AtomicU32::new(0x3F80_0000);

/// Current red night brightness factor (`NIGHT_BRIGHTNESS_MIN..=1.0`).
pub(super) fn night_brightness() -> f32 {
    f32::from_bits(NIGHT_BRIGHTNESS.load(Ordering::Relaxed))
}

/// Set the red night brightness factor. Every night colour and the image viewer scale with it.
pub(super) fn set_night_brightness(value: f32) {
    NIGHT_BRIGHTNESS.store(tokens::clamp_ceiling(value).to_bits(), Ordering::Relaxed);
}

/// Colours the panels use directly (the rest comes from `egui::Visuals`). Derived from
/// [`Tokens`]; new code reads [`tokens`] instead.
#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub(super) accent: Color32,
    pub(super) viewport: Color32,
    pub(super) muted: Color32,
    /// Errors, failed states and stop actions.
    pub(super) danger: Color32,
}

impl From<&Tokens> for Palette {
    fn from(tokens: &Tokens) -> Self {
        let c = &tokens.color;
        Self {
            accent: c.accent,
            viewport: c.viewport,
            muted: c.ink_muted,
            danger: c.danger,
        }
    }
}

/// Selectable colour scheme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Theme {
    Day,
    #[default]
    Dark,
    Night,
}

/// Choices that shape the tokens beside the theme, kept in the context by [`configure`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Appearance {
    density: Density,
    reduce_motion: bool,
}

fn appearance_id() -> egui::Id {
    egui::Id::unique("ferrosky.theme.appearance")
}

fn tokens_id() -> egui::Id {
    egui::Id::unique("ferrosky.theme.tokens")
}

/// Record the density and the reduce-motion choice; the next [`Theme::apply`] uses them.
pub(super) fn configure(ctx: &egui::Context, density: Density, reduce_motion: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(
            appearance_id(),
            Appearance {
                density,
                reduce_motion,
            },
        );
    });
}

/// Tokens of the theme applied last (Dark defaults before the first apply).
pub(crate) fn tokens(ctx: &egui::Context) -> Tokens {
    ctx.data(|data| data.get_temp::<Tokens>(tokens_id()))
        .unwrap_or_default()
}

impl Theme {
    /// Tokens of this theme at the current night brightness and the automatic density, for code
    /// without a context.
    pub(super) fn tokens(self) -> Tokens {
        tokens::resolve(self, night_brightness(), Density::Auto)
    }

    pub(super) fn palette(self) -> Palette {
        Palette::from(&self.tokens())
    }

    /// Apply this scheme to `ctx` with the night brightness and the choices from [`configure`].
    pub(super) fn apply(self, ctx: &egui::Context) {
        let appearance = ctx
            .data(|data| data.get_temp::<Appearance>(appearance_id()))
            .unwrap_or_default();
        let tokens = tokens::resolve(self, night_brightness(), appearance.density);
        apply_tokens(ctx, &tokens, appearance.reduce_motion);
    }
}

/// Derive egui `Style` and `Visuals` from `tokens`, install the fonts and store the tokens.
///
/// The first call must come before the context's first frame (as `App::build` does): the
/// named families of the text styles exist only from the pass after the fonts are installed.
pub(crate) fn apply_tokens(ctx: &egui::Context, tokens: &Tokens, reduce_motion: bool) {
    fonts::install(ctx, tokens.text.medium_body);
    // egui keeps one style for light and one for dark and follows the system from the first frame.
    // The choice is made here, or a system in the other mode gets a style without our text sizes,
    // and egui panics on a missing one.
    ctx.set_theme(if tokens.theme == Theme::Day {
        egui::Theme::Light
    } else {
        egui::Theme::Dark
    });
    ctx.set_visuals(visuals(tokens));
    let text_styles = fonts::text_styles(tokens);
    ctx.global_style_mut(|style| {
        style.text_styles.clone_from(&text_styles);
        let size = tokens.size;
        let space = tokens.space;
        style.spacing.item_spacing = egui::vec2(space.inline, space.stack);
        style.spacing.button_padding =
            egui::vec2(tokens::primitive::SPACE[3], tokens::primitive::SPACE[2]);
        style.spacing.interact_size = egui::vec2(size.hit_min.max(40.0), size.control_height);
        style.spacing.icon_width = size.control_icon;
        style.spacing.icon_width_inner = size.control_icon * 0.5;
        style.spacing.icon_spacing = tokens::primitive::SPACE[2];
        style.spacing.combo_height = 320.0;
        // A visible bar at rest: egui's floating default shows nothing until the pointer
        // hovers, and a touch screen has no hover.
        style.spacing.scroll = egui::style::ScrollStyle {
            bar_width: space.inline,
            ..egui::style::ScrollStyle::solid()
        };
        style.animation_time = if reduce_motion {
            0.0
        } else {
            tokens.motion.fast
        };
    });
    ctx.data_mut(|data| data.insert_temp(tokens_id(), *tokens));
}

/// egui visuals for `tokens`: flat tones, no shadows, one boundary colour.
pub(crate) fn visuals(tokens: &Tokens) -> egui::Visuals {
    use egui::{CornerRadius, Shadow, Stroke};
    let c = &tokens.color;
    let shape = &tokens.shape;
    let night = tokens.is_night();
    let mut visuals = if tokens.theme == Theme::Day {
        egui::Visuals::light()
    } else {
        egui::Visuals {
            // Only the charts ask: they draw the lines at the pointer in grey on a dark theme and
            // in black otherwise. Grey would break the red light.
            dark_mode: tokens.theme != Theme::Night,
            ..egui::Visuals::dark()
        }
    };
    let control = CornerRadius::same(shape.radius_control);
    visuals.panel_fill = c.surface;
    visuals.window_fill = c.raised;
    visuals.extreme_bg_color = if tokens.theme == Theme::Day {
        c.raised
    } else {
        c.ground
    };
    visuals.faint_bg_color = if night {
        tokens::red(tokens::primitive::red::R12, tokens.ceiling)
    } else {
        c.ground
    };
    visuals.hyperlink_color = c.accent;
    visuals.warn_fg_color = c.warning;
    visuals.error_fg_color = c.danger;
    visuals.selection.bg_fill = c.selection;
    visuals.selection.stroke = Stroke::new(
        if night { shape.emphasis } else { shape.line },
        c.on_selection,
    );
    visuals.text_cursor.stroke = Stroke::new(shape.emphasis, c.accent);
    visuals.window_stroke = Stroke::new(shape.line, c.line_subtle);
    visuals.window_corner_radius = CornerRadius::same(shape.radius_card);
    visuals.menu_corner_radius = control;
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;
    visuals.disabled_alpha = 0.5;
    if night {
        visuals.override_text_color = Some(c.ink);
        visuals.weak_text_color = Some(c.ink);
    }
    let w = &mut visuals.widgets;
    w.noninteractive.bg_fill = c.surface;
    w.noninteractive.weak_bg_fill = c.surface;
    w.noninteractive.bg_stroke = Stroke::new(shape.line, c.line_subtle);
    w.noninteractive.fg_stroke = Stroke::new(shape.line, c.ink);
    w.noninteractive.corner_radius = control;
    for (widget, face) in [
        (&mut w.inactive, c.raised),
        (&mut w.hovered, c.hover),
        (&mut w.active, c.hover),
        (&mut w.open, c.hover),
    ] {
        // `bg_fill` paints slider rails and check box faces, `weak_bg_fill` button faces.
        widget.bg_fill = c.line_subtle;
        widget.weak_bg_fill = face;
        widget.bg_stroke = Stroke::new(shape.line, c.line);
        widget.fg_stroke = Stroke::new(1.5_f32, c.ink);
        widget.corner_radius = control;
        widget.expansion = 0.0;
    }
    w.hovered.bg_stroke = Stroke::new(shape.line, c.ink);
    w.open.bg_stroke = Stroke::new(shape.line, c.ink);
    w.active.bg_stroke = Stroke::new(shape.emphasis, c.accent);
    visuals
}

/// Text style name of workspace and section titles.
pub(super) const TITLE: &str = fonts::style::TITLE;

/// Workspace or section title, the same everywhere (an area-level [`components::title`]).
pub(super) fn title(ui: &mut egui::Ui, text: &str) {
    components::title(ui, components::TitleLevel::Area, text);
}

/// Navigation tab: a selectable label with a 2 px underline when selected, so the current place
/// reads without relying on the fill (the red night fill is close to black).
pub(super) fn tab(ui: &mut egui::Ui, _theme: Theme, selected: bool, text: &str) -> egui::Response {
    let response = ui.selectable_label(selected, text);
    if selected {
        let t = tokens(ui.ctx());
        let rect = response.rect;
        ui.painter().hline(
            rect.x_range(),
            rect.bottom() - 1.0,
            egui::Stroke::new(t.shape.emphasis, t.color.accent),
        );
    }
    components::focus_ring(ui, &response);
    response
}
