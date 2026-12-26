// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! XML of untrusted files. `roxmltree` refuses document type declarations unless asked, so
//! there is no entity expansion and nothing external is loaded.

use roxmltree::{Document, Node, ParsingOptions};

use super::FileError;

const MAX_NODES: u32 = 100_000;

pub(super) fn parse(text: &str) -> Result<Document<'_>, FileError> {
    let options = ParsingOptions {
        nodes_limit: MAX_NODES,
        ..ParsingOptions::default()
    };
    Document::parse_with_options(text, options).map_err(|e| FileError::Unreadable(e.to_string()))
}

/// The first child element of that name. The namespace, the case and the underscore of
/// serialized fields (`_focusOffset`) do not matter.
pub(super) fn child<'a, 'input>(node: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    node.children().find(|c| {
        c.is_element()
            && c.tag_name()
                .name()
                .trim_start_matches('_')
                .eq_ignore_ascii_case(name)
    })
}

/// Trimmed text of a child element, `None` when missing or empty.
pub(super) fn text<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    child(node, name)?
        .text()
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// A finite number in a child element.
pub(super) fn number(node: Node<'_, '_>, name: &str) -> Option<f64> {
    text(node, name)?
        .parse()
        .ok()
        .filter(|v: &f64| v.is_finite())
}

/// An integer in a child element.
pub(super) fn integer(node: Node<'_, '_>, name: &str) -> Option<i64> {
    text(node, name)?.parse().ok()
}

/// `true` or `false` in a child element.
pub(super) fn flag(node: Node<'_, '_>, name: &str) -> Option<bool> {
    text(node, name)?.to_ascii_lowercase().parse().ok()
}

/// Child elements with that name.
pub(super) fn children<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |c| c.is_element() && c.tag_name().name() == name)
}
