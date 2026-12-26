// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Guiding/PredictiveGuidingTests.cs (MeasurementNoiseGuidingTests helpers)

//! The faint field under clouds and the guided run of `MeasurementNoiseGuidingTests`, shared with
//! `MeasurementNoiseBenchmarks`: Predictive on both axes with and without the frame weighting.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use ferrosky_guide_engine::algorithms::GuideAlgorithmKind;
use ferrosky_guide_engine::algorithms::predictive::{as_predictive, as_predictive_mut};
use ferrosky_guide_engine::guiding::{AlgorithmSettings, Guider, GuiderEvent, GuiderSettings};
use ferrosky_guide_engine::simulation::config::TransparencyWindow;
use ferrosky_guide_engine::simulation::scenario::SimulatorScenario;
use ferrosky_guide_engine::simulation::simulator::Simulator;
use ferrosky_guide_engine::simulation::virtual_clock::VirtualClock;
use tokio_util::sync::CancellationToken;

use super::closed_loop::{SETTLE, seconds_since};
use super::wall_clock_guard;

/// How the sky is from minute 6 on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clouds {
    /// No clouds.
    None,
    /// Every 2.5 min 30–60 s at 20–50 % transmission.
    Short,
    /// Every 10 min 4 min at 35 % transmission.
    Long,
}

/// A faint field (magnitude 12–13.5) on the good mount with the given seeds and clouds.
pub fn faint_field(seed: i32, clouds: Clouds) -> SimulatorScenario {
    let mut windows = Vec::new();
    let transmission = [0.3, 0.5, 0.2, 0.4];
    let seconds = [40.0, 60.0, 30.0, 50.0];
    let mut k = 0_usize;
    loop {
        let kf = f64::from(u32::try_from(k).unwrap_or(u32::MAX));
        let more = if clouds == Clouds::Long {
            360.0 + 600.0 * kf + 300.0 < 2400.0
        } else {
            clouds == Clouds::Short && 360.0 + 150.0 * kf + 60.0 < 2400.0
        };
        if !more {
            break;
        }
        windows.push(if clouds == Clouds::Long {
            TransparencyWindow::new(360.0 + 600.0 * kf, 600.0 + 600.0 * kf, 0.35, 20.0)
        } else {
            TransparencyWindow::new(
                360.0 + 150.0 * kf,
                360.0 + 150.0 * kf + seconds[k % 4],
                transmission[k % 4],
                8.0,
            )
        });
        k += 1;
    }

    let mut s = SimulatorScenario::good_mount();
    s.name = format!("Faint{clouds:?}Clouds#{seed}");
    s.mount.seed = seed;
    s.sky.brightest_magnitude = 12.0;
    s.sky.faintest_magnitude = 13.5;
    s.sky.transparency = windows;
    s.sky.seeing_seed = 7 + 101 * seed;
    s.sky.star_field_seed = 42 + seed;
    s.camera.noise_seed = 99 + 13 * seed;
    s
}

/// One guide frame of [`guide`].
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    /// Seconds since the start.
    pub seconds: f64,
    /// True RA error (″).
    pub ra_error: f64,
    /// True Dec error (″).
    pub dec_error: f64,
    /// Sky transmission at mid-exposure.
    pub transmission: f64,
    /// RA noise factor of the step.
    pub factor: f64,
    /// RA Predictive gain.
    pub gain: f64,
    /// RA Predictive seeing (px).
    pub seeing_px: f64,
    /// Mean log10 wander ratio of both axes.
    pub log_wander: f64,
    /// Takeovers of both axes.
    pub takeovers: i32,
}

/// A run summarised from minute 6 on.
#[derive(Debug, Clone, Copy)]
pub struct Summary {
    /// True RMS (px).
    pub rms: f64,
    /// Under clouds.
    pub rms_dim: f64,
    /// In clear sky.
    pub rms_clear: f64,
    /// Seeing in clear sky (px).
    pub seeing_clear: f64,
    /// Seeing under clouds (px).
    pub seeing_dim: f64,
    /// Log wander ratio, clear.
    pub log_wander_clear: f64,
    /// Log wander ratio, under clouds.
    pub log_wander_dim: f64,
    /// Takeovers.
    pub takeovers: f64,
    /// Share of frames trusted less (factor ≥ 2).
    pub noisy: f64,
    /// Share of clear frames with a factor above 1.
    pub clear_not_usual: f64,
}

impl fmt::Display for Summary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "true RMS {:.3} px (clouds {:.3}, clear {:.3}), seeing σ {:.3}/{:.3} px, log wander {:.2}/{:.2}, {} takeovers",
            self.rms,
            self.rms_dim,
            self.rms_clear,
            self.seeing_clear,
            self.seeing_dim,
            self.log_wander_clear,
            self.log_wander_dim,
            self.takeovers
        )
    }
}

#[allow(clippy::cast_precision_loss, reason = "frame counts")]
fn mean(frames: &[&Frame], get: impl Fn(&Frame) -> f64) -> f64 {
    if frames.is_empty() {
        f64::NAN
    } else {
        frames.iter().map(|f| get(f)).sum::<f64>() / frames.len() as f64
    }
}

/// Summarises a run from minute 6 on.
#[allow(clippy::cast_precision_loss, reason = "frame counts")]
pub fn summarize(run: &[Frame]) -> Summary {
    let frames: Vec<Frame> = run.iter().copied().filter(|f| f.seconds >= 360.0).collect();
    let dim: Vec<Frame> = frames
        .iter()
        .copied()
        .filter(|f| f.transmission < 1.0)
        .collect();
    let clear: Vec<Frame> = frames
        .iter()
        .copied()
        .filter(|f| f.transmission >= 1.0)
        .collect();
    let dim_refs: Vec<&Frame> = dim.iter().collect();
    let clear_refs: Vec<&Frame> = clear.iter().collect();
    Summary {
        rms: rms(&frames, 0.0),
        rms_dim: if dim.is_empty() {
            f64::NAN
        } else {
            rms(&dim, 0.0)
        },
        rms_clear: rms(&clear, 0.0),
        seeing_clear: mean(&clear_refs, |f| f.seeing_px),
        seeing_dim: mean(&dim_refs, |f| f.seeing_px),
        log_wander_clear: mean(&clear_refs, |f| f.log_wander),
        log_wander_dim: mean(&dim_refs, |f| f.log_wander),
        takeovers: f64::from(frames[frames.len() - 1].takeovers - frames[0].takeovers),
        noisy: frames.iter().filter(|f| f.factor >= 2.0).count() as f64 / frames.len() as f64,
        clear_not_usual: clear.iter().filter(|f| f.factor > 1.0).count() as f64
            / clear.len() as f64,
    }
}

/// The median (upper middle) of `values`.
pub fn median(values: impl IntoIterator<Item = f64>) -> f64 {
    let mut sorted: Vec<f64> = values.into_iter().collect();
    sorted.sort_by(f64::total_cmp);
    sorted[sorted.len() / 2]
}

/// True RMS (RA and Dec about their means) from `from_sec` on.
#[allow(clippy::cast_precision_loss, reason = "frame counts")]
pub fn rms(run: &[Frame], from_sec: f64) -> f64 {
    let frames: Vec<&Frame> = run.iter().filter(|f| f.seconds >= from_sec).collect();
    let n = frames.len() as f64;
    let ra = frames.iter().map(|f| f.ra_error).sum::<f64>() / n;
    let dec = frames.iter().map(|f| f.dec_error).sum::<f64>() / n;
    (frames
        .iter()
        .map(|f| (f.ra_error - ra) * (f.ra_error - ra) + (f.dec_error - dec) * (f.dec_error - dec))
        .sum::<f64>()
        / n)
        .sqrt()
}

fn address(guider: &Guider) -> usize {
    guider.with_algorithms(|ra, _| std::ptr::from_ref(ra).cast::<()>() as usize)
}

/// Guides `scenario` for `duration` with Predictive on both axes, with or without the frame
/// weighting.
pub async fn guide(
    scenario: SimulatorScenario,
    frame_weighting: bool,
    duration: Duration,
) -> Vec<Frame> {
    let clock = Arc::new(VirtualClock::new(None));
    let focal_length_mm = scenario.camera.focal_length_mm;
    let sim = Arc::new(Simulator::with_virtual_clock(scenario, clock.clone()));
    let settings = GuiderSettings {
        focal_length_mm,
        exposure_ms: 2000.0,
        ra_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        dec_algorithm: AlgorithmSettings::new(GuideAlgorithmKind::Predictive),
        ..GuiderSettings::default()
    };
    let exposure_ms = settings.exposure_ms;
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
    guider.with_algorithms_mut(move |ra, dec| {
        as_predictive_mut(ra)
            .expect("Predictive RA")
            .set_frame_weighting(frame_weighting);
        as_predictive_mut(dec)
            .expect("Predictive Dec")
            .set_frame_weighting(frame_weighting);
    });
    let original = address(&guider);
    let frames = Arc::new(Mutex::new(Vec::new()));
    {
        let frames = frames.clone();
        let weak: Weak<Guider> = Arc::downgrade(&guider);
        let sim = sim.clone();
        let epoch = clock.epoch();
        guider.on_event(Arc::new(move |e: &GuiderEvent| {
            let GuiderEvent::GuideStep(s) = e else {
                return;
            };
            if s.is_settling || s.is_recenter_move {
                return;
            }
            let Some(guider) = weak.upgrade() else {
                return;
            };
            let t = seconds_since(epoch, s.t);
            let error = sim.mount.get_pointing_error_breakdown(t).total();
            #[allow(clippy::manual_midpoint, reason = "C# expression order")]
            let (gain, seeing_px, log_wander, takeovers) = guider.with_algorithms(|ra, dec| {
                let ra = as_predictive(ra).expect("Predictive RA");
                let dec = as_predictive(dec).expect("Predictive Dec");
                (
                    ra.last_gain(),
                    ra.seeing_px(),
                    0.5 * (ra.state().wander_ratio.log10() + dec.state().wander_ratio.log10()),
                    ra.state().takeovers + dec.state().takeovers,
                )
            });
            frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Frame {
                    seconds: t,
                    ra_error: error.ra,
                    dec_error: error.dec,
                    transmission: sim.sky.transparency_at(t - exposure_ms / 2000.0),
                    factor: s.ra_noise_factor.unwrap_or(1.0),
                    gain,
                    seeing_px,
                    log_wander,
                    takeovers,
                });
        }));
    }
    drop(guider.start_guiding(SETTLE, false, CancellationToken::new()));
    guider.start_looping(clock.cancel_at(clock.elapsed() + duration));
    wall_clock_guard::within(guider.wait_for_loop(), duration).await;
    assert_eq!(address(&guider), original, "the algorithm was not rebuilt");
    std::mem::take(&mut *frames.lock().unwrap_or_else(PoisonError::into_inner))
}
