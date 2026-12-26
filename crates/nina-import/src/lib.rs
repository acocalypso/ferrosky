// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Convert NINA's JSON sequence documents without instantiating .NET types, and read its
//! profiles, horizon files and target lists ([`files`]).

pub mod files;
mod graph;
mod mapping;

use graph::{Graph, charge_value, enter};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use utoipa::ToSchema;
use uuid::Uuid;

const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_NODES: usize = 16_384;
const MAX_NODE_DEPTH: usize = 48;

/// One converted native sequence and a report ordered by source traversal.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    /// Native sequence JSON accepted by the Ferrosky sequence store.
    pub document: Value,
    /// Notes for each converted, unsupported or partially mapped node.
    pub report: Vec<ReportEntry>,
}

/// Whether one source node could be fully represented.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum Disposition {
    /// All recognized execution fields were imported.
    Mapped,
    /// An unsupported type was preserved in a disabled native node.
    Unknown,
    /// One or more source fields have no equivalent in the native parameters.
    Lossy,
}

/// A report entry with a stable identity and source location.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReportEntry {
    /// Native node identity.
    pub node_id: Uuid,
    /// Path to this occurrence, including paths projected through references.
    pub source_path: String,
    /// Serialized NINA type, when supplied.
    pub source_type: Option<String>,
    /// Optional source label for review.
    pub source_name: Option<String>,
    /// Resulting Ferrosky kind.
    pub kind: String,
    /// Mapping outcome.
    pub disposition: Disposition,
    /// Original fields without a native equivalent, retained for review.
    pub unmapped_fields: Map<String, Value>,
}

/// Invalid input or a conversion resource limit.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// A JSON.NET metadata field could not be decoded.
    #[error("invalid NINA metadata: {0}")]
    Metadata(&'static str),
    /// More than one object defines the same serialized identity.
    #[error("duplicate NINA object id '{0}'")]
    DuplicateId(String),
    /// A reference target does not exist in the source document.
    #[error("unknown NINA reference '{0}'")]
    UnknownReference(String),
    /// A reference would create a cycle in the executable definition tree.
    #[error("cyclic NINA sequence reference at '{0}'")]
    Cycle(String),
    /// A sequence entry or its collection has the wrong JSON shape.
    #[error("expected {expected} at NINA path '{path}'")]
    Shape {
        /// JSON Pointer within the input.
        path: String,
        /// Required shape.
        expected: &'static str,
    },
    /// A resource limit was exceeded.
    #[error("NINA conversion exceeded the {0} limit")]
    Limit(&'static str),
    /// Serialization failed.
    #[error("cannot serialize a NINA conversion: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Serialize)]
struct Document {
    format: &'static str,
    version: u8,
    root: Node,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    id: Uuid,
    kind: &'static str,
    enabled: bool,
    error_behavior: &'static str,
    attempts: u16,
    params: Map<String, Value>,
    items: Vec<Self>,
    conditions: Vec<Self>,
    triggers: Vec<Self>,
}

/// Convert a NINA JSON.NET sequence object or a collection of sequence items.
///
/// The same input produces the same native UUIDs. Shared objects get a distinct identity
/// for each occurrence in the native tree. Runtime progress and parent links are omitted.
///
/// # Errors
/// Returns an error for malformed metadata, references, sequence collections or limits.
pub fn convert(source: &Value) -> Result<ImportResult, ImportError> {
    let graph = Graph::index(source, MAX_JSON_BYTES)?;
    let serialized = serde_json::to_vec(source)?;
    if serialized.len() > MAX_JSON_BYTES {
        return Err(ImportError::Limit("8 MiB input size"));
    }
    let seed = Sha256::digest(serialized).into();
    let mut converter = Converter {
        graph,
        active: HashSet::new(),
        seed,
        budget: MAX_JSON_BYTES,
        report: Vec::new(),
    };
    let root = converter.node(source, "", 0)?;
    let document = serde_json::to_value(Document {
        format: "ferrosky.sequence",
        version: 1,
        root,
    })?;
    if serde_json::to_vec(&document)?.len() > MAX_JSON_BYTES {
        return Err(ImportError::Limit("8 MiB converted document size"));
    }
    Ok(ImportResult {
        document,
        report: converter.report,
    })
}

struct Converter<'a> {
    graph: Graph<'a>,
    active: HashSet<*const Value>,
    seed: [u8; 32],
    budget: usize,
    report: Vec<ReportEntry>,
}

impl<'a> Converter<'a> {
    fn node(&mut self, source: &'a Value, path: &str, depth: usize) -> Result<Node, ImportError> {
        if depth >= MAX_NODE_DEPTH || self.report.len() >= MAX_OUTPUT_NODES {
            return Err(ImportError::Limit("converted node count or depth"));
        }
        let source = self.graph.resolve(source)?;
        if depth == 0 && (source.is_array() || source.get("$values").is_some()) {
            return self.collection_root(source);
        }
        let key = enter(&mut self.active, source, path)?;
        let result = self.object_node(source, path, depth);
        self.active.remove(&key);
        result
    }

    fn collection_root(&mut self, source: &'a Value) -> Result<Node, ImportError> {
        let id = self.id("");
        let kind = "container.sequential";
        spend(&mut self.budget, 256, "converted document size")?;
        self.report.push(ReportEntry {
            node_id: id,
            source_path: String::new(),
            source_type: None,
            source_name: None,
            kind: kind.to_owned(),
            disposition: Disposition::Mapped,
            unmapped_fields: Map::new(),
        });
        Ok(Node {
            id,
            kind,
            enabled: true,
            error_behavior: "continue",
            attempts: 1,
            params: Map::new(),
            items: self.children(Some(source), "", 1)?,
            conditions: Vec::new(),
            triggers: Vec::new(),
        })
    }

    fn object_node(
        &mut self,
        source: &'a Value,
        path: &str,
        depth: usize,
    ) -> Result<Node, ImportError> {
        let object = source.as_object().ok_or_else(|| ImportError::Shape {
            path: path.to_owned(),
            expected: "a sequence item object",
        })?;
        let source_type = object.get("$type").and_then(Value::as_str);
        let source_name = object.get("Name").and_then(Value::as_str);
        spend(
            &mut self.budget,
            256 + path.len() + source_type.map_or(0, str::len) + source_name.map_or(0, str::len),
            "converted document size",
        )?;
        let mut mapped = mapping::parameters(object, &self.graph)?;
        let id = self.id(path);
        for value in mapped.params.values() {
            charge_value(value, &mut self.budget)?;
        }
        let mut unmapped_fields = Map::new();
        let disposition = if mapped.kind == "unsupported" {
            charge_value(source, &mut self.budget)?;
            mapped.params.insert("raw".to_owned(), source.clone());
            Disposition::Unknown
        } else if mapped.unmapped.is_empty() && mapped.notes.is_empty() {
            Disposition::Mapped
        } else {
            for (name, note) in &mapped.notes {
                charge_value(note, &mut self.budget)?;
                unmapped_fields.insert((*name).to_owned(), note.clone());
            }
            for name in &mapped.unmapped {
                if let Some(value) = object.get(*name) {
                    spend(&mut self.budget, name.len(), "converted document size")?;
                    charge_value(value, &mut self.budget)?;
                    unmapped_fields.insert((*name).to_owned(), value.clone());
                }
            }
            Disposition::Lossy
        };
        self.report.push(ReportEntry {
            node_id: id,
            source_path: path.to_owned(),
            source_type: source_type.map(str::to_owned),
            source_name: source_name.map(str::to_owned),
            kind: mapped.kind.to_owned(),
            disposition,
            unmapped_fields,
        });
        let mut node = Node {
            id,
            kind: mapped.kind,
            enabled: mapped.enabled && disposition != Disposition::Unknown,
            error_behavior: mapped.error_behavior,
            attempts: mapped.attempts,
            params: mapped.params,
            items: Vec::new(),
            conditions: Vec::new(),
            triggers: Vec::new(),
        };
        // Flat containers fold their fixed N.I.N.A. children into parameters.
        if disposition != Disposition::Unknown && !mapping::absorbs_children(mapped.kind) {
            node.items = self.children(object.get("Items"), &format!("{path}/Items"), depth + 1)?;
            node.conditions = self.children(
                object.get("Conditions"),
                &format!("{path}/Conditions"),
                depth + 1,
            )?;
            node.triggers = self.children(
                object.get("Triggers"),
                &format!("{path}/Triggers"),
                depth + 1,
            )?;
            self.trigger_workflow(object, path, depth, &mut node)?;
        }
        Ok(node)
    }

    fn trigger_workflow(
        &mut self,
        object: &'a Map<String, Value>,
        path: &str,
        depth: usize,
        node: &mut Node,
    ) -> Result<(), ImportError> {
        let fields: &[&str] = match node.kind {
            "trigger.triggerOnUnsafe" => &["BeforeWaitForSafe", "AfterWaitForSafe"],
            "trigger.programmableMeridianFlip" => &["BeforeFlipActions", "AfterFlipActions"],
            "trigger.customTrigger" => &["TriggerRunner"],
            _ => return Ok(()),
        };
        if fields.iter().any(|field| object.contains_key(*field)) {
            node.items.clear();
            for field in fields {
                let path = format!("{path}/{field}");
                let stage = match object.get(*field).filter(|stage| !stage.is_null()) {
                    Some(stage) => self.node(stage, &path, depth + 1)?,
                    None => Node {
                        id: self.id(&path),
                        kind: "container.sequential",
                        enabled: true,
                        error_behavior: "abort",
                        attempts: 1,
                        params: Map::new(),
                        items: Vec::new(),
                        conditions: Vec::new(),
                        triggers: Vec::new(),
                    },
                };
                node.items.push(stage);
            }
        }
        if node.kind == "trigger.customTrigger"
            && let Some(source) = object
                .get("TriggerSource")
                .filter(|source| !source.is_null())
        {
            node.triggers = vec![self.node(source, &format!("{path}/TriggerSource"), depth + 1)?];
        }
        Ok(())
    }

    fn children(
        &mut self,
        original: Option<&'a Value>,
        path: &str,
        depth: usize,
    ) -> Result<Vec<Node>, ImportError> {
        let Some(original) = original else {
            return Ok(Vec::new());
        };
        let source = self.graph.resolve(original)?;
        let wrapped = source.get("$values");
        let values = wrapped
            .unwrap_or(source)
            .as_array()
            .ok_or_else(|| ImportError::Shape {
                path: path.to_owned(),
                expected: "an items, conditions or triggers array",
            })?;
        let separator = if wrapped.is_some() && std::ptr::eq(original, source) {
            "/$values"
        } else {
            ""
        };
        let key = enter(&mut self.active, source, path)?;
        let result = values
            .iter()
            .enumerate()
            .map(|(index, source)| self.node(source, &format!("{path}{separator}/{index}"), depth))
            .collect();
        self.active.remove(&key);
        result
    }

    fn id(&self, path: &str) -> Uuid {
        let mut hash = Sha256::new();
        hash.update(b"ferrosky:nina-import:v1\0");
        hash.update(self.seed);
        hash.update(path);
        let output = hash.finalize();
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&output[..16]);
        bytes[6] = (bytes[6] & 15) | 128;
        bytes[8] = (bytes[8] & 63) | 128;
        Uuid::from_bytes(bytes)
    }
}

fn value_cost(value: &Value) -> usize {
    match value {
        Value::String(value) => json_string_bytes(value) + 1,
        Value::Object(object) => object.keys().fold(2_usize, |sum, name| {
            sum.saturating_add(json_string_bytes(name))
                .saturating_add(2)
        }),
        Value::Array(array) => array.len().saturating_add(2),
        Value::Number(number) => number.to_string().len(),
        Value::Bool(_) | Value::Null => 5,
    }
}

fn json_string_bytes(value: &str) -> usize {
    value.bytes().fold(2_usize, |size, byte| {
        size.saturating_add(match byte {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\t' | b'\r' | b'\n' => 2,
            0..=31 => 6,
            _ => 1,
        })
    })
}

fn spend(remaining: &mut usize, amount: usize, limit: &'static str) -> Result<(), ImportError> {
    *remaining = remaining
        .checked_sub(amount)
        .ok_or(ImportError::Limit(limit))?;
    Ok(())
}
