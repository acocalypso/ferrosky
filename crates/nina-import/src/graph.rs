// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use serde_json::Value;
use std::collections::{HashMap, HashSet};

use crate::{ImportError, spend, value_cost};

const MAX_SOURCE_DEPTH: usize = 96;
const MAX_SOURCE_VALUES: usize = 200_000;

pub(crate) struct Graph<'a> {
    ids: HashMap<&'a str, &'a Value>,
}

impl<'a> Graph<'a> {
    pub(crate) fn index(source: &'a Value, limit: usize) -> Result<Self, ImportError> {
        let mut ids = HashMap::new();
        let mut references = Vec::new();
        let mut pending = vec![(source, 0)];
        let mut remaining = limit;
        let mut visited = 0;
        while let Some((value, depth)) = pending.pop() {
            visited += 1;
            if depth > MAX_SOURCE_DEPTH || visited > MAX_SOURCE_VALUES {
                return Err(ImportError::Limit("input depth or value count"));
            }
            let children = match value {
                Value::Array(values) => values.len(),
                Value::Object(object) => object.len(),
                _ => 0,
            };
            if visited + pending.len() + children > MAX_SOURCE_VALUES {
                return Err(ImportError::Limit("input value count"));
            }
            spend(&mut remaining, value_cost(value), "input size")?;
            match value {
                Value::Array(values) => {
                    pending.extend(values.iter().map(|value| (value, depth + 1)));
                }
                Value::Object(object) => {
                    if let Some(id) = object.get("$id") {
                        let id = reference_id(id, "$id")?;
                        if ids.insert(id, value).is_some() {
                            return Err(ImportError::DuplicateId(id.to_owned()));
                        }
                    }
                    if let Some(reference) = object.get("$ref") {
                        if object.len() != 1 {
                            return Err(ImportError::Metadata("$ref must be the only property"));
                        }
                        references.push(reference_id(reference, "$ref")?);
                    }
                    if let Some(values) = object.get("$values")
                        && (!values.is_array()
                            || object
                                .keys()
                                .any(|key| !matches!(key.as_str(), "$id" | "$type" | "$values")))
                    {
                        return Err(ImportError::Metadata("invalid $values wrapper"));
                    }
                    if object.get("$type").is_some_and(|value| !value.is_string()) {
                        return Err(ImportError::Metadata("$type must be a string"));
                    }
                    pending.extend(object.values().map(|value| (value, depth + 1)));
                }
                _ => {}
            }
        }
        for id in references {
            if !ids.contains_key(id) {
                return Err(ImportError::UnknownReference(id.to_owned()));
            }
        }
        Ok(Self { ids })
    }

    pub(crate) fn resolve(&self, source: &'a Value) -> Result<&'a Value, ImportError> {
        let Some(reference) = source.get("$ref") else {
            return Ok(source);
        };
        let id = reference_id(reference, "$ref")?;
        self.ids
            .get(id)
            .copied()
            .ok_or_else(|| ImportError::UnknownReference(id.to_owned()))
    }
}

fn reference_id<'a>(value: &'a Value, field: &'static str) -> Result<&'a str, ImportError> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 256)
        .ok_or(ImportError::Metadata(field))
}

pub(crate) fn charge_value(source: &Value, remaining: &mut usize) -> Result<(), ImportError> {
    let mut pending = vec![source];
    while let Some(value) = pending.pop() {
        spend(remaining, value_cost(value), "converted document size")?;
        match value {
            Value::Array(array) => pending.extend(array.iter()),
            Value::Object(object) => pending.extend(object.values()),
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn enter(
    active: &mut HashSet<*const Value>,
    source: &Value,
    path: &str,
) -> Result<*const Value, ImportError> {
    let key = std::ptr::from_ref(source);
    if active.insert(key) {
        Ok(key)
    } else {
        Err(ImportError::Cycle(path.to_owned()))
    }
}
