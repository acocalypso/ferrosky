// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Coach/LiveHintAnalyser.cs

//! Lightweight analyser over the guiding statistics window that raises dismissable live hints
//! (`hint.*` codes of PINS docs/COACH.md §7) while guiding normally.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::findings;
use super::measurements::lock;
use super::models::{
    CoachFinding, CoachSettingChange, coach_codes, coach_severities, coach_step_names,
};
use super::settings_map::{self, coach_setting_names, dec_guide_mode_name, round_digits};
use crate::algorithms::guide_algorithm_base::GuideAlgorithmKind;
use crate::core::clock::Time;
use crate::core::directions::{DecGuideMode, GuideAxis, GuideDirection};
use crate::core::param_value::{ParamMap, ParamValue};
use crate::guiding::settings::GuiderSettings;
use crate::stats::guiding_statistics::{
    GuidingStatsBlock, GuidingStatsSnapshot, OSCILLATION_ALERT_HIGH, OSCILLATION_ALERT_LOW,
};

/// One normal guide step as seen by the [`LiveHintAnalyser`].
#[derive(Debug, Clone, Copy)]
pub struct LiveHintInput<'a> {
    /// Frame time.
    pub time: Time,
    /// Statistics after this step (the window is analysed).
    pub stats: &'a GuidingStatsSnapshot,
    /// The RA pulse was limited.
    pub ra_limited: bool,
    /// The Dec pulse was limited.
    pub dec_limited: bool,
    /// RA pulse, ms.
    pub ra_duration_ms: i32,
    /// Dec pulse, ms.
    pub dec_duration_ms: i32,
    /// Direction of the Dec pulse issued after this frame, `None` without one.
    pub dec_direction: Option<GuideDirection>,
    /// Star SNR.
    pub snr: f64,
    /// Effective guider settings (for the suggested changes).
    pub settings: &'a GuiderSettings,
}

/// Frames (window, excluding dither/settle) needed before hints are evaluated.
pub const MIN_FRAMES: i32 = 30;

/// Oscillation index above which RA over-corrects (PHD2's alert threshold).
pub const OSCILLATION_HIGH: f64 = OSCILLATION_ALERT_HIGH;

/// Oscillation index below which RA corrects too little (PHD2's alert threshold).
pub const OSCILLATION_LOW: f64 = OSCILLATION_ALERT_LOW;

/// Guide exposure (seconds) above which hint.longExposure suggests a shorter one.
pub const LONG_EXPOSURE_SECONDS: f64 = 2.0;

/// Exposure (seconds) hint.longExposure suggests: the default guide exposure.
pub const SUGGESTED_EXPOSURE_SECONDS: f64 = 1.0;

const RECENT_SIZE: usize = 100;
const SNR_RECENT: usize = 10;

/// Callback for a permanently dismissed one-time hint (C# event `PermanentlyDismissed`).
pub type DismissedFn = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Debug, Clone, Copy)]
struct Step {
    ra_limited: bool,
    dec_limited: bool,
    #[allow(dead_code, reason = "1:1 port of the C# record; not read there either")]
    ra_pulse: bool,
    dec_direction: Option<GuideDirection>,
    snr: f64,
}

#[derive(Debug, Default)]
struct State {
    last_raised: BTreeMap<String, Time>,
    dismissed: BTreeSet<String>,
    suppressed: BTreeSet<String>,
    active: Vec<CoachFinding>,
    recent: VecDeque<Step>,
    seeing_floor: Option<f64>,
}

/// Raises dismissable live hints. Each hint id is raised at most once per repeat interval, shows
/// for its lifetime and can be dismissed for the rest of the guiding session. One-time hints
/// ([`is_one_time`](Self::is_one_time)) are raised once per guiding session, stay until their
/// condition ends and, once dismissed or applied, are never raised again. Thread-safe.
pub struct LiveHintAnalyser {
    repeat_interval: Duration,
    lifetime: Duration,
    state: Mutex<State>,
    permanently_dismissed: Mutex<Vec<DismissedFn>>,
}

impl std::fmt::Debug for LiveHintAnalyser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveHintAnalyser")
            .field("repeat_interval", &self.repeat_interval)
            .field("lifetime", &self.lifetime)
            .finish_non_exhaustive()
    }
}

impl Default for LiveHintAnalyser {
    fn default() -> Self {
        Self::new()
    }
}

/// `t + d` (saturating at the maximum timestamp).
fn add(t: Time, d: Duration) -> Time {
    t.checked_add(d).unwrap_or(Time::MAX)
}

/// `later - earlier < d`.
fn less_than(later: Time, earlier: Time, d: Duration) -> bool {
    let nanos = later.as_nanosecond() - earlier.as_nanosecond();
    nanos < i128::try_from(d.as_nanos()).unwrap_or(i128::MAX)
}

#[allow(clippy::cast_precision_loss, reason = "C# LINQ Average")]
fn average(values: impl Iterator<Item = f64>) -> f64 {
    let mut sum = 0.0;
    let mut n = 0usize;
    for v in values {
        sum += v;
        n += 1;
    }
    sum / n as f64
}

impl LiveHintAnalyser {
    /// An analyser with the C# defaults (10 minutes repeat interval and lifetime).
    #[must_use]
    pub fn new() -> Self {
        Self::with_timing(Duration::from_secs(600), Duration::from_secs(600))
    }

    /// An analyser with a repeat interval and a hint lifetime (C# `init` properties).
    #[must_use]
    pub fn with_timing(repeat_interval: Duration, lifetime: Duration) -> Self {
        Self {
            repeat_interval,
            lifetime,
            state: Mutex::new(State::default()),
            permanently_dismissed: Mutex::new(Vec::new()),
        }
    }

    /// Each hint id is raised at most once per this interval.
    #[must_use]
    pub fn repeat_interval(&self) -> Duration {
        self.repeat_interval
    }

    /// How long a hint shows.
    #[must_use]
    pub fn lifetime(&self) -> Duration {
        self.lifetime
    }

    /// Subscribes to permanently dismissed one-time hints: the host stores the id and hands it
    /// back with [`set_suppressed`](Self::set_suppressed).
    pub fn on_permanently_dismissed(&self, f: DismissedFn) {
        lock(&self.permanently_dismissed).push(f);
    }

    /// Seeing floor (total high-frequency RMS, arcsec) from the last coach drift measurement;
    /// enables hint.seeingBound.
    #[must_use]
    pub fn seeing_floor_arcsec(&self) -> Option<f64> {
        lock(&self.state).seeing_floor
    }

    /// Sets the seeing floor.
    pub fn set_seeing_floor_arcsec(&self, v: Option<f64>) {
        lock(&self.state).seeing_floor = v;
    }

    /// Hints shown once and never again after they were dismissed or applied.
    #[must_use]
    pub fn is_one_time(id: &str) -> bool {
        id == coach_codes::HINT_LONG_EXPOSURE
    }

    /// One-time hints dismissed in an earlier session (stored by the host): never raised.
    /// Replaces the previous set.
    pub fn set_suppressed<I, S>(&self, ids: I)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut s = lock(&self.state);
        s.suppressed.clear();
        for id in ids {
            if Self::is_one_time(id.as_ref()) {
                s.suppressed.insert(id.as_ref().to_owned());
            }
        }
        let State {
            suppressed, active, ..
        } = &mut *s;
        active.retain(|h| !suppressed.contains(&h.id));
    }

    /// Active hints: not expired and not dismissed. One-time hints have no expiry and are
    /// re-checked only while guiding, so they are left out when `guiding` is false or their
    /// condition no longer holds for `exposure_seconds` (the current guide exposure; `None` = not
    /// checked).
    #[must_use]
    pub fn get_active(
        &self,
        now: Time,
        exposure_seconds: Option<f64>,
        guiding: bool,
    ) -> Vec<CoachFinding> {
        let s = lock(&self.state);
        s.active
            .iter()
            .filter(|h| h.expires_at.is_none_or(|e| e > now))
            .filter(|h| {
                !Self::is_one_time(&h.id) || (guiding && still_holds(&h.id, exposure_seconds))
            })
            .cloned()
            .collect()
    }

    /// Hides the hint for the rest of the guiding session, a one-time hint for good. False when
    /// the id was never raised.
    pub fn dismiss(&self, id: &str) -> bool {
        let permanent;
        {
            let mut s = lock(&self.state);
            let known = s.last_raised.contains_key(id) || s.active.iter().any(|h| h.id == id);
            s.active.retain(|h| h.id != id);
            if !known {
                return false;
            }

            s.dismissed.insert(id.to_owned());
            permanent = Self::is_one_time(id) && s.suppressed.insert(id.to_owned());
        }

        if permanent {
            let handlers = lock(&self.permanently_dismissed).clone();
            for h in handlers {
                h(id);
            }
        }

        true
    }

    /// A new guiding session starts: dismissed and active hints and the recent-step history are
    /// cleared.
    pub fn reset_session(&self) {
        let mut s = lock(&self.state);
        s.dismissed.clear();
        s.active.clear();
        s.last_raised.clear();
        s.recent.clear();
    }

    /// Analyses a guide step; returns hints raised now.
    pub fn analyse(&self, input: &LiveHintInput<'_>) -> Vec<CoachFinding> {
        let mut s = lock(&self.state);
        s.recent.push_back(Step {
            ra_limited: input.ra_limited,
            dec_limited: input.dec_limited,
            ra_pulse: input.ra_duration_ms > 0,
            dec_direction: if input.dec_duration_ms > 0 {
                input.dec_direction
            } else {
                None
            },
            snr: input.snr,
        });
        while s.recent.len() > RECENT_SIZE {
            s.recent.pop_front();
        }

        let now = input.time;
        s.active.retain(|h| h.expires_at.is_none_or(|e| e > now));
        let w = &input.stats.window;
        if w.included_frames < MIN_FRAMES
            || s.recent.len() < usize::try_from(MIN_FRAMES).unwrap_or(30)
        {
            return Vec::new();
        }

        let mut raised = Vec::new();
        let candidates = self.candidates(&s, input, w);

        // a one-time hint stays while its condition holds (no expiry) and goes when it ends,
        // e.g. a shorter exposure
        s.active
            .retain(|h| !Self::is_one_time(&h.id) || candidates.iter().any(|c| c.id == h.id));
        for candidate in candidates {
            let one_time = Self::is_one_time(&candidate.id);
            if s.dismissed.contains(&candidate.id)
                || (one_time
                    && (s.suppressed.contains(&candidate.id)
                        || s.last_raised.contains_key(&candidate.id)))
                || s.last_raised
                    .get(&candidate.id)
                    .is_some_and(|last| less_than(now, *last, self.repeat_interval))
            {
                continue;
            }

            s.last_raised.insert(candidate.id.clone(), now);
            s.active.retain(|h| h.id != candidate.id);
            s.active.push(candidate.clone());
            raised.push(candidate);
        }

        raised
    }

    #[allow(
        clippy::cast_precision_loss,
        clippy::too_many_lines,
        reason = "1:1 port of the C# method"
    )]
    fn candidates(
        &self,
        st: &State,
        input: &LiveHintInput<'_>,
        w: &GuidingStatsBlock,
    ) -> Vec<CoachFinding> {
        let mut out = Vec::new();
        let ts = input.time;
        let expires = add(ts, self.lifetime);
        let s = input.settings;

        // the Predictive algorithm sets its own gain: aggression advice doesn't apply to it
        let aggression_tuned = s.ra_algorithm.kind != GuideAlgorithmKind::Predictive;
        if aggression_tuned && w.oscillation_index > OSCILLATION_HIGH && w.rms_ra_arcsec > 0.25 {
            out.push(hint(
                coach_codes::HINT_RA_OSCILLATION,
                coach_severities::WARNING,
                ts,
                Some(expires),
                params(&[("index", round_digits(w.oscillation_index, 2).into())]),
                aggression_change(s, -0.1),
                None,
            ));
        } else if aggression_tuned && w.oscillation_index < OSCILLATION_LOW && w.rms_ra_arcsec > 1.0
        {
            out.push(hint(
                coach_codes::HINT_RA_SLUGGISH,
                coach_severities::INFO,
                ts,
                Some(expires),
                params(&[
                    ("index", round_digits(w.oscillation_index, 2).into()),
                    ("rmsRaArcsec", round_digits(w.rms_ra_arcsec, 2).into()),
                ]),
                aggression_change(s, 0.1),
                None,
            ));
        }

        let n = st.recent.len();
        let ra_limited = st.recent.iter().filter(|x| x.ra_limited).count() as f64 / n as f64;
        let dec_limited = st.recent.iter().filter(|x| x.dec_limited).count() as f64 / n as f64;
        if ra_limited >= 0.1 {
            out.push(hint(
                coach_codes::HINT_PULSE_LIMITED,
                coach_severities::WARNING,
                ts,
                Some(expires),
                params(&[
                    ("axis", "Ra".into()),
                    ("percent", round_digits(ra_limited * 100.0, 1).into()),
                ]),
                max_pulse_change(
                    coach_setting_names::MAX_RA_DURATION_MS,
                    s.max_ra_duration_ms,
                ),
                Some("Ra"),
            ));
        }

        if dec_limited >= 0.1 {
            out.push(hint(
                coach_codes::HINT_PULSE_LIMITED,
                coach_severities::WARNING,
                ts,
                Some(expires),
                params(&[
                    ("axis", "Dec".into()),
                    ("percent", round_digits(dec_limited * 100.0, 1).into()),
                ]),
                max_pulse_change(
                    coach_setting_names::MAX_DEC_DURATION_MS,
                    s.max_dec_duration_ms,
                ),
                Some("Dec"),
            ));
        }

        let snrs: Vec<f64> = st.recent.iter().map(|x| x.snr).collect();
        let last_snr = average(snrs[n.saturating_sub(SNR_RECENT)..].iter().copied());
        let before = if n > SNR_RECENT {
            average(snrs[..n - SNR_RECENT].iter().copied())
        } else {
            last_snr
        };
        if last_snr < 10.0 || (before >= 20.0 && last_snr < 0.5 * before) {
            out.push(hint(
                coach_codes::HINT_LOW_SNR,
                coach_severities::WARNING,
                ts,
                Some(expires),
                params(&[("snr", round_digits(last_snr, 1).into())]),
                Vec::new(),
                None,
            ));
        }

        // one-sided Dec corrections: guide Dec in one direction only, with the Drift mode that
        // follows the drift when it reverses; nothing to change in the one-direction modes
        let north = st
            .recent
            .iter()
            .filter(|x| x.dec_direction == Some(GuideDirection::North))
            .count();
        let south = st
            .recent
            .iter()
            .filter(|x| x.dec_direction == Some(GuideDirection::South))
            .count();
        // the hint names the polar alignment error it points to: without one (near the pole) it
        // said "about 0.0′"
        if north + south >= 15
            && north.max(south) as f64 >= 0.9 * (north + south) as f64
            && let Some(arcmin) = w.polar_alignment_error_arcmin
        {
            let changes = if s.dec_guide_mode == DecGuideMode::Auto {
                vec![CoachSettingChange::new(
                    coach_setting_names::DEC_GUIDE_MODE,
                    dec_guide_mode_name(DecGuideMode::Drift),
                    Some(dec_guide_mode_name(s.dec_guide_mode).to_owned()),
                )]
            } else {
                Vec::new()
            };
            out.push(hint(
                coach_codes::HINT_DEC_DRIFT,
                coach_severities::INFO,
                ts,
                Some(expires),
                params(&[
                    (
                        "driftArcsecPerMin",
                        round_digits(w.dec_drift_arcsec_per_min.unwrap_or(0.0), 2).into(),
                    ),
                    ("arcmin", round_digits(arcmin, 1).into()),
                ]),
                changes,
                None,
            ));
        }

        // long guide exposures react late to the mount's faster errors (wind, gear noise);
        // shorter ones usually guide better
        let exposure = s.exposure_ms / 1000.0;
        if exposure > LONG_EXPOSURE_SECONDS + 1e-6 {
            out.push(hint(
                coach_codes::HINT_LONG_EXPOSURE,
                coach_severities::INFO,
                ts,
                None,
                params(&[
                    ("exposureSeconds", round_digits(exposure, 2).into()),
                    ("suggestedSeconds", SUGGESTED_EXPOSURE_SECONDS.into()),
                ]),
                vec![CoachSettingChange::new(
                    coach_setting_names::EXPOSURE_SECONDS,
                    settings_map::format(SUGGESTED_EXPOSURE_SECONDS),
                    Some(settings_map::format(exposure)),
                )],
                None,
            ));
        }

        if let Some(floor) = st.seeing_floor
            && floor > 0.0
            && w.rms_total_arcsec <= 1.15 * floor
        {
            out.push(hint(
                coach_codes::HINT_SEEING_BOUND,
                coach_severities::GOOD,
                ts,
                Some(expires),
                params(&[("rmsArcsec", round_digits(w.rms_total_arcsec, 2).into())]),
                Vec::new(),
                None,
            ));
        }

        out
    }
}

fn still_holds(id: &str, exposure_seconds: Option<f64>) -> bool {
    id != coach_codes::HINT_LONG_EXPOSURE
        || exposure_seconds.is_none_or(|e| e > LONG_EXPOSURE_SECONDS + 1e-6)
}

fn params(p: &[(&str, ParamValue)]) -> ParamMap {
    p.iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn hint(
    code: &str,
    severity: &str,
    ts: Time,
    expires: Option<Time>,
    p: ParamMap,
    changes: Vec<CoachSettingChange>,
    qualifier: Option<&str>,
) -> CoachFinding {
    findings::create(
        code,
        coach_step_names::LIVE,
        severity,
        ts,
        Some(p),
        None,
        Some(changes),
        qualifier,
        expires,
    )
}

fn aggression_change(s: &GuiderSettings, delta: f64) -> Vec<CoachSettingChange> {
    let Some(current) = settings_map::get_parameter(&s.ra_algorithm, GuideAxis::Ra, "aggression")
    else {
        return Vec::new();
    };

    let next = round_digits((current + delta).clamp(0.3, 1.0), 2);
    if (next - current).abs() < 1e-6 {
        Vec::new()
    } else {
        vec![CoachSettingChange::new(
            coach_setting_names::RA_AGGRESSION,
            settings_map::format(next),
            Some(settings_map::format(current)),
        )]
    }
}

fn max_pulse_change(name: &str, current: i32) -> Vec<CoachSettingChange> {
    #[allow(clippy::cast_possible_truncation, reason = "C# (int)Math.Round(...)")]
    let next = 8000.min((f64::from(current) * 1.5 / 100.0).round_ties_even() as i32 * 100);
    if next <= current {
        Vec::new()
    } else {
        vec![CoachSettingChange::new(
            name,
            next.to_string(),
            Some(current.to_string()),
        )]
    }
}
