// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! RFC 7396 JSON Merge Patch and JSON Pointer helpers.

use serde_json::{Map, Value};

/// Apply `patch` to `target` per RFC 7396.
pub fn merge_patch(target: &mut Value, patch: &Value) {
    if let Value::Object(p) = patch {
        if !target.is_object() {
            *target = Value::Object(Map::new());
        }
        if let Value::Object(t) = target {
            for (k, v) in p {
                if v.is_null() {
                    t.remove(k);
                } else {
                    merge_patch(t.entry(k.clone()).or_insert(Value::Null), v);
                }
            }
        }
    } else {
        *target = patch.clone();
    }
}

fn escape(tok: &str) -> String {
    tok.replace('~', "~0").replace('/', "~1")
}

/// Pointers of the leaves of a merge patch (arrays and scalars are leaves).
pub(crate) fn patch_leaves(patch: &Value, prefix: &str, out: &mut Vec<(String, Value)>) {
    match patch {
        Value::Object(m) if !m.is_empty() => {
            for (k, v) in m {
                patch_leaves(v, &format!("{prefix}/{}", escape(k)), out);
            }
        }
        _ => out.push((prefix.to_owned(), patch.clone())),
    }
}

/// Build a patch document that sets the node at `pointer` to `leaf`.
pub(crate) fn nest(pointer: &str, leaf: Value) -> Value {
    let mut v = leaf;
    for tok in pointer
        .split('/')
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let mut m = Map::new();
        m.insert(tok.replace("~1", "/").replace("~0", "~"), v);
        v = Value::Object(m);
    }
    v
}

/// Pointers of the nodes that differ between `old` and `new` (objects are descended).
pub(crate) fn diff_pointers(old: &Value, new: &Value, prefix: &str, out: &mut Vec<String>) {
    if old == new {
        return;
    }
    if let (Value::Object(a), Value::Object(b)) = (old, new) {
        let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
        keys.sort();
        keys.dedup();
        for k in keys {
            let p = format!("{prefix}/{}", escape(k));
            match (a.get(k), b.get(k)) {
                (Some(x), Some(y)) => diff_pointers(x, y, &p, out),
                _ => out.push(p),
            }
        }
    } else {
        out.push(prefix.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rfc7396_examples() {
        let mut t = json!({"a":"b","c":{"d":"e","f":"g"}});
        merge_patch(&mut t, &json!({"a":"z","c":{"f":null}}));
        assert_eq!(t, json!({"a":"z","c":{"d":"e"}}));
        let mut t = json!({"a":[{"b":"c"}]});
        merge_patch(&mut t, &json!({"a":[1]}));
        assert_eq!(t, json!({"a":[1]}));
        let mut t = json!({"a":"foo"});
        merge_patch(&mut t, &json!({"a":{"bb":{"ccc":null}}}));
        assert_eq!(t, json!({"a":{"bb":{}}}));
    }

    #[test]
    fn diff_and_nest() {
        let mut out = Vec::new();
        diff_pointers(
            &json!({"a":{"b/c":1,"d":2}}),
            &json!({"a":{"b/c":2,"d":2}}),
            "",
            &mut out,
        );
        assert_eq!(out, ["/a/b~1c"]);
        assert_eq!(nest("/a/b", json!(1)), json!({"a":{"b":1}}));
    }
}
