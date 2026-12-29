// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Design tokens in three layers (see `bins/ferrosky-gui/DESIGN.md`).
//!
//! - [`primitive`]: raw values, never read by components.
//! - Semantic: [`Colors`], [`TypeScale`] and [`Spacing`], resolved per theme.
//! - Component: [`Sizes`], resolved per density.
//!
//! [`resolve`] is a pure function of theme, night ceiling and density; components read the
//! resolved [`Tokens`] from the `egui::Context` (see [`super::tokens`]).

use super::Theme;
use eframe::egui::Color32;
use serde::{Deserialize, Serialize};

/// Raw values. Only [`resolve`] reads them.
pub(crate) mod primitive {
    use eframe::egui::Color32;

    /// Cool slate neutrals.
    pub(crate) mod slate {
        use super::Color32;
        /// White.
        pub(crate) const S0: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
        /// Day surface.
        pub(crate) const S25: Color32 = Color32::from_rgb(0xF8, 0xFA, 0xFB);
        /// Day ground.
        pub(crate) const S50: Color32 = Color32::from_rgb(0xEE, 0xF2, 0xF4);
        /// Day subtle line and image well.
        pub(crate) const S100: Color32 = Color32::from_rgb(0xE1, 0xE8, 0xEC);
        /// Dark muted text.
        pub(crate) const S300: Color32 = Color32::from_rgb(0x91, 0xA4, 0xB7);
        /// Day control boundary.
        pub(crate) const S400: Color32 = Color32::from_rgb(0x7D, 0x8D, 0x98);
        /// Dark control boundary.
        pub(crate) const S500: Color32 = Color32::from_rgb(0x72, 0x85, 0x9A);
        /// Day muted text.
        pub(crate) const S600: Color32 = Color32::from_rgb(0x4B, 0x5C, 0x67);
        /// Dark raised tone.
        pub(crate) const S800: Color32 = Color32::from_rgb(0x1B, 0x28, 0x35);
        /// Separators only. Interactive edges need the stronger S500.
        pub(crate) const DIVIDER: Color32 = Color32::from_rgb(0x29, 0x36, 0x44);
        /// Dark surface.
        pub(crate) const S850: Color32 = Color32::from_rgb(0x14, 0x1E, 0x29);
        /// Dark ground.
        pub(crate) const S900: Color32 = Color32::from_rgb(0x0B, 0x11, 0x19);
        /// Day ink.
        pub(crate) const S950: Color32 = Color32::from_rgb(0x0F, 0x17, 0x1D);
        /// Dark ink.
        pub(crate) const INK: Color32 = Color32::from_rgb(0xE4, 0xED, 0xF5);
    }

    /// Teal interaction accent.
    pub(crate) mod teal {
        use super::Color32;
        /// Day selection.
        pub(crate) const T200: Color32 = Color32::from_rgb(0xC2, 0xE5, 0xE0);
        /// Dark accent.
        pub(crate) const T300: Color32 = Color32::from_rgb(0x70, 0xD9, 0xCE);
        /// Dark selection.
        pub(crate) const T700: Color32 = Color32::from_rgb(0x21, 0x5B, 0x58);
        /// Day accent.
        pub(crate) const T800: Color32 = Color32::from_rgb(0x00, 0x64, 0x5B);
    }

    /// Danger (brick), warning (amber) and success (green) hues.
    pub(crate) mod status {
        use super::Color32;
        /// Dark danger.
        pub(crate) const BRICK_300: Color32 = Color32::from_rgb(0xFF, 0x8C, 0x83);
        /// Day danger.
        pub(crate) const BRICK_700: Color32 = Color32::from_rgb(0xA3, 0x34, 0x1A);
        /// Dark warning.
        pub(crate) const AMBER_300: Color32 = Color32::from_rgb(0xE6, 0xB8, 0x6A);
        /// Day warning.
        pub(crate) const AMBER_800: Color32 = Color32::from_rgb(0x7A, 0x52, 0x00);
        /// Dark success.
        pub(crate) const GREEN_300: Color32 = Color32::from_rgb(0x72, 0xCB, 0xA1);
        /// Day success.
        pub(crate) const GREEN_800: Color32 = Color32::from_rgb(0x2E, 0x6B, 0x34);
    }

    /// Chart series that are neither accent nor status.
    pub(crate) mod chart {
        use super::Color32;
        /// Day first series.
        pub(crate) const BLUE_700: Color32 = Color32::from_rgb(0x1F, 0x53, 0xAB);
        /// Dark first series.
        pub(crate) const BLUE_300: Color32 = Color32::from_rgb(0x6E, 0xA8, 0xFF);
    }

    /// Red channel levels of the night palette before the ceiling is applied.
    pub(crate) mod red {
        /// Text, icons, focus and accent (5.25:1 on black).
        pub(crate) const R100: u8 = 0xFF;
        /// Large text only (3.9:1); no slice 1 component sets large secondary text yet.
        #[allow(dead_code)]
        pub(crate) const R85: u8 = 0xD8;
        /// Control boundaries (3.24:1, the non-text minimum).
        pub(crate) const R75: u8 = 0xC0;
        /// Disabled text and the third chart series.
        pub(crate) const R56: u8 = 0x90;
        /// Subtle lines, slider rails and check box faces.
        pub(crate) const R38: u8 = 0x60;
        /// Selected, hovered and pressed fills (text on it 4.67:1).
        pub(crate) const R19: u8 = 0x30;
        /// Faint fills (code, striped rows).
        pub(crate) const R12: u8 = 0x20;
        /// Raised tone and button faces.
        pub(crate) const R8: u8 = 0x14;
        /// Black.
        pub(crate) const R0: u8 = 0x00;
    }

    /// Spacing steps in points (4 pt base).
    pub(crate) const SPACE: [f32; 8] = [0.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0, 48.0];
    /// Font sizes in points.
    pub(crate) const FONT_SIZE: [f32; 7] = [12.0, 14.0, 16.0, 19.0, 22.0, 28.0, 36.0];
    /// Corner radius of controls.
    pub(crate) const RADIUS_CONTROL: u8 = 4;
    /// Corner radius of cards and dialogs.
    pub(crate) const RADIUS_CARD: u8 = 4;
    /// Corner radius of status chips (a pill).
    pub(crate) const RADIUS_PILL: u8 = u8::MAX;
    /// Hairline stroke.
    pub(crate) const STROKE_LINE: f32 = 1.0;
    /// Emphasis stroke (selected, night primary).
    pub(crate) const STROKE_EMPHASIS: f32 = 2.0;
    /// Focus ring stroke.
    pub(crate) const STROKE_FOCUS: f32 = 3.0;
    /// Fast state change in seconds.
    pub(crate) const DURATION_FAST: f32 = 0.12;
    /// Panels and larger moves in seconds.
    pub(crate) const DURATION_BASE: f32 = 0.2;
}

/// Lowest night ceiling (brightness factor) the Settings slider allows.
pub(crate) const CEILING_MIN: f32 = 0.3;

/// Control size preference, independent of the theme.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Density {
    /// Field density in Night, comfortable otherwise.
    #[default]
    Auto,
    /// Desk use: 40 pt controls.
    Comfortable,
    /// Night, touch and gloves: every hit area at least 44 pt, controls 48 pt.
    Field,
}

impl Density {
    /// The concrete density for `theme` (`Auto` becomes `Field` in Night).
    pub(crate) fn resolve(self, theme: Theme) -> Self {
        match (self, theme) {
            (Self::Auto, Theme::Night) => Self::Field,
            (Self::Auto, _) => Self::Comfortable,
            (density, _) => density,
        }
    }
}

/// Semantic colour roles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Colors {
    /// Window background behind panels.
    pub(crate) ground: Color32,
    /// Panel background.
    pub(crate) surface: Color32,
    /// Cards, dialogs, fields: one tone step above the surface.
    pub(crate) raised: Color32,
    /// Image wells and plot backgrounds.
    pub(crate) viewport: Color32,
    /// Body text and icons.
    pub(crate) ink: Color32,
    /// Secondary text (Night: same red, hierarchy by size and weight).
    pub(crate) ink_muted: Color32,
    /// Control boundaries (3:1 against every background).
    pub(crate) line: Color32,
    /// Separators and card outlines.
    pub(crate) line_subtle: Color32,
    /// Interaction accent: primary buttons, links, selected marks.
    pub(crate) accent: Color32,
    /// Fill behind a primary action (Day and Dark: the accent; Night: a dim red).
    pub(crate) accent_fill: Color32,
    /// Text on `accent_fill`.
    pub(crate) on_accent: Color32,
    /// Selected rows and items.
    pub(crate) selection: Color32,
    /// Text on `selection`.
    pub(crate) on_selection: Color32,
    /// Hover fill of quiet controls and rows.
    pub(crate) hover: Color32,
    /// Errors and stop actions.
    pub(crate) danger: Color32,
    /// Text on a `danger` fill.
    pub(crate) on_danger: Color32,
    /// Warnings.
    pub(crate) warning: Color32,
    /// Success.
    pub(crate) success: Color32,
    /// Information (always the ink plus the info glyph).
    pub(crate) info: Color32,
    /// The focus ring.
    pub(crate) focus: Color32,
    /// Text of disabled controls.
    pub(crate) disabled_ink: Color32,
    /// Boundary of disabled controls: at least 2:1 against `raised`, weaker than `line`
    /// (Night keeps the dashed boundary in the same red as `disabled_ink`).
    pub(crate) disabled_line: Color32,
    /// Chart series 1, 2 and 3 (Night adds line styles and marker shapes).
    pub(crate) chart: [Color32; 3],
    /// Markers drawn over images and charts (histogram limits, lock ring, star marks).
    pub(crate) marker: Color32,
    /// Multiplier for every image texture; `None` shows images as they are.
    pub(crate) image_tint: Option<Color32>,
}

impl Colors {
    /// Multiplier for an image texture: the night tint, or white (the identity, which leaves the
    /// pixels as they are) in Day and Dark.
    pub(crate) fn texture_tint(&self) -> Color32 {
        self.image_tint.unwrap_or(Color32::WHITE)
    }

    /// Every colour role, for exhaustive checks.
    #[cfg(test)]
    pub(crate) fn all(&self) -> Vec<(&'static str, Color32)> {
        let mut all = vec![
            ("ground", self.ground),
            ("surface", self.surface),
            ("raised", self.raised),
            ("viewport", self.viewport),
            ("ink", self.ink),
            ("ink_muted", self.ink_muted),
            ("line", self.line),
            ("line_subtle", self.line_subtle),
            ("accent", self.accent),
            ("accent_fill", self.accent_fill),
            ("on_accent", self.on_accent),
            ("selection", self.selection),
            ("on_selection", self.on_selection),
            ("hover", self.hover),
            ("danger", self.danger),
            ("on_danger", self.on_danger),
            ("warning", self.warning),
            ("success", self.success),
            ("info", self.info),
            ("focus", self.focus),
            ("disabled_ink", self.disabled_ink),
            ("disabled_line", self.disabled_line),
            ("chart.1", self.chart[0]),
            ("chart.2", self.chart[1]),
            ("chart.3", self.chart[2]),
            ("marker", self.marker),
        ];
        if let Some(tint) = self.image_tint {
            all.push(("image_tint", tint));
        }
        all
    }
}

/// Semantic type sizes in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TypeScale {
    /// Live values (temperature, RMS, HFR, countdown), mono face.
    pub(crate) readout: f32,
    /// Largest heading.
    pub(crate) display: f32,
    /// Area titles.
    pub(crate) title: f32,
    /// Section titles.
    pub(crate) section: f32,
    /// Body text.
    pub(crate) body: f32,
    /// Control labels.
    pub(crate) label: f32,
    /// Captions and helper text.
    pub(crate) caption: f32,
    /// Body text uses the medium weight (Night).
    pub(crate) medium_body: bool,
}

/// Semantic spacing in points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spacing {
    /// Between items in a row.
    pub(crate) inline: f32,
    /// Between stacked items.
    pub(crate) stack: f32,
    /// Before a new section.
    pub(crate) section: f32,
    /// Between regions.
    pub(crate) region: f32,
}

/// Component sizes in points, per density.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Sizes {
    /// Height of buttons, fields and combo boxes.
    pub(crate) control_height: f32,
    /// Smallest hit area of any interactive element.
    pub(crate) hit_min: f32,
    /// Check box, radio and slider handle size.
    pub(crate) control_icon: f32,
    /// Minimum width of a primary button.
    pub(crate) primary_min_width: f32,
    /// Minimum edge of a danger (stop) button.
    pub(crate) danger_min: f32,
    /// Field widths: narrow, default, wide.
    pub(crate) field_width: [f32; 3],
    /// Dialog widths: small, medium, large.
    pub(crate) dialog_width: [f32; 3],
    /// Height of a tree or list row.
    pub(crate) tree_row: f32,
    /// Height of a status chip.
    pub(crate) chip_height: f32,
    /// Width of the STOP button.
    pub(crate) stop_width: f32,
    /// Width of the navigation rail with labels.
    pub(crate) rail_width: f32,
    /// Width of the navigation rail collapsed to marks (narrow windows).
    pub(crate) rail_width_collapsed: f32,
    /// Height of one rail row.
    pub(crate) rail_row: f32,
    /// Window width below which the rail collapses.
    pub(crate) rail_collapse_below: f32,
    /// Window height below which the layout is the short class (status chips in the top bar,
    /// live controls before device setup).
    pub(crate) short_below: f32,
    /// Width of the jobs side panel.
    pub(crate) side_panel_width: f32,
    /// Inner padding of a card.
    pub(crate) card_padding: f32,
    /// Inner padding of a banner.
    pub(crate) banner_padding: f32,
    /// Glyph size inside a banner.
    pub(crate) banner_glyph: f32,
    /// Width of the Rig device list.
    pub(crate) device_list_width: f32,
    /// Width of the Rig device list in a compact window, and of the list of settings pages:
    /// wide enough for the longest German name.
    pub(crate) device_list_width_compact: f32,
    /// Edge of one cell of the mount direction pad.
    pub(crate) dpad_cell: f32,
    /// Edge of a thumbnail tile.
    pub(crate) thumb: f32,
    /// Height of a plot frame.
    pub(crate) plot_height: f32,
    /// Smallest width of a live view next to a side panel.
    pub(crate) live_min_width: f32,
}

/// Corner radii, strokes and the focus ring.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Shape {
    /// Controls.
    pub(crate) radius_control: u8,
    /// Cards and dialogs.
    pub(crate) radius_card: u8,
    /// Status chips.
    pub(crate) radius_pill: u8,
    /// Hairline.
    pub(crate) line: f32,
    /// Emphasis.
    pub(crate) emphasis: f32,
    /// Focus ring width.
    pub(crate) focus: f32,
    /// Gap between a control and its focus ring.
    pub(crate) focus_gap: f32,
}

/// Motion durations in seconds (0 when motion is reduced).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Motion {
    /// State changes.
    pub(crate) fast: f32,
    /// Panels.
    pub(crate) base: f32,
}

/// Everything a component needs, resolved for one theme, ceiling and density.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tokens {
    /// Theme the tokens were resolved for.
    pub(crate) theme: Theme,
    /// Night ceiling the reds were scaled with (1.0 outside Night).
    pub(crate) ceiling: f32,
    /// Concrete density (never `Auto`).
    pub(crate) density: Density,
    /// Colour roles.
    pub(crate) color: Colors,
    /// Type sizes.
    pub(crate) text: TypeScale,
    /// Spacing.
    pub(crate) space: Spacing,
    /// Component sizes.
    pub(crate) size: Sizes,
    /// Radii and strokes.
    pub(crate) shape: Shape,
    /// Motion durations.
    pub(crate) motion: Motion,
}

impl Tokens {
    /// Whether this is the red night palette.
    pub(crate) fn is_night(&self) -> bool {
        self.theme == Theme::Night
    }

    /// Field and modules of a QR code. Scanners need dark modules on a light field in every
    /// theme; at night the field is red.
    pub(crate) fn qr_code(&self) -> (Color32, Color32) {
        let field = if self.is_night() {
            self.color.ink
        } else {
            Color32::WHITE
        };
        (field, Color32::BLACK)
    }
}

impl Default for Tokens {
    fn default() -> Self {
        resolve(Theme::default(), 1.0, Density::Auto)
    }
}

/// Clamp a ceiling to `CEILING_MIN..=1.0` (1.0 when not finite).
pub(crate) fn clamp_ceiling(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(CEILING_MIN, 1.0)
    } else {
        1.0
    }
}

/// Pure red at `level`, scaled by `ceiling`.
pub(crate) fn red(level: u8, ceiling: f32) -> Color32 {
    let scaled = (f32::from(level) * clamp_ceiling(ceiling)).round();
    // Clamped to 0..=255, so the cast cannot truncate.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let scaled = scaled.clamp(0.0, 255.0) as u8;
    Color32::from_rgb(scaled, 0, 0)
}

/// `color` at `alpha` over `background`, as an opaque colour (red stays red in Night).
pub(crate) fn mix(color: Color32, alpha: f32, background: Color32) -> Color32 {
    let mix = |a: u8, b: u8| {
        let value = f32::from(a) * alpha + f32::from(b) * (1.0 - alpha);
        // 0..=255 by construction.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let value = value.round().clamp(0.0, 255.0) as u8;
        value
    };
    Color32::from_rgb(
        mix(color.r(), background.r()),
        mix(color.g(), background.g()),
        mix(color.b(), background.b()),
    )
}

fn day_colors() -> Colors {
    use primitive::{chart, slate, status, teal};
    Colors {
        ground: slate::S50,
        surface: slate::S25,
        raised: slate::S0,
        viewport: slate::S100,
        ink: slate::S950,
        ink_muted: slate::S600,
        line: slate::S400,
        line_subtle: slate::S100,
        accent: teal::T800,
        accent_fill: teal::T800,
        on_accent: slate::S0,
        selection: teal::T200,
        on_selection: slate::S950,
        hover: slate::S100,
        danger: status::BRICK_700,
        on_danger: slate::S0,
        warning: status::AMBER_800,
        success: status::GREEN_800,
        info: slate::S950,
        focus: teal::T800,
        disabled_ink: mix(slate::S950, 0.45, slate::S25),
        disabled_line: slate::S300,
        chart: [chart::BLUE_700, teal::T800, status::BRICK_700],
        marker: slate::S950,
        image_tint: None,
    }
}

fn dark_colors() -> Colors {
    use primitive::{chart, slate, status, teal};
    Colors {
        ground: slate::S900,
        surface: slate::S850,
        raised: slate::S800,
        viewport: slate::S900,
        ink: slate::INK,
        ink_muted: slate::S300,
        line: slate::S500,
        line_subtle: slate::DIVIDER,
        accent: teal::T300,
        accent_fill: teal::T300,
        on_accent: slate::S900,
        selection: teal::T700,
        on_selection: slate::INK,
        hover: slate::S800,
        danger: status::BRICK_300,
        on_danger: slate::S900,
        warning: status::AMBER_300,
        success: status::GREEN_300,
        info: slate::INK,
        focus: teal::T300,
        disabled_ink: mix(slate::INK, 0.45, slate::S850),
        disabled_line: slate::S600,
        chart: [chart::BLUE_300, teal::T300, status::BRICK_300],
        marker: slate::INK,
        image_tint: None,
    }
}

fn night_colors(ceiling: f32) -> Colors {
    use primitive::red::{R0, R8, R19, R38, R56, R75, R100};
    let r = |level| red(level, ceiling);
    Colors {
        ground: r(R0),
        surface: r(R0),
        raised: r(R8),
        viewport: r(R0),
        ink: r(R100),
        ink_muted: r(R100),
        line: r(R75),
        line_subtle: r(R38),
        accent: r(R100),
        accent_fill: r(R19),
        on_accent: r(R100),
        selection: r(R19),
        on_selection: r(R100),
        hover: r(R19),
        danger: r(R100),
        on_danger: r(R100),
        warning: r(R100),
        success: r(R100),
        info: r(R100),
        focus: r(R100),
        disabled_ink: r(R56),
        disabled_line: r(R56),
        chart: [r(R100), r(R75), r(R56)],
        marker: r(R100),
        image_tint: Some(r(R100)),
    }
}

fn sizes(density: Density) -> Sizes {
    if density == Density::Field {
        Sizes {
            control_height: 48.0,
            hit_min: 44.0,
            control_icon: 28.0,
            primary_min_width: 120.0,
            danger_min: 48.0,
            field_width: [120.0, 240.0, 360.0],
            dialog_width: [420.0, 560.0, 720.0],
            tree_row: 48.0,
            chip_height: 36.0,
            stop_width: 112.0,
            rail_width: 232.0,
            rail_width_collapsed: 72.0,
            rail_row: 52.0,
            rail_collapse_below: 1000.0,
            short_below: 660.0,
            side_panel_width: 360.0,
            card_padding: 16.0,
            banner_padding: 12.0,
            banner_glyph: 24.0,
            device_list_width: 280.0,
            device_list_width_compact: 232.0,
            dpad_cell: 72.0,
            thumb: 112.0,
            plot_height: 320.0,
            live_min_width: 440.0,
        }
    } else {
        Sizes {
            control_height: 40.0,
            hit_min: 32.0,
            control_icon: 20.0,
            primary_min_width: 96.0,
            danger_min: 44.0,
            field_width: [96.0, 200.0, 320.0],
            dialog_width: [420.0, 560.0, 720.0],
            tree_row: 32.0,
            chip_height: 28.0,
            stop_width: 96.0,
            rail_width: 200.0,
            rail_width_collapsed: 64.0,
            rail_row: 44.0,
            rail_collapse_below: 1000.0,
            short_below: 660.0,
            side_panel_width: 320.0,
            card_padding: 16.0,
            banner_padding: 12.0,
            banner_glyph: 20.0,
            device_list_width: 240.0,
            device_list_width_compact: 200.0,
            dpad_cell: 56.0,
            thumb: 96.0,
            plot_height: 280.0,
            live_min_width: 440.0,
        }
    }
}

/// Resolve the tokens for `theme`, the night `ceiling` (ignored outside Night) and `density`.
///
/// Pure: the result depends on the arguments only.
pub(crate) fn resolve(theme: Theme, ceiling: f32, density: Density) -> Tokens {
    use primitive::{FONT_SIZE as F, SPACE as S};
    let night = theme == Theme::Night;
    let ceiling = if night { clamp_ceiling(ceiling) } else { 1.0 };
    let color = match theme {
        Theme::Day => day_colors(),
        Theme::Dark => dark_colors(),
        Theme::Night => night_colors(ceiling),
    };
    let text = if night {
        TypeScale {
            readout: F[6],
            display: F[5],
            title: F[4],
            section: F[3],
            body: F[2],
            label: F[2],
            caption: F[1],
            medium_body: true,
        }
    } else {
        TypeScale {
            readout: F[5],
            display: F[4],
            title: F[3],
            section: F[2],
            body: F[1],
            label: F[1],
            caption: F[0],
            medium_body: false,
        }
    };
    let space = if night {
        Spacing {
            inline: S[2],
            stack: S[3],
            section: S[5],
            region: S[6],
        }
    } else {
        Spacing {
            inline: S[2],
            stack: S[2],
            section: S[4],
            region: S[5],
        }
    };
    let density = density.resolve(theme);
    Tokens {
        theme,
        ceiling,
        density,
        color,
        text,
        space,
        size: sizes(density),
        shape: Shape {
            radius_control: primitive::RADIUS_CONTROL,
            radius_card: primitive::RADIUS_CARD,
            radius_pill: primitive::RADIUS_PILL,
            line: primitive::STROKE_LINE,
            emphasis: primitive::STROKE_EMPHASIS,
            focus: primitive::STROKE_FOCUS,
            focus_gap: 2.0,
        },
        motion: Motion {
            fast: primitive::DURATION_FAST,
            base: primitive::DURATION_BASE,
        },
    }
}
