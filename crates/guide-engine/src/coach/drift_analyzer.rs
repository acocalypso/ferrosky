// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/DriftAnalyzer.cs

//! Analysis of the Guiding Coach drift measurement (guiding output off): seeing vs mount error.
//! Own design (PINS docs/COACH.md §2.2), with the polar alignment formula and min-move multipliers
//! taken from PHD2's guiding assistant.

use super::settings_map::round_digits;
use crate::stats::guiding_statistics::POLAR_ALIGNMENT_MAX_DECLINATION_DEG;

/// One drift sample: seconds since the start and mount-axis offsets (px).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DriftSample {
    /// Seconds since the start.
    pub t: f64,
    /// RA offset, px.
    pub ra_px: f64,
    /// Dec offset, px.
    pub dec_px: f64,
    /// SNR.
    pub snr: f64,
}

impl DriftSample {
    /// C# positional constructor.
    #[must_use]
    pub const fn new(t: f64, ra_px: f64, dec_px: f64, snr: f64) -> Self {
        Self {
            t,
            ra_px,
            dec_px,
            snr,
        }
    }
}

/// Result of [`analyze`] in px and arcsec.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DriftAnalysis {
    /// Samples.
    pub samples: i32,
    /// Duration, s.
    pub duration_seconds: f64,
    /// Median frame interval, s.
    pub frame_interval_seconds: f64,
    /// Average SNR.
    pub snr_avg: Option<f64>,
    /// High-frequency (seeing) RMS, RA, px.
    pub seeing_ra_px: f64,
    /// High-frequency (seeing) RMS, Dec, px.
    pub seeing_dec_px: f64,
    /// RA seeing, arcsec.
    pub seeing_ra_arcsec: f64,
    /// Dec seeing, arcsec.
    pub seeing_dec_arcsec: f64,
    /// Total seeing, arcsec.
    pub seeing_total_arcsec: f64,
    /// Peak-to-peak of the smoothed RA motion, arcsec.
    pub ra_peak_to_peak_arcsec: f64,
    /// Maximum RA drift rate of the smoothed motion (or of the fitted sinusoid + drift), arcsec/s.
    pub ra_max_rate_arcsec_per_sec: f64,
    /// Linear RA drift, px/s (mount axes; used to correct pulse measurements).
    pub ra_drift_px_per_sec: f64,
    /// Linear Dec drift, px/s.
    pub dec_drift_px_per_sec: f64,
    /// RA drift, arcsec/min.
    pub ra_drift_arcsec_per_min: f64,
    /// Dec drift, arcsec/min.
    pub dec_drift_arcsec_per_min: f64,
    /// Fitted periodic error period; `None` when the run covers less than 1.2 periods or no
    /// sinusoid fits.
    pub period_seconds: Option<f64>,
    /// Half peak-to-peak PE amplitude on the sky (fitted sinusoid, else half peak-to-peak of the
    /// detrended smoothed RA), arcsec.
    pub periodic_amplitude_arcsec: f64,
    /// Phase of the fit, rad.
    pub periodic_phase_rad: Option<f64>,
    /// Offset of the fitted model relative to the first sample (arcsec). With a period, the RA
    /// samples (relative to the first one) follow Ra(T) = offset + drift·T +
    /// amplitude·sin(2πT/period + phase), drift = `ra_drift_arcsec_per_min`/60.
    pub periodic_offset_arcsec: Option<f64>,
    /// `None` above `POLAR_ALIGNMENT_MAX_DECLINATION_DEG`.
    pub polar_alignment_error_arcmin: Option<f64>,
    /// The declination was assumed (0).
    pub declination_assumed: bool,
    /// Longest exposure during which the RA drift stays below the RA seeing RMS; `None` without
    /// RA drift.
    pub drift_limiting_exposure_seconds: Option<f64>,
    /// Share of frame-to-frame jumps above 4 σ of the high-frequency jitter, 0..100.
    pub gust_percent: f64,
    /// Min-move suggestion from the seeing, RA, px.
    pub min_move_ra_px: f64,
    /// Min-move suggestion from the seeing, Dec, px.
    pub min_move_dec_px: f64,
}

/// Polar alignment error factor (Barrett): arcmin per (arcsec/min of Dec drift) at the equator.
pub const POLAR_ALIGNMENT_FACTOR: f64 = 3.8197;

/// Shortest period scanned, s.
pub const MIN_PERIOD_SECONDS: f64 = 60.0;

/// Longest period scanned, s.
pub const MAX_PERIOD_SECONDS: f64 = 1200.0;

/// A period is only reported when the run covers at least this many periods.
pub const MIN_PERIODS_COVERED: f64 = 1.2;

/// Samples needed for an analysis.
pub const MIN_SAMPLES: usize = 12;

/// Default smart min-move, px (C# default argument of `Analyze`).
pub const DEFAULT_SMART_MIN_MOVE_PX: f64 = 0.2;

/// Analyses the samples (time-ordered). `None` with fewer than [`MIN_SAMPLES`] samples.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "1:1 port of the C# method"
)]
pub fn analyze(
    samples: &[DriftSample],
    exposure_seconds: f64,
    pixel_scale: f64,
    declination_deg: Option<f64>,
    smart_min_move_px: f64,
) -> Option<DriftAnalysis> {
    if samples.len() < MIN_SAMPLES {
        return None;
    }

    let scale = if pixel_scale > 0.0 { pixel_scale } else { 1.0 };
    let n = samples.len();
    let t: Vec<f64> = samples.iter().map(|s| s.t).collect();
    let ra: Vec<f64> = samples.iter().map(|s| s.ra_px).collect();
    let dec: Vec<f64> = samples.iter().map(|s| s.dec_px).collect();
    let duration = t[n - 1] - t[0];
    let mut interval = median(&mut (1..n).map(|i| t[i] - t[i - 1]).collect::<Vec<_>>());
    if !(interval > 0.0) {
        interval = exposure_seconds.max(0.1);
    }

    // high-frequency (seeing) motion: residual about a centred moving average spanning
    // max(6 s, 3 exposures); unlike a single-pole high-pass this has no phase lag, removes drift
    // exactly and leaks little PE
    let window = 6.0f64.max(3.0 * exposure_seconds);
    let mut half = 2.max((window / (2.0 * interval)).ceil() as i32) as usize;
    half = half.min((n - 1) / 4);
    half = half.max(1);
    let smooth_ra = moving_average(&ra, half);
    let smooth_dec = moving_average(&dec, half);
    let seeing_ra = high_frequency_rms(&ra, &smooth_ra, half);
    let seeing_dec = high_frequency_rms(&dec, &smooth_dec, half);

    let (line_slope, ra_intercept) = linear_fit(&t, &ra);
    let mut ra_slope = line_slope;
    let (dec_slope, _) = linear_fit(&t, &dec);

    // RA peak-to-peak of the smoothed motion (PHD2 uses a low-pass for the same purpose)
    let valid_smooth_ra: Vec<f64> = (half..n - half).map(|i| smooth_ra[i]).collect();
    let ra_p2p = if valid_smooth_ra.is_empty() {
        0.0
    } else {
        (max_of(&valid_smooth_ra) - min_of(&valid_smooth_ra)) * scale
    };

    // periodic error: least-squares sinusoid + line, scanned over periods the run covers ≥ 1.2 times
    let pe = fit_periodic_error(&t, &ra, duration, seeing_ra);
    let pe_amplitude_px;
    let max_rate_px_per_sec;
    if let Some(fit) = &pe {
        pe_amplitude_px = fit.amplitude;
        max_rate_px_per_sec = max_sinusoid_rate(fit);

        // the drift of the PE model, so the published parameters reproduce the samples exactly
        ra_slope = fit.slope;
    } else {
        let detrended: Vec<f64> = valid_smooth_ra
            .iter()
            .enumerate()
            .map(|(k, v)| v - (ra_slope * t[k + half] + ra_intercept))
            .collect();
        pe_amplitude_px = if detrended.is_empty() {
            0.0
        } else {
            (max_of(&detrended) - min_of(&detrended)) / 2.0
        };
        max_rate_px_per_sec = smoothed_max_rate(&t, &smooth_ra, half, window);
    }

    let seeing_ra_arcsec = seeing_ra * scale;
    let max_rate_arcsec = max_rate_px_per_sec * scale;
    let dec_drift_arcsec_per_min = dec_slope * 60.0 * scale;
    let dec_assumed = declination_deg.is_none();
    // the same limit as the guiding statistics
    let pae = if declination_deg.unwrap_or(0.0).abs() > POLAR_ALIGNMENT_MAX_DECLINATION_DEG {
        None
    } else {
        Some(
            POLAR_ALIGNMENT_FACTOR * dec_drift_arcsec_per_min.abs()
                / (declination_deg.unwrap_or(0.0) * std::f64::consts::PI / 180.0).cos(),
        )
    };

    let seeing_total_px = (seeing_ra * seeing_ra + seeing_dec * seeing_dec).sqrt();
    let gust = gust_fraction(&ra, &dec, &smooth_ra, &smooth_dec, seeing_total_px);

    // min-move from the seeing (PHD2 guiding assistant multipliers: 20 % / 10 % activity targets;
    // RA 65 % of it)
    let multiplier = if scale < 1.5 { 1.28 } else { 1.65 };
    let mut dec_min_move = 0.1f64.max(ceil_to(seeing_dec * multiplier, 0.05));
    let mut ra_min_move = 0.1f64.max(ceil_to(seeing_ra * multiplier * 0.65, 0.05));
    if dec_min_move * scale > 1.25 {
        // PHD2's sanity check: a min-move above 1.25″ is not credible, fall back to the smart default
        dec_min_move = smart_min_move_px;
        ra_min_move = 0.1f64.max(smart_min_move_px * 0.65);
    }

    let snrs: Vec<f64> = samples
        .iter()
        .filter(|s| s.snr > 0.0)
        .map(|s| s.snr)
        .collect();
    Some(DriftAnalysis {
        samples: i32::try_from(n).unwrap_or(i32::MAX),
        duration_seconds: duration,
        frame_interval_seconds: interval,
        snr_avg: if snrs.is_empty() {
            None
        } else {
            Some(snrs.iter().sum::<f64>() / snrs.len() as f64)
        },
        seeing_ra_px: seeing_ra,
        seeing_dec_px: seeing_dec,
        seeing_ra_arcsec,
        seeing_dec_arcsec: seeing_dec * scale,
        seeing_total_arcsec: seeing_total_px * scale,
        ra_peak_to_peak_arcsec: ra_p2p,
        ra_max_rate_arcsec_per_sec: max_rate_arcsec,
        ra_drift_px_per_sec: ra_slope,
        dec_drift_px_per_sec: dec_slope,
        ra_drift_arcsec_per_min: ra_slope * 60.0 * scale,
        dec_drift_arcsec_per_min,
        period_seconds: pe.as_ref().map(|f| f.period),
        periodic_amplitude_arcsec: pe_amplitude_px * scale,
        periodic_phase_rad: pe.as_ref().map(|f| f.phase),
        periodic_offset_arcsec: pe.as_ref().map(|f| (f.intercept - ra[0]) * scale),
        polar_alignment_error_arcmin: pae,
        declination_assumed: dec_assumed,
        drift_limiting_exposure_seconds: if max_rate_arcsec > 1e-6 {
            Some(seeing_ra_arcsec / max_rate_arcsec)
        } else {
            None
        },
        gust_percent: gust * 100.0,
        min_move_ra_px: round_digits(ra_min_move, 3),
        min_move_dec_px: round_digits(dec_min_move, 3),
    })
}

/// Fitted RA periodic error (px): x = intercept + slope·t + amplitude·sin(2πt/period + phase),
/// t as given (seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeriodicFit {
    /// Period, s.
    pub period: f64,
    /// Amplitude, px.
    pub amplitude: f64,
    /// Phase, rad.
    pub phase: f64,
    /// Line slope, px/s.
    pub slope: f64,
    /// Line intercept, px.
    pub intercept: f64,
    /// Share of the detrended variance the sinusoid explains.
    pub variance_explained: f64,
}

/// Least-squares scan for a sinusoid (plus line) with periods between 60 s and
/// min(1200 s, duration / 1.2). `None` when the run is too short, the sinusoid explains little of
/// the detrended variance, or the best period lies at the upper end of the scan.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "1:1 port of the C# method")]
pub fn fit_periodic_error(
    t: &[f64],
    x: &[f64],
    duration: f64,
    noise_px: f64,
) -> Option<PeriodicFit> {
    const GRID: i32 = 160;
    const G: f64 = 0.618_033_988_749_894_9;

    let max_period = MAX_PERIOD_SECONDS.min(duration / MIN_PERIODS_COVERED);
    if max_period < MIN_PERIOD_SECONDS || t.len() < MIN_SAMPLES {
        return None;
    }

    let sse_line = line_sse(t, x);

    let log_min = MIN_PERIOD_SECONDS.ln();
    let log_max = max_period.ln();
    let mut best_p = 0.0;
    let mut best_sse = f64::MAX;
    for i in 0..GRID {
        let p = (log_min + (log_max - log_min) * f64::from(i) / f64::from(GRID - 1)).exp();
        let (sse, _) = sinusoid_sse(t, x, p);
        if sse < best_sse {
            best_sse = sse;
            best_p = p;
        }
    }

    // refine around the best grid point (golden section)
    let step = ((log_max - log_min) / f64::from(GRID - 1)).exp();
    let mut lo = MIN_PERIOD_SECONDS.max(best_p / step);
    let mut hi = max_period.min(best_p * step);
    let mut a = hi - G * (hi - lo);
    let mut b = lo + G * (hi - lo);
    let mut fa = sinusoid_sse(t, x, a).0;
    let mut fb = sinusoid_sse(t, x, b).0;
    let mut k = 0;
    while k < 40 && hi - lo > 1e-3 {
        if fa < fb {
            hi = b;
            b = a;
            fb = fa;
            a = hi - G * (hi - lo);
            fa = sinusoid_sse(t, x, a).0;
        } else {
            lo = a;
            a = b;
            fa = fb;
            b = lo + G * (hi - lo);
            fb = sinusoid_sse(t, x, b).0;
        }
        k += 1;
    }

    let mut period = if fa < fb { a } else { b };
    let (mut final_sse, mut c) = sinusoid_sse(t, x, period);
    if final_sse > best_sse {
        period = best_p;
        (final_sse, c) = sinusoid_sse(t, x, period);
    }

    let explained = if sse_line > 0.0 {
        1.0 - final_sse / sse_line
    } else {
        0.0
    };
    let amplitude = (c[2] * c[2] + c[3] * c[3]).sqrt();
    let n = t.len() as f64;
    let residual_rms = (final_sse / (t.len().saturating_sub(4)).max(1) as f64).sqrt();

    // significance: the sinusoid must explain most of the non-linear motion and stand clearly
    // above the noise, and must not sit at the long end of the scan
    let sigma = residual_rms.max(noise_px);
    if explained < 0.5 || amplitude < 4.0 * sigma * (2.0 / n).sqrt() || period > 0.95 * max_period {
        return None;
    }

    // model: c2·sin(ωt) + c3·cos(ωt) = A·sin(ωt + φ)
    let phase = c[3].atan2(c[2]);
    Some(PeriodicFit {
        period,
        amplitude,
        phase,
        slope: c[1],
        intercept: c[0],
        variance_explained: explained,
    })
}

/// High-frequency RMS: residual about a centred (2h+1)-point moving average, corrected for the
/// average's own noise share.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "C# int to double")]
pub(crate) fn high_frequency_rms(x: &[f64], smooth: &[f64], half: usize) -> f64 {
    let mut count = 0usize;
    let mut sum = 0.0;
    let mut i = half;
    while i + half < x.len() {
        let r = x[i] - smooth[i];
        sum += r * r;
        count += 1;
        i += 1;
    }

    if count == 0 {
        return 0.0;
    }

    let window = (2 * half + 1) as f64;
    (sum / count as f64 * window / (window - 1.0)).sqrt()
}

/// Centred moving average with a window shrinking at the ends.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "C# int to double")]
pub(crate) fn moving_average(x: &[f64], half: usize) -> Vec<f64> {
    let mut result = vec![0.0; x.len()];
    for (i, out) in result.iter_mut().enumerate() {
        let a = i.saturating_sub(half);
        let b = (x.len() - 1).min(i + half);
        let mut s = 0.0;
        for v in &x[a..=b] {
            s += v;
        }

        *out = s / (b - a + 1) as f64;
    }

    result
}

/// Least-squares line y = slope·t + intercept (slope 0 without spread in t).
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "C# LINQ Average")]
pub(crate) fn linear_fit(t: &[f64], y: &[f64]) -> (f64, f64) {
    let n = t.len();
    let mt = t.iter().sum::<f64>() / n as f64;
    let my = y.iter().sum::<f64>() / y.len() as f64;
    let mut sxy = 0.0;
    let mut sxx = 0.0;
    for i in 0..n {
        sxy += (t[i] - mt) * (y[i] - my);
        sxx += (t[i] - mt) * (t[i] - mt);
    }

    let slope = if sxx > 0.0 { sxy / sxx } else { 0.0 };
    (slope, my - slope * mt)
}

fn line_sse(t: &[f64], x: &[f64]) -> f64 {
    let (s, i0) = linear_fit(t, x);
    t.iter()
        .enumerate()
        .map(|(k, v)| x[k] - (s * v + i0))
        .map(|r| r * r)
        .sum()
}

/// Least squares x ≈ c0 + c1·t + c2·sin(ωt) + c3·cos(ωt); returns the SSE and the coefficients.
fn sinusoid_sse(t: &[f64], x: &[f64], period: f64) -> (f64, [f64; 4]) {
    let w = 2.0 * std::f64::consts::PI / period;
    let mut ata = [[0.0f64; 4]; 4];
    let mut atb = [0.0f64; 4];
    let mut row = [0.0f64; 4];
    for i in 0..t.len() {
        row[0] = 1.0;
        row[1] = t[i];
        row[2] = (w * t[i]).sin();
        row[3] = (w * t[i]).cos();
        for a in 0..4 {
            atb[a] += row[a] * x[i];
            for b in 0..4 {
                ata[a][b] += row[a] * row[b];
            }
        }
    }

    let c = solve(&ata, &atb).unwrap_or([0.0; 4]);
    let mut sse = 0.0;
    for i in 0..t.len() {
        let r = x[i] - (c[0] + c[1] * t[i] + c[2] * (w * t[i]).sin() + c[3] * (w * t[i]).cos());
        sse += r * r;
    }

    (sse, c)
}

fn solve(a: &[[f64; 4]; 4], b: &[f64; 4]) -> Option<[f64; 4]> {
    const N: usize = 4;
    let mut m = *a;
    let mut v = *b;
    for col in 0..N {
        let mut pivot = col;
        for r in col + 1..N {
            if m[r][col].abs() > m[pivot][col].abs() {
                pivot = r;
            }
        }

        if m[pivot][col].abs() < 1e-12 {
            return None;
        }

        if pivot != col {
            m.swap(col, pivot);
            v.swap(col, pivot);
        }

        for r in col + 1..N {
            let f = m[r][col] / m[col][col];
            for k in col..N {
                m[r][k] -= f * m[col][k];
            }

            v[r] -= f * v[col];
        }
    }

    let mut xres = [0.0f64; N];
    for r in (0..N).rev() {
        let mut s = v[r];
        for k in r + 1..N {
            s -= m[r][k] * xres[k];
        }

        xres[r] = s / m[r][r];
    }

    Some(xres)
}

fn max_sinusoid_rate(fit: &PeriodicFit) -> f64 {
    let w = 2.0 * std::f64::consts::PI / fit.period;
    fit.slope.abs() + fit.amplitude * w
}

/// Max rate of the smoothed series over a baseline long enough to average the seeing out.
fn smoothed_max_rate(t: &[f64], smooth: &[f64], half: usize, window: f64) -> f64 {
    let baseline = 20.0f64.max(2.0 * window);
    let mut max = 0.0f64;
    let n = t.len();
    let mut i = half;
    while i + half < n {
        let mut j = i;
        while j + half + 1 < n && t[j] - t[i] < baseline {
            j += 1;
        }

        let dt = t[j] - t[i];
        if dt < baseline * 0.8 {
            break;
        }

        max = max.max((smooth[j] - smooth[i]).abs() / dt);
        i += 1;
    }

    max
}

#[allow(
    clippy::cast_precision_loss,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "C# (double) of counts; NaN-safe C# comparison"
)]
fn gust_fraction(
    ra: &[f64],
    dec: &[f64],
    smooth_ra: &[f64],
    smooth_dec: &[f64],
    seeing_total_px: f64,
) -> f64 {
    if !(seeing_total_px > 0.0) || ra.len() < 3 {
        return 0.0;
    }

    let mut jumps = 0usize;
    let mut count = 0usize;
    for i in 1..ra.len() {
        // frame-to-frame change with the slow motion (drift, PE) removed
        let dr = (ra[i] - smooth_ra[i]) - (ra[i - 1] - smooth_ra[i - 1]);
        let dd = (dec[i] - smooth_dec[i]) - (dec[i - 1] - smooth_dec[i - 1]);
        if (dr * dr + dd * dd).sqrt() > 4.0 * seeing_total_px {
            jumps += 1;
        }

        count += 1;
    }

    if count > 0 {
        jumps as f64 / count as f64
    } else {
        0.0
    }
}

fn ceil_to(v: f64, unit: f64) -> f64 {
    (v / unit - 1e-9).ceil() * unit
}

#[allow(clippy::manual_midpoint, reason = "C# expression order")]
fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }

    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn max_of(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}

fn min_of(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::INFINITY, f64::min)
}
