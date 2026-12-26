// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2008-2010 Craig Stark
// Copyright (c) 2013 Bret McKee
// Copyright (c) 2015 Andy Galasso and Bruce Waddington
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Stats/GuidingStatistics.cs (PHD2 src/graph.cpp, src/guiding_assistant.cpp a6c02722)

//! Port of `Stats/GuidingStatistics.cs` (PHD2 graph statistics plus drift/PAE, duty and SNR).
//! T48 ported the snapshot records (part of the guider API); T53 added `GuideStepSample` and
//! `GuidingStatistics`.

use std::collections::VecDeque;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::axis_stats::{AxisStats, WindowedAxisStats};
use super::descriptive_stats::{DescriptiveStats, math_max, math_min};
use crate::algorithms::axis_corrector::GuideCorrection;
use crate::core::clock::Time;

/// Statistics over a set of guide steps (a window or the whole session).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GuidingStatsBlock {
    /// Frames considered (including excluded dither/settle frames).
    pub frames: i32,
    /// Frames used for RMS/peak/drift/duty/SNR (excluded frames removed).
    pub included_frames: i32,
    /// RA RMS: population σ about the mean (px).
    pub rms_ra_px: f64,
    /// Dec RMS (px).
    pub rms_dec_px: f64,
    /// hypot(RA RMS, Dec RMS) (px).
    pub rms_total_px: f64,
    /// RA RMS (″).
    pub rms_ra_arcsec: f64,
    /// Dec RMS (″).
    pub rms_dec_arcsec: f64,
    /// Total RMS (″).
    pub rms_total_arcsec: f64,
    /// Maximum |RA offset| (px).
    pub peak_ra_px: f64,
    /// Maximum |Dec offset| (px).
    pub peak_dec_px: f64,
    /// Maximum |RA offset| (″).
    pub peak_ra_arcsec: f64,
    /// Maximum |Dec offset| (″).
    pub peak_dec_arcsec: f64,
    /// Uncorrected RA drift (px/min, linear fit); `None` with fewer than 2 points or no time span.
    pub ra_drift_px_per_min: Option<f64>,
    /// Uncorrected Dec drift (px/min).
    pub dec_drift_px_per_min: Option<f64>,
    /// Uncorrected RA drift (″/min).
    pub ra_drift_arcsec_per_min: Option<f64>,
    /// Uncorrected Dec drift (″/min).
    pub dec_drift_arcsec_per_min: Option<f64>,
    /// Polar alignment error estimate (arcmin): 3.8197·|Dec drift px/min|·scale/cos(dec).
    pub polar_alignment_error_arcmin: Option<f64>,
    /// True when the declination was unknown and 0° was assumed (the PAE is then a lower bound).
    pub polar_alignment_dec_assumed: bool,
    /// RA oscillation index: 1 − sameSideCount/(n−1).
    pub oscillation_index: f64,
    /// PHD2 alert: index > 0.6 or < 0.15 (only with ≥ 2 frames).
    pub oscillation_alert: bool,
    /// Percent of included frames with a non-zero RA pulse.
    pub ra_duty_percent: f64,
    /// Percent of included frames with a non-zero Dec pulse.
    pub dec_duty_percent: f64,
    /// Lowest SNR.
    pub snr_min: Option<f64>,
    /// Mean SNR.
    pub snr_avg: Option<f64>,
    /// Last SNR.
    pub snr_last: Option<f64>,
    /// Mean number of stars used.
    pub star_count_avg: Option<f64>,
    /// Frames whose RA pulse was clamped by the max duration.
    pub ra_limited_count: i32,
    /// Frames whose Dec pulse was clamped by the max duration.
    pub dec_limited_count: i32,
}

/// Immutable statistics snapshot for API/UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuidingStatsSnapshot {
    /// The rolling window.
    pub window: GuidingStatsBlock,
    /// Cumulative since `GuidingStatistics::start`.
    pub session: GuidingStatsBlock,
    /// Configured window length (frames).
    pub window_size: i32,
    /// Image scale used for arcsec values (″/px).
    pub pixel_scale: f64,
    /// Declination, degrees.
    pub declination_deg: Option<f64>,
    /// Start of the session.
    pub start_time: Option<Time>,
    /// Snapshot time.
    pub timestamp: Time,
    /// Time since start.
    pub elapsed: Duration,
    /// Guide steps since start (all).
    pub frame_count: i32,
    /// Frames with no star since start.
    pub star_lost_count: i32,
}

/// One guide step as seen by [`GuidingStatistics`]; [`GuideStepSample::from_correction`] builds it
/// from a corrector step.
#[derive(Debug, Clone, PartialEq, Default)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct GuideStepSample {
    /// Time the frame was taken (or processed).
    pub timestamp: Time,
    /// RA mount-axis offset (px), PHD2 `RADistanceRaw`.
    pub ra_px: f64,
    /// Dec mount-axis offset (px), PHD2 `DECDistanceRaw`.
    pub dec_px: f64,
    /// Correction applied after this frame (px), signed so that a positive value reduces a
    /// positive offset (`GuideCorrection.RaCorrectionPx`). Used to reconstruct the uncorrected
    /// drift.
    pub ra_correction_px: f64,
    /// Dec counterpart of `ra_correction_px`.
    pub dec_correction_px: f64,
    /// RA pulse, ms.
    pub ra_duration_ms: i32,
    /// Dec pulse, ms.
    pub dec_duration_ms: i32,
    /// RA pulse clamped by the max duration.
    pub ra_limited: bool,
    /// Dec pulse clamped by the max duration.
    pub dec_limited: bool,
    /// Primary star SNR, if known.
    pub snr: Option<f64>,
    /// Number of stars used (multi-star), if known.
    pub star_count: Option<i32>,
    /// True for frames during dithering or settling. They are excluded from RMS, peak, drift,
    /// duty and SNR statistics (PHD2 `m_noDither*`) but count as frames and for the oscillation
    /// index.
    pub excluded: bool,
}

impl GuideStepSample {
    /// The sample of a corrector step (C# `GuideStepSample.FromCorrection`).
    #[must_use]
    pub fn from_correction(
        c: &GuideCorrection,
        timestamp: Time,
        snr: Option<f64>,
        star_count: Option<i32>,
        excluded: bool,
    ) -> Self {
        Self {
            timestamp,
            ra_px: c.ra_distance_raw,
            dec_px: c.dec_distance_raw,
            ra_correction_px: c.ra_correction_px,
            dec_correction_px: c.dec_correction_px,
            ra_duration_ms: c.ra_duration,
            dec_duration_ms: c.dec_duration,
            ra_limited: c.ra_limited,
            dec_limited: c.dec_limited,
            snr,
            star_count,
            excluded,
        }
    }
}

/// PHD2 default graph length.
pub const DEFAULT_WINDOW_SIZE: i32 = 100;

/// Oscillation index above this raises an alert (PHD2).
pub const OSCILLATION_ALERT_HIGH: f64 = 0.6;

/// Oscillation index below this raises an alert (PHD2).
pub const OSCILLATION_ALERT_LOW: f64 = 0.15;

/// Barrett's constant relating Dec drift (px/min·″/px) to polar misalignment (arcmin).
pub const POLAR_ALIGNMENT_FACTOR: f64 = 3.8197;

/// Above this declination (either hemisphere) no polar alignment error is estimated: the formula
/// divides by cos(dec) and gave thousands of arcminutes near the pole. PHD2's guiding assistant
/// has no such limit.
pub const POLAR_ALIGNMENT_MAX_DECLINATION_DEG: f64 = 85.0;

/// A window length of zero or less was requested (C# `ArgumentOutOfRangeException`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the statistics window must be at least one frame")]
pub struct InvalidWindowSize;

/// Rolling and cumulative guiding statistics (PHD2 graph statistics plus drift/PAE, duty and
/// SNR). Not thread-safe; time comes from the samples.
///
/// RMS and peak follow PHD2 `GraphLogClientWindow::UpdateStats`: population σ over the last
/// `window_size` included frames (PHD2 keeps a separate window of non-dither frames), total =
/// hypot. The oscillation index uses the last `window_size` frames of any kind like PHD2.
/// Drift: while guiding, the raw offsets hide the drift, so the uncorrected position is
/// reconstructed as the running sum of (offset change + previous correction) between consecutive
/// included frames and fitted linearly over time; gaps around excluded frames (dither/settle) are
/// bridged without the lock jump. PHD2's Guiding Assistant measures the same quantity with
/// guiding disabled.
#[derive(Debug, Clone)]
pub struct GuidingStatistics {
    all_window: VecDeque<GuideStepSample>,
    included_window: VecDeque<GuideStepSample>,
    win_ra: WindowedAxisStats,
    win_dec: WindowedAxisStats,
    win_drift_ra: WindowedAxisStats,
    win_drift_dec: WindowedAxisStats,
    session: SessionAccumulator,
    previous: Option<GuideStepSample>,
    recon_ra: f64,
    recon_dec: f64,
    window_size: i32,
    start_time: Option<Time>,
    star_lost_count: i32,
    /// Image scale ″/px used for arcsec values and the PAE.
    pub pixel_scale: f64,
    /// Current declination in degrees; `None` = unknown (PAE assumes 0° and flags it).
    pub declination_deg: Option<f64>,
}

impl Default for GuidingStatistics {
    fn default() -> Self {
        Self::with_window(DEFAULT_WINDOW_SIZE, 1.0)
    }
}

/// `TimeSpan.TotalMinutes` of `later - earlier` (100 ns ticks, truncated).
#[allow(clippy::cast_precision_loss, reason = "as the C# conversion")]
fn total_minutes(later: Time, earlier: Time) -> f64 {
    let ticks =
        i64::try_from((later.as_nanosecond() - earlier.as_nanosecond()) / 100).unwrap_or(i64::MAX);
    ticks as f64 / 600_000_000.0
}

fn trim(q: &mut VecDeque<GuideStepSample>, window_size: i32) {
    let max = usize::try_from(window_size).unwrap_or(0);
    while q.len() > max {
        q.pop_front();
    }
}

impl GuidingStatistics {
    /// Statistics with a window of `window_size` frames (> 0) and the image scale `pixel_scale`
    /// (″/px).
    ///
    /// # Errors
    /// [`InvalidWindowSize`] when `window_size` is not positive.
    pub fn new(window_size: i32, pixel_scale: f64) -> Result<Self, InvalidWindowSize> {
        if window_size <= 0 {
            return Err(InvalidWindowSize);
        }
        Ok(Self::with_window(window_size, pixel_scale))
    }

    fn with_window(window_size: i32, pixel_scale: f64) -> Self {
        Self {
            all_window: VecDeque::new(),
            included_window: VecDeque::new(),
            win_ra: WindowedAxisStats::new(window_size),
            win_dec: WindowedAxisStats::new(window_size),
            win_drift_ra: WindowedAxisStats::new(window_size),
            win_drift_dec: WindowedAxisStats::new(window_size),
            session: SessionAccumulator::default(),
            previous: None,
            recon_ra: 0.0,
            recon_dec: 0.0,
            window_size,
            start_time: None,
            star_lost_count: 0,
            pixel_scale,
            declination_deg: None,
        }
    }

    /// The window length in frames.
    #[must_use]
    pub fn window_size(&self) -> i32 {
        self.window_size
    }

    /// Start of the session (`None` before the first frame).
    #[must_use]
    pub fn start_time(&self) -> Option<Time> {
        self.start_time
    }

    /// Guide steps since start (all).
    #[must_use]
    pub fn frame_count(&self) -> i32 {
        self.session.frames
    }

    /// Frames with no star since start.
    #[must_use]
    pub fn star_lost_count(&self) -> i32 {
        self.star_lost_count
    }

    /// Changes the window length, trimming older frames.
    ///
    /// # Errors
    /// [`InvalidWindowSize`] when `frames` is not positive.
    pub fn change_window_size(&mut self, frames: i32) -> Result<(), InvalidWindowSize> {
        if frames <= 0 {
            return Err(InvalidWindowSize);
        }
        self.window_size = frames;
        self.win_ra.change_window_size(frames);
        self.win_dec.change_window_size(frames);
        self.win_drift_ra.change_window_size(frames);
        self.win_drift_dec.change_window_size(frames);
        trim(&mut self.all_window, frames);
        trim(&mut self.included_window, frames);
        Ok(())
    }

    /// Starts a new session (`StartGuiding`): clears window and session statistics.
    pub fn start(&mut self, start_time: Time) {
        self.clear();
        self.start_time = Some(start_time);
    }

    /// Clears all statistics.
    pub fn clear(&mut self) {
        self.all_window.clear();
        self.included_window.clear();
        self.win_ra = WindowedAxisStats::new(self.window_size);
        self.win_dec = WindowedAxisStats::new(self.window_size);
        self.win_drift_ra = WindowedAxisStats::new(self.window_size);
        self.win_drift_dec = WindowedAxisStats::new(self.window_size);
        self.session = SessionAccumulator::default();
        self.previous = None;
        self.recon_ra = 0.0;
        self.recon_dec = 0.0;
        self.star_lost_count = 0;
        self.start_time = None;
    }

    /// Counts a frame where the star was lost.
    pub fn add_star_lost(&mut self, timestamp: Time) {
        self.start_time.get_or_insert(timestamp);
        self.star_lost_count += 1;
    }

    /// Adds a guide step.
    pub fn add(&mut self, s: GuideStepSample) {
        let start = *self.start_time.get_or_insert(s.timestamp);
        let t_min = total_minutes(s.timestamp, start);

        self.all_window.push_back(s.clone());
        trim(&mut self.all_window, self.window_size);
        self.session.add_frame(&s, self.previous.as_ref());

        if !s.excluded {
            if let Some(p) = self.previous.as_ref().filter(|p| !p.excluded) {
                self.recon_ra += (s.ra_px - p.ra_px) + p.ra_correction_px;
                self.recon_dec += (s.dec_px - p.dec_px) + p.dec_correction_px;
            }

            self.included_window.push_back(s.clone());
            trim(&mut self.included_window, self.window_size);
            self.win_ra
                .add_guide_info(t_min, s.ra_px, f64::from(s.ra_duration_ms));
            self.win_dec
                .add_guide_info(t_min, s.dec_px, f64::from(s.dec_duration_ms));
            self.win_drift_ra.add_guide_info(t_min, self.recon_ra, 0.0);
            self.win_drift_dec
                .add_guide_info(t_min, self.recon_dec, 0.0);
            self.session
                .add_included(&s, t_min, self.recon_ra, self.recon_dec);
        }

        self.previous = Some(s);
    }

    /// Returns an immutable snapshot taken at `now`.
    #[must_use]
    pub fn get_snapshot(&self, now: Time) -> GuidingStatsSnapshot {
        let elapsed = match self.start_time {
            Some(st) if now > st => {
                let ns = (now.as_nanosecond() - st.as_nanosecond()).max(0);
                Duration::new(
                    u64::try_from(ns / 1_000_000_000).unwrap_or(u64::MAX),
                    u32::try_from(ns % 1_000_000_000).unwrap_or(0),
                )
            }
            _ => Duration::ZERO,
        };
        GuidingStatsSnapshot {
            window: self.build_window(),
            session: self.session.build(self),
            window_size: self.window_size,
            pixel_scale: self.pixel_scale,
            declination_deg: self.declination_deg,
            start_time: self.start_time,
            timestamp: now,
            elapsed,
            frame_count: self.session.frames,
            star_lost_count: self.star_lost_count,
        }
    }

    fn build_window(&self) -> GuidingStatsBlock {
        // Oscillation index over all frames in the window (PHD2 m_raSameSides).
        let mut same_sides = 0;
        let mut prev_ra: Option<f64> = None;
        let mut ra_limited = 0;
        let mut dec_limited = 0;
        for s in &self.all_window {
            if let Some(pr) = prev_ra
                && s.ra_px * pr > 0.0
            {
                same_sides += 1;
            }
            prev_ra = Some(s.ra_px);
            if s.ra_limited {
                ra_limited += 1;
            }
            if s.dec_limited {
                dec_limited += 1;
            }
        }

        let mut inc = IncludedAccumulator::default();
        for s in &self.included_window {
            inc.add(s);
        }

        let peak_ra = math_max(
            self.win_ra.max_displacement().abs(),
            self.win_ra.min_displacement().abs(),
        );
        let peak_dec = math_max(
            self.win_dec.max_displacement().abs(),
            self.win_dec.min_displacement().abs(),
        );

        self.compose(&Inputs {
            frames: count_i32(self.all_window.len()),
            included: count_i32(self.included_window.len()),
            rms_ra: self.win_ra.population_sigma(),
            rms_dec: self.win_dec.population_sigma(),
            peak_ra,
            peak_dec,
            drift_ra: slope(&self.win_drift_ra),
            drift_dec: slope(&self.win_drift_dec),
            same_sides,
            inc: &inc,
            ra_limited,
            dec_limited,
        })
    }

    #[allow(clippy::cast_precision_loss, reason = "as the C# conversion")]
    fn compose(&self, i: &Inputs<'_>) -> GuidingStatsBlock {
        let scale = self.pixel_scale;
        let rms_tot = (i.rms_ra * i.rms_ra + i.rms_dec * i.rms_dec).sqrt();

        let mut osc = 0.0;
        let mut osc_alert = false;
        if i.frames >= 2 {
            osc = 1.0 - f64::from(i.same_sides) / f64::from(i.frames - 1);
            osc_alert = !(OSCILLATION_ALERT_LOW..=OSCILLATION_ALERT_HIGH).contains(&osc);
        }

        let mut pae = None;
        let dec_assumed = self.declination_deg.is_none();
        if let Some(dd) = i.drift_dec
            && !self
                .declination_deg
                .is_some_and(|d| d.abs() > POLAR_ALIGNMENT_MAX_DECLINATION_DEG)
        {
            // polar alignment error from Barrett:
            // http://celestialwonders.com/articles/polaralignment/PolarAlignmentAccuracy.pdf
            // assume declination 0 when unknown
            let cosdec = self
                .declination_deg
                .map_or(1.0, |dec| (dec * std::f64::consts::PI / 180.0).cos());
            pae = Some(POLAR_ALIGNMENT_FACTOR * dd.abs() * scale / cosdec);
        }

        let inc = i.inc;
        GuidingStatsBlock {
            frames: i.frames,
            included_frames: i.included,
            rms_ra_px: i.rms_ra,
            rms_dec_px: i.rms_dec,
            rms_total_px: rms_tot,
            rms_ra_arcsec: i.rms_ra * scale,
            rms_dec_arcsec: i.rms_dec * scale,
            rms_total_arcsec: rms_tot * scale,
            peak_ra_px: i.peak_ra,
            peak_dec_px: i.peak_dec,
            peak_ra_arcsec: i.peak_ra * scale,
            peak_dec_arcsec: i.peak_dec * scale,
            ra_drift_px_per_min: i.drift_ra,
            dec_drift_px_per_min: i.drift_dec,
            ra_drift_arcsec_per_min: i.drift_ra.map(|d| d * scale),
            dec_drift_arcsec_per_min: i.drift_dec.map(|d| d * scale),
            polar_alignment_error_arcmin: pae,
            polar_alignment_dec_assumed: dec_assumed,
            oscillation_index: osc,
            oscillation_alert: osc_alert,
            ra_duty_percent: if inc.count > 0 {
                100.0 * f64::from(inc.ra_pulses) / f64::from(inc.count)
            } else {
                0.0
            },
            dec_duty_percent: if inc.count > 0 {
                100.0 * f64::from(inc.dec_pulses) / f64::from(inc.count)
            } else {
                0.0
            },
            snr_min: (inc.snr_count > 0).then_some(inc.snr_min),
            snr_avg: (inc.snr_count > 0).then(|| inc.snr_sum / f64::from(inc.snr_count)),
            snr_last: inc.snr_last,
            star_count_avg: (inc.star_count_n > 0)
                .then(|| inc.star_count_sum as f64 / f64::from(inc.star_count_n)),
            ra_limited_count: i.ra_limited,
            dec_limited_count: i.dec_limited,
        }
    }
}

fn count_i32(n: usize) -> i32 {
    i32::try_from(n).unwrap_or(i32::MAX)
}

fn slope(a: &AxisStats) -> Option<f64> {
    if a.count() < 2 {
        return None;
    }
    let slope = a.get_linear_fit_results().slope;
    slope.is_finite().then_some(slope)
}

/// Everything `compose` needs to build a block (C# named arguments).
struct Inputs<'a> {
    frames: i32,
    included: i32,
    rms_ra: f64,
    rms_dec: f64,
    peak_ra: f64,
    peak_dec: f64,
    drift_ra: Option<f64>,
    drift_dec: Option<f64>,
    same_sides: i32,
    inc: &'a IncludedAccumulator,
    ra_limited: i32,
    dec_limited: i32,
}

#[derive(Debug, Clone)]
struct IncludedAccumulator {
    count: i32,
    ra_pulses: i32,
    dec_pulses: i32,
    snr_count: i32,
    snr_sum: f64,
    snr_min: f64,
    snr_last: Option<f64>,
    star_count_sum: i64,
    star_count_n: i32,
}

impl Default for IncludedAccumulator {
    fn default() -> Self {
        Self {
            count: 0,
            ra_pulses: 0,
            dec_pulses: 0,
            snr_count: 0,
            snr_sum: 0.0,
            snr_min: f64::MAX,
            snr_last: None,
            star_count_sum: 0,
            star_count_n: 0,
        }
    }
}

impl IncludedAccumulator {
    fn add(&mut self, s: &GuideStepSample) {
        self.count += 1;
        if s.ra_duration_ms > 0 {
            self.ra_pulses += 1;
        }
        if s.dec_duration_ms > 0 {
            self.dec_pulses += 1;
        }
        if let Some(snr) = s.snr {
            self.snr_count += 1;
            self.snr_sum += snr;
            self.snr_min = math_min(self.snr_min, snr);
            self.snr_last = Some(snr);
        }

        if let Some(sc) = s.star_count {
            self.star_count_sum += i64::from(sc);
            self.star_count_n += 1;
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SessionAccumulator {
    ra: DescriptiveStats,
    dec: DescriptiveStats,
    drift_ra: AxisStats,
    drift_dec: AxisStats,
    inc: IncludedAccumulator,
    peak_ra: f64,
    peak_dec: f64,
    same_sides: i32,
    ra_limited: i32,
    dec_limited: i32,
    frames: i32,
}

impl SessionAccumulator {
    fn add_frame(&mut self, s: &GuideStepSample, previous: Option<&GuideStepSample>) {
        self.frames += 1;
        if previous.is_some_and(|p| s.ra_px * p.ra_px > 0.0) {
            self.same_sides += 1;
        }
        if s.ra_limited {
            self.ra_limited += 1;
        }
        if s.dec_limited {
            self.dec_limited += 1;
        }
    }

    fn add_included(&mut self, s: &GuideStepSample, t_min: f64, recon_ra: f64, recon_dec: f64) {
        self.ra.add_value(s.ra_px);
        self.dec.add_value(s.dec_px);
        self.peak_ra = math_max(self.peak_ra, s.ra_px.abs());
        self.peak_dec = math_max(self.peak_dec, s.dec_px.abs());
        self.drift_ra.add_guide_info(t_min, recon_ra, 0.0);
        self.drift_dec.add_guide_info(t_min, recon_dec, 0.0);
        self.inc.add(s);
    }

    fn build(&self, owner: &GuidingStatistics) -> GuidingStatsBlock {
        owner.compose(&Inputs {
            frames: self.frames,
            included: self.inc.count,
            rms_ra: self.ra.population_sigma(),
            rms_dec: self.dec.population_sigma(),
            peak_ra: self.peak_ra,
            peak_dec: self.peak_dec,
            drift_ra: slope(&self.drift_ra),
            drift_dec: slope(&self.drift_dec),
            same_sides: self.same_sides,
            inc: &self.inc,
            ra_limited: self.ra_limited,
            dec_limited: self.dec_limited,
        })
    }
}
