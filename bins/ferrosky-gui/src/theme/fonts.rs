// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Embedded typefaces and the text styles of the type scale.
//!
//! IBM Plex Sans is the UI face, IBM Plex Mono sets every changing number, coordinate and log line
//! (egui renders without OpenType features, so tabular figures need a true mono face). Both are
//! SIL OFL 1.1 and ship unmodified in `assets/fonts` with `OFL.txt`. egui's default fonts stay as
//! fallbacks for glyphs Plex lacks and for the icon font.

use super::tokens::Tokens;
use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::sync::Arc;

const SANS_REGULAR: &[u8] = include_bytes!("../../assets/fonts/IBMPlexSans-Regular.ttf");
const SANS_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/IBMPlexSans-Medium.ttf");
const SANS_BOLD: &[u8] = include_bytes!("../../assets/fonts/IBMPlexSans-Bold.ttf");
const MONO_REGULAR: &[u8] = include_bytes!("../../assets/fonts/IBMPlexMono-Regular.ttf");
const MONO_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/IBMPlexMono-Medium.ttf");

/// Family of bold UI text (titles).
pub(crate) const BOLD: &str = "bold";
/// Family of medium UI text (labels on primary actions, emphasis).
pub(crate) const MEDIUM: &str = "medium";

/// Text style names of the type scale beside egui's built-in `Body`, `Button`, `Small`,
/// `Monospace` and `Heading`.
pub(crate) mod style {
    /// Live values, mono face.
    pub(crate) const READOUT: &str = "readout";
    /// Largest heading.
    pub(crate) const DISPLAY: &str = "display";
    /// Area titles (the name predates the token set and is kept for callers).
    pub(crate) const TITLE: &str = "title";
    /// Section titles.
    pub(crate) const SECTION: &str = "section";
    /// Medium-weight label text.
    pub(crate) const LABEL_STRONG: &str = "label-strong";
}

/// Font definitions with the embedded faces. `medium_body` sets body text in the medium weight
/// (Night), so hierarchy survives the single red.
pub(crate) fn definitions(medium_body: bool) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    for (name, data) in [
        ("plex-sans-regular", SANS_REGULAR),
        ("plex-sans-medium", SANS_MEDIUM),
        ("plex-sans-bold", SANS_BOLD),
        ("plex-mono-regular", MONO_REGULAR),
        ("plex-mono-medium", MONO_MEDIUM),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(data)));
    }
    let proportional_fallback = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let monospace_fallback = fonts
        .families
        .get(&FontFamily::Monospace)
        .cloned()
        .unwrap_or_default();
    let with = |first: &str, fallback: &[String]| {
        let mut list = vec![first.to_owned()];
        list.extend(fallback.iter().cloned());
        list
    };
    let (body, mono) = if medium_body {
        ("plex-sans-medium", "plex-mono-medium")
    } else {
        ("plex-sans-regular", "plex-mono-regular")
    };
    fonts
        .families
        .insert(FontFamily::Proportional, with(body, &proportional_fallback));
    fonts
        .families
        .insert(FontFamily::Monospace, with(mono, &monospace_fallback));
    fonts.families.insert(
        FontFamily::Name(BOLD.into()),
        with("plex-sans-bold", &proportional_fallback),
    );
    fonts.families.insert(
        FontFamily::Name(MEDIUM.into()),
        with(
            if medium_body {
                "plex-sans-bold"
            } else {
                "plex-sans-medium"
            },
            &proportional_fallback,
        ),
    );
    fonts
}

/// Install the fonts on `ctx` when the weight set changed (the comparison inside
/// `Context::set_fonts` hashes the whole TTF data, so it is skipped here).
pub(crate) fn install(ctx: &egui::Context, medium_body: bool) {
    let id = egui::Id::unique("ferrosky.fonts.medium_body");
    let current = ctx.data(|data| data.get_temp::<bool>(id));
    if current != Some(medium_body) {
        ctx.set_fonts(definitions(medium_body));
        ctx.data_mut(|data| data.insert_temp(id, medium_body));
    }
}

/// Text styles of the type scale for `tokens`.
pub(crate) fn text_styles(tokens: &Tokens) -> std::collections::BTreeMap<TextStyle, FontId> {
    let t = tokens.text;
    let bold = FontFamily::Name(BOLD.into());
    let medium = FontFamily::Name(MEDIUM.into());
    [
        (TextStyle::Body, FontId::proportional(t.body)),
        (TextStyle::Button, FontId::proportional(t.label)),
        (TextStyle::Small, FontId::proportional(t.caption)),
        (TextStyle::Monospace, FontId::monospace(t.body)),
        (TextStyle::Heading, FontId::new(t.display, bold.clone())),
        (
            TextStyle::Name(style::READOUT.into()),
            FontId::monospace(t.readout),
        ),
        (
            TextStyle::Name(style::DISPLAY.into()),
            FontId::new(t.display, bold.clone()),
        ),
        (
            TextStyle::Name(style::TITLE.into()),
            FontId::new(t.title, bold.clone()),
        ),
        (
            TextStyle::Name(style::SECTION.into()),
            FontId::new(t.section, bold),
        ),
        (
            TextStyle::Name(style::LABEL_STRONG.into()),
            FontId::new(t.label, medium),
        ),
    ]
    .into_iter()
    .collect()
}
