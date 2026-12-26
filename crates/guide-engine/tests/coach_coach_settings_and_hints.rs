// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Coach/CoachSettingsAndHintsTests.cs

//! Coach recommendation settings, live hints, and report storage parity.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ferrosky_guide_engine::{
    Time,
    algorithms::{
        guide_algorithm_base::GuideAlgorithmKind as Algo, i_backlash_compensation::BacklashModel,
    },
    coach::{
        CoachDrift, CoachFinding, CoachReport, CoachSample, CoachSettingChange,
        findings::{create, message_for},
        live_hint_analyser::{LiveHintAnalyser, LiveHintInput},
        models::{coach_codes as code, coach_severities as severity, coach_step_names as step},
        report_builder::backlash_suggestion,
        report_store::FileCoachReportStore,
        settings_map::{self, coach_setting_names as name},
    },
    core::{
        directions::{DecGuideMode, GuideDirection},
        param_value::ParamMap,
    },
    guiding::settings::{AlgorithmSettings, BacklashSettings, GuiderSettings},
    stats::guiding_statistics::{GuidingStatsBlock, GuidingStatsSnapshot},
};
use jiff::SignedDuration;

fn t0() -> Time {
    "2026-09-23T22:00:00Z".parse().unwrap()
}

fn seconds(s: i64) -> Time {
    t0() + SignedDuration::from_secs(s)
}

fn change(name: &str, value: &str, before: Option<&str>) -> CoachSettingChange {
    CoachSettingChange::new(name, value, before.map(str::to_owned))
}

fn apply(s: &GuiderSettings, changes: &[(&str, &str)]) -> GuiderSettings {
    let changes = changes
        .iter()
        .map(|&(n, v)| change(n, v, None))
        .collect::<Vec<_>>();
    settings_map::apply(s, &changes).unwrap()
}

#[test]
fn settings_map_reads_plugin_values_with_plugin_conventions() {
    let s = GuiderSettings {
        exposure_ms: 2500.0,
        ra_algorithm: AlgorithmSettings {
            kind: Algo::Hysteresis,
            parameters: Some([("aggression".into(), 0.65)].into()),
        },
        backlash: BacklashSettings {
            enabled: true,
            pulse_ms: 450,
            ..Default::default()
        },
        ..Default::default()
    };
    for (key, expected) in [
        (name::EXPOSURE_SECONDS, "2.5"),
        (name::GAIN, "-1"),
        (name::RA_AGGRESSION, "0.65"),
        (name::RA_HYSTERESIS, "0.1"),
        (name::RA_MIN_MOVE, "0"),
        (name::DEC_AGGRESSION, "1"),
        (name::DEC_ALGORITHM, "ResistSwitch"),
        (name::DEC_GUIDE_MODE, "Auto"),
        (name::BACKLASH_COMPENSATION, "true"),
        (name::BACKLASH_PULSE_MS, "450"),
    ] {
        assert_eq!(
            settings_map::get_value(&s, key).as_deref(),
            Some(expected),
            "{key}"
        );
    }
    assert_eq!(settings_map::get_value(&s, "Nope"), None);
    assert!(
        name::ALL
            .into_iter()
            .all(|key| settings_map::get_value(&s, key).is_some())
    );
}

#[test]
fn a_predictive_axis_can_be_put_back() {
    let s = GuiderSettings {
        dec_algorithm: AlgorithmSettings {
            kind: Algo::Predictive,
            parameters: None,
        },
        ..Default::default()
    };
    let original = settings_map::get_value(&s, name::DEC_ALGORITHM).unwrap();
    let trial = apply(&s, &[(name::DEC_ALGORITHM, "Hysteresis")]);
    let restored = apply(&trial, &[(name::DEC_ALGORITHM, &original)]);
    assert_eq!(original, "Predictive");
    assert_eq!(restored.dec_algorithm.kind, Algo::Predictive);
}

#[test]
fn settings_map_applies_changes_and_round_trips() {
    let s = GuiderSettings::default();
    let changed = apply(
        &s,
        &[
            (name::EXPOSURE_SECONDS, "3"),
            (name::GAIN, "120"),
            (name::RA_AGGRESSION, "0.8"),
            (name::RA_MIN_MOVE, "0.35"),
            (name::DEC_MIN_MOVE, "0.4"),
            (name::DEC_GUIDE_MODE, "South"),
            (name::BACKLASH_COMPENSATION, "true"),
            (name::BACKLASH_PULSE_MS, "600"),
            (name::MAX_RA_DURATION_MS, "3000"),
            (name::MULTI_STAR, "false"),
            (name::DEC_ALGORITHM, "Lowpass2"),
        ],
    );
    assert_eq!(changed.exposure_ms.to_bits(), 3000.0_f64.to_bits());
    assert_eq!(changed.gain, Some(120));
    let ra = changed.ra_algorithm.parameters.as_ref().unwrap();
    assert_eq!(ra.get("aggression"), Some(&0.8));
    assert_eq!(ra.get("minMove"), Some(&0.35));
    assert_eq!(changed.dec_algorithm.kind, Algo::Lowpass2);
    assert_eq!(
        changed
            .dec_algorithm
            .parameters
            .as_ref()
            .unwrap()
            .get("minMove"),
        Some(&0.4)
    );
    assert_eq!(changed.dec_guide_mode, DecGuideMode::South);
    assert_eq!(
        changed.backlash,
        BacklashSettings {
            enabled: true,
            pulse_ms: 600,
            ..Default::default()
        }
    );
    assert_eq!(changed.max_ra_duration_ms, 3000);
    assert!(!changed.multi_star.multi_star_enabled);
    assert_eq!(s.exposure_ms.to_bits(), 1000.0_f64.to_bits());
    let auto = apply(&changed, &[(name::RA_MIN_MOVE, "0"), (name::GAIN, "-1")]);
    assert!(
        !auto
            .ra_algorithm
            .parameters
            .unwrap()
            .contains_key("minMove")
    );
    assert_eq!(auto.gain, None);
    assert!(
        settings_map::try_apply(&s, &[change("Bogus", "1", None)])
            .unwrap_err()
            .contains("Bogus")
    );
    assert!(
        settings_map::try_apply(&s, &[change(name::DEC_GUIDE_MODE, "Sideways", None)]).is_err()
    );
}

#[test]
fn settings_map_reads_and_writes_the_backlash_model() {
    let s = GuiderSettings {
        backlash: BacklashSettings {
            enabled: true,
            pulse_ms: 450,
            ..Default::default()
        },
        ..Default::default()
    };
    let original = settings_map::get_value(&s, name::BACKLASH_MODEL).unwrap();
    assert_eq!(original, "Fixed");
    assert!(
        name::ALL
            .windows(2)
            .any(|w| w == [name::BACKLASH_PULSE_MS, name::BACKLASH_MODEL])
    );
    let play = apply(&s, &[(name::BACKLASH_MODEL, "playmodel")]);
    assert_eq!(
        play.backlash,
        BacklashSettings {
            model: BacklashModel::PlayModel,
            ..s.backlash
        }
    );
    assert_eq!(
        settings_map::get_value(&play, name::BACKLASH_MODEL).as_deref(),
        Some("PlayModel")
    );
    assert_eq!(apply(&play, &[(name::BACKLASH_MODEL, &original)]), s);
    assert!(
        settings_map::try_apply(&s, &[change(name::BACKLASH_MODEL, "Elastic", None)])
            .unwrap_err()
            .contains(name::BACKLASH_MODEL)
    );
}

fn play_case(ms: f64, large_move: Option<f64>, pulse: &str, reason: &str) {
    let mut p = ParamMap::new();
    assert_eq!(
        backlash_suggestion(ms, large_move, true, Algo::Predictive, &mut p),
        [
            (name::BACKLASH_COMPENSATION, "true".into()),
            (name::BACKLASH_MODEL, "PlayModel".into()),
            (name::BACKLASH_PULSE_MS, pulse.into()),
        ]
    );
    assert_eq!(p.get("playModel"), Some(&true.into()));
    assert_eq!(p.get("playReason"), Some(&reason.into()));
    assert!(!p.contains_key("playModelNeedsPredictive"));
}

#[test]
fn soft_play_the_model() {
    play_case(600.0, Some(1200.0), "600", "soft");
}

#[test]
fn large_play_above_the_fixed_pulses_three_seconds_the_model() {
    play_case(4000.0, Some(4200.0), "4000", "large");
}

#[test]
fn play_beyond_the_models_sizes_the_largest_prior() {
    play_case(9000.0, None, "8000", "large");
}

#[test]
fn soft_backlash_without_predictive_keeps_the_fixed_pulse_and_says_why() {
    for (ms, large, arcsec, reason, expected) in [
        (
            600.0,
            1200.0,
            1.8,
            "soft",
            vec![
                (name::BACKLASH_COMPENSATION, "true".into()),
                (name::BACKLASH_PULSE_MS, "600".into()),
            ],
        ),
        (4000.0, 4200.0, 12.0, "large", Vec::new()),
    ] {
        let mut p = [
            ("ms".into(), ms.into()),
            ("arcsec".into(), arcsec.into()),
            ("largeMoveMs".into(), large.into()),
        ]
        .into();
        assert_eq!(
            backlash_suggestion(ms, Some(large), true, Algo::ResistSwitch, &mut p),
            expected
        );
        assert!(!p.contains_key("playModel"));
        assert_eq!(p.get("playReason"), Some(&reason.into()));
        assert_eq!(p.get("playModelNeedsPredictive"), Some(&true.into()));
        assert!(
            message_for(code::RESPONSE_DEC_BACKLASH, &p)
                .ends_with("needs the Predictive Dec algorithm.")
        );
    }
}

fn hard_case(large_move: Option<f64>) {
    let mut p = ParamMap::new();
    assert_eq!(
        backlash_suggestion(500.0, large_move, true, Algo::Predictive, &mut p),
        [
            (name::BACKLASH_COMPENSATION, "true".into()),
            (name::BACKLASH_PULSE_MS, "500".into()),
        ]
    );
    assert_eq!(p, ParamMap::new());
}

#[test]
fn hard_play() {
    hard_case(Some(520.0));
}

#[test]
fn hard_play_no_large_move_value() {
    hard_case(None);
}

#[test]
fn no_backlash_suggestion_outside_auto_or_next_to_the_drift_mode() {
    let mut p = ParamMap::new();
    assert_eq!(
        backlash_suggestion(1500.0, Some(2500.0), false, Algo::Predictive, &mut p),
        []
    );
    assert_eq!(
        backlash_suggestion(80.0, Some(300.0), true, Algo::Predictive, &mut p),
        []
    );
    assert_eq!(p, ParamMap::new());
}

#[test]
fn play_model_message_names_both_backlash_values() {
    let mut p: ParamMap = [
        ("ms".into(), 600.0.into()),
        ("largeMoveMs".into(), 1200.0.into()),
        ("playModel".into(), true.into()),
        ("playReason".into(), "soft".into()),
    ]
    .into();
    assert_eq!(
        message_for(code::RESPONSE_DEC_BACKLASH, &p),
        "Dec backlash varies with the preceding move (about 600 ms after small corrections, 1200 ms after a long move): the play model tracks the gear inside its play and compensates what is left."
    );
    p.extend([
        ("ms".into(), 4000.0.into()),
        ("largeMoveMs".into(), 4200.0.into()),
        ("playReason".into(), "large".into()),
    ]);
    assert!(
        message_for(code::RESPONSE_DEC_BACKLASH, &p)
            .starts_with("Dec backlash is large (about 4000 ms")
    );
}

fn stats(oscillation: f64, rms_ra: f64) -> GuidingStatsSnapshot {
    let block = GuidingStatsBlock {
        frames: 60,
        included_frames: 60,
        oscillation_index: oscillation,
        rms_ra_arcsec: rms_ra,
        rms_total_arcsec: 1.0,
        ..Default::default()
    };
    GuidingStatsSnapshot {
        window: block.clone(),
        session: block,
        window_size: 60,
        pixel_scale: 1.0,
        declination_deg: None,
        start_time: None,
        timestamp: t0(),
        elapsed: std::time::Duration::ZERO,
        frame_count: 60,
        star_lost_count: 0,
    }
}

fn dec_stats() -> GuidingStatsSnapshot {
    let mut result = stats(0.4, 0.5);
    result.window.rms_total_arcsec = 0.75;
    result.window.dec_drift_arcsec_per_min = Some(1.5);
    result.window.polar_alignment_error_arcmin = Some(6.2);
    result.session = result.window.clone();
    result
}

fn input<'a>(
    time: Time,
    stats: &'a GuidingStatsSnapshot,
    settings: &'a GuiderSettings,
) -> LiveHintInput<'a> {
    LiveHintInput {
        time,
        stats,
        settings,
        ra_duration_ms: 100,
        dec_duration_ms: 0,
        dec_direction: None,
        ra_limited: false,
        dec_limited: false,
        snr: 40.0,
    }
}

fn frames(
    hints: &LiveHintAnalyser,
    start_ms: i64,
    spacing_ms: i64,
    count: i64,
    stats: &GuidingStatsSnapshot,
    settings: &GuiderSettings,
) -> Vec<CoachFinding> {
    (0..count)
        .flat_map(|i| {
            let t = t0() + SignedDuration::from_millis(start_ms + i * spacing_ms);
            hints.analyse(&input(t, stats, settings))
        })
        .collect()
}

fn single<'a>(raised: &'a [CoachFinding], code: &str) -> &'a CoachFinding {
    let mut matching = raised.iter().filter(|h| h.code == code);
    let hint = matching
        .next()
        .unwrap_or_else(|| panic!("{code} missing: {raised:?}"));
    assert!(
        matching.next().is_none(),
        "{code} was raised more than once"
    );
    hint
}

#[test]
fn live_hints_flag_oscillation_rate_limited_and_dismissable() {
    let hints = LiveHintAnalyser::new();
    let s = GuiderSettings::default();
    let stats = stats(0.8, 0.9);
    let mut raised = frames(&hints, 0, 2000, 40, &stats, &s);
    let hint = single(&raised, code::HINT_RA_OSCILLATION).clone();
    assert_eq!(hint.step, step::LIVE);
    assert_eq!(hint.parameters.get("index"), Some(&0.8.into()));
    assert_eq!(
        hint.changes,
        [change(name::RA_AGGRESSION, "0.6", Some("0.7"))]
    );
    assert_eq!(
        hint.expires_at,
        Some(hint.timestamp + SignedDuration::from_secs(600))
    );
    assert_eq!(
        hints.get_active(seconds(120), None, true),
        std::slice::from_ref(&hint)
    );
    assert_eq!(hints.get_active(seconds(720), None, true), []);
    assert!(
        hints
            .analyse(&input(seconds(660), &stats, &s))
            .iter()
            .any(|h| h.id == hint.id)
    );
    assert!(hints.dismiss(&hint.id));
    assert_eq!(hints.get_active(seconds(660), None, true), []);
    assert!(
        !hints
            .analyse(&input(seconds(1800), &stats, &s))
            .iter()
            .any(|h| h.id == hint.id)
    );
    hints.reset_session();
    raised.extend(frames(&hints, 2_400_000, 2000, 40, &stats, &s));
    assert_eq!(raised.iter().filter(|h| h.id == hint.id).count(), 2);
}

#[test]
fn live_hints_detect_one_sided_dec_limited_pulses_low_snr_and_seeing_floor() {
    let hints = LiveHintAnalyser::new();
    hints.set_seeing_floor_arcsec(Some(0.7));
    let s = GuiderSettings {
        max_dec_duration_ms: 2000,
        ..Default::default()
    };
    let stats = dec_stats();
    let raised = (0..40)
        .flat_map(|i| {
            hints.analyse(&LiveHintInput {
                dec_duration_ms: 300,
                dec_direction: Some(GuideDirection::South),
                dec_limited: i % 5 == 0,
                snr: if i < 30 { 40.0 } else { 12.0 },
                ..input(seconds(2 * i), &stats, &s)
            })
        })
        .collect::<Vec<_>>();
    let dec = single(&raised, code::HINT_DEC_DRIFT);
    assert_eq!(dec.parameters.get("arcmin"), Some(&6.2.into()));
    assert_eq!(
        dec.changes,
        [change(name::DEC_GUIDE_MODE, "Drift", Some("Auto"))]
    );
    let limited = single(&raised, code::HINT_PULSE_LIMITED);
    assert_eq!(limited.id, "hint.pulseLimited:Dec");
    assert_eq!(limited.parameters.get("axis"), Some(&"Dec".into()));
    assert_eq!(
        limited.changes,
        [change(name::MAX_DEC_DURATION_MS, "3000", Some("2000"))]
    );
    assert!(raised.iter().any(|h| h.code == code::HINT_LOW_SNR));
    assert!(
        raised
            .iter()
            .any(|h| h.code == code::HINT_SEEING_BOUND && h.severity == severity::GOOD)
    );
    assert!(!raised.iter().any(|h| matches!(
        h.code.as_str(),
        code::HINT_RA_OSCILLATION | code::HINT_RA_SLUGGISH
    )));
}

#[test]
fn long_exposure_hint_shows_once_per_session_and_goes_with_a_shorter_exposure() {
    let hints = LiveHintAnalyser::new();
    let s = GuiderSettings {
        exposure_ms: 2500.0,
        ..Default::default()
    };
    let stats = stats(0.4, 0.5);
    let raised = frames(&hints, 0, 2500, 60, &stats, &s);
    let hint = single(&raised, code::HINT_LONG_EXPOSURE);
    assert_eq!(hint.id, code::HINT_LONG_EXPOSURE);
    assert_eq!(hint.severity, severity::INFO);
    assert_eq!(hint.parameters.get("exposureSeconds"), Some(&2.5.into()));
    assert_eq!(hint.expires_at, None);
    assert_eq!(
        hint.changes,
        [change(name::EXPOSURE_SECONDS, "1", Some("2.5"))]
    );
    assert_eq!(hints.analyse(&input(seconds(1800), &stats, &s)), []);
    assert_eq!(
        hints.get_active(seconds(1800), None, true),
        std::slice::from_ref(hint)
    );
    let short = GuiderSettings {
        exposure_ms: 1000.0,
        ..s.clone()
    };
    let _ = hints.analyse(&input(seconds(1860), &stats, &short));
    assert_eq!(hints.get_active(seconds(1860), None, true), []);
    assert_eq!(hints.analyse(&input(seconds(1920), &stats, &s)), []);
}

#[test]
fn long_exposure_hint_is_listed_only_while_guiding_with_a_long_exposure() {
    let hints = LiveHintAnalyser::new();
    let s = GuiderSettings {
        exposure_ms: 2500.0,
        ..Default::default()
    };
    let raised = frames(&hints, 0, 2500, 40, &stats(0.4, 0.5), &s);
    let hint = single(&raised, code::HINT_LONG_EXPOSURE);
    let now = seconds(1800);
    assert_eq!(
        hints.get_active(now, Some(2.5), true),
        std::slice::from_ref(hint)
    );
    assert_eq!(hints.get_active(now, Some(2.5), false), []);
    assert_eq!(hints.get_active(now, Some(1.0), true), []);
    assert_eq!(
        hints.get_active(now, Some(2.5), true),
        std::slice::from_ref(hint)
    );
}

fn exposure_threshold(exposure_ms: f64, expected: bool) {
    let hints = LiveHintAnalyser::new();
    let s = GuiderSettings {
        exposure_ms,
        ..Default::default()
    };
    let raised = frames(&hints, 0, 2000, 40, &stats(0.4, 0.5), &s);
    assert_eq!(
        raised.iter().any(|h| h.code == code::HINT_LONG_EXPOSURE),
        expected
    );
}

#[test]
fn long_exposure_hint_starts_above_2_seconds_at_limit() {
    exposure_threshold(2000.0, false);
}

#[test]
fn long_exposure_hint_starts_above_2_seconds_above_limit() {
    exposure_threshold(2001.0, true);
}

#[test]
fn long_exposure_hint_starts_above_2_seconds_below_limit() {
    exposure_threshold(1000.0, false);
}

fn observe_dismissals(hints: &LiveHintAnalyser) -> Arc<Mutex<Vec<String>>> {
    let reported = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&reported);
    hints.on_permanently_dismissed(Arc::new(move |id| sink.lock().unwrap().push(id.to_owned())));
    reported
}

#[test]
fn dismissed_long_exposure_hint_is_reported_once_and_never_raised_again() {
    let hints = LiveHintAnalyser::new();
    let reported = observe_dismissals(&hints);
    let s = GuiderSettings {
        exposure_ms: 3000.0,
        ..Default::default()
    };
    let stats = stats(0.4, 0.5);
    let _ = frames(&hints, 0, 3000, 40, &stats, &s);
    assert!(hints.dismiss(code::HINT_LONG_EXPOSURE));
    assert!(hints.dismiss(code::HINT_LONG_EXPOSURE));
    assert_eq!(*reported.lock().unwrap(), [code::HINT_LONG_EXPOSURE]);
    hints.reset_session();
    let raised = frames(&hints, 3_600_000, 3000, 40, &stats, &s);
    assert!(!raised.iter().any(|h| h.code == code::HINT_LONG_EXPOSURE));
}

#[test]
fn stored_dismissals_suppress_only_one_time_hints() {
    let hints = LiveHintAnalyser::new();
    hints.set_suppressed([code::HINT_LONG_EXPOSURE, code::HINT_RA_OSCILLATION]);
    let reported = observe_dismissals(&hints);
    let s = GuiderSettings {
        exposure_ms: 3000.0,
        ..Default::default()
    };
    let raised = frames(&hints, 0, 3000, 40, &stats(0.8, 0.9), &s);
    assert!(!raised.iter().any(|h| h.code == code::HINT_LONG_EXPOSURE));
    assert!(raised.iter().any(|h| h.code == code::HINT_RA_OSCILLATION));
    assert!(hints.dismiss(code::HINT_RA_OSCILLATION));
    assert_eq!(*reported.lock().unwrap(), Vec::<String>::new());
}

fn dec_drift_hint(mode: DecGuideMode) {
    let hints = LiveHintAnalyser::new();
    let s = GuiderSettings {
        dec_guide_mode: mode,
        ..Default::default()
    };
    let stats = dec_stats();
    let raised = (0..40)
        .flat_map(|i| {
            hints.analyse(&LiveHintInput {
                dec_duration_ms: 300,
                dec_direction: Some(GuideDirection::South),
                ..input(seconds(2 * i), &stats, &s)
            })
        })
        .collect::<Vec<_>>();
    assert_eq!(single(&raised, code::HINT_DEC_DRIFT).changes, []);
}

#[test]
fn live_dec_drift_hint_changes_nothing_in_the_drift_mode() {
    dec_drift_hint(DecGuideMode::Drift);
}

#[test]
fn live_dec_drift_hint_changes_nothing_in_south_mode() {
    dec_drift_hint(DecGuideMode::South);
}

#[test]
fn dec_guide_mode_finding_explains_the_drift_mode() {
    let p = [
        ("mode".into(), "Drift".into()),
        ("driftArcsecPerMin".into(), 1.2.into()),
        ("backlashMs".into(), 1400.0.into()),
    ]
    .into();
    assert_eq!(
        message_for(code::DRIFT_DEC_GUIDE_MODE, &p),
        "Dec drifts steadily (1.2″/min) and backlash is large (1400 ms): guide Dec in one direction only, following the drift (Dec guide mode Drift)."
    );
    assert_eq!(
        apply(
            &GuiderSettings::default(),
            &[(name::DEC_GUIDE_MODE, "Drift")]
        )
        .dec_guide_mode,
        DecGuideMode::Drift
    );
}

struct ReportDirectory(PathBuf);

impl ReportDirectory {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ferrosky-coach-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for ReportDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn report_store_round_trips_json_without_samples() {
    let dir = ReportDirectory::new();
    let store = FileCoachReportStore::new(&dir.0);
    let mut report = CoachReport {
        id: "20260923-220000-abc".into(),
        timestamp: t0(),
        profile_name: Some("P".into()),
        drift: Some(CoachDrift {
            samples: vec![
                CoachSample {
                    t: 0.0,
                    ra: 0.0,
                    dec: 0.0,
                },
                CoachSample {
                    t: 2.0,
                    ra: 0.1,
                    dec: -0.1,
                },
            ],
            seeing_total_arcsec: Some(0.5),
            ..Default::default()
        }),
        findings: vec![
            create(
                code::DRIFT_POLAR_ALIGNMENT,
                step::DRIFT,
                severity::WARNING,
                t0(),
                Some(
                    [
                        ("arcmin".into(), 7.5.into()),
                        ("decAssumed".into(), false.into()),
                        ("driftArcsecPerMin".into(), 1.0.into()),
                    ]
                    .into(),
                ),
                None,
                None,
                None,
                None,
            ),
            create(
                code::DRIFT_PERIODIC_ERROR,
                step::DRIFT,
                severity::INFO,
                t0(),
                Some(
                    [
                        ("amplitudeArcsec".into(), 2.0.into()),
                        (
                            "periodSeconds".into(),
                            ferrosky_guide_engine::core::param_value::ParamValue::Null,
                        ),
                        ("maxRateArcsecPerSec".into(), 0.03.into()),
                    ]
                    .into(),
                ),
                None,
                None,
                None,
                None,
            ),
        ],
        ..Default::default()
    };
    store.save(&report).unwrap();
    for f in &mut report.findings {
        f.applied = true;
    }
    store.save(&report).unwrap();
    let loaded = store.load(10);
    assert_eq!(loaded.len(), 1);
    let drift = loaded[0].drift.as_ref().unwrap();
    assert_eq!(drift.samples, []);
    assert_eq!(drift.seeing_total_arcsec, Some(0.5));
    assert!(loaded[0].findings.iter().all(|f| f.applied));
    assert_eq!(
        loaded[0].findings[0].parameters.get("arcmin"),
        Some(&7.5.into())
    );
    assert_eq!(
        loaded[0].findings[0].parameters.get("decAssumed"),
        Some(&false.into())
    );
    assert_eq!(
        loaded[0].findings[1].parameters.get("periodSeconds"),
        Some(&ferrosky_guide_engine::core::param_value::ParamValue::Null)
    );
}
