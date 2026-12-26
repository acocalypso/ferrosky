// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/TestSupport/PeriodicErrorHarness.cs

//! Closed-loop runs with the periodic-error prediction: a worm that behaves like a real one (180
//! teeth, the curve locked to the RA axis angle, as large as on a cheap mount), guided with
//! Predictive on both axes, with the simulator's true RA error per frame.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::periodic_error::PeriodicErrorModel;
use ferrosky_guide_engine::algorithms::predictive::{
    PredictiveAlgorithm, PredictiveNoteKind, as_predictive,
};
use ferrosky_guide_engine::core::hardware::{MountSnapshot, MountState};
use ferrosky_guide_engine::core::sidereal::DAY_SECONDS;
use ferrosky_guide_engine::core::{GuideAxis, PierSide, Time};
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, Guider, GuiderEvent, GuiderSettings, SettleParams,
};
use ferrosky_guide_engine::simulation::config::{MountSimConfig, PeriodicErrorTerm};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use tokio_util::sync::CancellationToken;

use super::closed_loop::seconds_since;
use super::wall_clock_guard;

/// `new SettleParams(1.5, 10, 120)`.
pub const SETTLE: SettleParams = SettleParams::new(1.5, 10.0, 120.0);

/// The worm period of 180 teeth, s.
pub const WORM_PERIOD: f64 = DAY_SECONDS / 180.0;

/// A worm of `teeth` teeth on the good mount (C# defaults: RA 6 h, sidereal time 5 h, Dec 20°,
/// 180 teeth).
pub fn worm(ra_hours: f64, sidereal_hours: f64, dec_deg: f64, teeth: i32) -> SimulatorScenario {
    let good = SimulatorScenario::good_mount();
    let teeth_f = f64::from(teeth);
    SimulatorScenario {
        name: format!("Worm{teeth}"),
        mount: MountSimConfig {
            periodic_error: vec![
                PeriodicErrorTerm::new(15.0, DAY_SECONDS / teeth_f, 0.0),
                PeriodicErrorTerm::new(5.0, DAY_SECONDS / teeth_f / 2.0, 0.7),
                PeriodicErrorTerm::new(2.0, DAY_SECONDS / teeth_f / 3.0, 2.1),
            ],
            periodic_error_follows_axis: true,
            right_ascension_hours: ra_hours,
            sidereal_time_at_start_hours: Some(sidereal_hours),
            declination_deg: dec_deg,
            ..good.mount
        },
        ..good
    }
}

/// [`worm`] with the C# defaults.
pub fn worm_default() -> SimulatorScenario {
    worm(6.0, 5.0, 20.0, 180)
}

/// An action midway through a run: at this time since the start, with the guider and the
/// simulator.
pub type Midway = (Duration, Box<dyn FnMut(&Guider, &Simulator) + Send>);

/// A callback that prepares the guider before the first frame.
pub type Prepare = Box<dyn FnOnce(&Guider)>;

/// Options of [`guide`] (the C# optional parameters).
#[derive(Default)]
pub struct GuideOptions {
    /// A stored curve to restore before guiding.
    pub restore: Option<PeriodicErrorModel>,
    /// Without mount information (C# `mountInfo: false`).
    pub no_mount_info: bool,
    /// Worm teeth setting (0 = detect).
    pub teeth: i32,
    /// An action midway.
    pub midway: Option<Midway>,
    /// Prepares the guider before guiding.
    pub prepare: Option<Prepare>,
}

/// Guides `scenario` for `duration` with Predictive on both axes, periodic-error prediction on RA
/// when `periodic_error`.
///
pub async fn guide(
    scenario: SimulatorScenario,
    periodic_error: bool,
    duration: Duration,
    options: GuideOptions,
) -> Run {
    let clock = Arc::new(VirtualClock::new(None));
    let focal_length_mm = scenario.camera.focal_length_mm;
    let sim = Arc::new(Simulator::with_virtual_clock(scenario, clock.clone()));
    let ra = AlgorithmSettings {
        kind: GuideAlgorithmKind::Predictive,
        parameters: Some(BTreeMap::from([
            (
                "periodicError".to_owned(),
                if periodic_error { 1.0 } else { 0.0 },
            ),
            ("wormTeeth".to_owned(), f64::from(options.teeth)),
        ])),
    };
    let settings = GuiderSettings {
        focal_length_mm,
        exposure_ms: 2000.0,
        ra_algorithm: ra,
        dec_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        ..GuiderSettings::default()
    };
    let mount_state: Arc<dyn MountState> = if options.no_mount_info {
        Arc::new(NoMountInfo)
    } else {
        sim.mount.clone()
    };
    let guider = Arc::new(Guider::new(
        sim.camera.clone(),
        sim.mount.clone(),
        mount_state,
        clock.clone(),
        settings,
        None,
        Some(5),
    ));
    guider.set_auto_start_loop(false);
    if let Some(model) = options.restore {
        guider.restore_periodic_error(Some(model));
    }

    if let Some(prepare) = options.prepare {
        prepare(&guider);
    }

    let run = Arc::new(Mutex::new(RunData {
        midway: options.midway,
        ..RunData::default()
    }));
    {
        let run = run.clone();
        let weak: Weak<Guider> = Arc::downgrade(&guider);
        let sim = sim.clone();
        let epoch = clock.epoch();
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            let Some(guider) = weak.upgrade() else {
                return;
            };
            run.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .record(e, &guider, &sim, epoch);
        }));
    }

    drop(guider.start_guiding(SETTLE, false, CancellationToken::new()));
    guider.start_looping(clock.cancel_at(clock.elapsed() + duration));
    wall_clock_guard::within(guider.wait_for_loop(), duration).await;
    let final_fit = guider.with_algorithms(|ra, _| {
        as_predictive(ra).and_then(|p| p.periodic_error()).map(
            ferrosky_guide_engine::algorithms::periodic_error::PeriodicErrorEstimator::describe,
        )
    });
    let data = std::mem::take(&mut *run.lock().unwrap_or_else(PoisonError::into_inner));
    Run {
        sim,
        epoch: clock.epoch(),
        steps: data.steps,
        models: data.models,
        discarded: data.discarded,
        notes: data.notes,
        midway_done: data.midway_done,
        final_fit,
    }
}

#[derive(Default)]
struct RunData {
    steps: Vec<(Time, bool)>,
    models: Vec<PeriodicErrorModel>,
    discarded: Vec<PeriodicErrorModel>,
    notes: Vec<String>,
    midway: Option<Midway>,
    midway_done: bool,
}

impl RunData {
    fn record(&mut self, event: &GuiderEvent, guider: &Guider, sim: &Simulator, epoch: Time) {
        match event {
            GuiderEvent::GuideStep(step) if !step.is_settling => {
                let predicting = guider.with_algorithms(|ra, _| {
                    as_predictive(ra).is_some_and(PredictiveAlgorithm::predicting_periodic_error)
                });
                self.steps.push((step.t, predicting));
                if let Some((_, mut action)) = self
                    .midway
                    .take_if(|(at, _)| seconds_since(epoch, step.t) >= at.as_secs_f64())
                {
                    self.midway_done = true;
                    action(guider, sim);
                }
            }
            GuiderEvent::AlgorithmNote {
                axis: GuideAxis::Ra,
                kind: PredictiveNoteKind::PeriodicError,
                message,
                ..
            } => self.notes.push(message.clone()),
            GuiderEvent::PeriodicErrorModel { model, .. } => self.models.push(model.clone()),
            GuiderEvent::PeriodicErrorModelDiscarded { model, .. } => {
                self.discarded.push(model.clone());
            }
            _ => {}
        }
    }
}

/// Guide steps with the true pointing error from the simulator.
pub struct Run {
    sim: Arc<Simulator>,
    epoch: Time,
    /// Time and whether the periodic error was predicted, per guide step (not settling).
    pub steps: Vec<(Time, bool)>,
    /// Models worth storing.
    pub models: Vec<PeriodicErrorModel>,
    /// Models discarded.
    pub discarded: Vec<PeriodicErrorModel>,
    /// The RA periodic-error notes.
    pub notes: Vec<String>,
    /// The midway action ran.
    pub midway_done: bool,
    /// The periodic-error fit at the end of the run (C# `Final`).
    pub final_fit: Option<String>,
}

impl Run {
    /// True RA RMS (″, population σ) between the minutes.
    #[allow(clippy::cast_precision_loss, reason = "sample counts")]
    pub fn ra_rms(&self, from_min: f64, to_min: f64) -> f64 {
        let a: Vec<f64> = self
            .window(from_min, to_min)
            .map(|(t, _)| {
                self.sim
                    .mount
                    .get_pointing_error_breakdown(seconds_since(self.epoch, *t))
                    .total()
                    .ra
            })
            .collect();
        let mean = a.iter().sum::<f64>() / a.len() as f64;
        (a.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / a.len() as f64).sqrt()
    }

    /// Share of the steps between the minutes that predicted the periodic error.
    #[allow(clippy::cast_precision_loss, reason = "sample counts")]
    pub fn predicting_fraction(&self, from_min: f64, to_min: f64) -> f64 {
        let w: Vec<_> = self.window(from_min, to_min).collect();
        w.iter().filter(|(_, p)| *p).count() as f64 / w.len() as f64
    }

    fn window(&self, from_min: f64, to_min: f64) -> impl Iterator<Item = &(Time, bool)> {
        self.steps.iter().filter(move |(t, _)| {
            let minutes = seconds_since(self.epoch, *t) / 60.0;
            minutes >= from_min && minutes < to_min
        })
    }
}

/// ST4 guiding without a mount connection, as the plugin reports it: tracking assumed, no
/// coordinates or sidereal time.
pub struct NoMountInfo;

impl MountState for NoMountInfo {
    fn snapshot(&self) -> MountSnapshot {
        MountSnapshot {
            is_connected: true,
            is_tracking: true,
            pier_side: PierSide::Unknown,
            ..MountSnapshot::default()
        }
    }
}
