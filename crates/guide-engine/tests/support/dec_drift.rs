// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/DecDriftGuidingTests.cs

//! The scenarios, cases and the guided run (`Guide`, `DecRun`) of `DecDriftGuidingTests`, shared
//! with `DecDriftBenchmarks`.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::dec_direction_policy::DecDirectionNoteKind;
use ferrosky_guide_engine::calibration::CalibrationData;
use ferrosky_guide_engine::core::{DecGuideDirection, DecGuideMode, GuideDirection, Time};
use ferrosky_guide_engine::guiding::{
    AlgorithmSettings, GuideStepEvent, Guider, GuiderEvent, GuiderSettings,
};
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use tokio_util::sync::CancellationToken;

use super::closed_loop::{SETTLE, rms, seconds_since};
use super::wall_clock_guard;

/// `new AlgorithmSettings(GuideAlgorithmKind.ResistSwitch)`.
pub fn resist_switch() -> AlgorithmSettings {
    AlgorithmSettings::new(GuideAlgorithmKind::ResistSwitch)
}

/// `new AlgorithmSettings(GuideAlgorithmKind.Predictive)`.
pub fn predictive() -> AlgorithmSettings {
    AlgorithmSettings::new(GuideAlgorithmKind::Predictive)
}

/// Dec backlash (12″) and a polar-alignment drift of 1″/min: the case one-direction guiding is
/// made for.
pub fn backlash_drift(seed: i32) -> SimulatorScenario {
    seeded(SimulatorScenario::backlash(), seed)
}

/// The same mount with the drift slowing down and reversing after `reverse_min` minutes.
pub fn reversing_drift(reverse_min: f64, seed: i32) -> SimulatorScenario {
    let mut s = seeded(SimulatorScenario::backlash(), seed);
    "ReversingDrift".clone_into(&mut s.name);
    s.mount.dec_drift_arcsec_per_min = 1.0;
    s.mount.dec_drift_change_per_hour = -60.0 / reverse_min;
    s
}

/// The backlash mount with another Dec drift, e.g. at a new target where it goes the other way
/// (−1″/min).
pub fn backlash_with_drift(arcsec_per_min: f64, seed: i32) -> SimulatorScenario {
    let mut s = seeded(SimulatorScenario::backlash(), seed);
    s.mount.dec_drift_arcsec_per_min = arcsec_per_min;
    s
}

/// A good mount without any Dec drift (the random walk of the mount stays).
pub fn no_drift(seed: i32) -> SimulatorScenario {
    let mut s = seeded(SimulatorScenario::good_mount(), seed);
    "NoDrift".clone_into(&mut s.name);
    s.mount.dec_drift_arcsec_per_min = 0.0;
    s
}

/// A good mount without backlash and a Dec drift of 1″/min.
pub fn drift_without_backlash(seed: i32) -> SimulatorScenario {
    let mut s = seeded(SimulatorScenario::good_mount(), seed);
    "DriftWithoutBacklash".clone_into(&mut s.name);
    s.mount.dec_drift_arcsec_per_min = 1.0;
    s
}

/// Like the mount of the guide logs in `Data/dec-drift-*.csv`: a short guide scope (3.1″/px) at
/// Dec 57, a Dec drift of 1″/min, about 200 ms (1.5″, 0.5 px) of Dec backlash and a mount that
/// wanders more than the good one.
pub fn short_scope(seed: i32) -> SimulatorScenario {
    let mut s = seeded(SimulatorScenario::good_mount(), seed);
    "ShortScope".clone_into(&mut s.name);
    s.mount.declination_deg = 56.8;
    s.mount.dec_drift_arcsec_per_min = 1.0;
    s.mount.dec_backlash_arcsec = 1.5;
    s.mount.random_walk_arcsec_per_sqrt_sec = 0.05;
    s.camera.focal_length_mm = 249.0;
    s.camera.pixel_size_um = 3.75;
    s.camera.sensor_width = 1280;
    s.camera.sensor_height = 960;
    s.sky.fwhm_arcsec = 6.0;
    s
}

/// The scenario with other seeds (seed 1 is the scenario itself).
pub fn seeded(s: SimulatorScenario, seed: i32) -> SimulatorScenario {
    if seed == 1 {
        return s;
    }
    let mut s = s;
    s.name = format!("{}#{seed}", s.name);
    s.mount.seed = seed;
    s.sky.seeing_seed = 7 + 100 * seed;
    s.camera.noise_seed = 99 + 100 * seed;
    s
}

/// The cases of the mode comparison (`DecDriftBenchmarks.Compare`): the scenario, how long it
/// guides and after how many minutes of guiding the mount flips (`None`: no flip).
pub fn case(name: &str, seed: i32) -> (SimulatorScenario, u64, Option<u64>) {
    match name {
        "Backlash" => (backlash_drift(seed), 30, None),
        "NewTarget" => (backlash_with_drift(-1.0, seed), 30, None),
        "Reversing" => (reversing_drift(30.0, seed), 60, None),
        "Flip" => (backlash_drift(seed), 45, Some(20)),
        "WeakDrift" => (backlash_with_drift(0.3, seed), 30, None),
        "GoodMount" => (drift_without_backlash(seed), 30, None),
        "NoDrift" => (no_drift(seed), 30, None),
        "ShortScope" => (short_scope(seed), 30, None),
        _ => panic!("unknown case {name}"),
    }
}

/// The case names.
pub const CASES: [&str; 8] = [
    "Backlash",
    "NewTarget",
    "Reversing",
    "Flip",
    "WeakDrift",
    "GoodMount",
    "NoDrift",
    "ShortScope",
];

/// A recorded `DecDirectionNoteEvent`.
#[derive(Debug, Clone, PartialEq)]
pub struct DecNote {
    /// Time.
    pub t: Time,
    /// What happened.
    pub kind: DecDirectionNoteKind,
    /// The direction after it.
    pub direction: DecGuideDirection,
    /// English text.
    pub message: String,
}

/// Result of one guided run: the true Dec RMS after `from_sec` and what the Dec direction did.
pub struct DecRun {
    /// True Dec RMS (″).
    pub dec_rms: f64,
    /// True RA RMS (″).
    pub ra_rms: f64,
    /// Dec pulses against the previous one.
    pub reversals: usize,
    /// Dec pulses.
    pub dec_pulses: usize,
    /// Direction switches.
    pub switches: usize,
    /// Safety-valve openings.
    pub valve_openings: u32,
    /// Minutes from the first step to the first switch.
    pub first_pick_min: Option<f64>,
    /// The Dec-direction notes.
    pub notes: Vec<DecNote>,
    /// Every guide step.
    pub steps: Vec<GuideStepEvent>,
    /// The calibration of the run.
    pub calibration: Option<CalibrationData>,
}

impl DecRun {
    /// The direction changes with their minute, e.g. "South@2.2 Both@21.0 North@45.3".
    pub fn timeline(&self) -> String {
        let switches: Vec<_> = self
            .notes
            .iter()
            .filter(|n| n.kind == DecDirectionNoteKind::Switch)
            .collect();
        if switches.is_empty() {
            return "Both".to_owned();
        }
        let first = self.steps[0].t;
        switches
            .iter()
            .map(|n| format!("{:?}@{:.1}", n.direction, seconds_since(first, n.t) / 60.0))
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl fmt::Display for DecRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pick = self
            .first_pick_min
            .map_or_else(|| "-".to_owned(), |m| format!("{m:.1} min"));
        write!(
            f,
            "Dec RMS {:.3}″, RA {:.3}″, {} reversals / {} Dec pulses, {} switches, {} valve, first pick {pick}",
            self.dec_rms,
            self.ra_rms,
            self.reversals,
            self.dec_pulses,
            self.switches,
            self.valve_openings
        )
    }
}

/// An event callback with the guider (C# `Action<Guider, GuiderEvent>`).
pub type OnEvent = Box<dyn FnMut(&Guider, &GuiderEvent) + Send>;

/// Called with the guider, the clock and the simulator before guiding.
pub type Attach = Box<dyn FnOnce(&Arc<Guider>, &Arc<VirtualClock>, &Arc<Simulator>)>;

/// The optional parameters of [`guide`].
pub struct GuideOptions {
    /// True RMS from this time on (C# default 300 s).
    pub from_sec: f64,
    /// Changes the settings.
    pub configure: Option<Box<dyn Fn(GuiderSettings) -> GuiderSettings>>,
    /// Called on every event after the run's own recording.
    pub on_event: Option<OnEvent>,
    /// Called before guiding.
    pub attach: Option<Attach>,
    /// Guiding stops after that much time, the mount flips and guiding starts again.
    pub flip_after: Option<Duration>,
}

impl Default for GuideOptions {
    fn default() -> Self {
        Self {
            from_sec: 300.0,
            configure: None,
            on_event: None,
            attach: None,
            flip_after: None,
        }
    }
}

#[derive(Default)]
struct Recorded {
    steps: Vec<GuideStepEvent>,
    notes: Vec<DecNote>,
    calibration: Option<CalibrationData>,
    flipped: bool,
}

/// Guides `scenario` for `duration` (calibration included); with `flip_after` guiding stops
/// after that much guide time, the mount flips and guiding starts again.
#[allow(
    clippy::cast_precision_loss,
    clippy::too_many_lines,
    reason = "C# TimeSpan.TotalMinutes; one C# helper"
)]
pub async fn guide(
    scenario: SimulatorScenario,
    mode: DecGuideMode,
    dec: AlgorithmSettings,
    duration: Duration,
    options: GuideOptions,
) -> DecRun {
    let clock = Arc::new(VirtualClock::new(None));
    let focal_length_mm = scenario.camera.focal_length_mm;
    let sim = Arc::new(Simulator::with_virtual_clock(scenario, clock.clone()));
    let mut settings = GuiderSettings {
        focal_length_mm,
        exposure_ms: 2000.0,
        dec_algorithm: dec,
        dec_guide_mode: mode,
        ..GuiderSettings::default()
    };
    if let Some(configure) = &options.configure {
        settings = configure(settings);
    }
    let guider = Arc::new(Guider::new(
        sim.camera.clone(),
        sim.mount.clone(),
        sim.mount.clone(),
        clock.clone(),
        settings,
        None,
        Some(5),
    ));
    guider.set_auto_start_loop(false);
    if let Some(attach) = options.attach {
        attach(&guider, &clock, &sim);
    }
    let recorded = Arc::new(Mutex::new(Recorded::default()));
    {
        let recorded = recorded.clone();
        let weak: Weak<Guider> = Arc::downgrade(&guider);
        let sim = sim.clone();
        let flip_after = options.flip_after;
        let on_event = Mutex::new(options.on_event);
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            let Some(guider) = weak.upgrade() else {
                return;
            };
            {
                let mut gate = recorded.lock().unwrap_or_else(PoisonError::into_inner);
                match e {
                    GuiderEvent::GuideStep(s) => {
                        gate.steps.push(s.clone());
                        if let Some(after) = flip_after
                            && !gate.flipped
                            && !s.is_settling
                            && s.time >= after.as_secs_f64()
                        {
                            gate.flipped = true;
                            guider.stop_guiding();
                            sim.mount.meridian_flip();
                            drop(guider.start_guiding(SETTLE, false, CancellationToken::new()));
                        }
                    }
                    GuiderEvent::DecDirectionNote {
                        t,
                        kind,
                        direction,
                        message,
                    } => gate.notes.push(DecNote {
                        t: *t,
                        kind: *kind,
                        direction: *direction,
                        message: message.clone(),
                    }),
                    GuiderEvent::CalibrationComplete { calibration, .. } => {
                        gate.calibration = Some(calibration.clone());
                    }
                    _ => {}
                }
            }
            if let Some(f) = on_event
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_mut()
            {
                f(&guider, e);
            }
        }));
    }

    let mut guide = super::closed_loop::Pending::new(guider.start_guiding(
        SETTLE,
        false,
        CancellationToken::new(),
    ));
    guider.start_looping(clock.cancel_at(clock.elapsed() + duration));
    wall_clock_guard::within(guider.wait_for_loop(), duration).await;
    assert!(guide.get().await.success);

    let data = std::mem::take(&mut *recorded.lock().unwrap_or_else(PoisonError::into_inner));
    let epoch = clock.epoch();
    let from_sec = options.from_sec;
    let measured: Vec<_> = data
        .steps
        .iter()
        .filter(|s| !s.is_settling && !s.is_recenter_move && s.time >= from_sec)
        .collect();
    assert!(!measured.is_empty(), "guide steps after {from_sec} s");
    let truth: Vec<_> = measured
        .iter()
        .map(|s| {
            sim.mount
                .get_pointing_error_breakdown(seconds_since(epoch, s.t))
                .total()
        })
        .collect();
    // every Dec pulse against the previous one takes up the backlash
    let dec_pulses: Vec<GuideDirection> = data
        .steps
        .iter()
        .filter(|s| s.time >= from_sec)
        .filter_map(|s| s.dec_direction)
        .collect();
    let reversals = dec_pulses.windows(2).filter(|p| p[0] != p[1]).count();
    let switches: Vec<_> = data
        .notes
        .iter()
        .filter(|n| n.kind == DecDirectionNoteKind::Switch)
        .collect();
    let state = guider.dec_direction();
    let first_pick_min = switches
        .first()
        .map(|n| seconds_since(data.steps[0].t, n.t) / 60.0);
    let dec: Vec<f64> = truth.iter().map(|t| t.dec).collect();
    let ra: Vec<f64> = truth.iter().map(|t| t.ra).collect();
    DecRun {
        dec_rms: rms(&dec),
        ra_rms: rms(&ra),
        reversals,
        dec_pulses: dec_pulses.len(),
        switches: switches.len(),
        valve_openings: state.map_or(0, |s| s.valve_openings),
        first_pick_min,
        notes: data.notes,
        steps: data.steps,
        calibration: data.calibration,
    }
}
