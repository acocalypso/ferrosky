// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guard for redesign Slice 6: outside `src/theme/`, spacing, radii, strokes, type sizes and
//! colours come from the tokens, and status uses the semantic roles (D2), never a free value.
//!
//! The scan reuses the localization scanner (`crate::i18n::lint`): comments and string contents
//! are masked, and `#[cfg(test)]` items and test-only files are skipped, because test fixtures
//! (synthetic pixels, forced series colours) are data, not interface styling.

use crate::i18n::{lint, tests as i18n_tests};
use std::fmt::Write as _;

/// Calls whose first argument must not be a numeric literal: the value belongs to a token.
const NUMERIC_CALLS: &[&str] = &[
    "add_space(",
    "CornerRadius::same(",
    "Stroke::new(",
    "FontId::proportional(",
    "FontId::monospace(",
    "FontId::new(",
    "Margin::same(",
    "Margin::symmetric(",
    ".size(",
    ".desired_width(",
];

/// Calls and names that bypass a shared component or token, with the reason shown on a hit.
const BANNED: &[(&str, &str)] = &[
    (
        ".small_button(",
        "small_button skips the hit size: use Button::secondary",
    ),
    (
        "TextEdit::singleline(",
        "raw text field: use components::input or Field",
    ),
    (
        "ProgressBar::new(",
        "raw progress bar: use components::progress",
    ),
    (
        "error_fg_color",
        "error colour without a glyph: use components::status_text",
    ),
    ("space::", "fixed spacing scale: use theme::space(ui)"),
];

/// Justified exceptions as (file relative to `src`, trimmed source line, reason). Every entry
/// must still match a finding, so the list cannot go stale.
///
/// Empty since Slice 6: image tints go through `Colors::texture_tint`, and pixel buffers are
/// built with `ColorImage` constructors, which the guard does not flag.
const ALLOWED: &[(&str, &str, &str)] = &[];

/// A style literal outside the theme.
#[derive(Debug, PartialEq)]
struct Finding {
    line: usize,
    rule: &'static str,
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Style literals in `src` (already without test regions), with their 1-based lines.
fn findings(src: &str) -> Vec<Finding> {
    let masked = lint::mask(src);
    let mut code = masked.into_bytes();
    for region in lint::test_regions(&String::from_utf8_lossy(&code)) {
        for byte in &mut code[region] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    }
    let code = String::from_utf8_lossy(&code).into_owned();
    let b = code.as_bytes();
    let mut out = Vec::new();
    let mut push = |at: usize, rule| {
        out.push(Finding {
            line: lint::line_of(src, at),
            rule,
        });
    };
    for (at, _) in code.match_indices(".attention") {
        let end = at + ".attention".len();
        if b.get(end).is_none_or(|&c| !is_ident(c)) {
            push(at, "palette attention: use danger, warning or success");
        }
    }
    for call in NUMERIC_CALLS {
        for (at, _) in code.match_indices(call) {
            // A free function or path must not continue an identifier (`my_add_space(`).
            if !call.starts_with('.') && at > 0 && is_ident(b[at - 1]) {
                continue;
            }
            let mut j = at + call.len();
            while b.get(j).is_some_and(u8::is_ascii_whitespace) {
                j += 1;
            }
            if b.get(j)
                .is_some_and(|&c| c.is_ascii_digit() || c == b'-' || c == b'.')
            {
                push(at, "numeric literal where a token belongs");
            }
        }
    }
    for (needle, rule) in BANNED {
        for (at, _) in code.match_indices(needle) {
            if !needle.starts_with('.') && at > 0 && is_ident(b[at - 1]) {
                continue;
            }
            push(at, rule);
        }
    }
    for (at, _) in code.match_indices("Color32::") {
        let rest = &b[at + "Color32::".len()..];
        if rest.starts_with(b"from_") || rest.first().is_some_and(u8::is_ascii_uppercase) {
            push(at, "raw Color32: read a colour role from the tokens");
        }
    }
    out.sort_by_key(|finding| finding.line);
    out
}

#[test]
fn guard_flags_free_style_values() {
    let src = "fn f(ui: &mut Ui, p: Palette) {\n\
        ui.add_space(6.0);\n\
        ui.add_space(tokens.space.stack);\n\
        let s = egui::Stroke::new(\n 1.5_f32, p.accent);\n\
        let c = p.attention;\n\
        let d = p.attention_span;\n\
        let w = egui::Color32::WHITE;\n\
        let g = Color32::from_gray(3);\n\
        let r = RichText::new(\"x\").size(22.0);\n\
        let m = egui::Margin::same(8);\n\
        // ui.add_space(4.0);\n\
        let text = \"add_space(4.0)\";\n\
        my_add_space(3.0);\n\
        ui.small_button(\"x\");\n\
        let e = egui::TextEdit::singleline(&mut s);\n\
        let p = egui::ProgressBar::new(0.5);\n\
        let r = ui.visuals().error_fg_color;\n\
        ui.add_space(theme::space::S);\n\
        let w = e.desired_width(120.0);\n\
    }\n\
    #[cfg(test)]\n\
    mod tests { fn t() { let _ = Color32::RED; ui.add_space(1.0); } }\n";
    let lines: Vec<usize> = findings(src).iter().map(|f| f.line).collect();
    assert_eq!(lines, [2, 4, 6, 8, 9, 10, 11, 15, 16, 17, 18, 19, 20]);
}

#[test]
fn style_values_outside_the_theme_come_from_tokens() {
    let sources = i18n_tests::sources();
    let test_only = i18n_tests::test_only_files(&sources);
    let mut used = vec![false; ALLOWED.len()];
    let mut report = String::new();
    for (name, text) in &sources {
        if name.starts_with("theme/") || name == "theme.rs" || test_only.contains(name) {
            continue;
        }
        let lines: Vec<&str> = text.lines().collect();
        for finding in findings(text) {
            let line = lines.get(finding.line - 1).map_or("", |line| line.trim());
            if let Some(index) = ALLOWED
                .iter()
                .position(|(file, allowed, _)| file == name && *allowed == line)
            {
                used[index] = true;
                continue;
            }
            let _ = writeln!(
                report,
                "src/{name}:{}: {} ({line})",
                finding.line, finding.rule
            );
        }
    }
    for ((file, line, _), used) in ALLOWED.iter().zip(&used) {
        if !used {
            let _ = writeln!(report, "stale allowlist entry: src/{file}: {line}");
        }
    }
    assert!(
        report.is_empty(),
        "style literals outside src/theme/ (use tokens, see DESIGN.md):\n{report}"
    );
}
