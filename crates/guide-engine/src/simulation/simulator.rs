// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/Simulator.cs

//! Closed-loop sky / mount / camera simulator wired from a [`SimulatorScenario`]. Hand
//! [`Simulator::camera`] (a `CameraSource`), [`Simulator::mount`] (a `PulseOutput` and `MountState`)
//! and [`Simulator::clock`] to the engine; use the truth accessors to evaluate guiding.
//!
//! The C# `Simulator` does not reference the `Guider`; the full guider wiring lives in the tests
//! (`ClosedLoopTests.GuidedRun`) and in T59's simulator guider source.

#![allow(
    clippy::cast_sign_loss,
    reason = "faithful port: literal C# integer conversions"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::config::{CameraSimConfig, SkyOffset, TransparencyWindow};
use super::scenario::SimulatorScenario;
use super::sim_random::SimRng;
use super::simulated_camera::{CaptureFault, FrameTruth, SimulatedCamera, StarTruth};
use super::simulated_mount::SimulatedMount;
use super::simulated_sky::SimulatedSky;
use super::virtual_clock::VirtualClock;
use crate::core::{CameraSource, CaptureRequest, Clock, GuideCameraError, GuideFrame};

/// Faults that can be injected into a running simulator ([`Simulator::inject_fault`]), e.g. to try the flight recorder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimulatorFault {
    /// The transparency ramps to 0 over 10 s, stays at 0 for 90 s and ramps back over 10 s.
    Clouds,
    /// The mount jumps by 15 sensor pixels in a random direction, once.
    Bump,
    /// Guide pulses have no effect for 60 s. At the start the RA axis stalls for a moment (a jump of 7 sensor pixels), so that
    /// the guider sends pulses large enough to notice.
    MountStopsResponding,
    /// The next 3 exposures fail.
    CameraFailure,
    /// Dec pulses move the wrong way for 120 s. A nudge of 3 sensor pixels in Dec at the start makes the guider correct.
    Runaway,
}

// the injected faults, as documented on SimulatorFault
const CLOUD_SECONDS: f64 = 110.0;
const CLOUD_RAMP_SECONDS: f64 = 10.0;
const BUMP_PX: f64 = 15.0;
const STALL_FOR: Duration = Duration::from_secs(60);
const STALL_KICK_PX: f64 = 7.0;
const CAMERA_FAILURES: usize = 3;
const RUNAWAY_FOR: Duration = Duration::from_secs(120);
const RUNAWAY_NUDGE_PX: f64 = 3.0;

/// Closed-loop simulator (see the module documentation).
pub struct Simulator {
    /// The scenario.
    pub scenario: SimulatorScenario,
    /// The shared clock.
    pub clock: Arc<dyn Clock>,
    /// The virtual clock, or `None` when the simulator runs on another clock.
    pub virtual_clock: Option<Arc<VirtualClock>>,
    /// The mount.
    pub mount: Arc<SimulatedMount>,
    /// The sky.
    pub sky: Arc<SimulatedSky>,
    /// The camera.
    pub camera: Arc<SimulatedCamera>,
    bump_count: AtomicI64,
}

impl Simulator {
    /// Creates the simulator on a fresh [`VirtualClock`].
    #[must_use]
    pub fn new(scenario: SimulatorScenario) -> Self {
        Self::with_virtual_clock(scenario, Arc::new(VirtualClock::default()))
    }

    /// Creates the simulator on the given virtual clock.
    #[must_use]
    pub fn with_virtual_clock(scenario: SimulatorScenario, clock: Arc<VirtualClock>) -> Self {
        let dyn_clock: Arc<dyn Clock> = clock.clone();
        Self::build(scenario, dyn_clock, Some(clock))
    }

    /// Creates the simulator on another clock (e.g. the system clock).
    #[must_use]
    pub fn with_clock(scenario: SimulatorScenario, clock: Arc<dyn Clock>) -> Self {
        Self::build(scenario, clock, None)
    }

    fn build(
        scenario: SimulatorScenario,
        clock: Arc<dyn Clock>,
        virtual_clock: Option<Arc<VirtualClock>>,
    ) -> Self {
        let mount = Arc::new(SimulatedMount::new(scenario.mount.clone(), clock.clone()));

        // The random field needs the camera geometry; build a geometry-only camera first.
        let stars = if let Some(stars) = &scenario.sky.stars {
            stars.clone()
        } else {
            let geometry = SimulatedCamera::new(
                CameraSimConfig {
                    hot_pixel_count: 0,
                    cold_pixel_count: 0,
                    ..scenario.camera.clone()
                },
                Arc::new(SimulatedSky::new(scenario.sky.clone(), Vec::new())),
                mount.clone(),
                clock.clone(),
            );
            SimulatedSky::generate_random_field(
                &scenario.sky,
                |x, y| geometry.sensor_to_sky(x, y),
                scenario.camera.sensor_width,
                scenario.camera.sensor_height,
                16,
            )
        };

        let sky = Arc::new(SimulatedSky::new(scenario.sky.clone(), stars));
        let camera = Arc::new(SimulatedCamera::new(
            scenario.camera.clone(),
            sky.clone(),
            mount.clone(),
            clock.clone(),
        ));
        Self {
            scenario,
            clock,
            virtual_clock,
            mount,
            sky,
            camera,
            bump_count: AtomicI64::new(0),
        }
    }

    /// Current simulator time in seconds.
    #[must_use]
    pub fn now(&self) -> f64 {
        self.clock.now_seconds()
    }

    /// True mount pointing error (arcsec on the sky) at time `t`.
    #[must_use]
    pub fn true_pointing_error(&self, t: f64) -> SkyOffset {
        self.mount.get_pointing_error(t)
    }

    /// True mount pointing error now.
    #[must_use]
    pub fn true_pointing_error_now(&self) -> SkyOffset {
        self.mount.get_pointing_error(self.now())
    }

    /// True (seeing-free) star positions in frame pixels at time `t`.
    #[must_use]
    pub fn true_star_positions(&self, t: f64, binning: i32) -> Vec<StarTruth> {
        self.camera.star_positions_at(t, binning)
    }

    /// Truth of the last rendered frame.
    #[must_use]
    pub fn last_frame_truth(&self) -> Option<Arc<FrameTruth>> {
        self.camera.last_frame_truth()
    }

    /// Index of the brightest star whose position stays at least `margin_px` from the
    /// frame edges (seeing-free, at time `t`); -1 when none. C# defaults: `t` 0, `margin_px` 30, `binning` 1.
    #[must_use]
    pub fn brightest_star_index(&self, t: f64, margin_px: i32, binning: i32) -> i32 {
        let pos = self.true_star_positions(t, binning);
        let wb = self.camera.sensor_width() / binning;
        let hb = self.camera.sensor_height() / binning;
        let mut best: i32 = -1;
        for (i, p) in pos.iter().enumerate() {
            if p.x < f64::from(margin_px)
                || p.y < f64::from(margin_px)
                || p.x > f64::from(wb - 1 - margin_px)
                || p.y > f64::from(hb - 1 - margin_px)
            {
                continue;
            }
            if best < 0 || self.sky.stars[i].magnitude < self.sky.stars[best as usize].magnitude {
                best = i32::try_from(i).unwrap_or(i32::MAX);
            }
        }
        best
    }

    /// Injects `fault` now (see [`SimulatorFault`]). Thread-safe.
    pub fn inject_fault(&self, fault: SimulatorFault) {
        let now = self.now();
        let pixel = self.camera.config.pixel_scale();
        match fault {
            SimulatorFault::Clouds => {
                self.sky.add_transparency_window(TransparencyWindow::new(
                    now,
                    now + CLOUD_SECONDS,
                    0.0,
                    CLOUD_RAMP_SECONDS,
                ));
            }
            SimulatorFault::Bump => {
                let n = self.bump_count.fetch_add(1, Ordering::SeqCst) + 1;
                let mut rng = SimRng::from_keys(&[
                    i64::from(self.scenario.mount.seed).cast_unsigned(),
                    0xB0B0,
                    n.cast_unsigned(),
                ]);
                let angle = rng.uniform(0.0, 2.0 * std::f64::consts::PI);
                self.mount.bump(SkyOffset::new(
                    BUMP_PX * pixel * angle.cos(),
                    BUMP_PX * pixel * angle.sin(),
                ));
            }
            SimulatorFault::MountStopsResponding => {
                self.mount.stop_responding_for(STALL_FOR);
                self.mount.bump(SkyOffset::new(STALL_KICK_PX * pixel, 0.0));
            }
            SimulatorFault::CameraFailure => {
                self.camera
                    .inject_faults(CaptureFault::Failure, CAMERA_FAILURES);
            }
            SimulatorFault::Runaway => {
                self.mount.invert_dec_pulses_for(RUNAWAY_FOR);
                self.mount
                    .bump(SkyOffset::new(0.0, RUNAWAY_NUDGE_PX * pixel));
            }
        }
    }

    /// Convenience: capture round trip on the camera (C# default binning 1).
    pub async fn capture_async(
        &self,
        exposure_ms: f64,
        ct: &CancellationToken,
        binning: i32,
    ) -> Result<GuideFrame, GuideCameraError> {
        let req = CaptureRequest {
            binning,
            ..CaptureRequest::new(exposure_ms)
        };
        self.camera.capture(req, ct).await
    }

    /// [`Self::capture_async`] at binning 1 with a token that is never cancelled.
    pub async fn capture(&self, exposure_ms: f64) -> Result<GuideFrame, GuideCameraError> {
        self.capture_async(exposure_ms, &CancellationToken::new(), 1)
            .await
    }
}
