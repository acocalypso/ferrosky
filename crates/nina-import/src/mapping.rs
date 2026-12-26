// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

mod flats;
mod timing;

pub(crate) use flats::absorbs_children;

use ferrosky_sequencer::registry::nina_kind;
use serde_json::{Map, Value, json};

use crate::{ImportError, graph::Graph};

const METADATA: &[&str] = &[
    "$id",
    "$type",
    "Parent",
    "Name",
    "Items",
    "Conditions",
    "Triggers",
    "IsExpanded",
    "CompletedIterations",
];
const TPPA: &str = "NINA.Plugins.PolarAlignment.Instructions.PolarAlignment";

pub(crate) struct Parameters<'a> {
    pub(crate) kind: &'static str,
    pub(crate) enabled: bool,
    pub(crate) error_behavior: &'static str,
    pub(crate) attempts: u16,
    pub(crate) params: Map<String, Value>,
    pub(crate) unmapped: Vec<&'a str>,
    /// Review notes for values that were not in the source, keyed like source fields.
    pub(crate) notes: Vec<(&'static str, Value)>,
}

pub(crate) fn parameters<'a>(
    object: &'a Map<String, Value>,
    graph: &Graph<'a>,
) -> Result<Parameters<'a>, ImportError> {
    let source_type = object.get("$type").and_then(Value::as_str);
    let kind = match source_type.and_then(native_kind) {
        // The serialized container stores the exposure and loop count in child nodes.
        Some("imaging.takeManyExposures") if object.contains_key("Items") => "container.sequential",
        Some(kind) => kind,
        None if source_type.is_none() && object.contains_key("Items") => "container.sequential",
        None => "unsupported",
    };
    let mut result = Parameters {
        kind,
        enabled: true,
        error_behavior: "continue",
        attempts: 1,
        params: Map::new(),
        unmapped: Vec::new(),
        notes: Vec::new(),
    };
    if kind == "unsupported" {
        return Ok(result);
    }

    let polar_step = if kind == "polar.alignment" {
        polar_step(object, graph)?
    } else {
        None
    };
    let polar_step_mapped = polar_step.is_some();
    if let Some(step) = polar_step {
        result.params.insert("raStepDeg".to_owned(), step);
    }
    if kind == "container.deepSkyObject"
        && let Some(target) = object.get("Target")
        && let Some(name) = graph
            .resolve(target)?
            .get("TargetName")
            .and_then(Value::as_str)
        && !name.is_empty()
    {
        result
            .params
            .insert("name".to_owned(), Value::String(name.to_owned()));
    }

    let has_predicate_expression =
        if matches!(kind, "condition.loopWhile" | "container.conditional")
            && let Some(predicate) = object.get("PredicateExpression")
        {
            definition(graph.resolve(predicate)?).is_some()
        } else {
            false
        };
    let variable_initializer = matches!(kind, "variable.variable" | "variable.globalVariable");
    let date_assignment = kind == "variable.resetVariableToDate";
    let timing_fields = timing::parameters(&mut result, object, graph)?;
    let keep_filter = kind == "filterWheel.switchFilter"
        && object.get("Filter").is_some_and(Value::is_null)
        && object.get("ComboBoxText").is_none_or(|value| {
            value
                .as_str()
                .is_some_and(|text| text.eq_ignore_ascii_case("(Current)"))
        })
        && !object.contains_key("XfilterExpression")
        && !object.contains_key("XfilterDefinition");
    if keep_filter {
        result.params.insert("useCurrent".into(), json!(true));
    }
    // Source fields that another step above already handled.
    let mut handled: Vec<&str> = timing_fields.to_vec();
    for (applies, fields) in [
        (polar_step_mapped, &["TargetDistance", "EastDirection"][..]),
        (has_predicate_expression, &["Predicate"][..]),
        (variable_initializer || date_assignment, &["Expr"][..]),
        (keep_filter, &["Filter", "ComboBoxText"][..]),
    ] {
        if applies {
            handled.extend_from_slice(fields);
        }
    }
    for (field, raw) in object {
        if skipped(kind, field, object, &handled) {
            continue;
        }
        let value = graph.resolve(raw)?;
        if result.metadata(field, value) {
            continue;
        }
        result.apply_field(object, field, value, graph)?;
    }
    if date_assignment && result.params.contains_key("provider") {
        for (source, destination) in [
            ("Hours", "hours"),
            ("Minutes", "minutes"),
            ("Seconds", "seconds"),
        ] {
            if !object.contains_key(source) {
                result.params.insert(destination.to_owned(), json!(0));
            }
        }
        // NINA applies offsets to fixed astronomy providers only.
        result.unmapped.retain(|field| *field != "MinutesOffset");
    }
    complete(&mut result, object, graph)?;
    Ok(result)
}

/// Kind-specific values that the source keeps outside its own fields.
fn complete<'a>(
    result: &mut Parameters<'a>,
    object: &'a Map<String, Value>,
    graph: &Graph<'a>,
) -> Result<(), ImportError> {
    if result.kind == "trigger.meridianFlip" {
        meridian_flip_defaults(result);
    }
    if result.kind == "switch.setSwitchValue" {
        result.notes.push((
            "channel",
            json!("Select the matching writable Ferrosky switch channel before running."),
        ));
    }
    if flats::absorbs_children(result.kind) {
        flats::absorb(result, object, graph)?;
    }
    Ok(())
}

/// Whether a source field is metadata, already handled or deliberately not imported.
fn skipped(kind: &str, field: &str, object: &Map<String, Value>, handled: &[&str]) -> bool {
    METADATA.contains(&field)
        || handled.contains(&field)
        || matches!(
            (kind, field),
            (
                "trigger.triggerOnUnsafe",
                "BeforeWaitForSafe" | "AfterWaitForSafe"
            ) | (
                "trigger.programmableMeridianFlip",
                "BeforeFlipActions" | "AfterFlipActions"
            ) | ("trigger.customTrigger", "TriggerSource" | "TriggerRunner")
                // The built-in flip runner is N.I.N.A.'s fixed implementation.
                | ("trigger.meridianFlip", "TriggerRunner")
        )
        || flats::ignored(kind, field, object)
}

/// N.I.N.A. keeps the flip window in the profile's `MeridianFlipSettings`, not in the
/// sequence. Fill its defaults so the trigger validates for a real mount and flag them.
fn meridian_flip_defaults(result: &mut Parameters<'_>) {
    for (name, value) in [
        ("earliestMinutesAfterMeridian", json!(5.0)),
        ("latestMinutesAfterMeridian", json!(10.0)),
        ("settleSeconds", json!(30.0)),
        ("recenter", json!(true)),
    ] {
        result.params.entry(name).or_insert(value);
    }
    result.notes.push((
        "MeridianFlipSettings",
        json!(
            "values from N.I.N.A. defaults (flip 5 to 10 minutes after the meridian, 30 s settle, recenter); check your N.I.N.A. profile. Pause before the meridian, autofocus and image rotation after the flip are not imported; the pier side is derived from the mount."
        ),
    ));
}

fn polar_step<'a>(
    object: &'a Map<String, Value>,
    graph: &Graph<'a>,
) -> Result<Option<Value>, ImportError> {
    let Some((distance, east)) = object
        .get("TargetDistance")
        .zip(object.get("EastDirection"))
    else {
        return Ok(None);
    };
    let distance = graph
        .resolve(distance)?
        .as_f64()
        .filter(|n| (0.0..180.0).contains(n));
    let east = graph.resolve(east)?.as_bool();
    Ok(distance
        .zip(east)
        .and_then(|(distance, east)| number(if east { distance } else { -distance })))
}

fn native_kind(serialized: &str) -> Option<&'static str> {
    let mut parts = serialized.split(',').map(str::trim);
    let class = parts.next()?;
    let assembly = parts.next();
    if class == TPPA && matches!(assembly, None | Some("NINA.Plugins.PolarAlignment")) {
        return Some("polar.alignment");
    }
    if matches!(assembly, None | Some("NINA" | "NINA.Sequencer")) {
        nina_kind(class)
    } else {
        None
    }
}

impl<'a> Parameters<'a> {
    fn apply_field(
        &mut self,
        object: &'a Map<String, Value>,
        field: &'a str,
        value: &'a Value,
        graph: &Graph<'a>,
    ) -> Result<(), ImportError> {
        let definition_rule = field
            .strip_suffix("Definition")
            .and_then(|base| rule(self.kind, base));
        let direct_rule = rule(self.kind, field);
        let generated_rule = field
            .strip_suffix("Expression")
            .and_then(|base| rule(self.kind, base));
        let Some((destination, adapter)) = definition_rule.or(direct_rule).or(generated_rule)
        else {
            self.unmapped.push(field);
            return Ok(());
        };
        let adapted = if direct_rule.is_none() {
            adapter.adapt_definition(value)
        } else {
            if adapter.accepts_expression() {
                for suffix in ["Definition", "Expression"] {
                    if let Some(expression) = object.get(&format!("{field}{suffix}"))
                        && definition(graph.resolve(expression)?).is_some()
                    {
                        return Ok(());
                    }
                }
            }
            adapter.convert(value, graph)?
        };
        match adapted {
            Adapted::Value(value) => {
                self.params.insert(destination.to_owned(), value);
            }
            Adapted::Partial(value) => {
                self.params.insert(destination.to_owned(), value);
                self.unmapped.push(field);
            }
            Adapted::Default => {}
            Adapted::Loss => self.unmapped.push(field),
        }
        Ok(())
    }

    fn metadata(&mut self, field: &str, value: &Value) -> bool {
        match field {
            "Enabled" | "IsEnabled" | "Disabled" | "IsDisabled" => {
                let Some(state) = value.as_bool() else {
                    return false;
                };
                let positive = matches!(field, "Enabled" | "IsEnabled");
                self.enabled &= state == positive;
                true
            }
            "Status" => match (value.as_u64(), value.as_str()) {
                (Some(5), _) | (_, Some("DISABLED" | "Disabled")) => {
                    self.enabled = false;
                    true
                }
                (Some(0..=4), _)
                | (_, Some("CREATED" | "RUNNING" | "FINISHED" | "FAILED" | "SKIPPED")) => true,
                _ => false,
            },
            "Attempts" => {
                if let Some(attempts) = value
                    .as_u64()
                    .and_then(|n| u16::try_from(n).ok())
                    .filter(|n| *n > 0)
                {
                    self.attempts = attempts;
                    true
                } else {
                    false
                }
            }
            "ErrorBehavior" => {
                let (behavior, exact) = match (value.as_u64(), value.as_str()) {
                    (Some(0), _) | (_, Some("ContinueOnError")) => ("continue", true),
                    (Some(1), _) | (_, Some("SkipInstructionSetOnError")) => {
                        ("skipContainer", true)
                    }
                    (Some(2), _) | (_, Some("AbortOnError")) => ("abort", true),
                    (Some(3), _) | (_, Some("SkipToSequenceEndInstructions")) => {
                        ("skipToEnd", true)
                    }
                    _ => ("abort", false),
                };
                self.error_behavior = behavior;
                exact
            }
            "Strategy" => strategy_matches(self.kind, value),
            // NINA trigger classes serialize their implementation runner by default. Ferrosky
            // calls the registered trigger directly, and retains the original runner for review.
            _ => false,
        }
    }
}

fn strategy_matches(kind: &str, value: &Value) -> bool {
    let expected = match kind {
        "container.parallel" => "NINA.Sequencer.Container.ExecutionStrategy.ParallelStrategy",
        "container.conditional" => "NINA.Sequencer.Container.ExecutionStrategy.ConditionalStrategy",
        _ => "NINA.Sequencer.Container.ExecutionStrategy.SequentialStrategy",
    };
    value
        .get("$type")
        .and_then(Value::as_str)
        .and_then(|kind| kind.split(',').next())
        == Some(expected)
}

#[derive(Clone, Copy)]
enum Adapter {
    Text,
    Bool,
    Number,
    Positive,
    /// Exposure bound in seconds where zero selects the camera limit.
    ExposureBound,
    Bearing,
    I32(bool),
    Count,
    CameraValue,
    Minutes,
    FrameType,
    Binning,
    Filter,
    Position,
    Coordinates,
    Horizontal,
    Device,
    Tracking,
    Expression,
    Clock(i64),
    LocalTimeProvider,
}

enum Adapted {
    Value(Value),
    Partial(Value),
    Default,
    Loss,
}

fn rule(kind: &str, field: &str) -> Option<(&'static str, Adapter)> {
    use Adapter::{
        Bearing, Binning, Bool, CameraValue, Clock, Coordinates, Count, Device, Expression, Filter,
        FrameType, Horizontal, I32, LocalTimeProvider, Minutes, Number, Position, Positive, Text,
        Tracking,
    };
    let capture = matches!(
        kind,
        "imaging.takeExposure" | "imaging.takeManyExposures" | "imaging.takeSubframeExposure"
    );
    let camera = capture || kind == "polar.alignment";
    let exposure = match field {
        "ExposureTime" if camera => Some(("exposureS", Positive)),
        "Gain" if camera => Some(("gain", CameraValue)),
        "Offset" if camera => Some(("offset", CameraValue)),
        "Binning" if camera => Some(("binning", Binning)),
        "ExposureCount" if capture => Some(("count", Count)),
        "Filter" if capture => Some(("filter", Filter)),
        "ImageType" if capture => Some(("type", FrameType)),
        "ReadoutMode" if capture => Some(("readoutMode", CameraValue)),
        _ => None,
    };
    if exposure.is_some() {
        return exposure;
    }
    if let Some(flat) = flats::rule(kind, field) {
        return Some(flat);
    }
    Some(match (kind, field) {
        ("camera.coolCamera", "Temperature") => ("targetC", Number),
        ("camera.coolCamera" | "camera.warmCamera", "Duration") => ("durationS", Minutes),
        ("camera.dewHeater" | "flatDevice.toggleLight", "OnOff") => ("enabled", Bool),
        ("camera.setReadoutMode", "Mode") => ("readoutMode", I32(true)),
        ("camera.setUsbLimit", "USBLimit") => ("usbLimit", I32(true)),
        ("trigger.ditherAfterExposures", "AfterExposures") => ("count", I32(false)),
        ("condition.loopCount", "Iterations")
        | ("trigger.autofocusAfterExposures" | "trigger.centerAfterDrift", "AfterExposures") => {
            ("count", Count)
        }
        ("trigger.autofocusAfterHfrIncrease", "Amount") => ("amountPercent", Number),
        ("trigger.autofocusAfterHfrIncrease", "SampleSize") => ("sampleSize", Count),
        ("trigger.autofocusAfterHfrIncrease", "TrendPerFilter") => ("trendPerFilter", Bool),
        ("trigger.autofocusAfterTime", "Amount") => ("minutes", Positive),
        ("trigger.autofocusAfterTemperatureChange", "Amount") => ("deltaC", Positive),
        ("trigger.centerAfterDrift", "DistanceArcMinutes") => ("distanceArcmin", Positive),
        (
            "condition.loopWhile" | "container.conditional",
            "Expression" | "Condition" | "Predicate" | "PredicateExpression",
        )
        | ("variable.constant" | "variable.globalConstant" | "variable.resetVariable", "Expr")
        | ("variable.variable" | "variable.globalVariable", "Original") => {
            ("expression", Expression)
        }
        ("container.deepSkyObject", "Target") => ("target", Position),
        ("dome.slewDomeAzimuth", "AzimuthDegrees") => ("azimuthDeg", Bearing),
        ("equipment.switchProfile", "SelectedProfileId") => ("profileId", Text),
        ("equipment.switchProfile", "Reconnect") => ("reconnect", Bool),
        (
            "equipment.connectEquipment" | "equipment.disconnectEquipment" | "trigger.reconnect",
            "SelectedDevice",
        ) => ("kind", Device),
        ("filterWheel.switchFilter", "Filter") => ("filter", Filter),
        ("flatDevice.setBrightness", "Brightness") => ("brightness", I32(false)),
        ("focuser.moveFocuserAbsolute", "Position") => ("position", I32(false)),
        ("focuser.moveFocuserRelative", "RelativePosition") => ("delta", I32(true)),
        ("focuser.moveFocuserByTemperature", "Slope") => ("slope", Number),
        ("focuser.moveFocuserByTemperature", "Intercept") => ("intercept", Number),
        ("focuser.moveFocuserByTemperature", "Absolute") => ("absolute", Bool),
        ("guider.start", "ForceCalibration") => ("forceCalibration", Bool),
        ("mount.slew" | "plateSolve.center" | "plateSolve.centerAndRotate", "Coordinates") => {
            ("target", Coordinates)
        }
        ("mount.slewAltAz", "Coordinates") => ("altAz", Horizontal),
        ("mount.tracking", "TrackingMode") => ("mode", Tracking),
        (
            "plateSolve.centerAndRotate" | "plateSolve.solveAndRotate",
            "Rotation" | "PositionAngle",
        ) => ("positionAngleDeg", Number),
        ("polar.alignment", "AlignmentTolerance") => ("toleranceArcmin", Positive),
        ("polar.alignment", "ManualMode") => ("manualMode", Bool),
        ("polar.alignment", "MoveRate") => ("slewRateDegS", Positive),
        ("rotator.moveRotatorMechanical", "MechanicalPosition") => ("angleDeg", Bearing),
        ("switch.setSwitchValue", "Value") => ("value", Number),
        ("utility.annotation" | "utility.messageBox", "Text") => ("text", Text),
        ("utility.wait", "Time") => ("durationS", Positive),
        (
            "variable.constant"
            | "variable.globalConstant"
            | "variable.variable"
            | "variable.globalVariable",
            "Identifier",
        )
        | ("variable.resetVariable" | "variable.resetVariableToDate", "Variable") => ("name", Text),
        ("variable.resetVariableToDate", "Hours") => ("hours", Clock(23)),
        ("variable.resetVariableToDate", "Minutes") => ("minutes", Clock(59)),
        ("variable.resetVariableToDate", "Seconds") => ("seconds", Clock(59)),
        ("variable.resetVariableToDate", "SelectedProvider") => ("provider", LocalTimeProvider),
        _ => return None,
    })
}

impl Adapter {
    fn accepts_expression(self) -> bool {
        matches!(
            self,
            Self::Number
                | Self::Positive
                | Self::ExposureBound
                | Self::Bearing
                | Self::Count
                | Self::I32(_)
                | Self::CameraValue
                | Self::Minutes
                | Self::Expression
        )
    }

    fn adapt_definition(self, value: &Value) -> Adapted {
        if !self.accepts_expression() {
            return Adapted::Loss;
        }
        let Some(expr) = definition(value) else {
            return Adapted::Default;
        };
        match self {
            Self::Minutes => Adapted::Value(json!({ "expr": format!("({expr}) * 60") })),
            Self::Expression => Adapted::Value(Value::String(expr.to_owned())),
            Self::CameraValue if expr == "-1" => Adapted::Default,
            _ => Adapted::Value(json!({ "expr": expr })),
        }
    }

    fn convert<'a>(self, value: &'a Value, graph: &Graph<'a>) -> Result<Adapted, ImportError> {
        if value.is_null() && matches!(self, Self::CameraValue | Self::Filter | Self::Binning) {
            return Ok(Adapted::Default);
        }
        let mapped = match self {
            Self::Text => value.as_str().map(|text| Value::String(text.to_owned())),
            Self::Bool => value.as_bool().map(Value::Bool),
            Self::Number => numeric(value, true),
            Self::Positive => numeric(value, value.as_f64().is_some_and(|number| number >= 0.0)),
            Self::ExposureBound => {
                if value.as_f64() == Some(0.0) {
                    return Ok(Adapted::Default);
                }
                numeric(value, value.as_f64().is_some_and(|number| number > 0.0))
            }
            Self::Bearing => numeric(
                value,
                value.as_f64().is_some_and(|n| (0.0..360.0).contains(&n)),
            ),
            Self::I32(signed) => numeric(
                value,
                value
                    .as_i64()
                    .is_some_and(|number| i32::try_from(number).is_ok() && (signed || number >= 0)),
            ),
            Self::Count => numeric(
                value,
                value
                    .as_u64()
                    .is_some_and(|n| (1..=u64::from(u32::MAX)).contains(&n)),
            ),
            Self::CameraValue => {
                let number = value.as_i64().and_then(|n| i32::try_from(n).ok());
                if number == Some(-1) {
                    return Ok(Adapted::Default);
                }
                numeric(value, number.is_some_and(|number| number >= 0))
            }
            Self::Minutes => value
                .as_f64()
                .filter(|n| *n >= 0.0)
                .and_then(|n| number(n * 60.0)),
            Self::FrameType => frame_type(value),
            Self::Binning => binning(value).map(|binning| Value::Number(binning.into())),
            Self::Filter => value
                .as_str()
                .or_else(|| value.get("Name")?.as_str())
                .map(|name| Value::String(name.to_owned())),
            Self::Position => {
                return Ok(
                    match value
                        .get("InputCoordinates")
                        .or_else(|| value.get("Coordinates"))
                    {
                        Some(coords) => coordinates(graph.resolve(coords)?)
                            .map_or(Adapted::Loss, Adapted::Partial),
                        None => Adapted::Loss,
                    },
                );
            }
            Self::Coordinates => coordinates(value),
            Self::Horizontal => horizontal(value),
            Self::Device => equipment(value).map(|name| json!(name)),
            Self::Tracking => tracking(value).map(|mode| json!(mode)),
            Self::Expression => definition(value).map(|expr| Value::String(expr.to_owned())),
            Self::Clock(max) => numeric(
                value,
                value.as_i64().is_some_and(|n| (0..=max).contains(&n)),
            ),
            Self::LocalTimeProvider => timing::is_manual_clock(value).then(|| json!("localTime")),
        };
        Ok(mapped.map_or(Adapted::Loss, Adapted::Value))
    }
}

fn definition(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value.get("Definition")?.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn numeric(value: &Value, allow_literal: bool) -> Option<Value> {
    if value.is_number() {
        return allow_literal.then(|| value.clone());
    }
    if value.is_object() {
        if let Some(expr) = definition(value) {
            return Some(json!({"expr": expr}));
        }
        return None;
    }
    None
}

fn frame_type(value: &Value) -> Option<Value> {
    let name = value.as_str()?.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "light" | "dark" | "flat" | "bias" | "snapshot"
    )
    .then_some(Value::String(name))
}

fn binning(value: &Value) -> Option<u32> {
    let axes = value.get("X").zip(value.get("Y"));
    let binning = if let Some((x, y)) = axes {
        let x = x.as_u64()?;
        (x == y.as_u64()?).then_some(x)?
    } else {
        value.as_u64()?
    };
    u32::try_from(binning).ok().filter(|value| *value > 0)
}

fn number(value: f64) -> Option<Value> {
    serde_json::Number::from_f64(value).map(Value::Number)
}

fn equipment(value: &Value) -> Option<&'static str> {
    Some(match value.as_str()? {
        "Camera" => "camera",
        "Dome" => "dome",
        "Filter Wheel" => "filter-wheel",
        "Flat Panel" => "flat-device",
        "Focuser" => "focuser",
        "Guider" => "guider",
        "Mount" | "Telescope" => "mount",
        "Rotator" => "rotator",
        "Safety Monitor" => "safety-monitor",
        "Switch" => "switch",
        "Weather" => "weather",
        _ => return None,
    })
}

fn tracking(value: &Value) -> Option<&'static str> {
    Some(match (value.as_u64(), value.as_str()) {
        (Some(0), _) | (_, Some("Sidereal")) => "sidereal",
        (Some(1), _) | (_, Some("Lunar")) => "lunar",
        (Some(2), _) | (_, Some("Solar")) => "solar",
        (Some(3), _) | (_, Some("King")) => "king",
        (Some(5), _) | (_, Some("Stopped")) => "stopped",
        _ => return None,
    })
}

fn horizontal(value: &Value) -> Option<Value> {
    let azimuth = value.get("AzDegrees")?.as_f64()?;
    let altitude = value.get("AltDegrees")?.as_f64()?;
    let part = |field| value.get(field).map_or(Some(0.0), Value::as_f64);
    let [az_minutes, az_seconds, alt_minutes, alt_seconds] = [
        part("AzMinutes")?,
        part("AzSeconds")?,
        part("AltMinutes")?,
        part("AltSeconds")?,
    ];
    if ![az_minutes, az_seconds]
        .into_iter()
        .all(|n| (0.0..60.0).contains(&n))
        || ![alt_minutes, alt_seconds]
            .into_iter()
            .all(|n| n.abs() < 60.0)
    {
        return None;
    }
    let az = azimuth + az_minutes / 60.0 + az_seconds / 3600.0;
    let alt = altitude.abs() + alt_minutes.abs() / 60.0 + alt_seconds.abs() / 3600.0;
    if !(0.0..360.0).contains(&az) || !(0.0..=90.0).contains(&alt) {
        return None;
    }
    let negative = value
        .get("NegativeAlt")
        .and_then(Value::as_bool)
        .unwrap_or_default()
        || [altitude, alt_minutes, alt_seconds]
            .into_iter()
            .any(f64::is_sign_negative);
    Some(json!({ "azDeg": az, "altDeg": if negative { -alt } else { alt } }))
}

fn coordinates(value: &Value) -> Option<Value> {
    let hours = value.get("RAHours")?.as_f64()?;
    let degrees = value.get("DecDegrees")?.as_f64()?;
    let number_or_zero = |field| value.get(field).map_or(Some(0.0), Value::as_f64);
    let ra_minutes = number_or_zero("RAMinutes")?;
    let ra_seconds = number_or_zero("RASeconds")?;
    let dec_minutes = number_or_zero("DecMinutes")?;
    let dec_seconds = number_or_zero("DecSeconds")?;
    if ![ra_minutes, ra_seconds]
        .into_iter()
        .all(|n| (0.0..60.0).contains(&n))
        || ![dec_minutes, dec_seconds]
            .into_iter()
            .all(|n| n.abs() < 60.0)
    {
        return None;
    }
    let ra = (hours + ra_minutes / 60.0 + ra_seconds / 3600.0) * 15.0;
    let dec = degrees.abs() + dec_minutes.abs() / 60.0 + dec_seconds.abs() / 3600.0;
    if !(0.0..360.0).contains(&ra) || !(0.0..=90.0).contains(&dec) {
        return None;
    }
    let negative = value
        .get("NegativeDec")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || degrees.is_sign_negative()
        || dec_minutes.is_sign_negative()
        || dec_seconds.is_sign_negative();
    let epoch = match value.get("Epoch") {
        None => "j2000",
        Some(epoch)
            if epoch
                .as_str()
                .is_some_and(|name| name.eq_ignore_ascii_case("j2000")) =>
        {
            "j2000"
        }
        _ => return None,
    };
    Some(json!({"raDeg": ra, "decDeg": if negative { -dec } else { dec }, "epoch": epoch}))
}
