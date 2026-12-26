// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Localized built-in labels from the `sequence` catalogue. Plugin labels and user-defined
//! names stay verbatim.

use crate::ui_preferences::Language;
use ferrosky_sequencer::registry::ItemType;

/// Prefix of item names by registry kind (`camera.coolCamera` is `sequence-item-camera-coolCamera`).
pub(crate) const ITEM_PREFIX: &str = "sequence-item-";
/// Prefix of palette group names by registry group.
pub(crate) const GROUP_PREFIX: &str = "sequence-group-";

pub(super) fn item(item: &ItemType, language: Language) -> &str {
    // Fluent ids cannot hold `.`; build the key on the stack because this runs every frame.
    let mut buffer = [0u8; 96];
    let kind = item.kind.as_bytes();
    let translated = buffer.get_mut(..kind.len()).and_then(|key| {
        for (slot, &byte) in key.iter_mut().zip(kind) {
            *slot = if byte == b'.' { b'-' } else { byte };
        }
        let key = std::str::from_utf8(key).ok()?;
        language.t_dynamic(ITEM_PREFIX, key)
    });
    translated.unwrap_or(&item.display_name)
}

pub(super) fn group(item: &ItemType, language: Language) -> &str {
    let fallback = if item.group_name.trim().is_empty() {
        &item.group
    } else {
        &item.group_name
    };
    language
        .t_dynamic(GROUP_PREFIX, &item.group)
        .unwrap_or(fallback)
}

#[test]
fn every_builtin_kind_and_group_has_a_translation() {
    for entry in ferrosky_sequencer::registry::Registry::builtin().list() {
        for language in Language::ALL {
            assert_ne!(item(entry, language), "", "{}", entry.kind);
            let key = entry.kind.replace('.', "-");
            assert!(
                language.t_dynamic(ITEM_PREFIX, &key).is_some(),
                "{}",
                entry.kind
            );
            assert!(
                language.t_dynamic(GROUP_PREFIX, &entry.group).is_some(),
                "{}",
                entry.group
            );
        }
        assert_eq!(item(entry, Language::English), entry.display_name);
        assert_eq!(group(entry, Language::English), entry.group_name);
    }
}
