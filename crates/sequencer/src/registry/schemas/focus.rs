// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use serde_json::{Value, json};

use super::{
    choices, coordinates, nonnegative_number, numeric, object, positive_integer, positive_number,
    string,
};

pub(super) fn parameters(kind: &str) -> Option<Value> {
    let bounded = |maximum| numeric(json!({"type": "number", "minimum": 0, "maximum": maximum}));
    let integer = || numeric(json!({"type": "integer"}));
    Some(match kind {
        "autofocus.runAutofocus" => object(
            [
                ("exposureS", nonnegative_number()),
                ("binning", positive_integer()),
                ("gain", integer()),
                ("offset", integer()),
                ("subframe", json!({"type": "object"})),
                ("filter", string()),
                ("initialPosition", integer()),
                ("options", json!({"type": "object"})),
            ],
            &[],
        ),
        "trigger.meridianFlip" | "trigger.programmableMeridianFlip" => object(
            [
                ("postTransitSide", choices(&["east", "west"])),
                ("earliestMinutesAfterMeridian", bounded(60)),
                ("latestMinutesAfterMeridian", bounded(60)),
                ("settleSeconds", bounded(300)),
                ("recenter", json!({"type": "boolean"})),
                ("target", coordinates()),
                ("capture", json!({"type": "object"})),
            ],
            &[],
        ),
        "trigger.autofocusAfterFilterChange" => object([], &[]),
        "trigger.autofocusAfterTime" => object([("minutes", positive_number())], &[]),
        "trigger.autofocusAfterTemperatureChange" => object([("deltaC", positive_number())], &[]),
        "trigger.centerAfterDrift" => object(
            [
                ("target", coordinates()),
                ("count", positive_integer()),
                ("distanceArcmin", positive_number()),
                ("capture", json!({"type": "object"})),
            ],
            &[],
        ),
        "trigger.autofocusAfterHfrIncrease" => object(
            [
                (
                    "amountPercent",
                    numeric(json!({"type": "number", "minimum": 1, "maximum": 1000})),
                ),
                (
                    "sampleSize",
                    numeric(json!({"type": "integer", "minimum": 3, "maximum": 1000})),
                ),
                ("trendPerFilter", json!({"type": "boolean"})),
            ],
            &[],
        ),
        _ => return None,
    })
}
