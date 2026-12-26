// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Every rejection and wait reason has a message in both GUI catalogues, and the wire shape
//! of a rejection is the documented one.

use ferrosky_scheduler::planner::{Rejection, WaitReason};
use jiff::Timestamp;

fn catalogue(lang: &str) -> String {
    let path = format!(
        "{}/../../bins/ferrosky-gui/locales/{lang}/scheduler.ftl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path).unwrap()
}

fn all_rejections() -> Vec<Rejection> {
    vec![
        Rejection::Disabled,
        Rejection::Skipped,
        Rejection::Complete,
        Rejection::NoFilter,
        Rejection::DateRange,
        Rejection::NotVisible,
        Rejection::MaxAltitude,
        Rejection::MeridianWindow,
        Rejection::FlipPause,
        Rejection::HourAngle,
        Rejection::Twilight,
        Rejection::Moon,
        Rejection::MoonMustBeDown,
        Rejection::VisibleLater {
            at: Timestamp::UNIX_EPOCH,
        },
        Rejection::Unsafe,
        Rejection::Outscored,
    ]
}

#[test]
fn every_reason_has_a_message_in_both_languages() {
    let ids: Vec<&str> = all_rejections().iter().map(|r| r.reason_id()).collect();
    assert_eq!(ids, Rejection::REASON_IDS);
    let waits = [
        WaitReason::NothingVisible,
        WaitReason::Unsafe,
        WaitReason::Twilight,
    ];
    let wait_ids: Vec<&str> = waits.iter().map(|r| r.reason_id()).collect();
    assert_eq!(wait_ids, WaitReason::REASON_IDS);
    for lang in ["en", "de"] {
        let text = catalogue(lang);
        for id in &ids {
            assert!(
                text.contains(&format!("\nscheduler-reject-{id} = ")),
                "{lang}: scheduler-reject-{id}"
            );
        }
        for id in &wait_ids {
            assert!(
                text.contains(&format!("\nscheduler-wait-{id} = ")),
                "{lang}: scheduler-wait-{id}"
            );
        }
    }
}

#[test]
fn rejection_wire_shape_is_a_tagged_object() {
    let plain = serde_json::to_value(Rejection::NotVisible).unwrap();
    assert_eq!(plain, serde_json::json!({"kind": "notVisible"}));
    let later = serde_json::to_value(Rejection::VisibleLater {
        at: "2027-03-21T01:00:00Z".parse().unwrap(),
    })
    .unwrap();
    assert_eq!(
        later,
        serde_json::json!({"kind": "visibleLater", "at": "2027-03-21T01:00:00Z"})
    );
    let back: Rejection = serde_json::from_value(later).unwrap();
    assert!(matches!(back, Rejection::VisibleLater { .. }));
}
