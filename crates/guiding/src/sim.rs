// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulator guider source: the engine simulator (`ferrosky-guide-engine::simulation`) behind [`crate::Guider`]. Ferrosky-specific.
//!
//! In PINS the simulator is a guide source of the internal guider (`GuideSource =
//! Simulator`). Ferrosky selects it with `settings.guiding.source = simulator`, so
//! [`SimGuider`] is its own [`Guider`]: an [`InternalGuider`] session whose camera, mount and
//! pulse output are the engine [`Simulator`] of the chosen scenario (`GoodMount`,
//! `PoorPeriodicError`, ...), with the simulated optics as image scale. Calibrations are stored
//! under the camera and mount name `Simulator`; no dark library is used. Tests can run it on a
//! [`VirtualClock`], which makes exposures and pulses take no wall time.

use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_core::meta::RmsMeta;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use futures::future::BoxFuture;
use jiff::Timestamp;
use tokio::sync::{broadcast, watch};

use crate::internal::internal_guider::{Backend, InternalGuider, InternalGuiderConfig};
use crate::internal::mount_adapters::PulseLog;
use crate::{
    AdvancedGuider, AdvancedGuiderStatus, CalibrationInfo, DitherSpec, GuideFrameSnapshot,
    GuideStepRecord, Guider, GuiderAlert, GuiderError, GuiderNotification, GuiderSettingDescriptor,
    GuiderSource, GuiderStatus, SettleReport, SettleSpec, StarSelection,
};

/// Construction parameters of a [`SimGuider`].
#[derive(Clone)]
pub struct SimGuiderConfig {
    /// Guider data (`<data>/guider`, options, profile); the equipment handles are ignored.
    pub base: InternalGuiderConfig,
    /// Fixed scenario; `None` takes `options.simulator_scenario` at each connect.
    pub scenario: Option<SimulatorScenario>,
    /// Virtual time (tests); `None` runs on the system clock.
    pub virtual_clock: Option<Arc<VirtualClock>>,
}

impl SimGuiderConfig {
    /// The scenario named in the options, on the system clock.
    #[must_use]
    pub fn new(base: InternalGuiderConfig) -> Self {
        Self {
            base,
            scenario: None,
            virtual_clock: None,
        }
    }
}

/// The engine simulator as guider source (`settings.guiding.source = simulator`).
#[derive(Clone, Debug)]
pub struct SimGuider {
    inner: InternalGuider,
}

impl SimGuider {
    /// A disconnected simulator guider.
    #[must_use]
    pub fn new(config: SimGuiderConfig) -> Self {
        Self {
            inner: InternalGuider::with_backend(
                config.base,
                Backend::Simulator {
                    scenario: config.scenario.map(Box::new),
                    clock: config.virtual_clock,
                },
                GuiderSource::Simulator,
            ),
        }
    }

    /// The simulator of the running session (truth values, fault injection).
    #[must_use]
    pub fn simulator(&self) -> Option<Arc<Simulator>> {
        self.inner.simulator()
    }

    /// The internal guider running the session (options, engine).
    #[must_use]
    pub fn internal(&self) -> &InternalGuider {
        &self.inner
    }

    /// The pulses sent to the simulated mount.
    #[must_use]
    pub fn pulse_log(&self) -> PulseLog {
        self.inner.pulse_log()
    }
}

impl Guider for SimGuider {
    fn source(&self) -> GuiderSource {
        GuiderSource::Simulator
    }
    fn status(&self) -> watch::Receiver<GuiderStatus> {
        self.inner.status()
    }
    fn notifications(&self) -> broadcast::Receiver<GuiderNotification> {
        self.inner.notifications()
    }
    fn connect<'a>(&'a self, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuiderError>> {
        self.inner.connect(ct)
    }
    fn disconnect(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.disconnect()
    }
    fn start_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.start_looping()
    }
    fn stop_looping(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.stop_looping()
    }
    fn auto_select_star(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.auto_select_star()
    }
    fn select_star(&self, x: f64, y: f64) -> BoxFuture<'_, Result<StarSelection, GuiderError>> {
        self.inner.select_star(x, y)
    }
    fn start_guiding<'a>(
        &'a self,
        force_calibration: bool,
        settle: SettleSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        self.inner.start_guiding(force_calibration, settle, ct)
    }
    fn stop_guiding(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.stop_guiding()
    }
    fn set_paused(&self, paused: bool) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.set_paused(paused)
    }
    fn dither<'a>(
        &'a self,
        d: DitherSpec,
        ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SettleReport, GuiderError>> {
        self.inner.dither(d, ct)
    }
    fn clear_calibration(&self) -> BoxFuture<'_, Result<(), GuiderError>> {
        self.inner.clear_calibration()
    }
    fn calibration(&self) -> Option<CalibrationInfo> {
        self.inner.calibration()
    }
    fn steps_after(&self, seq: u64, limit: usize) -> Vec<GuideStepRecord> {
        self.inner.steps_after(seq, limit)
    }
    fn rms_window(&self, from: Timestamp, to: Timestamp) -> Option<RmsMeta> {
        self.inner.rms_window(from, to)
    }
    fn latest_frame(&self) -> Option<GuideFrameSnapshot> {
        self.inner.latest_frame()
    }
    fn advanced(&self) -> Option<&dyn AdvancedGuider> {
        Some(self)
    }
    fn coach(&self) -> Option<&dyn crate::GuidingCoachApi> {
        self.inner.coach()
    }
    fn incident_recorder(&self) -> Option<&dyn crate::GuideIncidentRecorder> {
        self.inner.incident_recorder()
    }
}

impl AdvancedGuider for SimGuider {
    fn advanced_status(&self) -> AdvancedGuiderStatus {
        self.inner.advanced_status()
    }
    fn recent_steps(&self, max_count: usize) -> Vec<GuideStepRecord> {
        self.inner.recent_steps(max_count)
    }
    fn recent_alerts(&self, max_count: usize) -> Vec<GuiderAlert> {
        self.inner.recent_alerts(max_count)
    }
    fn settings(&self) -> Vec<GuiderSettingDescriptor> {
        self.inner.settings()
    }
    fn try_set_setting(&self, name: &str, value: &str) -> Result<(), String> {
        self.inner.try_set_setting(name, value)
    }
    /// The simulator needs no darks.
    fn build_dark_library<'a>(
        &'a self,
        _min_exposure_s: f64,
        _max_exposure_s: f64,
        _frames_per_exposure: u32,
        _ct: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), GuiderError>> {
        Box::pin(async {
            Err(GuiderError::Unsupported(
                "the simulator needs no dark library".into(),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GuiderState;

    #[tokio::test]
    async fn reports_the_simulator_source_while_disconnected() {
        let dir = tempfile::tempdir().unwrap();
        let g = SimGuider::new(SimGuiderConfig::new(InternalGuiderConfig::new(
            dir.path(),
            "p",
        )));
        assert_eq!(g.source(), GuiderSource::Simulator);
        assert_eq!(g.status().borrow().source, GuiderSource::Simulator);
        assert_eq!(g.status().borrow().state, GuiderState::Disconnected);
        assert!(g.simulator().is_none());
        assert_eq!(g.start_looping().await, Err(GuiderError::NotConnected));
        let ct = CancellationToken::new();
        assert!(matches!(
            g.advanced()
                .unwrap()
                .build_dark_library(1.0, 2.0, 1, &ct)
                .await,
            Err(GuiderError::Unsupported(_))
        ));
    }
}
