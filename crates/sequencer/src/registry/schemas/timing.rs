// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use serde_json::{Value, json};

use super::{choices, coordinates, elevation, field, nonnegative_number, numeric, object, string};

pub(super) fn parameters(kind: &str) -> Option<Value> {
    Some(match kind {
        "utility.waitForTime" | "condition.time" => json!({
            "oneOf": [
                object(
                    [
                        ("time", wall_time()),
                        ("provider", choices(&["local", "utc"])),
                        ("rolloverTime", wall_time()),
                    ],
                    &["time"],
                ),
                object(
                    [
                        ("provider", choices(&super::super::SOLAR_TIME_PROVIDERS.map(|(id, _)| id))),
                        ("offsetMinutes", numeric(json!({"type": "integer"}))),
                    ],
                    &["provider"],
                ),
            ]
        }),
        "condition.timeSpan" => field("durationS", nonnegative_number(), true),
        "utility.waitUntil" => field("expression", string(), true),
        "utility.waitForAltitude" | "condition.altitude" => object(
            [
                ("target", coordinates()),
                ("altitudeDeg", elevation()),
                ("comparison", comparison()),
            ],
            &["altitudeDeg"],
        ),
        "utility.waitForSunAltitude"
        | "utility.waitForMoonAltitude"
        | "condition.sunAltitude"
        | "condition.moonAltitude" => object(
            [("altitudeDeg", elevation()), ("comparison", comparison())],
            &["altitudeDeg", "comparison"],
        ),
        "condition.moonIllumination" => object(
            [
                (
                    "illuminationFraction",
                    numeric(json!({ "type": "number", "minimum": 0, "maximum": 1 })),
                ),
                ("comparison", comparison()),
            ],
            &["illuminationFraction", "comparison"],
        ),
        "utility.waitUntilAboveHorizon" | "condition.aboveHorizon" => {
            object([("target", coordinates()), ("offsetDeg", elevation())], &[])
        }
        _ => return None,
    })
}

fn wall_time() -> Value {
    json!({ "type": "string", "pattern": "^([01][0-9]|2[0-3]):[0-5][0-9](:[0-5][0-9])?$" })
}

fn comparison() -> Value {
    choices(&["lt", "lte", "gt", "gte"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_sky_schemas_expose_required_fields() {
        let time = parameters("utility.waitForTime").unwrap();
        assert_eq!(time["oneOf"][0]["required"], json!(["time"]));
        assert_eq!(
            time["oneOf"][0]["properties"]["provider"]["enum"],
            json!(["local", "utc"])
        );

        let altitude = parameters("condition.altitude").unwrap();
        assert_eq!(altitude["required"], json!(["altitudeDeg"]));
        assert_eq!(
            altitude["properties"]["altitudeDeg"]["oneOf"][0]["minimum"],
            -90
        );
        assert_eq!(
            altitude["properties"]["target"]["required"],
            json!(["raDeg", "decDeg"])
        );

        let illumination = parameters("condition.moonIllumination").unwrap();
        assert_eq!(
            illumination["required"],
            json!(["illuminationFraction", "comparison"])
        );
        assert_eq!(
            illumination["properties"]["illuminationFraction"]["oneOf"][0]["maximum"],
            1
        );
    }
}
