// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The `sequencer` toolset: one tool `seq_add_<kind>` for every available sequence item type.
//!
//! The tools come from the item-type registry of the daemon (`listSequenceItemTypes`), so a type
//! that an extension registers gets a tool of its own, and the server tells its clients with
//! `tools/list_changed`. Each tool inserts an item of its type into the loaded sequence.

use crate::catalogue::{SCHEMA_DIALECT, ToolDef, ToolTarget};
use crate::exec::Runner;
use crate::output::{ToolOutput, from_outcome};
use ferrosky_proto::Scope;
use serde_json::{Map, Value, json};

/// Name of the toolset.
pub const TOOLSET_SEQUENCER: &str = "sequencer";
/// Prefix of the tool names.
pub const PREFIX: &str = "seq_add_";

/// One item type that has a tool.
#[derive(Clone, Debug, PartialEq)]
pub struct SeqTool {
    /// Tool name, `seq_add_` and the kind with `.` turned into `_`.
    pub name: String,
    /// Registry kind, for example `imaging.takeExposure`.
    pub kind: String,
    /// `container`, `instruction`, `condition` or `trigger`.
    pub category: String,
    /// Display name of the type.
    pub display_name: String,
    /// JSON Schema of the item's parameters.
    pub params_schema: Value,
}

impl SeqTool {
    /// The child list the item belongs in.
    #[must_use]
    pub fn default_list(&self) -> &'static str {
        match self.category.as_str() {
            "condition" => "conditions",
            "trigger" => "triggers",
            _ => "items",
        }
    }
}

/// Longest tool name that MCP clients accept.
const MAX_NAME: usize = 64;

/// The tool name of a kind.
#[must_use]
pub fn tool_name(kind: &str) -> String {
    let tail: String = kind
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("{PREFIX}{tail}")
}

/// The tool name of a kind within the limit of 64 characters. Kinds of plugins can differ in
/// characters that a tool name does not have, so a later one gets a hash of its kind.
fn unique_name(kind: &str, names: &mut std::collections::HashSet<String>) -> String {
    let mut name = tool_name(kind);
    if name.len() > MAX_NAME || names.contains(&name) {
        // FNV-1a: the name must stay the same over restarts.
        let hash = kind.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        });
        name.truncate(MAX_NAME - 9);
        name = format!("{name}_{hash:08x}");
    }
    names.insert(name.clone());
    name
}

/// The tools for a `listSequenceItemTypes` answer: the types whose `availability.status` is
/// `available`, in the order of the list.
#[must_use]
pub fn from_item_types(types: &Value) -> Vec<SeqTool> {
    let text = |item: &Value, key: &str| item.get(key).and_then(Value::as_str).map(str::to_owned);
    let mut names = std::collections::HashSet::new();
    types
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| {
            item.pointer("/availability/status").and_then(Value::as_str) == Some("available")
        })
        .filter_map(|item| {
            let kind = text(item, "kind")?;
            Some(SeqTool {
                name: unique_name(&kind, &mut names),
                category: text(item, "category").unwrap_or_default(),
                display_name: text(item, "displayName").unwrap_or_else(|| kind.clone()),
                params_schema: item
                    .get("paramsSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"})),
                kind,
            })
        })
        .collect()
}

impl SeqTool {
    /// The listing entry of this tool.
    #[must_use]
    pub fn def(&self, index: usize) -> ToolDef {
        let mut params_schema = self.params_schema.clone();
        let mut defs = Map::new();
        if let Some(object) = params_schema.as_object_mut() {
            object.remove("$schema");
            object.remove("$id");
            if let Some(Value::Object(found)) = object.remove("$defs") {
                defs = found;
            }
        }
        let mut properties = Map::new();
        properties.insert("params".into(), params_schema);
        properties.insert(
            "parent_id".into(),
            json!({"type": "string", "description": "Id of the container to add to. Default: the root of the loaded sequence."}),
        );
        properties.insert(
            "list".into(),
            json!({"type": "string", "enum": ["items", "conditions", "triggers"],
                   "default": self.default_list(),
                   "description": "Which list of the parent receives the item."}),
        );
        properties.insert(
            "index".into(),
            json!({"type": "integer", "minimum": 0, "description": "Position in the list. Default: append."}),
        );
        properties.insert(
            "enabled".into(),
            json!({"type": "boolean", "default": true}),
        );
        properties.insert(
            "attempts".into(),
            json!({"type": "integer", "minimum": 1, "maximum": 100, "default": 1,
                   "description": "Attempts including the first."}),
        );
        let mut schema = Map::new();
        schema.insert("$schema".into(), json!(SCHEMA_DIALECT));
        schema.insert("type".into(), json!("object"));
        schema.insert("properties".into(), Value::Object(properties));
        schema.insert("additionalProperties".into(), json!(false));
        if !defs.is_empty() {
            schema.insert("$defs".into(), Value::Object(defs));
        }
        ToolDef {
            name: self.name.clone(),
            description: format!(
                "Add a `{}` item ({}, kind `{}`) to the loaded sequence. Edits the sequence only; \
                 start it with `start_sequence`.",
                self.display_name, self.category, self.kind
            ),
            input_schema: schema,
            output_schema: None,
            scope: Scope::Control,
            read_only: false,
            destructive: false,
            idempotent: false,
            toolset: TOOLSET_SEQUENCER,
            target: ToolTarget::SequenceItem(index),
        }
    }

    /// Insert the item.
    pub async fn run(&self, runner: &Runner<'_>, args: &Map<String, Value>) -> ToolOutput {
        const KNOWN: [&str; 6] = [
            "params",
            "parent_id",
            "list",
            "index",
            "enabled",
            "attempts",
        ];
        if let Some(unknown) = args.keys().find(|k| !KNOWN.contains(&k.as_str())) {
            return ToolOutput::error(format!(
                "invalid arguments: unknown argument `{unknown}`; it takes: {}",
                KNOWN.join(", ")
            ));
        }
        let parent = if let Some(id) = args.get("parent_id").and_then(Value::as_str) {
            id.to_owned()
        } else {
            let tree = match runner.call("getSequencerTree", &json!({}), None).await {
                Ok(outcome) => serde_json::from_slice::<Value>(&outcome.body).unwrap_or_default(),
                Err(error) => return error,
            };
            let Some(id) = tree.pointer("/root/id").and_then(Value::as_str) else {
                return ToolOutput::error("the loaded sequence has no root");
            };
            id.to_owned()
        };
        let mut node = Map::new();
        node.insert("kind".into(), json!(self.kind));
        node.insert(
            "params".into(),
            args.get("params").cloned().unwrap_or_else(|| json!({})),
        );
        for key in ["enabled", "attempts"] {
            if let Some(value) = args.get(key) {
                node.insert(key.to_owned(), value.clone());
            }
        }
        let mut body = Map::new();
        body.insert(
            "list".into(),
            args.get("list")
                .cloned()
                .unwrap_or_else(|| json!(self.default_list())),
        );
        if let Some(index) = args.get("index") {
            body.insert("index".into(), index.clone());
        }
        body.insert("node".into(), Value::Object(node));
        match runner
            .call(
                "insertSequenceNode",
                &json!({"id": parent, "body": body}),
                None,
            )
            .await
        {
            Ok(outcome) => from_outcome(&outcome),
            Err(error) => error,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_available_types_get_a_tool() {
        let types = json!([
            {"kind": "imaging.takeExposure", "category": "instruction", "displayName": "Take exposure",
             "paramsSchema": {"type": "object", "properties": {"count": {"type": "integer"}}},
             "availability": {"status": "available"}},
            {"kind": "future.thing", "category": "trigger", "displayName": "Future",
             "paramsSchema": {"type": "object"},
             "availability": {"status": "unavailable", "reason": "later"}},
            {"kind": "condition.loopWhile", "category": "condition", "displayName": "Loop",
             "paramsSchema": {"type": "object"}, "availability": {"status": "available"}},
        ]);
        let tools = from_item_types(&types);
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "seq_add_imaging_takeExposure");
        assert_eq!(tools[1].default_list(), "conditions");
        let def = tools[0].def(0);
        assert_eq!(
            def.input_schema["properties"]["params"]["properties"]["count"]["type"],
            "integer"
        );
        assert!(def.name.len() <= 64);
        let kinds = [
            "plugin.a-b.x.y".to_owned(),
            "plugin.a-b.x-y".to_owned(),
            format!("plugin.demo.{}", "k".repeat(64)),
            format!("plugin.demo.{}", "k".repeat(63)),
        ];
        let types: Vec<Value> = kinds
            .iter()
            .map(|kind| json!({"kind": kind, "availability": {"status": "available"}}))
            .collect();
        let names: std::collections::HashSet<String> = from_item_types(&json!(types))
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        assert_eq!(names.len(), kinds.len(), "{names:?}");
        assert!(names.iter().all(|name| name.len() <= MAX_NAME));
    }
}
