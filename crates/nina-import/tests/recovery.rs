// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_nina_import::{Disposition, convert};
use ferrosky_sequencer::SequenceDoc;
use serde_json::json;

#[test]
fn import_preserves_reconnect_targets_and_temperature_move_expressions() {
    let imported = convert(&json!({
        "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
        "Items": [{
            "$type": "NINA.Sequencer.SequenceItem.Focuser.MoveFocuserByTemperature, NINA.Sequencer",
            "Slope": -4,
            "SlopeExpression": {"Definition": "0 - focusStepsPerDegree"},
            "Intercept": -1.5,
            "Absolute": false
        }],
        "Triggers": [
            {
                "$type": "NINA.Sequencer.Trigger.Connect.ReconnectTrigger, NINA.Sequencer",
                "SelectedDevice": "Telescope"
            },
            {"$type": "NINA.Sequencer.Trigger.Connect.ReconnectOnDownloadFailure, NINA.Sequencer"}
        ]
    }))
    .unwrap();
    let document: SequenceDoc = serde_json::from_value(imported.document).unwrap();
    document.validate().unwrap();
    let items = &document.root.items;
    assert_eq!(items[0].kind, "focuser.moveFocuserByTemperature");
    assert_eq!(
        json!(items[0].params),
        json!({
            "slope": {"expr": "0 - focusStepsPerDegree"},
            "intercept": -1.5,
            "absolute": false
        })
    );
    let triggers = &document.root.triggers;
    assert_eq!(triggers[0].kind, "trigger.reconnect");
    assert_eq!(triggers[0].params["kind"], "mount");
    assert_eq!(triggers[1].kind, "trigger.reconnectOnDownloadFailure");
    assert!(triggers[1].params.is_empty());
    assert!(
        imported
            .report
            .iter()
            .all(|node| node.disposition == Disposition::Mapped)
    );
}
