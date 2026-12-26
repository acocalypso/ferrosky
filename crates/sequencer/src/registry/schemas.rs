// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Parameter contracts for native sequence types with defined inputs.

mod focus;
mod peer;
mod scheduler;
mod timing;

use serde_json::{Value, json};

pub(super) fn parameters(kind: &str) -> Value {
    if let Some(schema) = timing::parameters(kind)
        .or_else(|| focus::parameters(kind))
        .or_else(|| peer::parameters(kind))
        .or_else(|| scheduler::parameters(kind))
        .or_else(|| variable_parameters(kind))
        .or_else(|| equipment_parameters(kind))
        .or_else(|| automation_parameters(kind))
    {
        return schema;
    }
    match kind {
        "container.root"
        | "container.startArea"
        | "container.targetArea"
        | "container.endArea"
        | "container.sequential"
        | "container.parallel"
        | "imaging.smartExposure"
        | "condition.whileSafe"
        | "condition.whileUnsafe"
        | "guider.stop"
        | "trigger.restoreGuiding"
        | "mount.home"
        | "mount.park"
        | "mount.unpark"
        | "dome.closeDomeShutter"
        | "dome.openDomeShutter"
        | "dome.findHomeDome"
        | "dome.parkDome"
        | "dome.enableDomeSynchronization"
        | "dome.disableDomeSynchronization"
        | "dome.synchronizeDome"
        | "trigger.synchronizeDome"
        | "flatDevice.openCover"
        | "flatDevice.closeCover" => object([], &[]),
        "container.conditional" => field("expression", string(), false),
        "container.linkedTemplate" => field(
            "templateId",
            json!({"type": "string", "format": "uuid"}),
            true,
        ),
        "container.deepSkyObject" => object([("name", string()), ("target", coordinates())], &[]),
        "trigger.autofocusAfterExposures" => field("count", positive_integer(), false),
        "trigger.ditherAfterExposures" => field("count", nonnegative_integer(), true),
        "condition.loopCount" => field("count", positive_integer(), true),
        "condition.loopWhile" => field("expression", string(), true),
        "utility.wait" => object(
            [
                ("durationS", nonnegative_number()),
                (
                    "reason",
                    json!({"type":"string","enum":["nothingVisible","unsafe","twilight"]}),
                ),
            ],
            &["durationS"],
        ),
        "utility.annotation" | "utility.messageBox" => {
            field("text", json!({ "type": "string" }), true)
        }
        "utility.saveSequence" => field("name", string(), true),
        "utility.externalScript" => field("commandId", string(), true),
        "imaging.takeExposure" | "imaging.takeManyExposures" | "imaging.takeSubframeExposure" => {
            capture()
        }
        "mount.slew" => field("target", coordinates(), true),
        "plateSolve.center"
        | "plateSolve.centerAndRotate"
        | "plateSolve.solveAndSync"
        | "plateSolve.solveAndRotate" => solving(kind),
        "mount.slewAltAz" => field("altAz", horizontal("altDeg", "azDeg"), true),
        "mount.tracking" => field(
            "mode",
            choices(&["sidereal", "lunar", "solar", "king", "stopped"]),
            true,
        ),
        "dome.slewDomeAzimuth" => field("azimuthDeg", bearing(), true),
        "rotator.moveRotatorMechanical" => field("angleDeg", bearing(), true),
        "flatDevice.setBrightness" => field("brightness", nonnegative_integer(), true),
        "switch.setSwitchValue" => object(
            [("channel", string()), ("value", number())],
            &["channel", "value"],
        ),
        "guider.start" => object(
            [
                ("forceCalibration", boolean()),
                ("settle", nullable(settle())),
            ],
            &[],
        ),
        "guider.dither" => object(
            [
                ("pixels", nullable(positive_number())),
                ("raOnly", nullable(boolean())),
                ("settle", nullable(settle())),
            ],
            &[],
        ),
        "polar.alignment" => polar_alignment(),
        _ => json!({ "type": "object" }),
    }
}

fn solving(kind: &str) -> Value {
    let capture = object(
        [
            ("exposureS", nonnegative_number()),
            ("binning", positive_integer()),
            ("camera", choices(&["camera", "guideCamera"])),
            ("subframe", json!({"type": "object"})),
        ],
        &["exposureS"],
    );
    if kind == "plateSolve.solveAndSync" {
        return field("capture", capture, false);
    }
    if kind == "plateSolve.solveAndRotate" {
        return object(
            [
                ("capture", capture),
                ("positionAngleDeg", bearing()),
                ("rotationToleranceDeg", positive_number()),
                ("maxAttempts", positive_integer()),
            ],
            &["positionAngleDeg"],
        );
    }
    let required = if kind == "plateSolve.centerAndRotate" {
        &["positionAngleDeg"][..]
    } else {
        &[]
    };
    object(
        [
            ("target", coordinates()),
            ("capture", capture),
            ("toleranceArcsec", positive_number()),
            ("positionAngleDeg", bearing()),
            ("rotationToleranceDeg", positive_number()),
            ("maxAttempts", positive_integer()),
            ("sync", boolean()),
        ],
        required,
    )
}

fn equipment_parameters(kind: &str) -> Option<Value> {
    let slot = || {
        choices(&[
            "camera",
            "guide-camera",
            "mount",
            "focuser",
            "filter-wheel",
            "rotator",
            "dome",
            "flat-device",
            "guider",
            "safety-monitor",
            "switch",
            "weather",
        ])
    };
    Some(match kind {
        "equipment.switchProfile" => object(
            [
                ("profileId", json!({"type": "string", "format": "uuid"})),
                ("reconnect", boolean()),
            ],
            &["profileId"],
        ),
        "focuser.moveFocuserByTemperature" => object(
            [
                ("slope", number()),
                ("intercept", number()),
                ("absolute", boolean()),
            ],
            &[],
        ),
        "trigger.reconnect" => field("kind", string(), true), // a slot, or `all`
        "equipment.connectEquipment" => object(
            [("kind", slot()), ("deviceId", nullable(string()))],
            &["kind"],
        ),
        "equipment.disconnectEquipment" => field("kind", slot(), true),
        "equipment.connectAllEquipment"
        | "equipment.disconnectAllEquipment"
        | "trigger.reconnectOnDownloadFailure" => object([], &[]),
        "camera.coolCamera" => object(
            [
                ("targetC", number()),
                ("durationS", nullable(nonnegative_number())),
            ],
            &["targetC"],
        ),
        "camera.warmCamera" => field("durationS", nullable(nonnegative_number()), false),
        "camera.dewHeater" | "flatDevice.toggleLight" => field("enabled", boolean(), true),
        "camera.setReadoutMode" => field("readoutMode", signed_integer(), true),
        "camera.setUsbLimit" => field("usbLimit", signed_integer(), true),
        "focuser.moveFocuserAbsolute" => field("position", nonnegative_integer(), true),
        "focuser.moveFocuserRelative" => field("delta", signed_integer(), true),
        "filterWheel.switchFilter" => filter(),
        _ => return None,
    })
}

fn automation_parameters(kind: &str) -> Option<Value> {
    Some(match kind {
        "flatDevice.autoBrightnessFlat"
        | "flatDevice.autoExposureFlat"
        | "flatDevice.trainedFlatExposure"
        | "flatDevice.trainedDarkFlatExposure" => flat(),
        "flatDevice.skyFlat" => {
            let mut schema = flat();
            schema["properties"]["dither"] = boolean();
            schema
        }
        "trigger.customTrigger" => object(
            [
                ("expression", string()),
                ("phase", choices(&["before", "after", "failed"])),
            ],
            &[],
        ),
        "trigger.triggerOnUnsafe" => field(
            "maxWaitS",
            numeric(json!({"type": "number", "exclusiveMinimum": 0, "maximum": 86_400})),
            false,
        ),
        _ => return None,
    })
}

fn flat() -> Value {
    let fraction =
        || numeric(json!({"type": "number", "exclusiveMinimum": 0, "exclusiveMaximum": 1}));
    object(
        [
            ("count", positive_integer()),
            ("binning", nullable(positive_integer())),
            ("gain", nullable(signed_integer())),
            ("offset", nullable(signed_integer())),
            ("readoutMode", nullable(signed_integer())),
            ("filter", nullable(string())),
            ("exposureS", nullable(positive_number())),
            ("minExposureS", nullable(positive_number())),
            ("maxExposureS", nullable(positive_number())),
            ("brightness", nullable(nonnegative_integer())),
            ("minBrightness", nullable(nonnegative_integer())),
            ("maxBrightness", nullable(nonnegative_integer())),
            ("targetFraction", fraction()),
            ("toleranceFraction", fraction()),
            ("save", boolean()),
            ("keepPanelClosed", nullable(boolean())),
            ("coverConfirmed", boolean()),
        ],
        &[],
    )
}

fn variable_parameters(kind: &str) -> Option<Value> {
    let variable_name = || json!({ "type": "string", "pattern": "^[a-zA-Z_][a-zA-Z0-9_]*$" });
    let clock_part = |maximum| json!({ "type": "integer", "minimum": 0, "maximum": maximum });
    Some(match kind {
        "variable.constant"
        | "variable.globalConstant"
        | "variable.variable"
        | "variable.globalVariable"
        | "variable.resetVariable" => object(
            [("name", variable_name()), ("expression", string())],
            &["name", "expression"],
        ),
        "variable.resetVariableToDate" => object(
            [
                ("name", variable_name()),
                ("provider", choices(&["localTime"])),
                ("hours", clock_part(23)),
                ("minutes", clock_part(59)),
                ("seconds", clock_part(59)),
            ],
            &["name", "provider", "hours", "minutes", "seconds"],
        ),
        _ => return None,
    })
}

fn object<const N: usize>(fields: [(&str, Value); N], required: &[&str]) -> Value {
    let properties: serde_json::Map<String, Value> = fields
        .into_iter()
        .map(|(name, schema)| (name.to_owned(), schema))
        .collect();
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn field(name: &str, schema: Value, required: bool) -> Value {
    let required_fields = [name];
    object(
        [(name, schema)],
        if required { &required_fields } else { &[] },
    )
}

fn string() -> Value {
    json!({ "type": "string", "minLength": 1 })
}

fn choices(variants: &[&str]) -> Value {
    json!({ "type": "string", "enum": variants })
}

fn boolean() -> Value {
    json!({ "type": "boolean" })
}

fn nullable(schema: Value) -> Value {
    alternatives("anyOf", [schema, json!({ "type": "null" })])
}

fn numeric(literal: Value) -> Value {
    alternatives("oneOf", [literal, field("expr", string(), true)])
}

fn alternatives(keyword: &str, variants: [Value; 2]) -> Value {
    let mut schema = serde_json::Map::new();
    schema.insert(keyword.to_owned(), Value::Array(variants.into()));
    Value::Object(schema)
}

fn number() -> Value {
    numeric(json!({ "type": "number" }))
}

fn positive_number() -> Value {
    numeric(json!({ "type": "number", "exclusiveMinimum": 0 }))
}

fn nonnegative_number() -> Value {
    numeric(json!({ "type": "number", "minimum": 0 }))
}

fn signed_integer() -> Value {
    numeric(json!({ "type": "integer" }))
}

fn nonnegative_integer() -> Value {
    numeric(json!({ "type": "integer", "minimum": 0 }))
}

fn positive_integer() -> Value {
    numeric(json!({ "type": "integer", "minimum": 1 }))
}

fn bearing() -> Value {
    numeric(json!({ "type": "number", "minimum": 0, "exclusiveMaximum": 360 }))
}

fn elevation() -> Value {
    numeric(json!({ "type": "number", "minimum": -90, "maximum": 90 }))
}

fn horizontal(altitude: &str, azimuth: &str) -> Value {
    object(
        [(altitude, elevation()), (azimuth, bearing())],
        &[altitude, azimuth],
    )
}

fn coordinates() -> Value {
    object(
        [
            ("raDeg", bearing()),
            ("decDeg", elevation()),
            ("epoch", choices(&["j2000", "jnow"])),
        ],
        &["raDeg", "decDeg"],
    )
}

fn settle() -> Value {
    object(
        [
            ("pixels", positive_number()),
            ("timeS", nonnegative_number()),
            ("timeoutS", positive_number()),
        ],
        &["pixels", "timeS", "timeoutS"],
    )
}

fn capture() -> Value {
    let subframe = object(
        [
            ("xPx", nonnegative_integer()),
            ("yPx", nonnegative_integer()),
            ("widthPx", positive_integer()),
            ("heightPx", positive_integer()),
        ],
        &["xPx", "yPx", "widthPx", "heightPx"],
    );
    object(
        [
            ("camera", choices(&["camera", "guideCamera"])),
            ("exposureS", positive_number()),
            (
                "type",
                choices(&["light", "dark", "flat", "bias", "snapshot"]),
            ),
            ("binning", nullable(positive_integer())),
            ("gain", nullable(signed_integer())),
            ("offset", nullable(signed_integer())),
            ("readoutMode", nullable(signed_integer())),
            ("subframe", nullable(subframe)),
            ("filter", nullable(string())),
            ("save", boolean()),
            ("targetName", nullable(string())),
            ("count", positive_integer()),
        ],
        &["exposureS"],
    )
}

fn filter() -> Value {
    let mut schema = object(
        [
            ("filter", string()),
            ("slot", nonnegative_integer()),
            ("applyFocusOffset", nullable(boolean())),
            ("useCurrent", json!({"const": true})),
        ],
        &[],
    );
    schema["oneOf"] = json!([
        { "required": ["filter"], "not": { "required": ["useCurrent"] } },
        { "required": ["slot"], "not": { "required": ["useCurrent"] } },
        { "required": ["useCurrent"], "maxProperties": 1 }
    ]);
    schema
}

fn polar_alignment() -> Value {
    object(
        [
            ("exposureS", nullable(positive_number())),
            ("binning", nullable(positive_integer())),
            ("gain", nullable(signed_integer())),
            ("offset", nullable(signed_integer())),
            ("manualMode", boolean()),
            ("start", nullable(horizontal("altitudeDeg", "azimuthDeg"))),
            ("raStepDeg", nullable(number())),
            ("slewRateDegS", nullable(positive_number())),
            ("toleranceArcmin", nullable(positive_number())),
            ("autoFinish", nullable(boolean())),
            ("consecutiveBelowTolerance", nullable(positive_integer())),
            ("automatic", nullable(boolean())),
        ],
        &[],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_contract_matches_ferrosky_and_accepts_expression_objects() {
        let schema = parameters("imaging.takeExposure");
        assert_eq!(schema["required"], json!(["exposureS"]));
        assert_eq!(schema["properties"]["type"]["enum"][0], "light");
        let exposure = &schema["properties"]["exposureS"]["oneOf"];
        assert_eq!(exposure[0]["exclusiveMinimum"], 0);
        assert_eq!(exposure[1]["required"], json!(["expr"]));
        assert_eq!(exposure[1]["properties"]["expr"]["type"], "string");
    }

    #[test]
    fn automation_and_flat_contracts_are_closed_objects() {
        for kind in [
            "flatDevice.autoBrightnessFlat",
            "flatDevice.autoExposureFlat",
            "flatDevice.skyFlat",
            "flatDevice.trainedFlatExposure",
            "flatDevice.trainedDarkFlatExposure",
        ] {
            let schema = parameters(kind);
            assert_eq!(schema["additionalProperties"], false, "{kind}");
            for name in [
                "count",
                "targetFraction",
                "coverConfirmed",
                "keepPanelClosed",
            ] {
                assert!(schema["properties"].get(name).is_some(), "{kind}.{name}");
            }
        }
        let custom = parameters("trigger.customTrigger");
        assert_eq!(custom["properties"]["phase"]["enum"][2], "failed");
        let unsafe_wait = parameters("trigger.triggerOnUnsafe");
        assert_eq!(unsafe_wait["required"], json!([]));
        assert!(unsafe_wait["properties"].get("maxWaitS").is_some());
        assert_eq!(
            parameters("trigger.programmableMeridianFlip"),
            parameters("trigger.meridianFlip")
        );
    }
}
