// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Fold N.I.N.A.'s immutable flat-container children into native flat parameters.
//!
//! N.I.N.A. serializes `AutoExposureFlat`, `AutoBrightnessFlat`, `SkyFlat`,
//! `TrainedFlatExposure` and `TrainedDarkFlatExposure` as containers with a fixed child list
//! (cover, light, filter, brightness, an exposure loop and the reverse steps). The user only
//! edits the filter, the brightness, the capture settings and the loop count inside those
//! children; every other child is a fixed step that the native flat instruction performs
//! itself. The editable values become native parameters and the children are not imported.

use serde_json::{Map, Value};

use super::{Adapter, Graph, ImportError, Parameters};

/// Whether `kind` is a flat instruction whose N.I.N.A. children are folded into parameters.
pub(crate) fn absorbs_children(kind: &str) -> bool {
    matches!(
        kind,
        "flatDevice.autoBrightnessFlat"
            | "flatDevice.autoExposureFlat"
            | "flatDevice.skyFlat"
            | "flatDevice.trainedFlatExposure"
            | "flatDevice.trainedDarkFlatExposure"
    )
}

/// Native destination and conversion for a top-level flat container field.
pub(super) fn rule(kind: &str, field: &str) -> Option<(&'static str, Adapter)> {
    const MEASURED: [&str; 3] = [
        "flatDevice.autoBrightnessFlat",
        "flatDevice.autoExposureFlat",
        "flatDevice.skyFlat",
    ];
    let exposure_bounds = matches!(kind, "flatDevice.autoExposureFlat" | "flatDevice.skyFlat");
    let brightness_bounds = kind == "flatDevice.autoBrightnessFlat";
    let panel = absorbs_children(kind) && kind != "flatDevice.skyFlat";
    Some(match field {
        "MinExposure" if exposure_bounds => ("minExposureS", Adapter::ExposureBound),
        "MaxExposure" if exposure_bounds => ("maxExposureS", Adapter::ExposureBound),
        "MinBrightness" if brightness_bounds => ("minBrightness", Adapter::I32(false)),
        "MaxBrightness" if brightness_bounds => ("maxBrightness", Adapter::I32(false)),
        "HistogramTargetPercentage" if MEASURED.contains(&kind) => {
            ("targetFraction", Adapter::Number)
        }
        "HistogramTolerancePercentage" if MEASURED.contains(&kind) => {
            ("toleranceFraction", Adapter::Number)
        }
        "ShouldDither" if kind == "flatDevice.skyFlat" => ("dither", Adapter::Bool),
        "KeepPanelClosed" if panel => ("keepPanelClosed", Adapter::Bool),
        _ => return None,
    })
}

/// Top-level fields that carry no execution intent for this flat container.
pub(super) fn ignored(kind: &str, field: &str, object: &Map<String, Value>) -> bool {
    // Dither settings are inert unless dithering is requested.
    kind == "flatDevice.skyFlat"
        && matches!(field, "DitherPixels" | "DitherSettleTime")
        && object.get("ShouldDither").and_then(Value::as_bool) == Some(false)
}

/// Copy the editable values of the fixed children into `output.params`.
///
/// Children of an unexpected type keep the source `Items` in the report as an unmapped field.
pub(super) fn absorb<'a>(
    output: &mut Parameters<'a>,
    object: &'a Map<String, Value>,
    graph: &Graph<'a>,
) -> Result<(), ImportError> {
    let mut lossy = false;
    for collection in ["Items", "Conditions", "Triggers"] {
        if let Some(children) = object.get(collection) {
            lossy |= walk(output, graph.resolve(children)?, graph, 0)?;
        }
    }
    if lossy {
        output.unmapped.push("Items");
    }
    Ok(())
}

/// Visit one child collection. Returns whether something could not be represented.
fn walk<'a>(
    output: &mut Parameters<'a>,
    children: &'a Value,
    graph: &Graph<'a>,
    depth: usize,
) -> Result<bool, ImportError> {
    let values = children
        .get("$values")
        .unwrap_or(children)
        .as_array()
        .ok_or(ImportError::Metadata("flat container children"))?;
    let mut lossy = false;
    for child in values {
        let Some(child) = graph.resolve(child)?.as_object() else {
            lossy = true;
            continue;
        };
        lossy |= fold(output, child, graph, depth)?;
    }
    Ok(lossy)
}

fn fold<'a>(
    output: &mut Parameters<'a>,
    child: &'a Map<String, Value>,
    graph: &Graph<'a>,
    depth: usize,
) -> Result<bool, ImportError> {
    let mapped = super::parameters(child, graph)?;
    let copy = |output: &mut Parameters<'a>, from: &str, to: &str| {
        if let Some(value) = mapped.params.get(from) {
            output.params.insert(to.to_owned(), value.clone());
        }
    };
    match mapped.kind {
        // The sequential exposure loop holds the capture and the loop condition.
        "container.sequential" if depth == 0 => {
            let mut lossy = false;
            for collection in ["Items", "Conditions", "Triggers"] {
                if let Some(children) = child.get(collection) {
                    lossy |= walk(output, graph.resolve(children)?, graph, depth + 1)?;
                }
            }
            Ok(lossy)
        }
        "imaging.takeExposure" => {
            for field in ["gain", "offset", "binning", "readoutMode"] {
                copy(output, field, field);
            }
            // Only the auto-brightness flat keeps a user-chosen exposure. The other modes store
            // the measured or trained exposure there, which the native instruction derives again.
            if output.kind == "flatDevice.autoBrightnessFlat" {
                copy(output, "exposureS", "exposureS");
            }
            Ok(false)
        }
        "condition.loopCount" => {
            copy(output, "count", "count");
            Ok(false)
        }
        "filterWheel.switchFilter" => {
            copy(output, "filter", "filter");
            Ok(false)
        }
        "flatDevice.setBrightness" => {
            // Auto-exposure flats use this brightness. Other modes overwrite it at run time.
            if output.kind == "flatDevice.autoExposureFlat" {
                copy(output, "brightness", "brightness");
            }
            Ok(false)
        }
        // Fixed steps the native flat instruction performs, and sky-flat status annotations.
        "flatDevice.closeCover"
        | "flatDevice.openCover"
        | "flatDevice.toggleLight"
        | "utility.annotation" => Ok(false),
        _ => Ok(true),
    }
}
