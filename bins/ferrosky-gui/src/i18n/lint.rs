// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Rust source scanner for the localization checks.
//!
//! This file is the single home of the "hardcoded UI text" heuristic. It is compiled twice: into
//! the GUI's localization tests (`src/i18n/tests.rs`) and into `cargo xtask i18n-migrate`
//! (`xtask/src/i18n.rs` includes it with `#[path]`). It therefore uses `std` only.
//!
//! The scanner masks comments and the contents of string literals so that searches only match
//! code, parses Rust string literals with their escapes, finds `Language::label(english, german)`
//! calls, and reports string literals with words in calls that put text on screen.

use std::ops::Range;

/// Calls whose string arguments end up on screen.
///
/// Entries starting with `.` are methods; the others must not follow an identifier character, so
/// `RichText::new(` also matches `egui::RichText::new(`.
pub const UI_CALLS: &[&str] = &[
    ".label(",
    ".colored_label(",
    ".heading(",
    ".button(",
    ".small_button(",
    ".on_hover_text(",
    ".on_disabled_hover_text(",
    ".on_hover_text_at_pointer(",
    ".hint_text(",
    ".checkbox(",
    ".radio(",
    ".radio_value(",
    ".selectable_label(",
    ".selectable_value(",
    ".toggle_value(",
    ".text(",
    ".title(",
    ".note(",
    ".help(",
    ".hint(",
    ".error(",
    ".action(",
    ".dismiss(",
    ".trailing(",
    ".accessible_name(",
    ".x_axis_label(",
    ".y_axis_label(",
    "RichText::new(",
    "Label::new(",
    "Button::new(",
    "Button::primary(",
    "Button::secondary(",
    "Button::danger(",
    "Button::quiet(",
    "Button::selectable(",
    "SelectableLabel::new(",
    "Checkbox::new(",
    "Chip::new(",
    "Banner::new(",
    "Readout::new(",
    "Field::new(",
    "TreeRow::new(",
    "CollapsingHeader::new(",
    "Dialog::new(",
    "Window::new(",
    "Points::new(",
    "Line::new(",
    "VLine::new(",
    "HLine::new(",
    "BarChart::new(",
    "WidgetInfo::labeled(",
    "title(",
    "add_series(",
];

/// Words that may stay literal in UI calls: units, axis names, acronyms and product names that
/// read the same in every supported language.
pub const EXEMPT_WORDS: &[&str] = &[
    "px", "arcsec", "arcmin", "ms", "min", "mm", "nm", "kB", "MB", "GB", "RA", "Dec", "DEC", "Alt",
    "Az", "SNR", "HFD", "HFR", "FWHM", "RMS", "ADU", "PHD", "Ferrosky", "NINA", "ASCOM", "Alpaca",
    "INDI", "FITS", "XISF", "JPEG", "PNG", "TIFF", "USB", "UTC", "ID", "dx", "dy",
];

/// One `X.label("english", "german")` call (`Language::label`, two arguments).
pub struct LabelCall {
    /// Byte range from the `.` of `.label(` to after the closing parenthesis.
    pub span: Range<usize>,
    /// 1-based line of `.label(`.
    pub line: usize,
    /// The decoded English and German text when both arguments are plain string literals.
    pub literals: Option<(String, String)>,
    /// The call sits inside the arguments of `format!` or a similar formatting macro.
    pub in_format: bool,
}

/// A string literal with words in a UI call.
pub struct Finding {
    /// 1-based line of the literal.
    pub line: usize,
    /// The decoded literal.
    pub text: String,
}

/// Replace comments and string or char literal contents with spaces (newlines kept), so byte
/// offsets stay valid and searches match code only. Quotes of string literals are kept.
#[must_use]
pub fn mask(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = find_byte(b, i, b'\n');
                blank(&mut out, i..end);
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0usize;
                let mut j = i;
                while j < b.len() {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        depth += 1;
                        j += 2;
                    } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                        depth -= 1;
                        j += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                blank(&mut out, i..j.min(b.len()));
                i = j;
            }
            b'"' => {
                let end = string_end(b, i + 1);
                blank(&mut out, i + 1..end.saturating_sub(1).max(i + 1));
                i = end;
            }
            b'r' if raw_start(b, i).is_some() => {
                let (hashes, quote) = raw_start(b, i).unwrap_or((0, i));
                let end = raw_end(b, quote + 1, hashes);
                blank(
                    &mut out,
                    quote + 1..end.saturating_sub(1 + hashes).max(quote + 1),
                );
                i = end;
            }
            b'\'' => i = char_literal(b, i, &mut out),
            _ => i += 1,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn blank(out: &mut [u8], range: Range<usize>) {
    for byte in &mut out[range] {
        if *byte != b'\n' {
            *byte = b' ';
        }
    }
}

fn find_byte(b: &[u8], from: usize, needle: u8) -> usize {
    b[from..]
        .iter()
        .position(|&c| c == needle)
        .map_or(b.len(), |p| from + p)
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Index after the closing quote of a normal string whose content starts at `from`.
fn string_end(b: &[u8], from: usize) -> usize {
    let mut j = from;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => return j + 1,
            _ => j += 1,
        }
    }
    b.len()
}

/// `r"`, `r#"`, `br"`: the number of hashes and the index of the opening quote.
fn raw_start(b: &[u8], i: usize) -> Option<(usize, usize)> {
    let before = i.checked_sub(1).map(|p| b[p]);
    let prefix_ok = match before {
        None => true,
        Some(b'b') => i < 2 || !is_ident(b[i - 2]),
        Some(c) => !is_ident(c),
    };
    if !prefix_ok {
        return None;
    }
    let mut j = i + 1;
    while b.get(j) == Some(&b'#') {
        j += 1;
    }
    (b.get(j) == Some(&b'"')).then_some((j - i - 1, j))
}

fn raw_end(b: &[u8], from: usize, hashes: usize) -> usize {
    let mut j = from;
    while j < b.len() {
        if b[j] == b'"'
            && b.len() >= j + 1 + hashes
            && b[j + 1..j + 1 + hashes].iter().all(|&c| c == b'#')
        {
            return j + 1 + hashes;
        }
        j += 1;
    }
    b.len()
}

/// Skip a char literal (masking its content) or a lifetime; returns the next index.
fn char_literal(b: &[u8], i: usize, out: &mut [u8]) -> usize {
    match b.get(i + 1) {
        Some(b'\\') => {
            // Skip the escaped character itself, so `'\''` ends at the last quote.
            let end = find_byte(b, (i + 3).min(b.len()), b'\'');
            blank(out, i + 1..end);
            end + 1
        }
        Some(&c) => {
            let width = utf8_width(c);
            if b.get(i + 1 + width) == Some(&b'\'') {
                blank(out, i + 1..i + 1 + width);
                i + 2 + width
            } else {
                i + 1
            }
        }
        None => i + 1,
    }
}

fn utf8_width(lead: u8) -> usize {
    match lead {
        0xF0..=0xFF => 4,
        0xE0..=0xEF => 3,
        0xC0..=0xDF => 2,
        _ => 1,
    }
}

/// 1-based line number of a byte offset.
#[must_use]
pub fn line_of(src: &str, offset: usize) -> usize {
    src[..offset.min(src.len())].matches('\n').count() + 1
}

/// Parse the Rust string literal (`"…"` or `r#"…"#`) starting at `start`; returns the decoded text
/// and the index after it. Byte strings and other tokens give `None`.
#[must_use]
pub fn parse_literal(src: &str, start: usize) -> Option<(String, usize)> {
    let b = src.as_bytes();
    match *b.get(start)? {
        b'"' => {
            let end = string_end(b, start + 1);
            let body = src.get(start + 1..end.checked_sub(1)?)?;
            Some((unescape(body)?, end))
        }
        b'r' => {
            let (hashes, quote) = raw_start(b, start)?;
            let end = raw_end(b, quote + 1, hashes);
            let body = src.get(quote + 1..end.checked_sub(1 + hashes)?)?;
            Some((body.to_owned(), end))
        }
        _ => None,
    }
}

fn unescape(body: &str) -> Option<String> {
    let mut out = String::with_capacity(body.len());
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '0' => out.push('\0'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            '\'' => out.push('\''),
            'x' => {
                let hex: String = [chars.next()?, chars.next()?].iter().collect();
                out.push(char::from(u8::from_str_radix(&hex, 16).ok()?));
            }
            'u' => {
                if chars.next()? != '{' {
                    return None;
                }
                let mut hex = String::new();
                loop {
                    match chars.next()? {
                        '}' => break,
                        '_' => {}
                        h => hex.push(h),
                    }
                }
                out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
            }
            '\n' | '\r' => {
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// The argument spans (untrimmed) of the call whose `(` is at `open`, and the index after `)`.
#[must_use]
pub fn call_args(masked: &str, open: usize) -> Option<(Vec<Range<usize>>, usize)> {
    let b = masked.as_bytes();
    let mut depth = 0usize;
    let mut args = Vec::new();
    let mut start = open + 1;
    for (j, &c) in b.iter().enumerate().skip(open) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    if !masked[start..j].trim().is_empty() {
                        args.push(start..j);
                    }
                    return Some((args, j + 1));
                }
            }
            b',' if depth == 1 => {
                args.push(start..j);
                start = j + 1;
            }
            _ => {}
        }
    }
    None
}

/// Decode an argument span that holds exactly one string literal.
#[must_use]
pub fn literal_arg(src: &str, span: &Range<usize>) -> Option<String> {
    let text = &src[span.clone()];
    let start = span.start + (text.len() - text.trim_start().len());
    let end = span.end - (text.len() - text.trim_end().len());
    let (value, after) = parse_literal(src, start)?;
    (after == end).then_some(value)
}

/// Byte ranges of items behind `#[cfg(test)]` (test modules, test-only functions).
#[must_use]
pub fn test_regions(masked: &str) -> Vec<Range<usize>> {
    let b = masked.as_bytes();
    let mut regions = Vec::new();
    let mut from = 0;
    while let Some(found) = masked[from..].find("#[cfg(test)]") {
        let start = from + found;
        let mut j = start + "#[cfg(test)]".len();
        let mut end = b.len();
        while j < b.len() {
            match b[j] {
                b';' => {
                    end = j + 1;
                    break;
                }
                b'{' => {
                    end = call_args(masked, j).map_or(b.len(), |(_, after)| after);
                    break;
                }
                _ => j += 1,
            }
        }
        regions.push(start..end);
        from = end.max(start + 1);
    }
    regions
}

/// Whether `pos` lies inside the arguments of `format!`, `write!` or another formatting macro.
fn in_format_macro(masked: &str, pos: usize) -> bool {
    const MACROS: &[&str] = &[
        "format!",
        "format_args!",
        "write!",
        "writeln!",
        "print!",
        "println!",
        "eprint!",
        "eprintln!",
        "panic!",
    ];
    let b = masked.as_bytes();
    let mut stack: Vec<bool> = Vec::new();
    for (j, &c) in b.iter().enumerate().take(pos) {
        match c {
            b'(' | b'[' | b'{' => {
                let head = masked[..j].trim_end();
                let macro_call = MACROS.iter().any(|m| {
                    head.ends_with(m)
                        && head.as_bytes()[..head.len() - m.len()]
                            .last()
                            .is_none_or(|&p| !is_ident(p))
                });
                stack.push(macro_call);
            }
            b')' | b']' | b'}' => {
                stack.pop();
            }
            _ => {}
        }
    }
    stack.into_iter().any(|m| m)
}

/// Every `X.label(a, b)` call with exactly two arguments (`Language::label`).
#[must_use]
pub fn label_calls(src: &str) -> Vec<LabelCall> {
    let masked = mask(src);
    let mut calls = Vec::new();
    let mut from = 0;
    while let Some(found) = masked[from..].find(".label(") {
        let start = from + found;
        let open = start + ".label".len();
        from = open;
        let Some((args, end)) = call_args(&masked, open) else {
            continue;
        };
        if args.len() != 2 {
            continue;
        }
        let literals = literal_arg(src, &args[0]).zip(literal_arg(src, &args[1]));
        calls.push(LabelCall {
            span: start..end,
            line: line_of(src, start),
            literals,
            in_format: in_format_macro(&masked, start),
        });
    }
    calls
}

/// Whether a literal shown on screen holds words that need translating.
#[must_use]
pub fn is_user_text(text: &str) -> bool {
    let identifier_like = !text.is_empty()
        && text.chars().all(|c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.' | ':' | '#')
        });
    if identifier_like {
        return false;
    }
    let mut stripped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
            }
            '{' => {
                for inner in chars.by_ref() {
                    if inner == '}' {
                        break;
                    }
                }
            }
            _ => stripped.push(c),
        }
    }
    stripped
        .split(|c: char| !c.is_alphabetic())
        .any(|word| word.chars().count() >= 2 && !EXEMPT_WORDS.contains(&word))
}

/// String literals with words inside UI calls, outside `#[cfg(test)]` items and outside
/// `Language::label` calls (those are reported by [`label_calls`]).
#[must_use]
pub fn ui_literals(src: &str) -> Vec<Finding> {
    let masked = mask(src);
    let b = masked.as_bytes();
    let mut skip = test_regions(&masked);
    skip.extend(label_calls(src).into_iter().map(|call| call.span));
    let mut seen = std::collections::BTreeSet::new();
    let mut findings = Vec::new();
    for call in UI_CALLS {
        let mut from = 0;
        while let Some(found) = masked[from..].find(call) {
            let start = from + found;
            from = start + call.len();
            if !call.starts_with('.')
                && start
                    .checked_sub(1)
                    .is_some_and(|p| is_ident(b[p]) || b[p] == b'.')
            {
                continue;
            }
            if skip.iter().any(|r| r.contains(&start)) {
                continue;
            }
            let Some((_, end)) = call_args(&masked, start + call.len() - 1) else {
                continue;
            };
            let mut j = start + call.len();
            while j < end {
                if b[j] != b'"' {
                    j += 1;
                    continue;
                }
                let mut lit = j;
                while lit > 0 && b[lit - 1] == b'#' {
                    lit -= 1;
                }
                if lit > 0 && b[lit - 1] == b'r' {
                    lit -= 1;
                }
                let begin = if lit < j && src.as_bytes()[lit] == b'r' {
                    lit
                } else {
                    j
                };
                let Some((text, after)) = parse_literal(src, begin) else {
                    j += 1;
                    continue;
                };
                if !skip.iter().any(|r| r.contains(&begin))
                    && is_user_text(&text)
                    && seen.insert(begin)
                {
                    findings.push(Finding {
                        line: line_of(src, begin),
                        text,
                    });
                }
                j = after;
            }
        }
    }
    findings.sort_by_key(|f| f.line);
    findings
}

/// Message ids passed as literals to `t`, `t_attr`, `tf` or `tr!`, with their 1-based lines.
#[must_use]
pub fn message_ids(src: &str) -> Vec<(usize, String)> {
    let masked = mask(src);
    let mut ids = Vec::new();
    for call in [".t(", ".t_attr(", ".tf(", "tr!("] {
        let mut from = 0;
        while let Some(found) = masked[from..].find(call) {
            let start = from + found;
            from = start + call.len();
            let Some((args, _)) = call_args(&masked, start + call.len() - 1) else {
                continue;
            };
            let arg = if call == "tr!(" {
                args.get(1)
            } else {
                args.first()
            };
            if let Some(id) = arg.and_then(|span| literal_arg(src, span)) {
                ids.push((line_of(src, start), id));
            }
        }
    }
    ids
}

/// Every string literal in the source (decoded), for the unused-message check.
#[must_use]
pub fn all_literals(src: &str) -> Vec<String> {
    let masked = mask(src);
    let b = masked.as_bytes();
    let mut out = Vec::new();
    let mut j = 0;
    while j < b.len() {
        if b[j] == b'"'
            && let Some((text, after)) = parse_literal(src, j)
        {
            out.push(text);
            j = after;
            continue;
        }
        j += 1;
    }
    out
}
