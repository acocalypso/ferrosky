// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::components::{
    Banner, Button, ButtonKind, Card, CardVariant, Check, Chip, ChoiceGroup, ChoiceItem, DeviceRow,
    Dialog, DialogSize, Field, FieldLayout, FieldWidth, Glyph, Readout, ReadoutState, Severity,
    Status, ThumbnailTile, TitleLevel, TreeRow, dialog_actions, glyph, title,
};
use super::tokens::{Density, Tokens, resolve};
use super::*;
use crate::test_window::{BuildCtxOnly, RunCtx};
use eframe::egui::{Color32, FontFamily, FontId, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};

const THEMES: [Theme; 3] = [Theme::Day, Theme::Dark, Theme::Night];
const CEILINGS: [f32; 3] = [0.3, 0.5, 1.0];

fn luminance(color: Color32) -> f64 {
    let channel = |c: u8| {
        let c = f64::from(c) / 255.0;
        if c <= 0.040_45 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
}

fn contrast(a: Color32, b: Color32) -> f64 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

fn red_only(color: Color32) -> bool {
    color.g() == 0 && color.b() == 0
}

#[test]
fn night_resolves_only_red_at_every_ceiling_and_density() {
    for ceiling in CEILINGS {
        for density in [Density::Auto, Density::Comfortable, Density::Field] {
            let tokens = resolve(Theme::Night, ceiling, density);
            for (name, color) in tokens.color.all() {
                assert!(
                    red_only(color),
                    "{name} = {color:?} at ceiling {ceiling} is not pure red"
                );
            }
            let v = visuals(&tokens);
            let w = &v.widgets;
            let mut painted = vec![
                v.panel_fill,
                v.window_fill,
                v.extreme_bg_color,
                v.faint_bg_color,
                v.hyperlink_color,
                v.warn_fg_color,
                v.error_fg_color,
                v.selection.bg_fill,
                v.selection.stroke.color,
                v.text_cursor.stroke.color,
                v.window_stroke.color,
                v.override_text_color.unwrap_or(Color32::WHITE),
                v.weak_text_color.unwrap_or(Color32::WHITE),
            ];
            for widget in [
                &w.noninteractive,
                &w.inactive,
                &w.hovered,
                &w.active,
                &w.open,
            ] {
                painted.extend([
                    widget.bg_fill,
                    widget.weak_bg_fill,
                    widget.bg_stroke.color,
                    widget.fg_stroke.color,
                ]);
            }
            assert!(
                painted.into_iter().all(red_only),
                "night visuals leak a hue"
            );
        }
    }
}

#[test]
fn night_ceiling_scales_the_reds() {
    let full = resolve(Theme::Night, 1.0, Density::Auto);
    let half = resolve(Theme::Night, 0.5, Density::Auto);
    assert_eq!(full.color.ink, Color32::from_rgb(255, 0, 0));
    assert_eq!(half.color.ink, Color32::from_rgb(128, 0, 0));
    let low = resolve(Theme::Night, 0.0, Density::Auto);
    assert!((low.ceiling - NIGHT_BRIGHTNESS_MIN).abs() < f32::EPSILON);
    let nan = resolve(Theme::Night, f32::NAN, Density::Auto);
    assert!((nan.ceiling - 1.0).abs() < f32::EPSILON);
    // Day and Dark ignore the ceiling.
    assert_eq!(
        resolve(Theme::Day, 0.3, Density::Auto),
        resolve(Theme::Day, 1.0, Density::Auto)
    );
}

#[test]
fn night_brightness_still_drives_the_legacy_palette() {
    set_night_brightness(0.5);
    assert_eq!(Theme::Night.palette().accent, Color32::from_rgb(128, 0, 0));
    set_night_brightness(0.0);
    assert!((night_brightness() - NIGHT_BRIGHTNESS_MIN).abs() < f32::EPSILON);
    set_night_brightness(f32::NAN);
    assert!((night_brightness() - 1.0).abs() < f32::EPSILON);
    assert_eq!(Theme::Night.palette().accent, Color32::from_rgb(255, 0, 0));
}

#[test]
fn resolve_is_pure() {
    let first = resolve(Theme::Night, 0.6, Density::Comfortable);
    set_night_brightness(0.3);
    let second = resolve(Theme::Night, 0.6, Density::Comfortable);
    set_night_brightness(1.0);
    assert_eq!(first, second);
    assert_ne!(first, resolve(Theme::Night, 1.0, Density::Comfortable));
}

#[test]
fn day_and_dark_meet_the_contrast_minimums() {
    for theme in [Theme::Day, Theme::Dark] {
        let c = resolve(theme, 1.0, Density::Auto).color;
        let backgrounds = [
            ("ground", c.ground),
            ("surface", c.surface),
            ("raised", c.raised),
        ];
        for (bg_name, bg) in backgrounds {
            for (name, fg) in [
                ("ink", c.ink),
                ("ink_muted", c.ink_muted),
                ("accent", c.accent),
                ("danger", c.danger),
                ("warning", c.warning),
                ("success", c.success),
                ("info", c.info),
            ] {
                let ratio = contrast(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{theme:?}: {name} on {bg_name} is {ratio:.2}:1, text needs 4.5:1"
                );
            }
            for (name, fg) in [
                ("line", c.line),
                ("focus", c.focus),
                ("chart.1", c.chart[0]),
                ("chart.2", c.chart[1]),
                ("chart.3", c.chart[2]),
                ("marker", c.marker),
            ] {
                let ratio = contrast(fg, bg);
                assert!(
                    ratio >= 3.0,
                    "{theme:?}: {name} on {bg_name} is {ratio:.2}:1, boundaries need 3:1"
                );
            }
        }
        for (name, fg, bg) in [
            ("on_accent on accent_fill", c.on_accent, c.accent_fill),
            ("on_danger on danger", c.on_danger, c.danger),
            ("on_selection on selection", c.on_selection, c.selection),
            ("ink on hover", c.ink, c.hover),
        ] {
            let ratio = contrast(fg, bg);
            assert!(ratio >= 4.5, "{theme:?}: {name} is {ratio:.2}:1");
        }
    }
}

#[test]
fn night_text_meets_contrast_at_full_ceiling() {
    let c = resolve(Theme::Night, 1.0, Density::Auto).color;
    for bg in [c.ground, c.raised, c.selection, c.accent_fill] {
        assert!(contrast(c.ink, bg) >= 4.5);
        assert!(contrast(c.line, bg) >= 2.8);
    }
    assert!(contrast(c.line, c.ground) >= 3.0);
}

#[test]
fn density_auto_is_field_only_in_night() {
    assert_eq!(
        resolve(Theme::Night, 1.0, Density::Auto).density,
        Density::Field
    );
    assert_eq!(
        resolve(Theme::Day, 1.0, Density::Auto).density,
        Density::Comfortable
    );
    let field = resolve(Theme::Dark, 1.0, Density::Field).size;
    assert!(field.hit_min >= 44.0 && field.control_height >= 48.0);
    assert!(field.danger_min >= 48.0);
    let comfortable = resolve(Theme::Night, 1.0, Density::Comfortable).size;
    assert!(comfortable.hit_min >= 32.0 && comfortable.danger_min >= 44.0);
}

/// A context that has run once with `definitions` installed.
fn context_with(definitions: egui::FontDefinitions) -> egui::Context {
    let ctx = egui::Context::default();
    ctx.set_fonts(definitions);
    let _ = ctx.run_ctx(egui::RawInput::default(), |_| {});
    ctx
}

#[test]
fn embedded_faces_load_and_cover_german_and_coordinates() {
    // Only the embedded faces, without egui's fallbacks, so a missing glyph shows.
    let mut definitions = fonts::definitions(false);
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        if let Some(list) = definitions.families.get_mut(&family) {
            list.truncate(1);
        }
    }
    let ctx = context_with(definitions);
    let text = "AaÄäÖöÜüßẞ°′″µ−±×ŁłŒœŠšŽžĈĉĦħŊŋŦŧ0123456789";
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let id = FontId::new(16.0, family.clone());
        for c in text.chars().filter(|c| *c != 'ẞ') {
            assert!(
                ctx.fonts_mut(|fonts| fonts.has_glyph(&id, c)),
                "{family:?} lacks {c:?} (U+{:04X})",
                u32::from(c)
            );
        }
    }
}

#[test]
fn mono_digits_have_equal_advance() {
    let ctx = context_with(fonts::definitions(false));
    for size in [14.0, 28.0, 36.0] {
        let id = FontId::monospace(size);
        let widths: Vec<f32> = ('0'..='9')
            .chain(['.', '-', '+', ' ', ':'])
            .map(|c| ctx.fonts_mut(|fonts| fonts.glyph_width(&id, c)))
            .collect();
        assert!(
            widths.iter().all(|w| (w - widths[0]).abs() < 0.01),
            "digits differ at {size}: {widths:?}"
        );
    }
}

fn button_looks_differ(tokens: &Tokens) {
    use super::components::tests_support::look;
    for kind in [
        ButtonKind::Primary,
        ButtonKind::Secondary,
        ButtonKind::Danger,
        ButtonKind::Quiet,
    ] {
        let normal = look(kind, tokens, true, false, false);
        let hover = look(kind, tokens, true, true, false);
        let pressed = look(kind, tokens, true, true, true);
        let disabled = look(kind, tokens, false, false, false);
        assert_ne!(normal, hover, "{:?} {kind:?}: hover", tokens.theme);
        assert_ne!(hover, pressed, "{:?} {kind:?}: pressed", tokens.theme);
        assert_ne!(normal, disabled, "{:?} {kind:?}: disabled", tokens.theme);
        if tokens.is_night() {
            for (fill, stroke, text) in [normal, hover, pressed, disabled] {
                assert!(red_only(fill) && red_only(stroke) && red_only(text));
            }
        }
    }
}

#[test]
fn button_states_are_distinct_in_every_theme() {
    for theme in THEMES {
        for ceiling in CEILINGS {
            button_looks_differ(&resolve(theme, ceiling, Density::Auto));
        }
    }
}

/// Install the faces and apply `tokens` inside a running frame. The named families exist from
/// the pass after `set_fonts`, so the first frames of a harness only install them.
fn prepare(ctx: &egui::Context, tokens: &Tokens) -> bool {
    fonts::install(ctx, tokens.text.medium_body);
    let loaded = ctx.fonts(|f| f.families().contains(&FontFamily::Name(fonts::BOLD.into())));
    // A `Ui` copies the style when it is created, so the text styles count from the next frame.
    let styled = ctx
        .global_style()
        .text_styles
        .contains_key(&egui::TextStyle::Name(TITLE.into()));
    if loaded {
        apply_tokens(ctx, tokens, true);
    }
    if !(loaded && styled) {
        ctx.request_repaint();
    }
    loaded && styled
}

/// Every component in every static state.
fn gallery(ui: &mut egui::Ui, state: &mut GalleryState) {
    ui.set_width(640.0);
    title(ui, TitleLevel::Area, "Components");
    title(ui, TitleLevel::Section, "Buttons");
    ui.horizontal_wrapped(|ui| {
        let _ = ui.add(Button::primary("Start"));
        let _ = ui.add(Button::secondary("Refresh"));
        let _ = ui.add(Button::danger("Abort exposure"));
        let _ = ui.add(Button::quiet("Details"));
    });
    ui.horizontal_wrapped(|ui| {
        let _ = ui.add_enabled(false, Button::primary("Start disabled"));
        let _ = ui.add_enabled(false, Button::secondary("Refresh disabled"));
        let _ = ui.add_enabled(false, Button::danger("Stop disabled"));
        let _ = ui.add(Button::secondary("Saving").loading(true));
        let _ = ui.add(Button::secondary("Help").glyph(super::components::Glyph::Info));
    });
    ui.horizontal_wrapped(|ui| {
        let _ = ui.add_enabled(false, Button::quiet("Details disabled"));
        let _ = ui.add_enabled(
            false,
            Button::primary("Begin").width(96.0).glyph(Glyph::Info),
        );
        let _ = ui.add_enabled(false, Button::danger("Halt").min_width(120.0));
    });
    title(ui, TitleLevel::Section, "Fields");
    ui.horizontal_wrapped(|ui| {
        Field::new("Target name")
            .hint("M 31")
            .help("Shown in file names")
            .text(ui, &mut state.text);
        Field::new("Exposure")
            .width(FieldWidth::Narrow)
            .error(Some("Must be above 0"))
            .number(ui, &mut state.number, 0.0..=3600.0, Some("s"));
        Field::new("Read only")
            .read_only(true)
            .text(ui, &mut state.read_only);
    });
    Field::new("Frame type").layout(FieldLayout::Left).choice(
        ui,
        &mut state.choice,
        &[(0, "Light"), (1, "Dark"), (2, "Flat")],
    );
    gallery_containers(ui);
    gallery_slice_one(ui, state);
}

/// Check, grouped choice, full-width card, thumbnail tiles, device rows and the new glyphs.
#[allow(clippy::too_many_lines)]
fn gallery_slice_one(ui: &mut egui::Ui, state: &mut GalleryState) {
    let texture = state
        .texture
        .get_or_insert_with(|| {
            let image = egui::ColorImage::from_rgb(
                [4, 3],
                &(0..12u8)
                    .flat_map(|i| [i * 20, 255 - i * 20, 128])
                    .collect::<Vec<_>>(),
            );
            ui.ctx()
                .load_texture("gallery-thumb", image, egui::TextureOptions::NEAREST)
        })
        .clone();
    title(ui, TitleLevel::Section, "Check");
    Card::new()
        .title("Filter wheel")
        .fill_width()
        .show(ui, |ui| {
            let _ = ui.add(Check::new(&mut state.check_on, "Apply focus offset"));
            let _ = ui.add(Check::new(
                &mut state.check_off,
                "A long label that wraps inside the width of the row and keeps its words",
            ));
            ui.add_enabled_ui(false, |ui| {
                let _ = ui.add(Check::new(
                    &mut state.check_on.clone(),
                    "Disabled and checked",
                ));
                let _ = ui.add(Check::new(&mut false, "Disabled"));
            });
        });
    title(ui, TitleLevel::Section, "Grouped choice");
    let groups = [
        ChoiceGroup {
            heading: Some("ZWO"),
            items: vec![
                ChoiceItem {
                    value: 0_u8,
                    label: "ASI294MC",
                    unavailable: None,
                },
                ChoiceItem {
                    value: 1,
                    label: "ASI174MM",
                    unavailable: Some("In use by another server"),
                },
            ],
        },
        ChoiceGroup {
            heading: Some("Simulator"),
            items: vec![ChoiceItem {
                value: 2,
                label: "Simulated camera",
                unavailable: None,
            }],
        },
    ];
    let mut unset = 9_u8;
    Field::new("Camera")
        .hint("Not set")
        .choice_grouped(ui, &mut unset, &groups);
    title(ui, TitleLevel::Section, "Device rows");
    DeviceRow::new(Glyph::Camera, "ASI294MC Pro", "Connected", Status::Done).show(ui);
    DeviceRow::new(Glyph::Mount, "EQ6-R", "Not connected", Status::Offline)
        .selected(true)
        .show(ui);
    DeviceRow::new(
        Glyph::Focuser,
        "A very long device name that has to be truncated",
        "Fault",
        Status::Failed,
    )
    .show(ui);
    title(ui, TitleLevel::Section, "Thumbnail tiles");
    for (selected, loading, failed) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        let caption = ["Step 3", "HFR 3.2"];
        ThumbnailTile::new(&caption, "Step 3")
            .texture(Some(&texture))
            .selected(selected)
            .loading(loading)
            .failed(failed)
            .show(ui);
    }
    ui.horizontal_top(|ui| {
        for failed in [false, true] {
            let caption = ["Step 4", "12 stars"];
            ThumbnailTile::new(&caption, "Step 4")
                .texture(Some(&texture))
                .stacked(true)
                .failed(failed)
                .show(ui);
        }
    });
    title(ui, TitleLevel::Section, "Glyphs");
    let tokens = super::tokens(ui.ctx());
    ui.horizontal_wrapped(|ui| {
        for mark in [
            Glyph::Camera,
            Glyph::GuideCamera,
            Glyph::Mount,
            Glyph::Focuser,
            Glyph::FilterWheel,
            Glyph::Rotator,
            Glyph::Dome,
            Glyph::FlatPanel,
            Glyph::Guider,
            Glyph::SafetyMonitor,
            Glyph::Switch,
            Glyph::Weather,
            Glyph::Chevron,
            Glyph::ArrowUp,
            Glyph::ArrowDown,
            Glyph::ArrowLeft,
            Glyph::ArrowRight,
        ] {
            glyph(ui, mark, tokens.size.control_icon + 8.0, tokens.color.ink);
        }
    });
}

/// Cards, banners, chips, tree rows and readouts.
fn gallery_containers(ui: &mut egui::Ui) {
    title(ui, TitleLevel::Section, "Cards");
    ui.horizontal_top(|ui| {
        Card::new()
            .title("Camera")
            .show(ui, |ui| ui.label("Cooling"));
        Card::new()
            .title("Mount")
            .variant(CardVariant::Emphasis(Severity::Warning))
            .show(ui, |ui| ui.label("Near the limit"));
        Card::new()
            .title("Selected")
            .selected(true)
            .show(ui, |ui| ui.label("Profile"));
        Card::new()
            .title("Loading")
            .loading(true)
            .show(ui, |ui| ui.label("Waiting"));
    });
    title(ui, TitleLevel::Section, "Banners");
    Banner::new(Severity::Info, "Info banner").show(ui);
    Banner::new(Severity::Success, "Success banner").show(ui);
    Banner::new(Severity::Warning, "Warning banner")
        .action("Retry")
        .dismiss("Dismiss")
        .show(ui);
    Banner::new(Severity::Danger, "Danger banner").show(ui);
    title(ui, TitleLevel::Section, "Chips");
    ui.horizontal_wrapped(|ui| {
        for (status, label) in [
            (Status::Idle, "Idle"),
            (Status::Running, "Running"),
            (Status::Done, "Done"),
            (Status::NeedsYou, "Needs you"),
            (Status::Failed, "Failed"),
            (Status::Offline, "Offline"),
        ] {
            let _ = ui.add(Chip::new(status, label));
        }
        let _ = ui.add(Chip::new(Status::Running, "Connected").clickable(true));
    });
    title(ui, TitleLevel::Section, "Tree rows");
    TreeRow::new(0, "Sequence").expanded(true).show(ui);
    TreeRow::new(1, "Target M 31")
        .expanded(false)
        .selected(true)
        .show(ui);
    TreeRow::new(1, "Take exposures")
        .running(true)
        .state("running")
        .trailing("12 of 40")
        .show(ui);
    TreeRow::new(1, "Dragged row").dragging(true).show(ui);
    ui.add_enabled_ui(false, |ui| TreeRow::new(1, "Disabled row").show(ui));
    TreeRow::new(
        2,
        "A very long instruction name that does not fit into the row and has to be truncated",
    )
    .trailing("trailing text")
    .show(ui);
    title(ui, TitleLevel::Section, "Readouts");
    ui.horizontal_wrapped(|ui| {
        let _ = ui.add(Readout::new("Sensor", "-10.0").unit("C"));
        let _ = ui.add(
            Readout::new("RMS", "0.82")
                .unit("arcsec")
                .state(ReadoutState::Stale)
                .note("2 min old"),
        );
        let _ = ui.add(
            Readout::new("HFR", "4.10")
                .unit("px")
                .state(ReadoutState::Warning),
        );
        let _ = ui.add(Readout::new("ADU", "0").state(ReadoutState::Failed));
    });
}

struct GalleryState {
    texture: Option<egui::TextureHandle>,
    check_on: bool,
    check_off: bool,
    text: String,
    number: f64,
    read_only: String,
    choice: u8,
}

impl Default for GalleryState {
    fn default() -> Self {
        Self {
            texture: None,
            check_on: true,
            check_off: false,
            text: String::new(),
            number: 0.0,
            read_only: "Fixed".to_owned(),
            choice: 0,
        }
    }
}

fn gallery_harness(tokens: &Tokens) -> Harness<'static, GalleryState> {
    let tokens = *tokens;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(720.0, 3000.0))
        .build_ui_state(
            move |ui, state| {
                if !prepare(ui.ctx(), &tokens) {
                    return;
                }
                super::components::track_focus_modality(ui.ctx());
                egui::Frame::new()
                    .fill(tokens.color.surface)
                    .inner_margin(16)
                    .show(ui, |ui| gallery(ui, state));
            },
            GalleryState::default(),
        );
    harness.run();
    harness
}

#[test]
fn gallery_components_expose_role_and_name() {
    let harness = gallery_harness(&resolve(Theme::Day, 1.0, Density::Auto));
    for label in [
        "Start",
        "Refresh",
        "Abort exposure",
        "Details",
        "Saving",
        "Help",
    ] {
        harness.get_by_role_and_label(Role::Button, label);
    }
    let disabled = harness.get_by_role_and_label(Role::Button, "Start disabled");
    assert!(disabled.accesskit_node().is_disabled());
    harness.get_by_role_and_label(Role::Button, "Connected");
    for label in ["Idle", "Failed", "Info banner", "Danger banner"] {
        harness.get_by_label(label);
    }
    harness.get_by_label("Take exposures, running");
    let selected = harness.get_by_label("Target M 31");
    assert_eq!(
        selected.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    harness.get_by_label("Sensor -10.0 C");
    harness.get_by_label("RMS 0.82 arcsec, 2 min old");
    // Fields are labelled by their visible label.
    let field = harness.get_by_role_and_label(Role::TextInput, "Target name");
    assert!(!field.accesskit_node().is_disabled());
    harness.get_by_label("Exposure");
}

#[test]
fn tab_shows_the_focus_ring_and_moves_focus() {
    let mut harness = gallery_harness(&resolve(Theme::Dark, 1.0, Density::Auto));
    harness.key_press(egui::Key::Tab);
    harness.run();
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Start")
            .is_focused()
    );
    assert!(super::components::focus_visible(&harness.ctx));
    harness.key_press(egui::Key::Tab);
    harness.run();
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Refresh")
            .is_focused()
    );
}

#[test]
fn tree_row_toggles_with_arrow_keys() {
    let mut toggled = Vec::new();
    {
        let mut harness = Harness::new_ui_state(
            |ui, toggled: &mut Vec<bool>| {
                if !prepare(ui.ctx(), &resolve(Theme::Dark, 1.0, Density::Auto)) {
                    return;
                }
                let row = TreeRow::new(0, "Row").expanded(false).show(ui);
                if row.toggled {
                    toggled.push(true);
                }
            },
            Vec::new(),
        );
        harness.run();
        harness.get_by_label("Row").focus();
        harness.run();
        harness.key_press(egui::Key::ArrowRight);
        harness.run();
        toggled.extend(harness.state().iter().copied());
    }
    assert_eq!(toggled, vec![true]);
}

/// Render `harness` when a GPU adapter exists; `None` skips pixel checks on machines without one.
fn render(harness: &mut Harness<'_, GalleryState>) -> Option<image::RgbaImage> {
    // The wgpu renderer panics when the machine has no adapter.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| harness.render())) {
        Ok(Ok(image)) => Some(image),
        Ok(Err(error)) => {
            eprintln!("skipping pixel check: {error}");
            None
        }
        Err(_) => {
            eprintln!("skipping pixel check: no GPU adapter");
            None
        }
    }
}

#[test]
fn night_gallery_paints_only_red_pixels() {
    for ceiling in [0.4, 1.0] {
        let mut harness = gallery_harness(&resolve(Theme::Night, ceiling, Density::Auto));
        let Some(image) = render(&mut harness) else {
            return;
        };
        let leaks = image
            .pixels()
            .filter(|pixel| pixel.0[1] != 0 || pixel.0[2] != 0)
            .count();
        assert_eq!(leaks, 0, "{leaks} pixels with green or blue at {ceiling}");
    }
}

#[test]
fn gallery_snapshots() {
    let options = egui_kittest::SnapshotOptions::new().threshold(1.5_f32);
    let mut results = egui_kittest::SnapshotResults::new();
    for theme in THEMES {
        for density in [Density::Comfortable, Density::Field] {
            let mut harness = gallery_harness(&resolve(theme, 1.0, density));
            if render(&mut harness).is_none() {
                return;
            }
            let name = format!("gallery_{theme:?}_{density:?}").to_lowercase();
            results.add(harness.try_snapshot_options(&name, &options));
        }
    }
    for theme in THEMES {
        let tokens = resolve(theme, 1.0, Density::Auto);
        let mut harness = Harness::builder()
            .with_size(egui::vec2(720.0, 360.0))
            .build_ctx(move |ctx| {
                if !prepare(ctx, &tokens) {
                    return;
                }
                egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                    ui.label("Parent screen");
                });
                Dialog::new("gallery-dialog", DialogSize::Small, "Abort the exposure?").show(
                    ctx,
                    |ui, first| {
                        ui.label("The frame in progress is lost.");
                        ui.add_space(tokens.space.section);
                        dialog_actions(
                            ui,
                            Button::danger("Abort exposure"),
                            Button::secondary("Keep running"),
                            first,
                        )
                    },
                );
            });
        harness.run();
        let name = format!("dialog_{theme:?}").to_lowercase();
        results.add(harness.try_snapshot_options(&name, &options));
    }
}

#[test]
fn dialog_starts_on_the_safe_action() {
    let mut harness = Harness::builder().build_ctx(|ctx| {
        if !prepare(ctx, &resolve(Theme::Day, 1.0, Density::Auto)) {
            return;
        }
        Dialog::new("focus-dialog", DialogSize::Small, "Confirm").show(ctx, |ui, first| {
            dialog_actions(
                ui,
                Button::danger("Delete"),
                Button::secondary("Keep"),
                first,
            )
        });
    });
    harness.run();
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Keep")
            .is_focused()
    );
}

#[test]
fn long_form_keeps_close_focused_and_visible() {
    let mut harness = Harness::builder().build_ctx(|ctx| {
        if !prepare(ctx, &resolve(Theme::Night, 1.0, Density::Auto)) {
            return;
        }
        Dialog::new("long-form", DialogSize::Medium, "Setup").form(ctx, "Close", |ui| {
            for n in 0..60 {
                ui.label(format!("Field {n}"));
            }
        });
    });
    harness.set_size(egui::vec2(810.0, 550.0));
    harness.run();
    let close = harness.get_by_role_and_label(Role::Button, "Close");
    assert!(close.is_focused());
    assert!(harness.ctx.content_rect().contains_rect(close.rect()));
}

#[test]
fn disabled_line_is_visible_but_weaker_than_the_control_line() {
    for theme in [Theme::Day, Theme::Dark] {
        let c = resolve(theme, 1.0, Density::Auto).color;
        let disabled = contrast(c.disabled_line, c.raised);
        let enabled = contrast(c.line, c.raised);
        assert!(
            disabled >= 2.0,
            "{theme:?}: disabled_line on raised is {disabled:.2}:1"
        );
        assert!(
            disabled < enabled,
            "{theme:?}: disabled {disabled:.2}:1 is not below line {enabled:.2}:1"
        );
    }
}

#[test]
fn disabled_buttons_keep_a_visible_boundary_in_every_theme() {
    use super::components::tests_support::look;
    for theme in THEMES {
        let tokens = resolve(theme, 1.0, Density::Auto);
        for kind in [
            ButtonKind::Primary,
            ButtonKind::Secondary,
            ButtonKind::Danger,
        ] {
            let (fill, stroke, _) = look(kind, &tokens, false, false, false);
            assert_eq!(stroke, tokens.color.disabled_line, "{theme:?} {kind:?}");
            assert_eq!(fill, Color32::TRANSPARENT);
            if theme != Theme::Night {
                assert!(contrast(stroke, tokens.color.raised) >= 2.0);
            }
        }
    }
}

#[test]
fn check_label_wraps_at_words_and_the_row_keeps_the_hit_height() {
    for density in [Density::Comfortable, Density::Field] {
        let tokens = resolve(Theme::Day, 1.0, density);
        let mut checked = false;
        let mut harness = Harness::builder()
            .with_size(egui::vec2(400.0, 300.0))
            .build_ui(move |ui| {
                if !prepare(ui.ctx(), &tokens) {
                    return;
                }
                ui.set_width(200.0);
                let _ = ui.add(Check::new(
                    &mut checked,
                    "Apply the focus offset of the filter to the focuser whenever the wheel moves to another slot",
                ));
            });
        harness.run();
        harness.run();
        let row = harness
            .get_by_label("Apply the focus offset of the filter to the focuser whenever the wheel moves to another slot")
            .rect();
        assert!((row.width() - 200.0).abs() < 1.0, "{row:?}");
        assert!(row.height() >= tokens.size.hit_min, "{row:?}");
        // Wrapped: more than one line of body text, so taller than the single-line row.
        assert!(row.height() > tokens.size.hit_min, "{density:?}: {row:?}");
    }
}

/// The cooling row of the capture page: the dew heater took a row of its own.
#[test]
fn check_stands_beside_other_controls_in_a_row_that_wraps() {
    let tokens = resolve(Theme::Night, 1.0, Density::Auto);
    let mut checked = false;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(500.0, 300.0))
        .build_ui(move |ui| {
            if !prepare(ui.ctx(), &tokens) {
                return;
            }
            ui.horizontal_wrapped(|ui| {
                let _ = ui.add(Button::secondary("Before"));
                let _ = ui.add(Check::new(&mut checked, "Dew heater"));
                let _ = ui.add(Button::secondary("After"));
            });
        });
    harness.run();
    harness.run();
    let [before, check, after] =
        ["Before", "Dew heater", "After"].map(|label| harness.get_by_label(label).rect());
    assert!(before.right() < check.left() && check.right() < after.left());
    assert!(before.y_range().contains(check.center().y), "{check:?}");
    assert!(before.y_range().contains(after.center().y), "{after:?}");
}

#[test]
fn check_toggles_with_space() {
    let mut harness = Harness::new_ui_state(
        |ui, checked: &mut bool| {
            if !prepare(ui.ctx(), &resolve(Theme::Dark, 1.0, Density::Auto)) {
                return;
            }
            let _ = ui.add(Check::new(checked, "Option"));
        },
        false,
    );
    harness.run();
    harness.get_by_label("Option").focus();
    harness.run();
    harness.key_press(egui::Key::Space);
    harness.run();
    assert!(*harness.state());
}

#[test]
fn new_components_expose_roles_and_names() {
    let harness = gallery_harness(&resolve(Theme::Day, 1.0, Density::Auto));
    harness.get_by_label("Apply focus offset");
    harness.get_by_label("ASI294MC Pro, Connected");
    let selected = harness.get_by_label("EQ6-R, Not connected");
    assert_eq!(
        selected.accesskit_node().toggled(),
        Some(egui::accesskit::Toggled::True)
    );
    assert!(
        !harness
            .get_all_by_label("Step 3")
            .collect::<Vec<_>>()
            .is_empty()
    );
}

#[test]
fn size_tokens_match_the_redesign_plan() {
    let comfortable = resolve(Theme::Day, 1.0, Density::Comfortable).size;
    let field = resolve(Theme::Day, 1.0, Density::Field).size;
    assert_eq!(
        [
            comfortable.device_list_width,
            comfortable.device_list_width_compact,
            comfortable.dpad_cell,
            comfortable.thumb,
            comfortable.plot_height,
            comfortable.live_min_width
        ],
        [240.0, 200.0, 56.0, 96.0, 280.0, 440.0]
    );
    assert_eq!(
        [
            field.device_list_width,
            field.device_list_width_compact,
            field.dpad_cell,
            field.thumb,
            field.plot_height,
            field.live_min_width
        ],
        [280.0, 232.0, 72.0, 112.0, 320.0, 440.0]
    );
}

#[test]
fn device_menu_grows_after_a_short_scan() {
    #[derive(Default)]
    struct Menu {
        count: usize,
        selected: usize,
        button: Option<egui::Response>,
    }

    for (theme, offset) in THEMES.into_iter().zip([0., 390., 0.]) {
        let tokens = resolve(theme, 1.0, Density::Comfortable);
        let minimum = tokens.size.control_height * 5.;
        let mut h = Harness::builder().with_size([810., 550.]).build_ui_state(
            move |ui, menu: &mut Menu| {
                if !prepare(ui.ctx(), &tokens) {
                    return;
                }
                ui.add_space(offset);
                let names = [
                    "Camera A", "Camera B", "Camera C", "Camera D", "Camera E", "Camera F",
                ];
                let groups = [
                    ChoiceGroup {
                        heading: None,
                        items: vec![ChoiceItem {
                            value: 0,
                            label: "No device",
                            unavailable: None,
                        }],
                    },
                    ChoiceGroup {
                        heading: Some("ASCOM"),
                        items: names
                            .iter()
                            .take(menu.count)
                            .enumerate()
                            .map(|(i, label)| ChoiceItem {
                                value: i + 1,
                                label,
                                unavailable: None,
                            })
                            .collect(),
                    },
                ];
                menu.button =
                    Some(Field::new("Device").choice_grouped(ui, &mut menu.selected, &groups));
            },
            Menu::default(),
        );
        h.run_steps(5);
        for count in [1, 6] {
            h.state_mut().count = count;
            h.run_steps(2);
            let id = h.state().button.as_ref().unwrap().id.with("popup");
            egui::Popup::open_id(&h.ctx, id);
            h.run_steps(5);
            let rect = h.ctx.memory(|m| m.area_rect(id)).unwrap();
            if count == 6 {
                assert!(rect.height() >= minimum, "{theme:?}: {rect:?}");
                assert!(rect.top() >= 0. && rect.bottom() <= 550.);
                let last = h.get_by_label("Camera F");
                assert!(rect.contains(last.rect().center()));
                last.click();
                h.run_steps(3);
                assert_eq!(h.state().selected, 6);
            }
            egui::Popup::close_id(&h.ctx, id);
        }
    }
}

/// The buttons of a banner leave the text at least a readable column, or go below it.
#[test]
fn a_narrow_banner_keeps_its_text_readable() {
    let text = "The mount and the profile have different sites, 2 km apart";
    for theme in THEMES {
        for (width, below) in [(300.0, true), (360.0, true), (900.0, false)] {
            let mut h = Harness::builder()
                .with_size(egui::vec2(width, 400.0))
                .build_ui(move |ui| {
                    theme.apply(ui.ctx());
                    Banner::new(Severity::Warning, text)
                        .action("Send to the mount")
                        .dismiss("Take from the mount")
                        .show(ui);
                });
            h.run_steps(4);
            let label = h.get_by_label(text).rect();
            let button = h.get_by_label("Send to the mount").rect();
            assert!(label.width() >= 180.0, "{theme:?} {width}: {label:?}");
            assert_eq!(button.top() >= label.bottom(), below, "{theme:?} {width}");
            for name in ["Send to the mount", "Take from the mount"] {
                assert!(h.get_by_label(name).rect().right() <= width, "{name}");
            }
        }
    }
}

/// Windows in light mode reports it with the first frame. The text sizes must survive that, or
/// the app ends before its window appears.
#[test]
fn the_text_styles_do_not_depend_on_the_mode_of_the_system() {
    for theme in THEMES {
        for system in [egui::Theme::Light, egui::Theme::Dark] {
            let ctx = egui::Context::default();
            apply_tokens(&ctx, &resolve(theme, 1.0, Density::Auto), true);
            for _ in 0..2 {
                let input = egui::RawInput {
                    system_theme: Some(system),
                    ..egui::RawInput::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    ui.label(
                        egui::RichText::new("Ferrosky")
                            .text_style(egui::TextStyle::Name(fonts::style::SECTION.into())),
                    );
                });
                output.textures_delta.clear();
            }
        }
    }
}
