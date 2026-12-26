// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Parameter contracts of the dual-rig coordination instructions (M11).

use serde_json::{Value, json};

use super::{numeric, object};

pub(super) fn parameters(kind: &str) -> Option<Value> {
    let timeout = || numeric(json!({"type": "number", "minimum": 1, "maximum": 86_400}));
    let name = || json!({"type": "string", "minLength": 1, "maxLength": 64});
    Some(match kind {
        "peer.waitForGroup" => object([("timeoutS", timeout())], &["timeoutS"]),
        "peer.signal" => object([("name", name()), ("payload", json!({}))], &["name"]),
        "peer.waitForSignal" => object(
            [("name", name()), ("timeoutS", timeout())],
            &["name", "timeoutS"],
        ),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_contracts_are_closed_and_require_their_fields() {
        for (kind, required) in [
            ("peer.waitForGroup", json!(["timeoutS"])),
            ("peer.signal", json!(["name"])),
            ("peer.waitForSignal", json!(["name", "timeoutS"])),
        ] {
            let schema = parameters(kind).expect(kind);
            assert_eq!(schema["additionalProperties"], json!(false), "{kind}");
            assert_eq!(schema["required"], required, "{kind}");
        }
        let signal = parameters("peer.signal").expect("signal");
        assert_eq!(signal["properties"]["name"]["maxLength"], 64);
        assert!(parameters("peer.unknown").is_none());
    }
}
