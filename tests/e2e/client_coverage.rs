// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Every route of the daemon's `OpenAPI` document has a typed client method.

use ferrosky_client::COVERAGE;
use serde_json::Value;
use std::collections::BTreeSet;

fn openapi_routes() -> BTreeSet<(String, String)> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../crates/api/tests/snapshots/foundation__openapi.snap"
    );
    let text = std::fs::read_to_string(path).unwrap();
    // The insta header is `---\n<meta>\n---\n`; the JSON document follows.
    let start = text.find("\n{").unwrap() + 1;
    let doc: Value = serde_json::from_str(&text[start..]).unwrap();
    let mut routes = BTreeSet::new();
    for (path, methods) in doc["paths"].as_object().unwrap() {
        for method in methods.as_object().unwrap().keys() {
            routes.insert((method.to_uppercase(), path.clone()));
        }
    }
    routes
}

#[test]
fn every_openapi_route_has_a_client_method() {
    let routes = openapi_routes();
    assert!(
        routes.len() > 100,
        "snapshot parsing found {}",
        routes.len()
    );
    let covered: BTreeSet<(String, String)> = COVERAGE
        .iter()
        .map(|(m, p, _)| ((*m).to_owned(), (*p).to_owned()))
        .collect();
    let missing: Vec<_> = routes.difference(&covered).collect();
    assert!(
        missing.is_empty(),
        "routes without a client method: {missing:#?}"
    );
    let stale: Vec<_> = covered.difference(&routes).collect();
    assert!(
        stale.is_empty(),
        "coverage rows for unknown routes: {stale:#?}"
    );
}

#[test]
fn coverage_methods_exist_in_the_client_source() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/client/src");
    let mut source = String::new();
    for file in [
        "api.rs",
        "autofocus.rs",
        "coord.rs",
        "flats.rs",
        "http.rs",
        "jobs.rs",
        "livestack.rs",
        "images.rs",
        "scheduler.rs",
        "notifications.rs",
        "planetarium.rs",
        "plugins.rs",
        "sync.rs",
        "sequence.rs",
        "ws.rs",
    ] {
        source.push_str(&std::fs::read_to_string(format!("{dir}/{file}")).unwrap());
    }
    for (method, path, name) in COVERAGE {
        assert!(
            source.contains(&format!("pub async fn {name}("))
                || source.contains(&format!("pub async fn {name}<"))
                || source.contains(&format!("pub fn {name}(")),
            "{method} {path}: no client method named {name}"
        );
    }
}
