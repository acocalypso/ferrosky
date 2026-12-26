// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Algorithms/UmiReplayTests.cs

//! Replay of recorded `UMi` mount motion with the PINS guide algorithms.

#![allow(
    clippy::cast_precision_loss,
    reason = "the test calculations use small frame counts exactly representable as f64"
)]

mod support;

use std::collections::BTreeSet;

use ferrosky_guide_engine::algorithms::{
    GuideAlgorithm,
    hysteresis::HysteresisAlgorithm,
    periodic_error::{PeriodicErrorContext, PeriodicErrorEstimator},
    predictive::{PredictiveAlgorithm, as_predictive_mut},
    resist_switch::ResistSwitchAlgorithm,
};
use ferrosky_guide_engine::core::{PierSide, Time};

use support::umi_night::{UmiFrame, UmiNight, UmiRun};

const MOUNTS: [(&str, f64); 4] = [
    ("UMi20S-1", 0.86),
    ("UMi20S-2", 0.90),
    ("UMi17S", 0.66),
    ("UMi17R", 0.71),
];

#[test]
fn every_night_loads_and_its_open_loop_motion_is_continuous_over_the_dithers() {
    let nights = UmiNight::all(None);
    assert_eq!(nights.len(), 13);
    let mounts: BTreeSet<_> = nights.iter().map(|night| night.mount.as_str()).collect();
    assert_eq!(mounts, MOUNTS.into_iter().map(|(mount, _)| mount).collect());
    for night in nights {
        assert_ne!(night.runs.len(), 0);
        let mut jumps = Vec::new();
        for run in night.runs {
            let offsets = run.open_loop(true, 1.0);
            for (index, frame) in run
                .frames
                .iter()
                .enumerate()
                .skip(1)
                .take(run.frames.len().saturating_sub(2))
            {
                if frame.dither {
                    jumps.push((offsets[index] - offsets[index - 1]).abs());
                }
            }
        }
        if !jumps.is_empty() {
            assert!(
                median(&mut jumps) < 1.0,
                "{} {}: median open-loop step at a dither",
                night.mount,
                night.date,
            );
        }
    }
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn context(run: &UmiRun, frame: &UmiFrame, pixel_scale: f64) -> PeriodicErrorContext {
    PeriodicErrorContext {
        axis_hours: Some(run.axis_hours(frame)),
        declination_deg: Some(run.declination_deg),
        pixel_scale,
        pier_side: if run.pier_side == "West" {
            PierSide::West
        } else {
            PierSide::East
        },
    }
}

fn periodic_error_estimator_on_the_nights(teeth: Option<i32>) {
    for night in UmiNight::all(None) {
        let mut estimator = PeriodicErrorEstimator::new(teeth);
        let offsets: Vec<_> = night
            .runs
            .iter()
            .flat_map(|run| run.open_loop(true, 1.0))
            .collect();
        let mut differences: Vec<_> = offsets
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .collect();
        let seeing = (median(&mut differences) / 0.954).powi(2);
        for (index, run) in night.runs.iter().enumerate() {
            if index != 0 {
                estimator.start_segment();
            }
            for (frame, offset) in run.frames.iter().zip(run.open_loop(true, 1.0)) {
                estimator.observe(
                    frame.time_sec,
                    offset,
                    &context(run, frame, night.pixel_scale),
                    !frame.settling,
                    seeing,
                    0.01 * seeing,
                    1e-10 * seeing,
                    1.0,
                );
            }
        }
        let setting = teeth.map_or_else(|| "detect".to_owned(), |teeth| teeth.to_string());
        println!("=== {} {} teeth={setting}", night.mount, night.date);
        for note in estimator.take_notes() {
            if ["detected", "stable", "worm"]
                .iter()
                .any(|term| note.contains(term))
            {
                println!("  {note}");
            }
        }
        println!("  END: {}", estimator.describe());
    }
}

#[test]
#[ignore = "explicit diagnostic replay of each UMi night"]
fn periodic_error_estimator_on_the_nights_detect() {
    periodic_error_estimator_on_the_nights(None);
}

#[test]
#[ignore = "explicit diagnostic replay of each UMi night"]
fn periodic_error_estimator_on_the_nights_100() {
    periodic_error_estimator_on_the_nights(Some(100));
}

#[derive(Clone, Copy)]
enum Setup {
    Profile,
    Soft,
    Predictive {
        pace: f64,
        pulse_model: bool,
        periodic_error: bool,
    },
}

impl Setup {
    fn name(self) -> String {
        match self {
            Self::Profile => "Classic, PHD2 profile of the night".to_owned(),
            Self::Soft => "Classic, soft (RA 0.5, Dec 40 %, min move 0.3\")".to_owned(),
            Self::Predictive {
                pace,
                pulse_model,
                periodic_error,
            } => {
                let pulse = if pulse_model { ", pulse model" } else { "" };
                let pe = if periodic_error { ", PE detect" } else { "" };
                format!("Predictive, pace {pace:.1}{pulse}{pe}")
            }
        }
    }

    fn pulse_model(self) -> bool {
        matches!(
            self,
            Self::Predictive {
                pulse_model: true,
                ..
            }
        )
    }

    fn algorithms(self, run: &UmiRun, scale: f64) -> [Box<dyn GuideAlgorithm>; 2] {
        if let Self::Predictive {
            pace,
            periodic_error,
            ..
        } = self
        {
            let mut ra = PredictiveAlgorithm::new(periodic_error);
            let mut dec = PredictiveAlgorithm::new(false);
            assert!(ra.try_set_param("pace", pace));
            assert!(dec.try_set_param("pace", pace));
            return [Box::new(ra), Box::new(dec)];
        }
        let param = |name, fallback| {
            run.meta
                .get(name)
                .and_then(|value| value.parse::<f64>().ok())
                .unwrap_or(fallback)
        };
        let (ra_gain, dec_gain, ra_min_move, dec_min_move) = match self {
            Self::Profile => (
                param("ra_gain", 0.7),
                param("dec_aggression_pct", 100.0) / 100.0,
                param("ra_min_move_px", 0.1),
                param("dec_min_move_px", 0.1),
            ),
            _ => (0.5, 0.4, 0.3 / scale, 0.3 / scale),
        };
        let mut ra = HysteresisAlgorithm::new();
        let mut dec = ResistSwitchAlgorithm::new();
        for (key, value) in [
            ("aggression", ra_gain),
            ("hysteresis", 0.1),
            ("minMove", ra_min_move),
        ] {
            ra.try_set_param(key, value);
        }
        for (key, value) in [
            ("aggression", dec_gain),
            ("minMove", dec_min_move),
            ("fastSwitch", 1.0),
        ] {
            dec.try_set_param(key, value);
        }
        [Box::new(ra), Box::new(dec)]
    }
}

fn setups() -> Vec<Setup> {
    let mut setups = vec![Setup::Profile, Setup::Soft];
    for pace in [0.5, 1.0] {
        for pulse_model in [false, true] {
            setups.push(Setup::Predictive {
                pace,
                pulse_model,
                periodic_error: false,
            });
        }
    }
    setups.push(Setup::Predictive {
        pace: 0.5,
        pulse_model: true,
        periodic_error: true,
    });
    setups
}

fn send(want: f64, effect: f64, max_px: f64, rate: f64, pulse_model: bool) -> f64 {
    let px = if pulse_model { want / effect } else { want }.clamp(-max_px, max_px);
    let ms = px.abs() / rate * 1000.0;
    if ms < 10.0 {
        0.0
    } else if ms < 20.0 {
        px.signum() * 0.02 * rate
    } else {
        px
    }
}

fn mean_20(run: &UmiRun, offsets: &[f64]) -> Vec<f64> {
    let (mut lo, mut hi, mut sum) = (0, 0, 0.0);
    run.frames
        .iter()
        .map(|frame| {
            let time = frame.time_sec;
            while hi < offsets.len() && run.frames[hi].time_sec <= time + 10.0 {
                sum += offsets[hi];
                hi += 1;
            }
            while run.frames[lo].time_sec < time - 10.0 {
                sum -= offsets[lo];
                lo += 1;
            }
            sum / (hi - lo) as f64
        })
        .collect()
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "C# TimeSpan conversion to whole ticks"
)]
fn at(start: Time, seconds: f64) -> Time {
    let ticks = (seconds * 10_000_000.0) as i64;
    Time::from_nanosecond(start.as_nanosecond() + i128::from(ticks) * 100).unwrap()
}

#[derive(Default)]
struct MotionStats {
    true_squared: [f64; 2],
    true_sum: [f64; 2],
    measured_squared: [f64; 2],
    count: usize,
}

impl MotionStats {
    fn rms(&self, scale: f64) -> [f64; 4] {
        let count = self.count.max(1) as f64;
        let true_variance =
            |axis: usize| self.true_squared[axis] / count - (self.true_sum[axis] / count).powi(2);
        [
            true_variance(0).sqrt() * scale,
            true_variance(1).sqrt() * scale,
            (self.measured_squared[0] / count).sqrt() * scale,
            (self.measured_squared[1] / count).sqrt() * scale,
        ]
    }
}

fn simulate(
    run: &UmiRun,
    scale: f64,
    dec_effect: f64,
    late: [f64; 2],
    setup: Setup,
) -> ([f64; 4], usize) {
    let mut alg = setup.algorithms(run, scale);
    for algorithm in &mut alg {
        algorithm.guiding_started();
    }
    let offsets = [run.open_loop(true, 1.0), run.open_loop(false, dec_effect)];
    let smoothed = [mean_20(run, &offsets[0]), mean_20(run, &offsets[1])];
    let mut applied = [
        vec![0.0; run.frames.len() + 2],
        vec![0.0; run.frames.len() + 2],
    ];
    let mut lock = [0.0; 2];
    let rate = [run.ra_rate_px_per_sec, run.dec_rate_px_per_sec];
    let max = [
        run.max_ra_ms / 1000.0 * rate[0],
        run.max_dec_ms / 1000.0 * rate[1],
    ];
    let effect = [1.0, dec_effect];
    let start = "2026-09-01T20:00:00Z".parse::<Time>().unwrap();
    let mut settle_until = 10;
    let mut stats = MotionStats::default();
    for (index, frame) in run.frames.iter().enumerate() {
        let dither = [frame.dither_ra_px, frame.dither_dec_px];
        if frame.dither {
            settle_until = index + 10;
        }
        let settling = index < settle_until;
        let measure =
            !settling && !frame.settling && frame.time_sec - run.frames[0].time_sec > 120.0;
        stats.count += usize::from(measure);
        for axis in 0..2 {
            if index != 0 {
                applied[axis][index] += applied[axis][index - 1];
            }
            if frame.dither {
                lock[axis] += dither[axis];
                alg[axis].guiding_dithered(dither[axis]);
                applied[axis][index] -= dither[axis];
                alg[axis].direct_move_applied(-dither[axis]);
            }
            if let Some(predictive) = as_predictive_mut(alg[axis].as_mut()) {
                predictive.set_settling(settling);
                if axis == 0 {
                    predictive.set_periodic_context(Some(context(run, frame, scale)));
                }
            }
            let error = offsets[axis][index] - lock[axis] - applied[axis][index];
            let want = alg[axis].result_at(error, at(start, frame.time_sec));
            let pulse = send(
                want,
                effect[axis],
                max[axis],
                rate[axis],
                setup.pulse_model(),
            );
            let motion = pulse * effect[axis];
            alg[axis].correction_applied(if setup.pulse_model() { motion } else { pulse });
            applied[axis][index + 1] += (1.0 - late[axis]) * motion;
            applied[axis][index + 2] += late[axis] * motion;
            if measure {
                let actual = smoothed[axis][index] - lock[axis] - applied[axis][index];
                stats.true_squared[axis] += actual * actual;
                stats.true_sum[axis] += actual;
                stats.measured_squared[axis] += error * error;
            }
        }
    }
    (stats.rms(scale), stats.count)
}

fn closed_loop_on_the_mounts(late: [f64; 2]) {
    let setups = setups();
    println!(
        "late share RA {:.2}, Dec {:.2}; true and measured RMS in arcseconds",
        late[0], late[1]
    );
    for (mount, dec_effect) in MOUNTS {
        let mut totals = vec![([0.0; 4], 0); setups.len()];
        for night in UmiNight::all(Some(mount)) {
            let scale = night.pixel_scale;
            for run in night.runs.iter().filter(|run| {
                run.span_sec() >= 1200.0
                    && run.frames.iter().map(|f| f.ra_px.abs()).fold(0.0, f64::max) * scale < 20.0
            }) {
                for (&setup, (sums, frames)) in setups.iter().zip(&mut totals) {
                    let (rms, count) = simulate(run, scale, dec_effect, late, setup);
                    for (sum, value) in sums.iter_mut().zip(rms) {
                        *sum += value * value * count as f64;
                    }
                    *frames += count;
                }
            }
        }
        println!("== {mount}");
        for (&setup, (sums, frames)) in setups.iter().zip(totals) {
            let n = frames as f64;
            let [ra, dec, measured_ra, measured_dec] = sums.map(|sum| (sum / n).sqrt());
            let total = ((sums[0] + sums[1]) / n).sqrt();
            println!(
                "  {:48} true {ra:.3} / {dec:.3}  total {total:.3}   measured {measured_ra:.3} / {measured_dec:.3}",
                setup.name()
            );
        }
    }
}

#[test]
#[ignore = "explicit diagnostic closed-loop replay of the UMi mounts"]
fn closed_loop_on_the_mounts_delayed() {
    closed_loop_on_the_mounts([0.1, 0.35]);
}

#[test]
#[ignore = "explicit diagnostic closed-loop replay of the UMi mounts"]
fn closed_loop_on_the_mounts_without_delay() {
    closed_loop_on_the_mounts([0.0, 0.0]);
}
