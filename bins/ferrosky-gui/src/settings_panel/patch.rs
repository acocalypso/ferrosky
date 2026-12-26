// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Narrow JSON merge patches for edited settings and their undo.

use serde_json::{Map, Value};

/// Return an RFC 7396 patch that changes `before` to `after`.
pub(crate) fn difference(before: &Value, after: &Value) -> Option<Value> {
    if before == after {
        return None;
    }
    let Some(next) = after.as_object() else {
        return Some(after.clone());
    };
    let mut patch = Map::new();
    if let Some(previous) = before.as_object() {
        for key in previous.keys().filter(|key| !next.contains_key(*key)) {
            patch.insert(key.clone(), Value::Null);
        }
    }
    for (key, value) in next {
        if let Some(change) = difference(before.get(key).unwrap_or(&Value::Null), value) {
            patch.insert(key.clone(), change);
        }
    }
    Some(Value::Object(patch))
}

/// Apply an RFC 7396 merge patch to `target`.
pub(crate) fn merge(target: &mut Value, patch: &Value) {
    let Some(changes) = patch.as_object() else {
        *target = patch.clone();
        return;
    };
    if !target.is_object() {
        *target = Value::Object(Map::new());
    }
    if let Some(members) = target.as_object_mut() {
        for (key, change) in changes {
            if change.is_null() {
                members.remove(key);
            } else {
                merge(members.entry(key.clone()).or_insert(Value::Null), change);
            }
        }
    }
}

/// Add a single field patch under its JSON path.
pub(super) fn set_path(root: &mut Value, path: &[String], value: Value) {
    if let Some((key, tail)) = path.split_first() {
        if !root.is_object() {
            *root = Value::Object(Map::new());
        }
        set_path(&mut root[key], tail, value);
    } else {
        *root = value;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn undo_is_a_narrow_patch_and_can_remove_members() {
        let before =
            json!({"site": {"latitudeDeg": 1.0, "timeZone": "UTC"}, "camera": {"binning": 2}});
        let after = json!({
            "site": {"latitudeDeg": 4.0, "timeZone": "UTC", "name": "Field"},
            "camera": {"binning": 2}
        });
        assert_eq!(
            difference(&after, &before),
            Some(json!({"site": {"latitudeDeg": 1.0, "name": null}}))
        );
        assert_eq!(
            difference(&before, &after),
            Some(json!({"site": {"latitudeDeg": 4.0, "name": "Field"}}))
        );
        let mut document = after.clone();
        merge(&mut document, &difference(&after, &before).unwrap());
        assert_eq!(document, before);
    }
}
