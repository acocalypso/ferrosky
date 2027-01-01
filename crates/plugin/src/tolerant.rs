// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Reading the answers of a Ferrosky that is newer than the plugin.
//!
//! The API only grows, but a new value of an enum does not fit the types of an older plugin. One
//! such value must not cost the whole answer: it is read as `unknown` where the type has that,
//! else as missing, and inside a list the element is left out.

use serde::de::DeserializeOwned;
use serde_json::{Error, Value};
use serde_path_to_error::Segment;

/// An answer with more unknown values than this is refused.
const MAX_REPAIRS: usize = 256;
/// The name of the value for everything else, as in `UpdateMethod`.
const UNKNOWN: &str = "unknown";
/// How serde complains about a value that an enum does not have.
const COMPLAINT: &str = "unknown variant `";

/// Like [`serde_json::from_slice`], with room for values that the types do not know yet.
pub(crate) fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    let first = match serde_json::from_slice(bytes) {
        Ok(answer) => return Ok(answer),
        Err(error) if error.is_data() => error,
        Err(error) => return Err(error),
    };
    let mut value: Value = serde_json::from_slice(bytes)?;
    for _ in 0..MAX_REPAIRS {
        let Err((path, message)) = read::<T>(&value) else {
            return serde_json::from_value(value);
        };
        if !message.contains(COMPLAINT) || !repair::<T>(&mut value, &path) {
            break;
        }
    }
    Err(first)
}

fn read<T: DeserializeOwned>(value: &Value) -> Result<T, (Vec<Segment>, String)> {
    serde_path_to_error::deserialize(value).map_err(|error| {
        let path = error.path().iter().cloned().collect();
        (path, error.into_inner().to_string())
    })
}

/// Replace the value at `path`, or the nearest one around it that may be missing. Returns false
/// when the type needs every one of them.
fn repair<T: DeserializeOwned>(value: &mut Value, path: &[Segment]) -> bool {
    for depth in (1..=path.len()).rev() {
        let path = &path[..depth];
        for repaired in [Some(UNKNOWN.into()), Some(Value::Null), None] {
            let named = repaired.as_ref().is_some_and(Value::is_string);
            let mut candidate = value.clone();
            if !replace(&mut candidate, path, repaired) {
                continue;
            }
            // Good when nothing is left to complain about but further values of this kind.
            let solved = read::<T>(&candidate).map_or_else(
                |(_, message)| {
                    let refused = named && message.contains(&format!("{COMPLAINT}{UNKNOWN}`"));
                    message.contains(COMPLAINT) && !refused
                },
                |_| true,
            );
            if solved {
                *value = candidate;
                return true;
            }
        }
    }
    false
}

/// Put `new` at `path`, or remove what is there.
fn replace(value: &mut Value, path: &[Segment], new: Option<Value>) -> bool {
    let Some((last, parents)) = path.split_last() else {
        return false;
    };
    let mut parent = value;
    for segment in parents {
        let child = match segment {
            Segment::Seq { index } => parent.get_mut(*index),
            Segment::Map { key } | Segment::Enum { variant: key } => parent.get_mut(key),
            Segment::Unknown => None,
        };
        let Some(child) = child else { return false };
        parent = child;
    }
    match (last, parent, new) {
        (Segment::Seq { index }, Value::Array(list), Some(new)) if *index < list.len() => {
            list[*index] = new;
            true
        }
        (Segment::Seq { index }, Value::Array(list), None) if *index < list.len() => {
            list.remove(*index);
            true
        }
        (Segment::Map { key }, Value::Object(object), Some(new)) => {
            object.insert(key.clone(), new);
            true
        }
        (Segment::Map { key }, Value::Object(object), None) => object.remove(key).is_some(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "camelCase")]
    enum Strict {
        Idle,
        Busy,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(rename_all = "camelCase")]
    enum Open {
        Idle,
        Unknown,
    }

    #[derive(Debug, Deserialize, PartialEq)]
    #[serde(tag = "type", rename_all = "camelCase")]
    enum Tagged {
        Number { value: u8 },
    }

    #[derive(Debug, Deserialize, PartialEq)]
    struct Answer {
        name: String,
        open: Open,
        maybe: Option<Strict>,
        list: Vec<Strict>,
        items: Vec<Tagged>,
    }

    #[test]
    fn new_values_cost_only_themselves() {
        let text = br#"{"name": "camera", "open": "dreaming", "maybe": "dreaming", "extra": 1,
            "list": ["busy", "new", "newer", "idle"],
            "items": [{"type": "picture", "url": "x"}, {"type": "number", "value": 7}]}"#;
        assert_eq!(
            from_slice::<Answer>(text).unwrap(),
            Answer {
                name: "camera".to_owned(),
                open: Open::Unknown,
                maybe: None,
                list: vec![Strict::Busy, Strict::Idle],
                items: vec![Tagged::Number { value: 7 }],
            }
        );
    }

    #[test]
    fn what_is_wrong_stays_an_error() {
        #[derive(Debug, Deserialize)]
        struct Needed {
            #[allow(dead_code, reason = "only its reading is tested")]
            state: Strict,
        }
        for text in [
            r#"{"state": "dreaming"}"#,
            r#"{"state": 4}"#,
            r#"{"other": "idle"}"#,
            "{",
        ] {
            assert!(from_slice::<Needed>(text.as_bytes()).is_err(), "{text}");
        }
        let error = from_slice::<Needed>(br#"{"state": "dreaming"}"#).unwrap_err();
        assert!(error.to_string().contains("dreaming"), "{error}");
    }
}
