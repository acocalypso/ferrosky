// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Tolerant sexagesimal parsing for the text answers of Cartes du Ciel.
//!
//! Cartes du Ciel separates the fields with letters, colons or a character that arrives as `?`
//! (a degree sign in the wrong encoding), so the parser only looks at the numbers.

/// The unsigned decimal numbers in `text`, in order.
pub(crate) fn numbers(text: &str) -> Vec<f64> {
    let mut found = Vec::new();
    let mut current = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() || (c == '.' && !current.is_empty() && !current.contains('.')) {
            current.push(c);
        } else if !current.is_empty() {
            found.extend(current.trim_end_matches('.').parse::<f64>());
            current.clear();
        }
    }
    if !current.is_empty() {
        found.extend(current.trim_end_matches('.').parse::<f64>());
    }
    found
}

/// Up to three fields (hours or degrees, minutes, seconds) as a decimal value of the first unit.
/// A leading `-` makes the result negative. `None` without any number.
pub(crate) fn sexagesimal(text: &str) -> Option<f64> {
    let fields = numbers(text);
    let first = *fields.first()?;
    let minutes = fields.get(1).copied().unwrap_or(0.0);
    let seconds = fields.get(2).copied().unwrap_or(0.0);
    let value = first + minutes / 60.0 + seconds / 3600.0;
    Some(if text.trim_start().starts_with('-') {
        -value
    } else {
        value
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_separator_style() {
        assert_eq!(numbers("12h34m56.5s"), vec![12.0, 34.0, 56.5]);
        assert_eq!(numbers("12:34:56"), vec![12.0, 34.0, 56.0]);
        assert_eq!(numbers("+05??30??00??"), vec![5.0, 30.0, 0.0]);
        assert_eq!(numbers("abc").len(), 0);
    }

    #[test]
    fn converts_with_sign() {
        assert!((sexagesimal("+12d30m00s").unwrap() - 12.5).abs() < 1e-12);
        assert!((sexagesimal("-05d15m").unwrap() + 5.25).abs() < 1e-12);
        assert!((sexagesimal("520m").unwrap() - 520.0).abs() < 1e-12);
        assert_eq!(sexagesimal("none"), None);
    }
}
