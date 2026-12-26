// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/CoachMeasurements.cs

//! Drift measurement and trial observation hooks, trial statistics and the noise-aware trial
//! judge.
//!
//! The C# hooks lock a gate and complete a `TaskCompletionSource`; here they keep their state in a
//! mutex (all methods take `&self`, so a session and the guide loop can share them through an
//! `Arc`) and complete a [`HookCompletion`]. [`CoachFrameHook`] is implemented for the hook and
//! for `Arc<hook>`.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::watch;

use super::drift_analyzer::DriftSample;
use super::hooks::{CoachFrame, CoachFrameHook};
use super::models::{CoachTrial, coach_trial_ids, coach_trial_kinds, coach_trial_states};
use crate::core::clock::Time;
use crate::core::pulse_command::PulseCommand;
use crate::guiding::guide_errors::GuideErrorCode;
use crate::multi_star::measurement_uncertainty::USUAL_SIGMA_SPREAD;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `(later - earlier).TotalSeconds` with .NET tick resolution.
#[allow(clippy::cast_precision_loss, reason = "C# TimeSpan.TotalSeconds")]
pub(crate) fn seconds_between(later: Time, earlier: Time) -> f64 {
    let ticks = (later.as_nanosecond() - earlier.as_nanosecond()) / 100;
    ticks as f64 / 10_000_000.0
}

/// The result of a hook, set once (C# `TaskCompletionSource<T>` with `TrySetResult`).
#[derive(Debug)]
pub struct HookCompletion<R: Clone> {
    tx: watch::Sender<Option<R>>,
}

impl<R: Clone> Default for HookCompletion<R> {
    fn default() -> Self {
        Self {
            tx: watch::Sender::new(None),
        }
    }
}

impl<R: Clone + Send + Sync + 'static> HookCompletion<R> {
    /// Sets the result unless one is set already (C# `TrySetResult`).
    pub fn try_set(&self, r: R) -> bool {
        self.tx.send_if_modified(|v| {
            if v.is_some() {
                false
            } else {
                *v = Some(r);
                true
            }
        })
    }

    /// True once the result is set (C# `Task.IsCompleted`).
    #[must_use]
    pub fn is_completed(&self) -> bool {
        self.tx.borrow().is_some()
    }

    /// The result when set (C# `Task.Result` of a completed task).
    #[must_use]
    pub fn result(&self) -> Option<R> {
        self.tx.borrow().clone()
    }

    /// Completes with the result (C# `await Completion`); never completes if the hook is dropped
    /// without a result.
    pub fn wait(&self) -> impl Future<Output = R> + Send + 'static {
        let mut rx = self.tx.subscribe();
        async move {
            loop {
                if let Some(r) = rx.borrow_and_update().clone() {
                    return r;
                }
                if rx.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        }
    }
}

// ------------------------------------------------------------------------------ drift measurement

/// Samples of the drift measurement (C# `DriftMeasurementResult`, internal).
#[derive(Debug, Clone, PartialEq)]
pub struct DriftMeasurementResult {
    /// Samples.
    pub samples: Vec<DriftSample>,
    /// Elapsed time, s.
    pub elapsed_seconds: f64,
    /// The star was lost.
    pub star_lost: bool,
    /// Exposure, s.
    pub exposure_seconds: f64,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
    /// Declination, degrees.
    pub declination_deg: Option<f64>,
}

#[derive(Debug)]
struct DriftState {
    samples: Vec<DriftSample>,
    start: Option<Time>,
    lost_since: Option<Time>,
    elapsed: f64,
    exposure_seconds: f64,
    pixel_scale: f64,
    declination: Option<f64>,
    finished: bool,
}

/// Progress callback of a hook (C# `Action<T>`), called after each frame outside the lock.
pub type ProgressFn<T> = Box<dyn Fn(&T) + Send + Sync>;

/// Drift measurement hook: guiding output off, samples the mount-axis offset of the primary every
/// frame (C# `DriftMeasurement`, internal).
pub struct DriftMeasurement {
    target_seconds: f64,
    lost_timeout_sec: f64,
    on_progress: Option<ProgressFn<DriftMeasurement>>,
    state: Mutex<DriftState>,
    completion: HookCompletion<DriftMeasurementResult>,
}

impl std::fmt::Debug for DriftMeasurement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DriftMeasurement")
            .field("target_seconds", &self.target_seconds)
            .finish_non_exhaustive()
    }
}

impl DriftMeasurement {
    /// A measurement of `target_seconds`; ends with the star lost after `lost_timeout_sec`
    /// without a star.
    #[must_use]
    pub fn new(
        target_seconds: f64,
        lost_timeout_sec: f64,
        on_progress: Option<ProgressFn<DriftMeasurement>>,
    ) -> Self {
        Self {
            target_seconds,
            lost_timeout_sec,
            on_progress,
            state: Mutex::new(DriftState {
                samples: Vec::new(),
                start: None,
                lost_since: None,
                elapsed: 0.0,
                exposure_seconds: 0.0,
                pixel_scale: 1.0,
                declination: None,
                finished: false,
            }),
            completion: HookCompletion::default(),
        }
    }

    /// The result (C# `Completion`).
    #[must_use]
    pub fn completion(&self) -> &HookCompletion<DriftMeasurementResult> {
        &self.completion
    }

    /// Target duration, s.
    #[must_use]
    pub fn target_seconds(&self) -> f64 {
        self.target_seconds
    }

    /// Elapsed time, s.
    #[must_use]
    pub fn elapsed_seconds(&self) -> f64 {
        lock(&self.state).elapsed
    }

    /// Guide pixel scale of the last frame.
    #[must_use]
    pub fn pixel_scale(&self) -> f64 {
        lock(&self.state).pixel_scale
    }

    /// The samples so far.
    #[must_use]
    pub fn samples(&self) -> Vec<DriftSample> {
        lock(&self.state).samples.clone()
    }

    /// Ends the measurement now with the samples so far (skip).
    pub fn stop(&self) {
        let mut s = lock(&self.state);
        self.finish(&mut s, false);
    }

    /// See [`CoachFrameHook::on_guiding_failed`].
    pub fn on_guiding_failed(&self, code: GuideErrorCode) -> bool {
        let mut s = lock(&self.state);
        if code != GuideErrorCode::StarReacquireTimeout {
            return false;
        }

        self.finish(&mut s, true);
        true
    }

    /// See [`CoachFrameHook::on_frame`].
    pub fn on_frame(&self, f: &CoachFrame) -> Vec<PulseCommand> {
        {
            let mut s = lock(&self.state);
            if s.finished {
                return Vec::new();
            }

            let start = *s.start.get_or_insert(f.time);
            s.elapsed = seconds_between(f.time, start);
            s.exposure_seconds = f.exposure_ms / 1000.0;
            s.pixel_scale = f.pixel_scale;
            s.declination = f.declination_deg.or(s.declination);
            if f.mount_busy {
                // the mount reports slewing/tracking off: no sample (a real goto interrupts the
                // session separately)
                s.lost_since = None;
            } else if f.star_found && f.mount_offset.is_valid {
                s.lost_since = None;
                let elapsed = s.elapsed;
                s.samples.push(DriftSample::new(
                    elapsed,
                    f.mount_offset.x,
                    f.mount_offset.y,
                    f.snr,
                ));
            } else {
                let lost = *s.lost_since.get_or_insert(f.time);
                if seconds_between(f.time, lost) > self.lost_timeout_sec {
                    self.finish(&mut s, true);
                }
            }

            if s.elapsed >= self.target_seconds {
                self.finish(&mut s, false);
            }
        }

        if let Some(p) = &self.on_progress {
            p(self);
        }
        Vec::new()
    }

    fn finish(&self, s: &mut DriftState, star_lost: bool) {
        if s.finished {
            return;
        }

        s.finished = true;
        self.completion.try_set(DriftMeasurementResult {
            samples: s.samples.clone(),
            elapsed_seconds: s.elapsed,
            star_lost,
            exposure_seconds: s.exposure_seconds,
            pixel_scale: s.pixel_scale,
            declination_deg: s.declination,
        });
    }
}

impl CoachFrameHook for DriftMeasurement {
    fn suspends_guiding(&self) -> bool {
        true
    }

    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand> {
        Self::on_frame(self, f)
    }

    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool {
        Self::on_guiding_failed(self, code)
    }
}

impl CoachFrameHook for Arc<DriftMeasurement> {
    fn suspends_guiding(&self) -> bool {
        true
    }

    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand> {
        DriftMeasurement::on_frame(self, f)
    }

    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool {
        DriftMeasurement::on_guiding_failed(self, code)
    }
}

// ------------------------------------------------------------------------------ trial statistics

/// One guided trial frame (mount-axis offsets, px; `sigma_px`: their uncertainty from the noise in
/// the frame, `None` = unknown).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TrialSample {
    /// Seconds since the trial start.
    pub t: f64,
    /// RA offset, px.
    pub ra_px: f64,
    /// Dec offset, px.
    pub dec_px: f64,
    /// SNR.
    pub snr: f64,
    /// Per-axis σ of the offset, px.
    pub sigma_px: Option<f64>,
}

impl TrialSample {
    /// C# positional constructor.
    #[must_use]
    pub const fn new(t: f64, ra_px: f64, dec_px: f64, snr: f64, sigma_px: Option<f64>) -> Self {
        Self {
            t,
            ra_px,
            dec_px,
            snr,
            sigma_px,
        }
    }
}

/// Statistics of a guided trial.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrialStatistics {
    /// Frames.
    pub frames: i32,
    /// RA RMS, arcsec.
    pub rms_ra_arcsec: f64,
    /// Dec RMS, arcsec.
    pub rms_dec_arcsec: f64,
    /// Total RMS, arcsec.
    pub rms_total_arcsec: f64,
    /// Peak, arcsec.
    pub peak_arcsec: f64,
    /// RA oscillation index.
    pub oscillation_index: f64,
    /// Average SNR.
    pub snr_avg: Option<f64>,
    /// Lag-1 autocorrelation of the RA errors (unclamped).
    pub rho_ra: f64,
    /// Lag-1 autocorrelation of the Dec errors (unclamped).
    pub rho_dec: f64,
    /// Effective number of independent frames: the smaller of the per-axis N·(1−ρ²)/(1+ρ²), ρ
    /// clamped to [0, 0.95] (see [`trial_judge::effective_frames`]).
    pub effective_frames: f64,
    /// The part of the total RMS (in quadrature) that is centroid noise of frames noisier than
    /// the trial's usual ones (thin clouds): their σ² beyond `USUAL_SIGMA_SPREAD`² × the trial's
    /// median σ², averaged over all frames. 0 without per-frame σ.
    pub cloud_noise_arcsec: f64,
}

impl TrialStatistics {
    /// RMS per axis as population σ about the mean (like the guiding statistics), total = hypot,
    /// peak = max distance from the lock position, RA oscillation index
    /// 1 − sameSideCount/(n − 1) (PHD2).
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "C# int to double")]
    pub fn compute(samples: &[TrialSample], pixel_scale: f64) -> Option<Self> {
        let n = samples.len();
        if n < 2 {
            return None;
        }

        let nf = n as f64;
        let scale = if pixel_scale > 0.0 { pixel_scale } else { 1.0 };
        let mr = samples.iter().map(|s| s.ra_px).sum::<f64>() / nf;
        let md = samples.iter().map(|s| s.dec_px).sum::<f64>() / nf;
        let rr = (samples
            .iter()
            .map(|s| (s.ra_px - mr) * (s.ra_px - mr))
            .sum::<f64>()
            / nf)
            .sqrt();
        let rd = (samples
            .iter()
            .map(|s| (s.dec_px - md) * (s.dec_px - md))
            .sum::<f64>()
            / nf)
            .sqrt();
        let peak = samples
            .iter()
            .map(|s| (s.ra_px * s.ra_px + s.dec_px * s.dec_px).sqrt())
            .fold(f64::NEG_INFINITY, f64::max);
        let mut same = 0usize;
        for i in 1..n {
            if samples[i].ra_px * samples[i - 1].ra_px > 0.0 {
                same += 1;
            }
        }

        let snr: Vec<f64> = samples
            .iter()
            .filter(|s| s.snr > 0.0)
            .map(|s| s.snr)
            .collect();
        let rho_ra = trial_judge::lag_one_autocorrelation(
            &samples.iter().map(|s| s.ra_px).collect::<Vec<_>>(),
        );
        let rho_dec = trial_judge::lag_one_autocorrelation(
            &samples.iter().map(|s| s.dec_px).collect::<Vec<_>>(),
        );
        let frames = i32::try_from(n).unwrap_or(i32::MAX);
        Some(Self {
            frames,
            rms_ra_arcsec: rr * scale,
            rms_dec_arcsec: rd * scale,
            rms_total_arcsec: (rr * rr + rd * rd).sqrt() * scale,
            peak_arcsec: peak * scale,
            oscillation_index: 1.0 - same as f64 / (n - 1) as f64,
            snr_avg: if snr.is_empty() {
                None
            } else {
                Some(snr.iter().sum::<f64>() / snr.len() as f64)
            },
            rho_ra,
            rho_dec,
            effective_frames: trial_judge::effective_frames(frames, rho_ra)
                .min(trial_judge::effective_frames(frames, rho_dec)),
            cloud_noise_arcsec: cloud_noise_px(samples) * scale,
        })
    }
}

// σ is per axis, so the total (RA and Dec) variance is twice the mean excess; frames without σ
// add none
#[allow(clippy::cast_precision_loss, reason = "C# int to double")]
fn cloud_noise_px(samples: &[TrialSample]) -> f64 {
    let mut variances: Vec<f64> = samples
        .iter()
        .filter_map(|s| s.sigma_px)
        .filter(|s| *s > 0.0 && s.is_finite())
        .map(|s| s * s)
        .collect();
    if variances.is_empty() {
        return 0.0;
    }

    variances.sort_by(f64::total_cmp);
    let usual = USUAL_SIGMA_SPREAD * USUAL_SIGMA_SPREAD * variances[variances.len() / 2];
    (2.0 * variances.iter().map(|v| (v - usual).max(0.0)).sum::<f64>() / samples.len() as f64)
        .sqrt()
}

/// Noise-aware comparison of the trials (PINS docs/COACH.md §2.4).
#[derive(Debug, Clone, PartialEq)]
pub struct TrialVerdict {
    /// Trial A (current settings), or A2 when A did not complete; `None` without either.
    pub baseline: Option<CoachTrial>,
    /// The significantly better alternative (B or C) when there is one, else the baseline;
    /// `None` without a baseline.
    pub winner: Option<CoachTrial>,
    /// Lowest RMS of all completed trials.
    pub best: Option<CoachTrial>,
    /// True when `winner` is an alternative that beat the baseline by more than 2 standard
    /// errors, also with the trials' cloud noise taken out.
    pub significant: bool,
    /// Improvement of the best alternative over the baseline (may be insignificant or negative).
    pub improvement_percent: Option<f64>,
    /// |A2 − A| / A in percent when both completed.
    pub conditions_change_percent: Option<f64>,
    /// The baseline changed by more than 25 % and by more than 2 standard errors.
    pub conditions_changed: bool,
}

/// Judges trials against the noise of their RMS values (C# `TrialJudge`). Guide errors are
/// autocorrelated, so the standard error uses an effective sample size instead of the frame
/// count.
pub mod trial_judge {
    use super::{
        BTreeMap, CoachTrial, TrialVerdict, coach_trial_ids, coach_trial_kinds, coach_trial_states,
    };

    /// Upper clamp of the lag-1 autocorrelation.
    pub const MAX_RHO: f64 = 0.95;
    /// Relative change of the baseline (A vs A2) that counts as changed conditions.
    pub const CONDITIONS_CHANGE_THRESHOLD: f64 = 0.25;
    /// Differences must exceed this many combined standard errors.
    pub const SIGNIFICANCE_SIGMAS: f64 = 2.0;

    /// Lag-1 autocorrelation about the mean (0 for fewer than 3 values or no variance).
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "C# LINQ Average")]
    pub fn lag_one_autocorrelation(values: &[f64]) -> f64 {
        let n = values.len();
        if n < 3 {
            return 0.0;
        }

        let m = values.iter().sum::<f64>() / n as f64;
        let mut num = 0.0;
        let mut den = 0.0;
        for i in 0..n {
            let d = values[i] - m;
            den += d * d;
            if i > 0 {
                num += d * (values[i - 1] - m);
            }
        }

        if den > 0.0 { num / den } else { 0.0 }
    }

    /// Effective sample size for a variance (RMS) estimate of an AR(1) series:
    /// N·(1−ρ²)/(1+ρ²), ρ clamped to [0, 0.95].
    #[must_use]
    pub fn effective_frames(frames: i32, rho: f64) -> f64 {
        let r = if rho.is_finite() {
            rho.clamp(0.0, MAX_RHO)
        } else {
            0.0
        };
        f64::from(frames) * (1.0 - r * r) / (1.0 + r * r)
    }

    /// Standard error of a trial's RMS: RMS/√(2·`N_eff`); `effective_frames` `None` = the frame
    /// count (independent frames).
    #[must_use]
    pub fn standard_error(t: &CoachTrial, effective_frames: Option<f64>) -> f64 {
        t.rms_total_arcsec.unwrap_or(0.0)
            / (2.0 * 1.0f64.max(effective_frames.unwrap_or(f64::from(t.frames)))).sqrt()
    }

    /// Combined standard error of the difference of two trials' RMS values.
    #[must_use]
    pub fn combined_standard_error(
        a: &CoachTrial,
        b: &CoachTrial,
        effective_frames: Option<&BTreeMap<String, f64>>,
    ) -> f64 {
        (sq(standard_error(a, neff(a, effective_frames)))
            + sq(standard_error(b, neff(b, effective_frames))))
        .sqrt()
    }

    /// Judges the trials of a session. `effective_frames`: effective sample size per trial id
    /// (trials without one use their frame count). `cloud_noise`: centroid noise of frames
    /// noisier than usual per trial id: an alternative must also be better without it.
    #[must_use]
    pub fn judge(
        trials: &[CoachTrial],
        effective_frames: Option<&BTreeMap<String, f64>>,
        cloud_noise: Option<&BTreeMap<String, f64>>,
    ) -> TrialVerdict {
        let done: Vec<&CoachTrial> = trials
            .iter()
            .filter(|t| {
                t.state == coach_trial_states::DONE && t.rms_total_arcsec.is_some_and(|r| r > 0.0)
            })
            .collect();
        let a = done.iter().copied().find(|t| t.id == coach_trial_ids::A);
        let a2 = done.iter().copied().find(|t| t.id == coach_trial_ids::A2);
        let baseline = a.or(a2);
        let best = lowest_rms(done.iter().copied());

        let mut change_percent = None;
        let mut changed = false;
        if let (Some(a), Some(a2)) = (a, a2) {
            let a_rms = rms(a);
            let diff = (rms(a2) - a_rms).abs();
            change_percent = Some(diff / a_rms * 100.0);
            changed = diff > CONDITIONS_CHANGE_THRESHOLD * a_rms
                && diff > SIGNIFICANCE_SIGMAS * combined_standard_error(a, a2, effective_frames);
        }

        let Some(baseline) = baseline else {
            return TrialVerdict {
                baseline: None,
                winner: None,
                best: best.cloned(),
                significant: false,
                improvement_percent: None,
                conditions_change_percent: change_percent,
                conditions_changed: changed,
            };
        };

        let alternative = lowest_rms(done.iter().copied().filter(|t| {
            t.kind != coach_trial_kinds::CURRENT && t.kind != coach_trial_kinds::CURRENT_REPEAT
        }));
        let Some(alternative) = alternative else {
            return TrialVerdict {
                baseline: Some(baseline.clone()),
                winner: Some(baseline.clone()),
                best: best.cloned(),
                significant: false,
                improvement_percent: None,
                conditions_change_percent: change_percent,
                conditions_changed: changed,
            };
        };

        let improvement = rms(baseline) - rms(alternative);
        let without_clouds =
            without_clouds(baseline, cloud_noise) - without_clouds(alternative, cloud_noise);
        let significant = improvement.min(without_clouds)
            > SIGNIFICANCE_SIGMAS
                * combined_standard_error(baseline, alternative, effective_frames);
        TrialVerdict {
            baseline: Some(baseline.clone()),
            winner: Some(if significant { alternative } else { baseline }.clone()),
            best: best.cloned(),
            significant,
            improvement_percent: Some(improvement / rms(baseline) * 100.0),
            conditions_change_percent: change_percent,
            conditions_changed: changed,
        }
    }

    /// First trial with the lowest total RMS (C# `OrderBy(rms).FirstOrDefault()`).
    fn lowest_rms<'a>(trials: impl Iterator<Item = &'a CoachTrial>) -> Option<&'a CoachTrial> {
        let mut best: Option<&CoachTrial> = None;
        for t in trials {
            if best.is_none_or(|b| rms(t) < rms(b)) {
                best = Some(t);
            }
        }
        best
    }

    fn rms(t: &CoachTrial) -> f64 {
        t.rms_total_arcsec.unwrap_or(f64::NAN)
    }

    fn neff(t: &CoachTrial, effective_frames: Option<&BTreeMap<String, f64>>) -> Option<f64> {
        effective_frames.and_then(|m| m.get(&t.id).copied())
    }

    fn without_clouds(t: &CoachTrial, cloud_noise: Option<&BTreeMap<String, f64>>) -> f64 {
        match cloud_noise.and_then(|m| m.get(&t.id)) {
            Some(&c) if c > 0.0 => (sq(rms(t)) - sq(c)).max(0.0).sqrt(),
            _ => rms(t),
        }
    }

    fn sq(v: f64) -> f64 {
        v * v
    }
}

// ------------------------------------------------------------------------------ trial observer

/// Outcome of a trial observation (C# `TrialObservation`, internal).
#[derive(Debug, Clone, PartialEq)]
pub struct TrialObservation {
    /// Samples.
    pub samples: Vec<TrialSample>,
    /// Elapsed guided time, s.
    pub elapsed_seconds: f64,
    /// The guiding failure that ended the trial.
    pub failure: Option<GuideErrorCode>,
    /// The star was lost.
    pub star_lost: bool,
    /// Guide pixel scale, arcsec/px.
    pub pixel_scale: f64,
}

#[derive(Debug)]
struct TrialState {
    samples: Vec<TrialSample>,
    lost_since: Option<Time>,
    elapsed: f64,
    pixel_scale: f64,
    finished: bool,
    measuring: bool,
    last_frame: Option<Time>,
}

/// Observes normal guiding for a trial (statistics and safety stay active). Installed before
/// settling so guiding failures then also end only the trial; samples are collected after
/// [`begin_measurement`](Self::begin_measurement) (C# `TrialObserver`, internal).
pub struct TrialObserver {
    seconds: f64,
    lost_timeout_sec: f64,
    on_progress: Option<ProgressFn<TrialObserver>>,
    state: Mutex<TrialState>,
    completion: HookCompletion<TrialObservation>,
}

impl std::fmt::Debug for TrialObserver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrialObserver")
            .field("seconds", &self.seconds)
            .finish_non_exhaustive()
    }
}

impl TrialObserver {
    /// An observer of `seconds` guided time.
    #[must_use]
    pub fn new(
        seconds: f64,
        lost_timeout_sec: f64,
        on_progress: Option<ProgressFn<TrialObserver>>,
    ) -> Self {
        Self {
            seconds,
            lost_timeout_sec,
            on_progress,
            state: Mutex::new(TrialState {
                samples: Vec::new(),
                lost_since: None,
                elapsed: 0.0,
                pixel_scale: 1.0,
                finished: false,
                measuring: false,
                last_frame: None,
            }),
            completion: HookCompletion::default(),
        }
    }

    /// The result (C# `Completion`).
    #[must_use]
    pub fn completion(&self) -> &HookCompletion<TrialObservation> {
        &self.completion
    }

    /// Settling is over: collect samples from the next frame on.
    pub fn begin_measurement(&self) {
        lock(&self.state).measuring = true;
    }

    /// Elapsed guided time, s.
    #[must_use]
    pub fn elapsed_seconds(&self) -> f64 {
        lock(&self.state).elapsed
    }

    /// Statistics of the samples so far.
    #[must_use]
    pub fn current_statistics(&self) -> Option<TrialStatistics> {
        let s = lock(&self.state);
        TrialStatistics::compute(&s.samples, s.pixel_scale)
    }

    /// Ends the trial now.
    pub fn stop(&self) {
        let mut s = lock(&self.state);
        self.finish(&mut s, None, false);
    }

    /// See [`CoachFrameHook::on_guiding_failed`].
    pub fn on_guiding_failed(&self, code: GuideErrorCode) -> bool {
        let mut s = lock(&self.state);
        // a runaway or unresponsive mount during a trial fails the trial only
        if matches!(
            code,
            GuideErrorCode::RunawayDetected
                | GuideErrorCode::MountNotResponding
                | GuideErrorCode::StarReacquireTimeout
        ) {
            self.finish(
                &mut s,
                Some(code),
                code == GuideErrorCode::StarReacquireTimeout,
            );
            return true;
        }

        false
    }

    /// See [`CoachFrameHook::on_frame`].
    pub fn on_frame(&self, f: &CoachFrame) -> Vec<PulseCommand> {
        {
            let mut s = lock(&self.state);
            if s.finished || !s.measuring {
                return Vec::new();
            }

            // time of frames with a busy mount (the guider pauses corrections) does not count
            // toward the trial
            if let Some(lf) = s.last_frame
                && !f.mount_busy
            {
                s.elapsed += seconds_between(f.time, lf);
            }

            s.last_frame = Some(f.time);
            s.pixel_scale = f.pixel_scale;
            if f.mount_busy {
                s.lost_since = None;
            } else if f.star_found && f.mount_offset.is_valid {
                s.lost_since = None;
                if !f.is_settling && !f.is_recenter_move {
                    let elapsed = s.elapsed;
                    s.samples.push(TrialSample::new(
                        elapsed,
                        f.mount_offset.x,
                        f.mount_offset.y,
                        f.snr,
                        f.measurement_sigma_px,
                    ));
                }
            } else {
                let lost = *s.lost_since.get_or_insert(f.time);
                if seconds_between(f.time, lost) > self.lost_timeout_sec {
                    self.finish(&mut s, None, true);
                }
            }

            if s.elapsed >= self.seconds {
                self.finish(&mut s, None, false);
            }
        }

        if let Some(p) = &self.on_progress {
            p(self);
        }
        Vec::new()
    }

    fn finish(&self, s: &mut TrialState, failure: Option<GuideErrorCode>, star_lost: bool) {
        if s.finished {
            return;
        }

        s.finished = true;
        self.completion.try_set(TrialObservation {
            samples: s.samples.clone(),
            elapsed_seconds: s.elapsed,
            failure,
            star_lost,
            pixel_scale: s.pixel_scale,
        });
    }
}

impl CoachFrameHook for TrialObserver {
    fn suspends_guiding(&self) -> bool {
        false
    }

    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand> {
        Self::on_frame(self, f)
    }

    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool {
        Self::on_guiding_failed(self, code)
    }
}

impl CoachFrameHook for Arc<TrialObserver> {
    fn suspends_guiding(&self) -> bool {
        false
    }

    fn on_frame(&mut self, f: &CoachFrame) -> Vec<PulseCommand> {
        TrialObserver::on_frame(self, f)
    }

    fn on_guiding_failed(&mut self, code: GuideErrorCode) -> bool {
        TrialObserver::on_guiding_failed(self, code)
    }
}
