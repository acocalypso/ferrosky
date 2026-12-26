// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Which calls need a human to confirm them first.
//!
//! The rules are pure functions of the tool or operation and its arguments, so they are testable
//! without a protocol. The server turns a [`Need`] into an elicitation (protocol versions up to
//! 2025-11-25), an `InputRequiredResult` (2026-07-28) or a repeat with `confirm: true` for clients
//! that cannot ask their user.
//!
//! `stop_all` and `secure_observatory` never ask: they make the observatory safe and must work
//! when nobody can answer.

use crate::catalogue::Operation;
use crate::spec::ToolSpec;
use ferrosky_proto::Scope;
use serde_json::{Map, Value};

/// What a call needs before it may run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Need {
    /// Nothing: run it.
    No,
    /// A confirmation, with the question for the user.
    Always(String),
    /// A confirmation only while a sequence runs (the server checks the sequencer state).
    WhileSequenceRuns(String),
}

/// Tools that make the observatory safe. They never ask.
const NEVER: &[&str] = &["stop_all", "secure_observatory"];

/// Words in an operation's path that mark shutdown, restart, host power and token changes.
const DANGEROUS_PATH: &[&str] = &["shutdown", "restart", "reboot", "power", "/tokens"];

fn truthy(args: &Map<String, Value>, key: &str) -> bool {
    let flag = |map: &Map<String, Value>| map.get(key).and_then(Value::as_bool) == Some(true);
    flag(args)
        || args
            .get("body")
            .and_then(Value::as_object)
            .is_some_and(flag)
}

fn overrides(args: &Map<String, Value>) -> Option<&'static str> {
    if truthy(args, "force") {
        Some("overrides the sequence guard (`force`)")
    } else if truthy(args, "preempt") {
        Some("takes devices away from running jobs (`preempt`)")
    } else {
        None
    }
}

/// The confirmation a curated tool needs for `args` (already validated).
#[must_use]
pub fn for_tool(spec: &ToolSpec, args: &Map<String, Value>) -> Need {
    if NEVER.contains(&spec.name) {
        return Need::No;
    }
    if let Some(why) = overrides(args) {
        return Need::Always(format!("`{}` {why}. Run it?", spec.name));
    }
    if matches!(spec.name, "load_sequence" | "reset_sequence") {
        return Need::WhileSequenceRuns(format!(
            "`{}` replaces or clears the loaded sequence while it runs. Run it?",
            spec.name
        ));
    }
    if spec.scope == Scope::Admin {
        return Need::Always(format!(
            "`{}` is an administrator action. Run it?",
            spec.name
        ));
    }
    Need::No
}

/// The confirmation an operation needs for `args` (the prepared arguments of the call).
#[must_use]
pub fn for_operation(op: &Operation, args: &Map<String, Value>) -> Need {
    if op.path.starts_with("/observatory/") || op.read_only() {
        return Need::No;
    }
    let id = &op.operation_id;
    if let Some(why) = overrides(args) {
        return Need::Always(format!("`{id}` {why}. Run it?"));
    }
    if matches!(op.path.as_str(), "/sequencer/load" | "/sequencer/reset") {
        return Need::WhileSequenceRuns(format!(
            "`{id}` replaces or clears the loaded sequence while it runs. Run it?"
        ));
    }
    let path = op.path.to_lowercase();
    if let Some(word) = DANGEROUS_PATH.iter().find(|word| path.contains(**word)) {
        return Need::Always(format!(
            "`{id}` ({} {}) touches `{}`: shutdown, restart, host power or tokens. Run it?",
            op.method,
            op.path,
            word.trim_start_matches('/')
        ));
    }
    if op.path.starts_with("/plugins/")
        && (op.path.ends_with("/start") || op.path.ends_with("/stop"))
    {
        return Need::Always(format!(
            "`{id}` starts or stops a plugin, a separate program on the daemon host. Run it?"
        ));
    }
    if op.scope == Scope::Admin {
        return Need::Always(format!("`{id}` is an administrator action. Run it?"));
    }
    // Cancelling a job is a DELETE, but not a delete of data.
    if op.method == "DELETE" && !op.path.starts_with("/jobs/") {
        return Need::Always(format!(
            "`{id}` deletes data ({} {}). Run it?",
            op.method, op.path
        ));
    }
    Need::No
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::Catalogue;
    use crate::core_tools::specs;
    use serde_json::json;

    fn map(v: &Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap_or_default()
    }

    fn spec(name: &str) -> &'static ToolSpec {
        specs().iter().find(|s| s.name == name).expect("spec")
    }

    #[test]
    fn safety_tools_never_ask_and_admin_tools_do() {
        assert_eq!(for_tool(spec("stop_all"), &map(&json!({}))), Need::No);
        assert_eq!(
            for_tool(spec("secure_observatory"), &map(&json!({"force": true}))),
            Need::No
        );
        assert!(matches!(
            for_tool(spec("sync_time"), &map(&json!({}))),
            Need::Always(_)
        ));
        assert_eq!(for_tool(spec("get_status"), &map(&json!({}))), Need::No);
    }

    #[test]
    fn force_and_sequence_replacement_ask() {
        assert!(matches!(
            for_tool(spec("slew_mount"), &map(&json!({"force": true}))),
            Need::Always(_)
        ));
        assert!(matches!(
            for_tool(spec("load_sequence"), &map(&json!({"id": "x"}))),
            Need::WhileSequenceRuns(_)
        ));
        assert!(matches!(
            for_tool(spec("reset_sequence"), &map(&json!({}))),
            Need::WhileSequenceRuns(_)
        ));
    }

    fn doc() -> Value {
        json!({"openapi": "3.1.0", "paths": {
            "/system/shutdown": {"post": {"operationId": "shutdown", "x-scope": "admin",
                "security": [{"bearer": ["admin"]}], "responses": {"200": {"description": "ok"}}}},
            "/images/{id}": {"delete": {"operationId": "deleteImage",
                "security": [{"bearer": ["control"]}],
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                "responses": {"204": {"description": "ok"}}}},
            "/jobs/{id}": {"delete": {"operationId": "cancelJob",
                "security": [{"bearer": ["control"]}],
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                "responses": {"200": {"description": "ok"}}}},
            "/status": {"get": {"operationId": "status",
                "security": [{"bearer": ["read"]}], "responses": {"200": {"description": "ok"}}}},
            "/observatory/stop": {"post": {"operationId": "observatoryStop",
                "security": [{"bearer": ["control"]}], "responses": {"200": {"description": "ok"}}}},
            "/plugins/{id}/start": {"post": {"operationId": "startPlugin",
                "security": [{"bearer": ["control"]}],
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                "responses": {"200": {"description": "ok"}}}},
            "/plugins/{id}": {"get": {"operationId": "getPlugin",
                "security": [{"bearer": ["read"]}],
                "parameters": [{"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}],
                "responses": {"200": {"description": "ok"}}}},
            "/sequencer/load": {"post": {"operationId": "loadSequence",
                "security": [{"bearer": ["control"]}], "responses": {"200": {"description": "ok"}}}},
        }})
    }

    #[test]
    fn operations_follow_the_rules() {
        let catalogue = Catalogue::from_openapi(&doc());
        let need =
            |id: &str, args: Value| for_operation(catalogue.operation(id).expect(id), &map(&args));
        assert!(matches!(need("shutdown", json!({})), Need::Always(_)));
        assert!(matches!(
            need("deleteImage", json!({"id": "1"})),
            Need::Always(_)
        ));
        assert_eq!(need("cancelJob", json!({"id": "1"})), Need::No);
        assert_eq!(need("status", json!({})), Need::No);
        assert_eq!(need("observatoryStop", json!({})), Need::No);
        assert!(matches!(
            need("startPlugin", json!({"id": "demo"})),
            Need::Always(_)
        ));
        assert_eq!(need("getPlugin", json!({"id": "demo"})), Need::No);
        assert!(matches!(
            need("loadSequence", json!({})),
            Need::WhileSequenceRuns(_)
        ));
        assert!(matches!(
            need("cancelJob", json!({"id": "1", "body": {"preempt": true}})),
            Need::Always(_)
        ));
    }
}
