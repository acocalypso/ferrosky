// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat containers, shaped like N.I.N.A.'s serialization test corpus
//! (`NINA.Test/Sequencer/Serialization/LegacySequences/v3.2`).

use ferrosky_nina_import::{Disposition, convert};
use ferrosky_sequencer::SequenceDoc;
use serde_json::{Value, json};

const NS: &str = "NINA.Sequencer.SequenceItem";

fn item(class: &str, fields: Value) -> Value {
    let mut object = json!({"$type": format!("{NS}.{class}, NINA.Sequencer"),
        "ErrorBehavior": 0, "Attempts": 1});
    if let (Some(object), Value::Object(fields)) = (object.as_object_mut(), fields) {
        object.extend(fields);
    }
    object
}

/// The fixed child list of the panel flat containers.
fn panel_children(brightness: i64, exposure: f64, image_type: &str, light: bool) -> Value {
    json!({"$values": [
        item("FlatDevice.CloseCover", json!({})),
        item("FlatDevice.ToggleLight", json!({"OnOff": light})),
        item("FilterWheel.SwitchFilter", json!({"Filter": {"Name": "Ha", "Position": 2}})),
        item("FlatDevice.SetBrightness", json!({"Brightness": brightness})),
        {
            "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
            "ErrorBehavior": 0, "Attempts": 1,
            "Strategy": {"$type":
                "NINA.Sequencer.Container.ExecutionStrategy.SequentialStrategy, NINA.Sequencer"},
            "Items": {"$values": [item("Imaging.TakeExposure", json!({
                "ExposureTime": exposure, "Gain": 120, "Offset": -1,
                "Binning": {"X": 2, "Y": 2}, "ImageType": image_type, "ExposureCount": 0
            }))]},
            "Conditions": {"$values": [{
                "$type": "NINA.Sequencer.Conditions.LoopCondition, NINA.Sequencer",
                "CompletedIterations": 3, "Iterations": 25
            }]}
        },
        item("FlatDevice.ToggleLight", json!({"OnOff": false})),
        item("FlatDevice.OpenCover", json!({}))
    ]})
}

fn flat(class: &str, fields: Value, children: Value) -> Value {
    let mut object = item(&format!("FlatDevice.{class}"), fields);
    object["Items"] = children;
    object["Conditions"] = json!({"$values": []});
    object["Triggers"] = json!({"$values": []});
    object["Strategy"] = json!({"$type":
        "NINA.Sequencer.Container.ExecutionStrategy.SequentialStrategy, NINA.Sequencer"});
    object
}

fn import(source: &Value) -> (SequenceDoc, Vec<ferrosky_nina_import::ReportEntry>) {
    let imported = convert(source).unwrap();
    let document: SequenceDoc = serde_json::from_value(imported.document).unwrap();
    document.validate().unwrap();
    (document, imported.report)
}

#[test]
fn panel_flat_containers_become_parameterized_instructions() {
    let (document, report) = import(&json!([
        flat(
            "AutoExposureFlat",
            json!({"KeepPanelClosed": true, "MinExposure": 0.0, "MaxExposure": 10.0,
                "HistogramTargetPercentage": 0.45, "HistogramTolerancePercentage": 0.08}),
            panel_children(50, 0.0, "FLAT", true),
        ),
        flat(
            "AutoBrightnessFlat",
            json!({"KeepPanelClosed": false, "MinBrightness": 20, "MaxBrightness": 100,
                "HistogramTargetPercentage": 0.5, "HistogramTolerancePercentage": 0.1}),
            panel_children(0, 1.5, "FLAT", true),
        ),
        flat(
            "TrainedFlatExposure",
            json!({"KeepPanelClosed": false}),
            panel_children(0, 0.0, "FLAT", true),
        ),
        flat(
            "TrainedDarkFlatExposure",
            json!({"KeepPanelClosed": true}),
            panel_children(0, 0.0, "DARK", false),
        ),
    ]));
    let items = &document.root.items;
    let capture = json!({"count": 25, "gain": 120, "binning": 2, "filter": "Ha"});
    let with = |extra: Value| {
        let mut expected = capture.clone();
        if let (Some(expected), Value::Object(extra)) = (expected.as_object_mut(), extra) {
            expected.extend(extra);
        }
        expected
    };
    assert_eq!(items[0].kind, "flatDevice.autoExposureFlat");
    // A zero minimum selects the camera limit, the native default.
    assert_eq!(
        json!(items[0].params),
        with(
            json!({"keepPanelClosed": true, "maxExposureS": 10.0, "brightness": 50,
            "targetFraction": 0.45, "toleranceFraction": 0.08})
        )
    );
    assert_eq!(items[1].kind, "flatDevice.autoBrightnessFlat");
    assert_eq!(
        json!(items[1].params),
        with(
            json!({"keepPanelClosed": false, "minBrightness": 20, "maxBrightness": 100,
            "exposureS": 1.5, "targetFraction": 0.5, "toleranceFraction": 0.1})
        )
    );
    assert_eq!(items[2].kind, "flatDevice.trainedFlatExposure");
    assert_eq!(
        json!(items[2].params),
        with(json!({"keepPanelClosed": false}))
    );
    assert_eq!(items[3].kind, "flatDevice.trainedDarkFlatExposure");
    assert_eq!(
        json!(items[3].params),
        with(json!({"keepPanelClosed": true}))
    );
    for node in items {
        assert!(node.items.is_empty() && node.conditions.is_empty());
    }
    // The fixed children are folded into the flat node and get no report entries.
    assert_eq!(report.len(), 5);
    assert!(
        report
            .iter()
            .all(|entry| entry.disposition == Disposition::Mapped),
        "{report:#?}"
    );
}

#[test]
fn sky_flats_map_bounds_and_report_requested_dithering() {
    let children = json!({"$values": [
        item("Utility.Annotation", json!({"Text": null})),
        item("Utility.Annotation", json!({"Text": null})),
        item("FilterWheel.SwitchFilter", json!({"Filter": null})),
        item("Utility.Annotation", json!({"Text": null})),
        {
            "$type": "NINA.Sequencer.Container.SequentialContainer, NINA.Sequencer",
            "Items": {"$values": [item("Imaging.TakeExposure", json!({
                "ExposureTime": 0.0, "Gain": -1, "Offset": -1,
                "Binning": {"X": 1, "Y": 1}, "ImageType": "FLAT", "ExposureCount": 0
            }))]},
            "Conditions": {"$values": [{
                "$type": "NINA.Sequencer.Conditions.LoopCondition, NINA.Sequencer",
                "Iterations": 10
            }]}
        }
    ]});
    let fields = |dither: bool| {
        json!({"MinExposure": 0.5, "MaxExposureDefinition": "maxSky * 2", "MaxExposure": 10.0,
            "HistogramTargetPercentage": 0.5, "HistogramTolerancePercentage": 0.1,
            "ShouldDither": dither, "DitherPixels": 5.0, "DitherSettleTime": 10.0})
    };
    let (document, report) = import(&json!([
        flat("SkyFlat", fields(false), children.clone()),
        flat("SkyFlat", fields(true), children),
    ]));
    let quiet = &document.root.items[0];
    assert_eq!(quiet.kind, "flatDevice.skyFlat");
    assert_eq!(
        json!(quiet.params),
        json!({"count": 10, "binning": 1, "minExposureS": 0.5,
            "maxExposureS": {"expr": "maxSky * 2"},
            "targetFraction": 0.5, "toleranceFraction": 0.1, "dither": false})
    );
    assert_eq!(document.root.items[1].params["dither"], true);
    assert_eq!(report[1].disposition, Disposition::Mapped);
    assert_eq!(report[2].disposition, Disposition::Lossy);
    let lost: Vec<_> = report[2]
        .unmapped_fields
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(lost, ["DitherPixels", "DitherSettleTime"]);
}

#[test]
fn unexpected_flat_children_are_reported_instead_of_dropped_silently() {
    let mut children = panel_children(50, 0.0, "FLAT", true);
    children["$values"]
        .as_array_mut()
        .unwrap()
        .push(item("Utility.WaitForTimeSpan", json!({"Time": 5})));
    let (document, report) = import(&flat(
        "AutoExposureFlat",
        json!({"MinExposure": 1.0, "MaxExposure": 2.0}),
        children,
    ));
    assert_eq!(document.root.kind, "flatDevice.autoExposureFlat");
    assert_eq!(
        document.root.items.len(),
        0,
        "the fixed children are folded"
    );
    assert_eq!(report[0].disposition, Disposition::Lossy);
    assert!(report[0].unmapped_fields.contains_key("Items"));
}

#[test]
#[ignore = "uses the versioned serialization fixture from the local NINA checkout"]
fn upstream_corpus_flat_containers_map_without_loss() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../reference/nina/NINA.Test/Sequencer/Serialization/LegacySequences/v3.2/\
         master-3.2-all-sequence-entities.sequence.json",
    );
    let source = std::fs::read_to_string(path).unwrap();
    let source: Value = serde_json::from_str(source.trim_start_matches('\u{feff}')).unwrap();
    let imported = convert(&source).unwrap();
    let flats: Vec<_> = imported
        .report
        .iter()
        .filter(|entry| entry.kind.starts_with("flatDevice.") && entry.kind.contains("Flat"))
        .collect();
    let kinds: std::collections::BTreeSet<_> = flats.iter().map(|entry| &entry.kind).collect();
    assert_eq!(kinds.len(), 5, "{kinds:?}");
    for entry in flats {
        // Sky-flat dithering has no native equivalent yet and is reported when requested.
        let dither = entry.unmapped_fields.get("ShouldDither") == Some(&json!(true))
            && entry.unmapped_fields.len() == 3;
        assert!(
            entry.disposition == Disposition::Mapped || dither,
            "{} {:?}",
            entry.source_path,
            entry.unmapped_fields
        );
    }
}
