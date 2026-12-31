// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Autofocus/AutofocusAfterFilterChange.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Autofocus/AutofocusAfterTemperatureChangeTrigger.cs
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Trigger/Autofocus/AutofocusAfterTimeTrigger.cs
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors

//! Autofocus triggers evaluated before a light exposure.

use std::{
    collections::{HashMap, VecDeque},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use ferrosky_app::CoreHandle;
use ferrosky_autofocus::{analysis::HfrTrend, run::RunRequest};
use ferrosky_core::{CancellationToken, meta::ImageType};
use ferrosky_proto::{CaptureCamera, CaptureRequest, CaptureResult, FrameTypeDto};
use ferrosky_sequencer::Node;
use jiff::Timestamp;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;
use tokio::time::Instant;
use uuid::Uuid;

use super::host::AppHost;

const PREPARATION_GRACE: Duration = Duration::from_secs(2);
const PREPARATION_POLL: Duration = Duration::from_millis(20);
const PENDING_LIMIT: usize = 1_000;

#[derive(Default)]
pub(super) struct FocusTriggers {
    state: Mutex<FocusState>,
    track_hfr: AtomicBool,
}

#[derive(Default)]
struct FocusState {
    last_focus_slot: Option<u16>,
    last_focus_at: Option<Timestamp>,
    last_focus_temperature: Option<f64>,
    time_trigger_starts: HashMap<Uuid, Timestamp>,
    pending: VecDeque<(Uuid, Instant)>,
    overall: HfrTrend,
    bands: HashMap<String, HfrTrend>,
}

impl FocusTriggers {
    pub(super) fn prepare(&self, root: &Node) {
        self.track_hfr
            .store(has_hfr_trigger(root), Ordering::Relaxed);
    }

    pub(super) fn reset(&self, core: &CoreHandle) {
        let last_focus_slot = selected_filter(core, None).map(|filter| filter.slot);
        *self.state.lock() = FocusState {
            last_focus_slot,
            last_focus_temperature: temperature(core),
            ..FocusState::default()
        };
    }

    pub(super) fn focused(&self, core: &CoreHandle) {
        let last_focus_slot = selected_filter(core, None).map(|filter| filter.slot);
        let mut state = self.state.lock();
        state.last_focus_slot = last_focus_slot;
        state.last_focus_at = Some(core.clock().now());
        state.last_focus_temperature = temperature(core);
        state.pending.clear();
        state.overall = HfrTrend::default();
        state.bands.clear();
    }

    pub(super) fn arm_time(&self, core: &CoreHandle, trigger: &Node) {
        self.state
            .lock()
            .time_trigger_starts
            .entry(trigger.id)
            .or_insert_with(|| core.clock().now());
    }

    pub(super) fn captured(&self, core: &CoreHandle, result: &Value) {
        if !self.track_hfr.load(Ordering::Relaxed) {
            return;
        }
        let Ok(result) = CaptureResult::deserialize(result) else {
            return;
        };
        let mut state = self.state.lock();
        let captured = Instant::now();
        let ids = result
            .image_id
            .into_iter()
            .chain(result.image_ids.into_iter().flatten());
        state.pending.extend(ids.map(|id| (id, captured)));
        state.refresh(core);
        let discard = state.pending.len().saturating_sub(PENDING_LIMIT);
        state.pending.drain(..discard);
    }

    pub(super) async fn before(
        &self,
        host: &AppHost,
        trigger: &Node,
        capture: &CaptureRequest,
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        if self.due(host, trigger, capture, cancel).await?
            && !cancel.is_cancelled()
            && !matches!(host.safety(), Ok(false))
        {
            let request = RunRequest {
                filter: capture.filter.clone(),
                ..RunRequest::default()
            };
            host.run_autofocus(request, cancel).await?;
        }
        Ok(())
    }

    pub(super) async fn due(
        &self,
        host: &AppHost,
        trigger: &Node,
        capture: &CaptureRequest,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        if capture.camera != CaptureCamera::Camera
            || capture.type_ != FrameTypeDto::Light
            || cancel.is_cancelled()
            || matches!(host.safety(), Ok(false))
        {
            return Ok(false);
        }
        let filter = selected_filter(&host.core, capture.filter.as_deref());
        Ok(match trigger.kind.as_str() {
            "trigger.autofocusAfterFilterChange" => filter.as_ref().is_some_and(|filter| {
                let mut state = self.state.lock();
                *state.last_focus_slot.get_or_insert(filter.slot) != filter.slot
            }),
            "trigger.autofocusAfterHfrIncrease" => {
                // A trigger enabled in a live edit can collect samples from this exposure.
                self.track_hfr.store(true, Ordering::Relaxed);
                let params = hfr_params(host, trigger)?;
                let band = filter
                    .as_ref()
                    .filter(|_| params.trend_per_filter)
                    .and_then(|filter| filter.name.as_deref());
                self.hfr_due(&host.core, &params, band, cancel).await
            }
            "trigger.autofocusAfterTime" => {
                let min_elapsed = time_threshold(host, trigger)?;
                let now = host.core.clock().now();
                self.state.lock().time_due(trigger.id, now, min_elapsed)
            }
            "trigger.autofocusAfterTemperatureChange" => {
                let min_delta_c = temperature_threshold(host, trigger)?;
                self.temperature_due(&host.core, min_delta_c)
            }
            _ => return Err(format!("invalid autofocus trigger {}", trigger.kind)),
        })
    }

    fn temperature_due(&self, core: &CoreHandle, min_delta_c: f64) -> bool {
        if core.imaging().catalog().is_empty() {
            return false;
        }
        temperature(core)
            .is_some_and(|current| self.state.lock().temperature_due(current, min_delta_c))
    }

    async fn hfr_due(
        &self,
        core: &CoreHandle,
        params: &HfrParams,
        band: Option<&str>,
        cancel: &CancellationToken,
    ) -> bool {
        let prepared = async {
            loop {
                let ready = {
                    let mut state = self.state.lock();
                    state.refresh(core);
                    state.pending.is_empty()
                };
                if ready {
                    break;
                }
                tokio::time::sleep(PREPARATION_POLL).await;
            }
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => return false,
            _ = tokio::time::timeout(PREPARATION_GRACE, prepared) => {}
        }
        let state = self.state.lock();
        let trend = band.map_or(Some(&state.overall), |name| {
            state.bands.get(&name.to_lowercase())
        });
        trend
            .and_then(|trend| trend.increase_percent(params.sample_size))
            .is_some_and(|increase| increase > params.amount_percent)
    }
}

impl FocusState {
    fn time_due(
        &mut self,
        trigger: Uuid,
        now: Timestamp,
        min_elapsed: jiff::SignedDuration,
    ) -> bool {
        let block_start = *self.time_trigger_starts.entry(trigger).or_insert(now);
        let since = self.last_focus_at.unwrap_or(block_start);
        now.duration_since(since) >= min_elapsed
    }

    fn temperature_due(&mut self, current: f64, min_delta_c: f64) -> bool {
        let reference = *self.last_focus_temperature.get_or_insert(current);
        (current - reference).abs() >= min_delta_c
    }

    fn refresh(&mut self, core: &CoreHandle) {
        let imaging = core.imaging();
        while let Some(&(id, captured)) = self.pending.front() {
            if let Some(record) = imaging.catalog().get(id)
                && record.image_type == ImageType::Light
            {
                if record.stats.is_none() && captured.elapsed() < PREPARATION_GRACE {
                    break;
                }
                if let Some(hfr) = record.stars.and_then(|stars| stars.hfr_px) {
                    self.overall.record(hfr);
                    if let Some(filter) = &record.filter {
                        self.bands
                            .entry(filter.to_lowercase())
                            .or_default()
                            .record(hfr);
                    }
                }
            }
            self.pending.pop_front();
        }
    }
}

fn has_hfr_trigger(node: &Node) -> bool {
    node.enabled
        && (node
            .triggers
            .iter()
            .any(|trigger| trigger.enabled && trigger.kind == "trigger.autofocusAfterHfrIncrease")
            || node.items.iter().any(has_hfr_trigger))
}

struct SelectedFilter {
    slot: u16,
    name: Option<String>,
}

/// Slot of the filter a capture asks for, or of the present one.
pub(super) fn selected_slot(core: &CoreHandle, requested: Option<&str>) -> Option<u16> {
    selected_filter(core, requested).map(|filter| filter.slot)
}

fn selected_filter(core: &CoreHandle, requested: Option<&str>) -> Option<SelectedFilter> {
    let wheel = core.equipment().filter_wheel()?.state();
    if !wheel.connected {
        return None;
    }
    if let Some(requested) = requested.map(str::trim) {
        let profile = core.profiles().active();
        let id = Uuid::parse_str(requested).ok();
        if let Some(filter) = profile
            .settings
            .filters
            .iter()
            .find(|filter| id == Some(filter.id))
            .or_else(|| {
                profile
                    .settings
                    .filters
                    .iter()
                    .find(|f| f.name.eq_ignore_ascii_case(requested))
            })
        {
            return Some(SelectedFilter {
                slot: filter.slot,
                name: Some(filter.name.clone()),
            });
        }
        let caps = wheel.capabilities.as_ref()?;
        let slot = caps
            .names
            .iter()
            .position(|name| name.eq_ignore_ascii_case(requested))?;
        return Some(SelectedFilter {
            slot: u16::try_from(slot).ok()?,
            name: caps.names.get(slot).cloned(),
        });
    }
    let status = wheel.status?;
    Some(SelectedFilter {
        slot: status.slot?,
        name: status.filter_name,
    })
}

fn temperature(core: &CoreHandle) -> Option<f64> {
    let status = core.equipment().focuser()?.state();
    if status.connected {
        status
            .status?
            .temperature_c
            .filter(|value| value.is_finite())
    } else {
        None
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TimeParams {
    minutes: Option<f64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TemperatureParams {
    delta_c: Option<f64>,
}

fn time_threshold(host: &AppHost, trigger: &Node) -> Result<jiff::SignedDuration, String> {
    let params: TimeParams = host.params(trigger)?;
    let minutes = params.minutes.unwrap_or(30.0);
    if !minutes.is_finite() || minutes <= 0.0 {
        return Err("minutes must be positive and finite".into());
    }
    let duration = Duration::try_from_secs_f64(minutes * 60.0)
        .map_err(|_| "minutes exceed the supported duration")?;
    if duration.is_zero() {
        return Err("minutes are below the supported duration precision".into());
    }
    jiff::SignedDuration::try_from(duration)
        .map_err(|_| "minutes exceed the supported duration".into())
}

fn temperature_threshold(host: &AppHost, trigger: &Node) -> Result<f64, String> {
    let params: TemperatureParams = host.params(trigger)?;
    let delta_c = params.delta_c.unwrap_or(5.0);
    if !delta_c.is_finite() || delta_c <= 0.0 {
        return Err("deltaC must be positive and finite".into());
    }
    Ok(delta_c)
}

#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct HfrParams {
    amount_percent: f64,
    sample_size: u32,
    trend_per_filter: bool,
}

impl Default for HfrParams {
    fn default() -> Self {
        Self {
            amount_percent: 5.0,
            sample_size: 10,
            trend_per_filter: true,
        }
    }
}

fn hfr_params(host: &AppHost, trigger: &Node) -> Result<HfrParams, String> {
    let params: HfrParams = host.params(trigger)?;
    if !(1.0..=1_000.0).contains(&params.amount_percent) {
        return Err("amountPercent must be between 1 and 1000".into());
    }
    if !(3..=1_000).contains(&params.sample_size) {
        return Err("sampleSize must be between 3 and 1000".into());
    }
    Ok(params)
}

pub(super) fn validate(host: &AppHost, trigger: &Node) -> Result<(), String> {
    match trigger.kind.as_str() {
        "trigger.autofocusAfterHfrIncrease" => hfr_params(host, trigger).map(|_| ()),
        "trigger.autofocusAfterTime" => time_threshold(host, trigger).map(|_| ()),
        "trigger.autofocusAfterTemperatureChange" => {
            temperature_threshold(host, trigger).map(|_| ())
        }
        "trigger.autofocusAfterFilterChange" if trigger.params.is_empty() => Ok(()),
        "trigger.autofocusAfterFilterChange" => {
            Err("autofocus after filter change does not take parameters".into())
        }
        _ => Err(format!("invalid autofocus trigger {}", trigger.kind)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_trigger_waits_from_block_start_then_from_last_autofocus() {
        let mut state = FocusState::default();
        let id = Uuid::now_v7();
        let threshold = jiff::SignedDuration::from_secs(30 * 60);
        let at = |seconds| Timestamp::from_second(seconds).unwrap();
        assert!(!state.time_due(id, at(0), threshold));
        assert!(!state.time_due(id, at(30 * 60 - 1), threshold));
        assert!(state.time_due(id, at(30 * 60), threshold));
        state.last_focus_at = Some(at(31 * 60));
        assert!(!state.time_due(id, at(60 * 60), threshold));
        assert!(state.time_due(id, at(61 * 60), threshold));
    }

    #[test]
    fn temperature_trigger_consumes_absolute_change_in_either_direction() {
        let mut state = FocusState::default();
        assert!(!state.temperature_due(15.0, 5.0));
        assert!(!state.temperature_due(19.5, 5.0));
        assert!(state.temperature_due(20.0, 5.0));
        assert!(state.temperature_due(10.0, 5.0));
        state.last_focus_temperature = Some(10.0);
        assert!(!state.temperature_due(10.0, 5.0));
        assert!(state.temperature_due(4.0, 5.0));
    }
}
