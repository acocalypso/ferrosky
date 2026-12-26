// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Flat acquisition instructions: one-entry runs of the shared flats engine
//! (`ferrosky_app::flats`), the same engine `/flats/runs` uses.

use ferrosky_app::flats::{CoverPolicy, FlatRunPlan, PlannedEntry, check_entry};
use ferrosky_core::CancellationToken;
use ferrosky_proto::{FlatEntryRequest, FlatMode};
use ferrosky_sequencer::Node;
use serde::Deserialize;

use super::host::{AppHost, message};
use crate::routes::flats::capture_template;

#[cfg(test)]
mod tests;

/// Job kind of a flat instruction.
const KIND: &str = "flat-device.acquire";

fn mode(kind: &str) -> Option<FlatMode> {
    Some(match kind {
        "flatDevice.autoBrightnessFlat" => FlatMode::AutoBrightness,
        "flatDevice.autoExposureFlat" => FlatMode::AutoExposure,
        "flatDevice.skyFlat" => FlatMode::Sky,
        "flatDevice.trainedFlatExposure" => FlatMode::Trained,
        "flatDevice.trainedDarkFlatExposure" => FlatMode::TrainedDark,
        _ => return None,
    })
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Inputs {
    count: u32,
    binning: Option<u32>,
    gain: Option<i32>,
    offset: Option<i32>,
    readout_mode: Option<i32>,
    filter: Option<String>,
    exposure_s: Option<f64>,
    min_exposure_s: Option<f64>,
    max_exposure_s: Option<f64>,
    brightness: Option<u32>,
    min_brightness: Option<u32>,
    max_brightness: Option<u32>,
    target_fraction: f64,
    tolerance_fraction: f64,
    save: bool,
    keep_panel_closed: Option<bool>,
    cover_confirmed: bool,
    dither: bool,
}

impl Default for Inputs {
    fn default() -> Self {
        Self {
            count: 1,
            binning: None,
            gain: None,
            offset: None,
            readout_mode: None,
            filter: None,
            exposure_s: None,
            min_exposure_s: None,
            max_exposure_s: None,
            brightness: None,
            min_brightness: None,
            max_brightness: None,
            target_fraction: 0.5,
            tolerance_fraction: 0.1,
            save: true,
            keep_panel_closed: None,
            cover_confirmed: false,
            dither: true,
        }
    }
}

impl Inputs {
    fn entry(&self, mode: FlatMode) -> FlatEntryRequest {
        FlatEntryRequest {
            mode,
            filter: self.filter.clone(),
            binning: self.binning,
            gain: self.gain,
            offset: self.offset,
            readout_mode: self.readout_mode,
            count: self.count,
            exposure_s: self.exposure_s,
            min_exposure_s: self.min_exposure_s,
            max_exposure_s: self.max_exposure_s,
            brightness: self.brightness,
            min_brightness: self.min_brightness,
            max_brightness: self.max_brightness,
            target_fraction: self.target_fraction,
            tolerance_fraction: self.tolerance_fraction,
            dark_count: 0,
        }
    }
}

fn entry(host: &AppHost, node: &Node) -> Result<(Inputs, FlatEntryRequest), String> {
    let mode = mode(&node.kind).ok_or("unsupported flat acquisition mode")?;
    let inputs: Inputs = host.params(node)?;
    let entry = inputs.entry(mode);
    check_entry(&entry).map_err(|problem| problem.message)?;
    Ok((inputs, entry))
}

/// Whether the sequence node is a flat acquisition instruction.
pub(super) fn supports(kind: &str) -> bool {
    mode(kind).is_some()
}

/// Check the declared bounds and acquisition setup.
pub(super) fn validate(host: &AppHost, node: &Node) -> Result<(), String> {
    entry(host, node).map(|_| ())
}

/// Run the instruction as a one-entry flat run that never prompts.
///
/// The job holds the camera, filter wheel, flat device, mount and focuser from setup to
/// light-off. Only sky flats require a safe safety monitor; panel and dark flats run with the
/// cover closed, so they also work while it rains or the roof is closed.
pub(super) async fn execute(
    host: &AppHost,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let (inputs, entry) = entry(host, node)?;
    let capture = capture_template(&host.core, &entry, inputs.save).map_err(message)?;
    let job = host
        .core
        .flat_run_job(
            KIND,
            FlatRunPlan {
                entries: vec![PlannedEntry {
                    request: entry,
                    capture,
                }],
                keep_panel_closed: inputs.keep_panel_closed,
                cover: CoverPolicy::Unattended {
                    confirmed: inputs.cover_confirmed,
                },
                stop_on_failure: true,
                dither: inputs.dither,
            },
        )
        .map_err(|error| error.to_string())?;
    host.wait(job, cancel).await
}
