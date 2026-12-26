// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_nina_import::{Disposition, ImportError, convert};
use ferrosky_sequencer::SequenceDoc;
use serde_json::{Value, json};

const SEQUENTIAL: &str = "NINA.Sequencer.Container.SequentialContainer, NINA";
const EXPOSURE: &str = "NINA.Sequencer.SequenceItem.Imaging.TakeExposure, NINA.Sequencer";

#[test]
fn nested_take_many_exposures_preserves_the_capture_and_loop() {
    let imported = convert(&json!({
        "$type": "NINA.Sequencer.SequenceItem.Imaging.TakeManyExposures, NINA.Sequencer",
        "Items": {"$values": [{
            "$type": EXPOSURE, "ExposureTime": 0.1, "ImageType": "DARK"
        }]},
        "Conditions": {"$values": [{
            "$type": "NINA.Sequencer.Conditions.LoopCondition, NINA.Sequencer", "Iterations": 3
        }]}
    }))
    .unwrap();
    serde_json::from_value::<SequenceDoc>(imported.document.clone()).unwrap();
    let root = &imported.document["root"];
    assert_eq!(root["kind"], "container.sequential");
    assert_eq!(root["items"][0]["kind"], "imaging.takeExposure");
    assert_eq!(
        root["items"][0]["params"],
        json!({"exposureS": 0.1, "type": "dark"})
    );
    assert_eq!(root["conditions"][0]["kind"], "condition.loopCount");
    assert_eq!(root["conditions"][0]["params"], json!({"count": 3}));
}

#[test]
fn maps_exported_predicate_expressions_for_containers_and_loop_conditions() {
    let imported = convert(&json!({
        "$type": "NINA.Sequencer.Container.ConditionalContainer, NINA.Sequencer",
        "Predicate": 0,
        "PredicateExpression": {"Definition": " altitude > 30 "},
        "Conditions": {"$values": [{
            "$type": "NINA.Sequencer.Conditions.LoopWhile, NINA.Sequencer",
            "PredicateExpression": {"Definition": " remaining > 0 "}
        }]}
    }))
    .unwrap();
    let root = &imported.document["root"];
    assert_eq!(root["kind"], "container.conditional");
    assert_eq!(root["params"], json!({"expression": "altitude > 30"}));
    let condition = &root["conditions"][0];
    assert_eq!(condition["kind"], "condition.loopWhile");
    assert_eq!(condition["params"], json!({"expression": "remaining > 0"}));
    assert!(
        imported
            .report
            .iter()
            .all(|report| report.disposition == Disposition::Mapped)
    );
}

#[test]
fn variable_initializers_resets_and_local_time_keep_the_exported_intent() {
    let imported = convert(&json!([
        {
            "$type": "NINA.Sequencer.SequenceItem.Expressions.GlobalConstant, NINA.Sequencer",
            "Identifier": "baseExposure", "Expr": {"Definition": "30"}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Expressions.Variable, NINA.Sequencer",
            "Identifier": "exposure", "OriginalDefinition": "baseExposure", "Expr": {"Definition": "999"}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Expressions.ResetVariable, NINA.Sequencer",
            "Variable": "exposure", "Expr": {"Definition": "exposure + 5"}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Expressions.ResetVariableToDate, NINA.Sequencer",
            "Variable": "deadline", "Hours": 23, "Minutes": 30,
            "SelectedProvider": {"$type": "NINA.Sequencer.Utility.DateTimeProvider.TimeProvider, NINA.Sequencer"}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Expressions.ResetVariableToDate, NINA.Sequencer",
            "Variable": "deadline", "MinutesOffset": -15,
            "SelectedProvider": {"$type": "NINA.Sequencer.Utility.DateTimeProvider.DuskProvider, NINA.Sequencer"}
        }
    ]))
    .unwrap();
    let items = imported.document["root"]["items"].as_array().unwrap();
    assert_eq!(
        items[0]["params"],
        json!({"name": "baseExposure", "expression": "30"})
    );
    assert_eq!(
        items[1]["params"],
        json!({"name": "exposure", "expression": "baseExposure"})
    );
    assert_eq!(
        items[2]["params"],
        json!({"name": "exposure", "expression": "exposure + 5"})
    );
    assert_eq!(
        items[3]["params"],
        json!({
            "name": "deadline", "provider": "localTime", "hours": 23, "minutes": 30, "seconds": 0
        })
    );
    assert_eq!(items[4]["params"], json!({"name": "deadline"}));
    assert_eq!(imported.report[5].disposition, Disposition::Lossy);
    assert_eq!(imported.report[5].unmapped_fields["MinutesOffset"], -15);
}

#[test]
fn timing_keeps_nina_units_predicates_and_target_inheritance() {
    let imported = convert(&json!([
        {
            "$type": "NINA.Sequencer.SequenceItem.Utility.WaitForAltitude, NINA.Sequencer",
            "AboveOrBelow": "<",
            "HasDsoParent": true,
            "OffsetExpression": {"Definition": "maxAltitude"},
            "Data": {"Coordinates": {"RAHours": 5, "DecDegrees": 15}, "Offset": 30}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Utility.WaitForSunAltitude, NINA.Sequencer",
            "Data": {"Offset": 0.0, "Comparator": 3}
        },
        {
            "$type": "NINA.Sequencer.Conditions.MoonIlluminationCondition, NINA.Sequencer",
            "UserMoonIllumination": 25, "Comparator": 2
        },
        {
            "$type": "NINA.Sequencer.Conditions.TimeSpanCondition, NINA.Sequencer",
            "Hours": 1, "Minutes": 5, "Seconds": 10
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Utility.WaitForTime, NINA.Sequencer",
            "Hours": 23, "Minutes": 31,
            "SelectedProvider": {"$type": "NINA.Sequencer.Utility.DateTimeProvider.TimeProvider, NINA.Sequencer"}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Utility.WaitForTime, NINA.Sequencer",
            "Hours": 1, "MinutesOffset": -15,
            "SelectedProvider": {"$type": "NINA.Sequencer.Utility.DateTimeProvider.NauticalDuskProvider, NINA.Sequencer"}
        }
    ]))
    .unwrap();
    let items = imported.document["root"]["items"].as_array().unwrap();
    assert_eq!(
        items[0]["params"],
        json!({
            "altitudeDeg": {"expr": "maxAltitude"}, "comparison": "lte"
        })
    );
    assert_eq!(
        items[1]["params"],
        json!({"altitudeDeg": -0.833, "comparison": "lte"})
    );
    assert_eq!(
        items[2]["params"],
        json!({"illuminationFraction": 0.25, "comparison": "gt"})
    );
    assert_eq!(items[3]["params"], json!({"durationS": 3910}));
    assert_eq!(
        items[4]["params"],
        json!({"time": "23:31:00", "provider": "local"})
    );
    assert_eq!(
        items[5]["params"],
        json!({"provider": "nauticalDusk", "offsetMinutes": -15})
    );
    assert_eq!(imported.report[5].disposition, Disposition::Lossy);
    assert!(
        imported.report[5]
            .unmapped_fields
            .contains_key("SelectedProvider")
    );
}

#[test]
fn zero_nina_dither_cadence_remains_a_valid_disabled_cadence() {
    let imported = convert(&json!({
        "$type": SEQUENTIAL,
        "Triggers": [{
            "$type": "NINA.Sequencer.Trigger.Guider.DitherAfterExposures, NINA.Sequencer",
            "AfterExposures": 0
        }]
    }))
    .unwrap();
    assert_eq!(
        imported.document["root"]["triggers"][0]["params"],
        json!({"count": 0})
    );
    assert_eq!(imported.report[1].disposition, Disposition::Mapped);
}

#[test]
fn legacy_switch_filter_null_retains_the_current_filter() {
    let imported = convert(&json!({
        "$type": "NINA.Sequencer.SequenceItem.FilterWheel.SwitchFilter, NINA.Sequencer",
        "Filter": null
    }))
    .unwrap();
    assert_eq!(
        imported.document["root"]["params"],
        json!({"useCurrent": true})
    );
    assert_eq!(imported.report[0].disposition, Disposition::Mapped);
}

#[test]
fn observatory_actions_map_device_selection_modes_and_signed_positions() {
    let imported = convert(&json!([
        {
            "$type": "NINA.Sequencer.SequenceItem.Connect.ConnectEquipment, NINA.Sequencer",
            "SelectedDevice": "Safety Monitor"
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Camera.DewHeater, NINA.Sequencer",
            "OnOff": false
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Focuser.MoveFocuserRelative, NINA.Sequencer",
            "RelativePosition": -10,
            "RelativePositionExpression": {"Definition": "focusSteps * -2"}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Telescope.SetTracking, NINA.Sequencer",
            "TrackingMode": 5
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Telescope.SlewScopeToAltAz, NINA.Sequencer",
            "Coordinates": {"AzDegrees": 123, "AzMinutes": 30, "AltDegrees": 3,
                "AltMinutes": 15, "NegativeAlt": true}
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Dome.SlewDomeAzimuth, NINA.Sequencer",
            "AzimuthDegrees": 121.5
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Rotator.MoveRotatorMechanical, NINA.Sequencer",
            "MechanicalPosition": 240
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.FlatDevice.SetBrightness, NINA.Sequencer",
            "Brightness": 20
        },
        {
            "$type": "NINA.Sequencer.SequenceItem.Switch.SetSwitchValue, NINA.Sequencer",
            "Value": 2.5, "SwitchIndex": 3
        }
    ]))
    .unwrap();
    let items = imported.document["root"]["items"].as_array().unwrap();
    assert_eq!(items[0]["params"], json!({"kind": "safety-monitor"}));
    assert_eq!(items[1]["params"], json!({"enabled": false}));
    assert_eq!(
        items[2]["params"],
        json!({"delta": {"expr": "focusSteps * -2"}})
    );
    assert_eq!(items[3]["params"], json!({"mode": "stopped"}));
    assert_eq!(
        items[4]["params"],
        json!({"altAz": {"azDeg": 123.5, "altDeg": -3.25}})
    );
    assert_eq!(items[5]["params"], json!({"azimuthDeg": 121.5}));
    assert_eq!(items[6]["params"], json!({"angleDeg": 240}));
    assert_eq!(items[7]["params"], json!({"brightness": 20}));
    assert_eq!(items[8]["params"], json!({"value": 2.5}));
    let switch = &imported.report[9];
    assert_eq!(switch.disposition, Disposition::Lossy);
    assert_eq!(switch.unmapped_fields["SwitchIndex"], 3);
    assert!(
        switch.unmapped_fields["channel"]
            .as_str()
            .unwrap()
            .contains("writable Ferrosky switch channel")
    );
}

#[test]
fn shared_items_get_distinct_stable_ids_and_parent_backrefs_remain_valid() {
    let source = json!({
        "$type": SEQUENTIAL,
        "$id": "root",
        "Name": "Target session",
        "Items": {"$id": "list", "$values": [
            {"$ref": "take"},
            {"$id": "take", "$type": EXPOSURE, "Parent": {"$ref": "root"},
             "Attempts": 3, "ErrorBehavior": 1, "Status": 5,
             "ExposureTime": 30, "ExposureTimeDefinition": "baseExposure * 2",
             "ExposureCount": 4, "ImageType": "LIGHT", "Gain": -1,
             "Binning": {"X": 2, "Y": 2}, "Extra": 10}
        ]}
    });
    let imported = convert(&source).unwrap();
    assert_eq!(imported, convert(&source).unwrap());
    let items = imported.document["root"]["items"].as_array().unwrap();
    assert_ne!(items[0]["id"], items[1]["id"]);
    assert_eq!(
        items[0]["params"],
        json!({
            "exposureS": {"expr": "baseExposure * 2"}, "count": 4, "type": "light", "binning": 2
        })
    );
    assert_eq!(items[0]["enabled"], false);
    assert_eq!(items[0]["attempts"], 3);
    assert_eq!(items[0]["errorBehavior"], "skipContainer");
    assert_eq!(
        imported.report[0].source_name.as_deref(),
        Some("Target session")
    );
    assert_eq!(imported.report[1].source_path, "/Items/$values/0");
    assert_eq!(imported.report[1].disposition, Disposition::Lossy);
    assert_eq!(imported.report[1].unmapped_fields["Extra"], 10);
    let bytes = serde_json::to_vec(&imported.document).unwrap();
    SequenceDoc::from_json(&bytes).unwrap();
}

#[test]
fn converts_exact_polar_type_and_preserves_a_lookalike_plugin_as_raw() {
    let unknown = json!({"$type": "NINA.Sequencer.SequenceItem.Imaging.TakeExposure, OtherPlugin",
        "Nested": {"setting": true}});
    let result = convert(&json!([
        {
            "$type": "NINA.Plugins.PolarAlignment.Instructions.PolarAlignment, NINA.Plugins.PolarAlignment",
            "ManualMode": true,
            "ExposureTime": 2.5,
            "MoveRate": 3,
            "AlignmentTolerance": 1,
            "TargetDistance": 20,
            "EastDirection": false,
            "SearchRadius": 5
        },
        unknown
    ])).unwrap();
    let items = result.document["root"]["items"].as_array().unwrap();
    assert_eq!(items[0]["kind"], "polar.alignment");
    assert_eq!(
        items[0]["params"],
        json!({
            "manualMode": true, "exposureS": 2.5, "slewRateDegS": 3,
            "toleranceArcmin": 1, "raStepDeg": -20.0
        })
    );
    assert_eq!(result.report[1].unmapped_fields["SearchRadius"], 5);
    assert_eq!(items[1]["kind"], "unsupported");
    assert_eq!(items[1]["enabled"], false);
    assert_eq!(items[1]["params"]["raw"], unknown);
    assert_eq!(result.report[2].disposition, Disposition::Unknown);
}

#[test]
fn rejects_malformed_and_cyclic_executable_references() {
    let malformed = json!({"$type": SEQUENTIAL, "Items": {"$values": [], "Other": true}});
    let missing = json!({"$type": SEQUENTIAL, "Items": [{"$ref": "missing"}]});
    let duplicate =
        json!({"$type": SEQUENTIAL, "$id": "same", "Items": [{"$id": "same", "$type": EXPOSURE}]});
    let cyclic = json!({"$type": SEQUENTIAL, "$id": "root", "Items": [{"$ref": "root"}]});
    let collection_cycle = json!({"$id": "l", "$values": [{"$ref": "l"}]});
    assert!(matches!(convert(&malformed), Err(ImportError::Metadata(_))));
    assert!(matches!(
        convert(&missing),
        Err(ImportError::UnknownReference(_))
    ));
    assert!(matches!(
        convert(&duplicate),
        Err(ImportError::DuplicateId(_))
    ));
    assert!(matches!(convert(&cyclic), Err(ImportError::Cycle(_))));
    assert!(matches!(
        convert(&collection_cycle),
        Err(ImportError::Cycle(_))
    ));
}

#[test]
fn bounds_amplification_when_aliases_retain_large_unmapped_payloads() {
    let mut items =
        vec![json!({"$id": "large", "$type": "Plugin.Unknown", "Raw": "x".repeat(512 * 1024)})];
    items.extend((0..32).map(|_| json!({"$ref": "large"})));
    assert!(matches!(
        convert(&Value::Array(items)),
        Err(ImportError::Limit(_))
    ));
}

#[test]
#[ignore = "uses bundled templates and versioned fixtures from the local NINA checkout"]
fn imports_the_upstream_nina_templates_and_serialization_fixtures() {
    let checkout = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../reference/nina");
    let templates = checkout.join("NINA/Sequencer/Examples");
    let fixtures = checkout.join("NINA.Test/Sequencer/Serialization/LegacySequences");
    for path in [
        templates.join("Basic Sequence End.template.json"),
        templates.join("Basic Sequence Startup.template.json"),
        templates.join("Basic Sequence Target.template.json"),
        fixtures.join("AltitudeSymbols.json"),
        fixtures.join("InheritedWaitCoordinates.json"),
        fixtures.join("v3.2/master-3.2-all-sequence-entities.sequence.json"),
    ] {
        let name = path.display();
        let source =
            std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{name}: {error}"));
        let source: Value = serde_json::from_str(source.trim_start_matches('\u{feff}')).unwrap();
        let imported = convert(&source).unwrap_or_else(|error| panic!("{name}: {error}"));
        let entries = imported
            .report
            .iter()
            .filter(|entry| entry.disposition == Disposition::Unknown)
            .map(|entry| entry.source_type.as_deref())
            .collect::<std::collections::BTreeSet<_>>();
        assert!(entries.is_empty(), "{name}: {entries:?}");
        let output = serde_json::to_vec(&imported.document).unwrap();
        SequenceDoc::from_json(&output).unwrap_or_else(|error| panic!("{name}: {error}"));
    }
}
