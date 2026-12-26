// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! N.I.N.A. keeps the meridian flip window in the profile, so imports get flagged defaults.

use ferrosky_nina_import::{Disposition, convert};
use ferrosky_sequencer::SequenceDoc;
use serde_json::json;

#[test]
fn meridian_flip_trigger_gets_nina_profile_defaults_and_a_review_note() {
    let imported = convert(&json!({
        "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
        "Triggers": {"$values": [{
            "$type": "NINA.Sequencer.Trigger.MeridianFlip.MeridianFlipTrigger, NINA.Sequencer",
            "TriggerRunner": {
                "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
                "Items": {"$values": []},
                "Conditions": {"$values": []},
                "Triggers": {"$values": []}
            }
        }]}
    }))
    .unwrap();
    let document: SequenceDoc = serde_json::from_value(imported.document).unwrap();
    document.validate().unwrap();
    let trigger = &document.root.triggers[0];
    assert_eq!(trigger.kind, "trigger.meridianFlip");
    assert!(
        trigger.items.is_empty(),
        "the fixed flip runner is not imported"
    );
    assert_eq!(
        json!(trigger.params),
        json!({
            "earliestMinutesAfterMeridian": 5.0,
            "latestMinutesAfterMeridian": 10.0,
            "settleSeconds": 30.0,
            "recenter": true
        })
    );
    let entry = &imported.report[1];
    assert_eq!(entry.kind, "trigger.meridianFlip");
    assert_eq!(entry.disposition, Disposition::Lossy);
    let note = entry.unmapped_fields["MeridianFlipSettings"]
        .as_str()
        .unwrap();
    assert!(note.contains("check your N.I.N.A. profile"), "{note}");
    assert!(!entry.unmapped_fields.contains_key("TriggerRunner"));
}
