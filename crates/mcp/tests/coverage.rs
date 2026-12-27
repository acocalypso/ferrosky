// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! MCP coverage: every REST operation is classified, and the classes are true.

use ferrosky_mcp::catalogue::{Catalogue, EXCLUDED_OPERATIONS};
use ferrosky_mcp::coverage::{
    COVERAGE, Class, PINS_TOOLS, SEQUENCER_TOOL_OPERATIONS, class_of, operations_of,
    operations_of_resource,
};
use ferrosky_mcp::resources::{STATIC, TEMPLATES};
use ferrosky_mcp::{UNMAPPED_PINS_TOOLS, core_specs};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// `(operationId, method, path)` of every operation of the `OpenAPI` document.
fn all_operations(doc: &Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let Some(paths) = doc.get("paths").and_then(Value::as_object) else {
        return out;
    };
    for (path, item) in paths {
        for method in ["get", "put", "post", "delete", "patch"] {
            if let Some(id) = item
                .pointer(&format!("/{method}/operationId"))
                .and_then(Value::as_str)
            {
                out.push((id.to_owned(), method.to_uppercase(), path.clone()));
            }
        }
    }
    out.sort();
    out
}

fn document() -> Value {
    serde_json::to_value(ferrosky_api::docs::openapi()).unwrap()
}

/// The class the rules give an operation; the generator and the test share it.
fn expected(
    id: &str,
    in_catalogue: bool,
    tools: &BTreeMap<&'static str, &'static str>,
    resources: &BTreeMap<&'static str, &'static str>,
) -> String {
    if let Some(tool) = tools.get(id) {
        format!("Class::Tool(\"{tool}\")")
    } else if let Some(uri) = resources.get(id) {
        format!("Class::Resource(\"{uri}\")")
    } else if in_catalogue {
        "Class::Generic".to_owned()
    } else if let Some((_, reason)) = EXCLUDED_OPERATIONS.iter().find(|(x, _)| *x == id) {
        format!("Class::Waiver(\"{reason}\")")
    } else {
        "Class::Waiver(\"the request body is not JSON (an upload); use REST\")".to_owned()
    }
}

fn tool_operations() -> BTreeMap<&'static str, &'static str> {
    let mut map = BTreeMap::new();
    for spec in core_specs() {
        for op in operations_of(spec) {
            map.entry(op).or_insert(spec.name);
        }
    }
    for op in SEQUENCER_TOOL_OPERATIONS {
        map.entry(op).or_insert("seq_add_*");
    }
    map
}

fn resource_operations() -> BTreeMap<&'static str, &'static str> {
    let mut map = BTreeMap::new();
    let uris = STATIC
        .iter()
        .map(|r| r.uri)
        .chain(TEMPLATES.iter().map(|t| t.uri_template));
    for uri in uris {
        for op in operations_of_resource(uri) {
            map.entry(op).or_insert(uri);
        }
    }
    map
}

/// Prints the table for `src/coverage_table.rs`: `cargo test -p ferrosky-mcp --test coverage
/// print_table -- --ignored --nocapture`.
#[test]
#[ignore = "a generator, not a check"]
fn print_table() {
    let doc = document();
    let catalogue = Catalogue::from_openapi(&doc);
    let (tools, resources) = (tool_operations(), resource_operations());
    for (id, _method, _path) in all_operations(&doc) {
        let class = expected(&id, catalogue.operation(&id).is_some(), &tools, &resources);
        println!("    (\"{id}\", {class}),");
    }
}

#[test]
fn every_operation_is_classified_and_the_class_is_true() {
    let doc = document();
    let operations = all_operations(&doc);
    assert!(operations.len() > 300, "{} operations", operations.len());
    let catalogue = Catalogue::from_openapi(&doc);
    let (tools, resources) = (tool_operations(), resource_operations());

    let mut unclassified = Vec::new();
    for (id, method, path) in &operations {
        let Some(class) = class_of(id) else {
            unclassified.push(format!("{method} {path} ({id})"));
            continue;
        };
        let reachable = catalogue.operation(id).is_some();
        match class {
            Class::Tool(name) => {
                assert!(reachable, "{id}");
                assert!(
                    tools.contains_key(id.as_str()),
                    "{id} is classified as the tool `{name}` but no tool calls it"
                );
            }
            Class::Resource(uri) => {
                assert!(reachable, "{id}");
                assert!(
                    resources.contains_key(id.as_str()),
                    "{id} is classified as the resource `{uri}` but no resource reads it"
                );
                assert!(
                    !tools.contains_key(id.as_str()),
                    "{id} is called by a tool: classify it as the tool"
                );
            }
            Class::Generic => {
                assert!(reachable, "{id} cannot be called through call_operation");
                assert!(
                    !tools.contains_key(id.as_str()) && !resources.contains_key(id.as_str()),
                    "{id} has a tool or a resource: classify it as that"
                );
            }
            Class::Waiver(reason) => {
                assert_ne!(reason.len(), 0);
                assert!(!reachable, "{id} is a waiver but reachable");
            }
        }
    }
    assert!(
        unclassified.is_empty(),
        "classify these routes in crates/mcp/src/coverage_table.rs (run the `print_table` test): {unclassified:#?}"
    );
    let ids: BTreeSet<&str> = operations.iter().map(|(id, _, _)| id.as_str()).collect();
    let stale: Vec<&str> = COVERAGE
        .iter()
        .map(|(id, _)| *id)
        .filter(|id| !ids.contains(id))
        .collect();
    assert!(stale.is_empty(), "entries without a route: {stale:?}");
}

#[test]
fn password_operations_are_never_callable_through_the_generic_tool() {
    let catalogue = Catalogue::from_openapi(&document());
    for id in ["loginWithPassword", "setAccessPassword", "setUpAccess"] {
        assert!(catalogue.operation(id).is_none(), "{id}");
    }
    assert!(catalogue.operation("getAccessStatus").is_some());
}

#[test]
fn the_livestack_and_observatory_routes_are_classified() {
    let doc = document();
    let paths = all_operations(&doc);
    for (id, _, path) in &paths {
        if path.starts_with("/livestack") || path.starts_with("/observatory") {
            assert!(class_of(id).is_some(), "{path} ({id}) is classified");
        }
    }
    assert!(paths.iter().any(|(_, _, p)| p.starts_with("/livestack")));
    assert!(paths.iter().any(|(_, _, p)| p.starts_with("/observatory")));
}

#[test]
fn every_pins_tool_has_a_tool_or_the_documented_waiver() {
    let names: BTreeSet<&str> = core_specs().iter().map(|s| s.name).collect();
    assert_eq!(PINS_TOOLS.len(), 48);
    let mut waived = Vec::new();
    for tool in PINS_TOOLS {
        if names.contains(tool) {
            continue;
        }
        let reason = UNMAPPED_PINS_TOOLS
            .iter()
            .find(|(name, _)| *name == tool)
            .unwrap_or_else(|| panic!("{tool} has neither a tool nor a waiver"));
        assert!(reason.1.len() > 20);
        waived.push(tool);
    }
    assert_eq!(
        waived,
        ["plan_targets"],
        "47 map, plan_targets is the waiver"
    );
}
