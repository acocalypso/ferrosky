// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Emit the generated `AsyncAPI` contract or check it against the vendored schema and snapshot.

use serde_json::Value;

const SCHEMA: &str = include_str!("../schemas/asyncapi-3.0.0.json");
const SNAPSHOT: &str = include_str!("../../crates/api/tests/snapshots/foundation__asyncapi.snap");

/// Generate the same `AsyncAPI` document served by the daemon.
pub fn run(check: bool) -> Result<(), String> {
    let document = ferrosky_api::docs::asyncapi();
    if !check {
        println!(
            "{}",
            serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    validate(&document)?;
    check_snapshot(&document)?;
    println!("asyncapi: schema and committed snapshot match");
    Ok(())
}

fn validate(document: &Value) -> Result<(), String> {
    let schema = serde_json::from_str(SCHEMA)
        .map_err(|error| format!("could not parse the vendored AsyncAPI schema: {error}"))?;
    let validator = jsonschema::draft7::options()
        .offline()
        .build(&schema)
        .map_err(|error| format!("could not compile the vendored AsyncAPI schema: {error}"))?;
    validator.validate(document).map_err(|error| {
        let path = error.instance_path();
        format!("AsyncAPI schema violation at #{path}: {error}")
    })
}

fn check_snapshot(document: &Value) -> Result<(), String> {
    // The existing insta snapshot consists of a YAML header followed by the JSON document.
    let (_, body) = SNAPSHOT
        .split_once("\n---\n")
        .ok_or("the committed AsyncAPI snapshot has no header delimiter")?;
    let snapshot: Value = serde_json::from_str(body)
        .map_err(|error| format!("could not parse the committed AsyncAPI snapshot: {error}"))?;
    if &snapshot != document {
        return Err(
            "generated AsyncAPI differs from the committed snapshot. Review and update the \
             asyncapi_snapshot_and_refs_resolve test snapshot"
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_document_matches_schema_and_snapshot() {
        let document = ferrosky_api::docs::asyncapi();
        validate(&document).unwrap();
        check_snapshot(&document).unwrap();
    }

    #[test]
    fn rejects_an_invalid_document_and_snapshot_drift() {
        let mut document = ferrosky_api::docs::asyncapi();
        document["info"]["description"] = Value::String("Changed".into());
        assert!(check_snapshot(&document).is_err());
        document["asyncapi"] = Value::String("2.6.0".into());
        assert!(validate(&document).is_err());
    }
}
