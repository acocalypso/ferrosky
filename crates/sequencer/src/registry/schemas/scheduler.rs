// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Closed parameter contracts for scheduler nodes.

use super::{Value, json, object};

pub(super) fn parameters(kind: &str) -> Option<Value> {
    let count = || json!({"type":["integer","null"],"minimum":1,"maximum":10000});
    let flag = || json!({"type":"boolean"});
    let positive = || json!({"type":["number","null"],"exclusiveMinimum":0});
    let retain = || json!({"type":["integer","null"],"minimum":10,"maximum":1000});
    match kind {
        "container.scheduler" => {
            let focus = object(
                [
                    ("atTargetStart", flag()),
                    ("afterExposures", count()),
                    ("afterFilterChange", flag()),
                    ("afterMinutes", positive()),
                    ("afterTemperatureChangeC", positive()),
                    (
                        "afterHfrIncreasePercent",
                        json!({"type":["number","null"],"minimum":1,"maximum":1000}),
                    ),
                ],
                &[],
            );
            let options = object(
                [
                    (
                        "acquisition",
                        json!({"type":"string","enum":["center","slew","none"]}),
                    ),
                    (
                        "solveExposureS",
                        json!({"type":["number","null"],"exclusiveMinimum":0,"maximum":3600}),
                    ),
                    ("autofocus", focus),
                    ("meridianFlip", flag()),
                    ("ditherEvery", count()),
                    ("startGuiding", flag()),
                ],
                &[],
            );
            Some(object(
                [
                    (
                        "idleWaitMaxS",
                        json!({"type":["integer","null"],"minimum":60,"maximum":86400}),
                    ),
                    ("retainChildren", retain()),
                    ("targetOptions", options),
                ],
                &[],
            ))
        }
        "container.schedulerVisit" => Some(object([("retainChildren", retain())], &[])),
        "condition.schedulerVisit" => Some(object([], &[])),
        _ => None,
    }
}
