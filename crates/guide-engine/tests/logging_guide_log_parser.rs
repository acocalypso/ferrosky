// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Guide log reader against logs written by `GuidingLog` and a real PHD2 log.

use ferrosky_guide_engine::core::directions::GuideDirection;
use ferrosky_guide_engine::logging::guide_log_parser::{
    GuideLogEventKind, GuideLogSectionKind, parse_guide_log,
};
use jiff::civil::date;

/// The full-session golden text of `tests/logging_guiding_log.rs` (written by `GuidingLog`).
fn golden() -> String {
    let settings = "Equipment Profile = Sim profile\n\
Dither = both axes, Dither scale = 1.000, Image noise reduction = none, Guide-frame time lapse = 0, Server disabled\n\
Pixel scale = 1.51 arc-sec/px, Binning = 1, Focal length = 800 mm\n\
Search region = 15 px, Star mass tolerance = 50.0%, Multi-star mode, list size = 9\n \
Camera = Simulator, gain = 100, full size = 1936 x 1216, no dark, no defect map, pixel size = 5.9 um\n\
Exposure = 2000 ms\n";
    let pointing = "RA = 6.00 hr, Dec = 20.0 deg, Hour angle = -1.25 hr, Pier side = East, Rotator pos = N/A, Alt = 45.3 deg, Az = 120.7 deg\n\
Lock position = 968.123, 607.456, Star position = 968.200, 607.500, HFD = 2.34 px\n";
    format!(
        "PHD2 version InternalGuider [Linux], Log version 2.5. Log enabled at 2026-09-23 21:30:00\n\
\n\
Calibration Begins at 2026-09-23 21:30:10\n\
{settings}\
Mount = Simulated mount, Calibration Step = 750 ms, Calibration Distance = 25 px, Assume orthogonal axes = no\n\
RA Guide Speed = 7.5 a-s/s, Dec Guide Speed = 7.5 a-s/s\n\
{pointing}\
Direction,Step,dx,dy,x,y,Dist\n\
West,1,1.234,-0.567,969.357,606.889,1.358\n\
West calibration complete. Angle = 30.0 deg, Rate = 4.500 px/sec, Parity = Even\n\
INFO: STAR LOST during calibration, Mass= 12, SNR= 2.50, Error= 2, Status=Star lost - low SNR\n\
Calibration complete, mount = Simulated mount.\n\
\n\
Guiding Begins at 2026-09-23 21:31:00\n\
{settings}\
Mount = Simulated mount, connected, guiding enabled, xAngle = 30.0, xRate = 4.500, yAngle = 120.0, yRate = 4.900, parity = Even/Odd\n\
Norm rates RA = 7.2\"/s @ dec 0, Dec = 7.4\"/s; ortho.err. = 0.4 deg\n\
X guide algorithm = Hysteresis, Hysteresis = 0.100, Aggression = 0.700, Minimum move = 0.150\n\
Y guide algorithm = Resist Switch, Minimum move = 0.150 Aggression = 100% FastSwitch = enabled\n\
Backlash comp = disabled, pulse = 450 ms\n\
Max RA duration = 2500, Max DEC duration = 2500, DEC guide mode = Auto\n\
RA Guide Speed = 7.5 a-s/s, Dec Guide Speed = 7.5 a-s/s, Cal Dec = 20.0, Last Cal Issue = None, Timestamp = 2026-09-23 21:30:40\n\
{pointing}\
Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance,RADuration,RADirection,DECDuration,DECDirection,XStep,YStep,StarMass,SNR,ErrorCode\n\
1,2.100,\"Mount\",0.512,-0.221,0.300,0.450,0.210,0.450,47,E,92,N,,,12345,45.67,0\n\
2,4.200,\"Mount\",0.010,0.020,0.015,-0.012,0.000,0.000,0,,0,,,,12001,44.10,0\n\
3,6.300,\"DROP\",,,,,,,,,,,,,11,1.20,2,\"Star lost - low SNR\"\n\
INFO: DITHER by 1.500, -2.250, new lock pos = 969.623, 605.206\n\
INFO: SETTLING STATE CHANGE, Settling started\n\
INFO: Server received PAUSE\n\
INFO: Guiding parameter change, Exposure = 2000 ms\n\
Guiding Ends at 2026-09-23 21:33:00\n\
\n\
Log Summary: calcnt:1 gcnt:1 gdur:120 gacnt:0\n\
Log closed at 2026-09-23 21:33:30\n"
    )
}

fn phd2_sample() -> String {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/phd2-sample-guidelog.txt"
    ))
    .expect("sample log")
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
#[allow(clippy::too_many_lines, reason = "one walk through a whole session")]
fn parses_the_guiding_log_golden_session() {
    let log = parse_guide_log(&golden());
    assert_eq!(log.skipped_lines, 0);
    assert_eq!(log.sessions.len(), 1);
    let session = &log.sessions[0];
    assert_eq!(session.app_version.as_deref(), Some("InternalGuider"));
    assert_eq!(session.os.as_deref(), Some("Linux"));
    assert_eq!(session.log_version.as_deref(), Some("2.5"));
    assert_eq!(session.enabled_at, Some(date(2026, 9, 23).at(21, 30, 0, 0)));
    assert_eq!(session.closed_at, Some(date(2026, 9, 23).at(21, 33, 30, 0)));
    assert_eq!(session.sections.len(), 2);

    let cal = &session.sections[0];
    assert_eq!(cal.kind, GuideLogSectionKind::Calibration);
    assert!(cal.complete);
    assert_eq!(cal.started_at, Some(date(2026, 9, 23).at(21, 30, 10, 0)));
    assert_eq!(cal.header.equipment_profile.as_deref(), Some("Sim profile"));
    assert_eq!(cal.header.pixel_scale_arcsec, Some(1.51));
    assert_eq!(cal.header.calibration_step_ms, Some(750.0));
    assert_eq!(cal.header.mount.as_deref(), Some("Simulated mount"));
    assert_eq!(cal.header.camera.as_deref(), Some("Simulator"));
    assert_eq!(cal.calibration_steps.len(), 1);
    let step = &cal.calibration_steps[0];
    assert_eq!((step.direction.as_str(), step.step), ("West", 1));
    assert!(close(step.dx, 1.234) && close(step.distance, 1.358));
    assert_eq!(cal.calibration_results.len(), 1);
    assert_eq!(cal.calibration_results[0].angle_deg, Some(30.0));
    assert_eq!(cal.calibration_results[0].rate_px_per_s, Some(4.5));
    assert_eq!(cal.calibration_results[0].parity.as_deref(), Some("Even"));
    assert_eq!(cal.events.len(), 1);
    assert_eq!(cal.events[0].kind, GuideLogEventKind::StarLost);
    assert_eq!(
        cal.outcome.as_deref(),
        Some("Calibration complete, mount = Simulated mount.")
    );
    assert!(cal.stats.is_none());

    let g = &session.sections[1];
    assert_eq!(g.kind, GuideLogSectionKind::Guiding);
    assert!(g.complete);
    assert_eq!(g.started_at, Some(date(2026, 9, 23).at(21, 31, 0, 0)));
    assert_eq!(g.ended_at, Some(date(2026, 9, 23).at(21, 33, 0, 0)));
    let h = &g.header;
    assert_eq!(h.binning, Some(1));
    assert_eq!(h.focal_length_mm, Some(800.0));
    assert_eq!(h.exposure_ms, Some(2000.0));
    assert_eq!(h.dec_guide_mode.as_deref(), Some("Auto"));
    assert_eq!(h.max_ra_duration_ms, Some(2500.0));
    assert_eq!(h.ra_hours, Some(6.0));
    assert_eq!(h.dec_deg, Some(20.0));
    assert_eq!(h.hour_angle_hours, Some(-1.25));
    assert_eq!(h.pier_side.as_deref(), Some("East"));
    assert_eq!(h.altitude_deg, Some(45.3));
    assert_eq!(h.azimuth_deg, Some(120.7));
    assert_eq!(h.lock_position, Some((968.123, 607.456)));
    assert_eq!(h.star_position, Some((968.2, 607.5)));
    assert_eq!(h.hfd_px, Some(2.34));
    let x = h.x_algorithm.as_ref().expect("x algorithm");
    assert_eq!(x.name, "Hysteresis");
    assert_eq!(x.params.len(), 3);
    assert_eq!(x.params[1], ("Aggression".into(), "0.700".into()));
    let y = h.y_algorithm.as_ref().expect("y algorithm");
    assert_eq!(y.name, "Resist Switch");
    assert_eq!(y.params[2], ("FastSwitch".into(), "enabled".into()));

    assert_eq!(g.samples.len(), 3);
    let s1 = &g.samples[0];
    assert_eq!((s1.frame, s1.time_s), (1, 2.1));
    assert_eq!(s1.ra_raw_px, Some(0.3));
    assert_eq!(s1.dec_raw_px, Some(0.45));
    assert_eq!(s1.ra_guide_px, Some(0.21));
    assert_eq!(
        (s1.ra_duration_ms, s1.ra_direction),
        (47, Some(GuideDirection::East))
    );
    assert_eq!(
        (s1.dec_duration_ms, s1.dec_direction),
        (92, Some(GuideDirection::North))
    );
    assert_eq!(s1.star_mass, Some(12345.0));
    assert_eq!(s1.snr, Some(45.67));
    assert_eq!(s1.error_code, Some(0));
    assert_eq!(s1.hfd_px, None);
    assert!(!s1.dropped && !s1.settling);
    assert_eq!(g.samples[1].ra_direction, None);
    let drop = &g.samples[2];
    assert!(drop.dropped);
    assert_eq!(drop.error_code, Some(2));
    assert_eq!(drop.error_text.as_deref(), Some("Star lost - low SNR"));

    let kinds: Vec<_> = g.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            GuideLogEventKind::Dither,
            GuideLogEventKind::SettleBegin,
            GuideLogEventKind::ServerCommand,
            GuideLogEventKind::ParameterChange
        ]
    );
    assert_eq!(g.events[0].dither, Some((1.5, -2.25)));
    assert_eq!(g.events[0].after_frame, Some(3));
    assert!(close(g.events[0].time_s, 6.3));

    let stats = g.stats.as_ref().expect("stats");
    assert_eq!(stats.guide_frames, 2);
    assert_eq!(stats.dropped_frames, 1);
    assert_eq!(stats.dithers, 1);
    assert!(stats.pixel_scale_known);
    assert!(close(stats.duration_s, 6.3));
    // population sigma of [0.3, 0.015] and [0.45, -0.012]
    assert!(close(stats.block.rms_ra_px, 0.1425));
    assert!(close(stats.block.rms_dec_px, 0.231));
    assert!(close(stats.block.rms_ra_arcsec, 0.1425 * 1.51));
    assert!(close(stats.block.peak_ra_px, 0.3));
    assert!(close(stats.block.peak_dec_px, 0.45));
    assert_eq!(stats.star_mass_avg, Some(12173.0));
}

#[test]
fn parses_a_real_phd2_log() {
    let text = phd2_sample();
    let log = parse_guide_log(&text);
    assert_eq!(log.skipped_lines, 0);
    assert_eq!(log.sessions.len(), 1);
    let session = &log.sessions[0];
    assert_eq!(session.app_version.as_deref(), Some("2.6.14"));
    assert_eq!(session.os.as_deref(), Some("Windows"));
    assert_eq!(session.events.len(), 1);
    assert_eq!(session.events[0].kind, GuideLogEventKind::ParameterChange);
    assert_eq!(session.sections.len(), 1);
    let g = &session.sections[0];
    assert!(g.complete);
    assert_eq!(g.header.pixel_scale_arcsec, Some(1.55));
    assert_eq!(g.header.camera.as_deref(), Some("Simulator"));
    assert_eq!(g.header.mount.as_deref(), Some("On Camera"));
    assert_eq!(g.header.ra_hours, None);
    assert_eq!(g.header.dec_deg, None);
    assert_eq!(g.header.pier_side.as_deref(), Some("Unknown"));
    assert_eq!(g.samples.len(), 21);
    assert!(g.samples[..20].iter().all(|s| s.settling));
    assert!(!g.samples[20].settling);
    assert_eq!(g.samples[10].dec_direction, Some(GuideDirection::North));
    assert_eq!(g.samples[10].dec_duration_ms, 601);
    let dithers: Vec<_> = g.events.iter().filter_map(|e| e.dither).collect();
    assert_eq!(dithers, [(-1.203, 2.913)]);
    assert_eq!(g.events.len(), 6);
    let stats = g.stats.as_ref().expect("stats");
    assert_eq!(stats.guide_frames, 21);
    assert_eq!(stats.settling_frames, 20);
    assert_eq!(stats.block.included_frames, 1);
    assert!(close(stats.block.rms_ra_px, 0.0));
    assert!(close(stats.block.peak_ra_px, 0.411));
}

#[test]
fn crlf_equals_lf() {
    let lf = phd2_sample();
    let crlf = lf.replace('\n', "\r\n");
    assert_eq!(parse_guide_log(&lf), parse_guide_log(&crlf));
    assert_eq!(
        parse_guide_log(&golden().replace('\n', "\r\n")),
        parse_guide_log(&golden())
    );
}

#[test]
fn tolerates_truncation_unknown_lines_and_mixed_sessions() {
    // a file cut off in the middle of a row, with an unknown INFO line and garbage
    let text = phd2_sample();
    let cut = text.find("21,25.732,\"Mount\",-0.411").expect("row") + 20;
    let truncated = format!(
        "{}\nINFO: Something new happened\nthis is not a log line\n",
        &text[..cut]
    );
    let log = parse_guide_log(&truncated);
    assert_eq!(log.sessions.len(), 1);
    let g = &log.sessions[0].sections[0];
    assert!(!g.complete);
    assert_eq!(g.ended_at, None);
    assert_eq!(g.samples.len(), 20, "the truncated row is skipped");
    assert_eq!(log.skipped_lines, 2);
    assert_eq!(
        g.events.last().map(|e| e.kind),
        Some(GuideLogEventKind::Info)
    );

    // two sessions in one file (PHD2 appends to the same file after a restart), plus a log
    // that starts without the session line
    let mixed = format!("{}{}", golden(), phd2_sample());
    let log = parse_guide_log(&mixed);
    assert_eq!(log.sessions.len(), 2);
    assert_eq!(log.sessions[0].sections.len(), 2);
    assert_eq!(log.sessions[1].sections.len(), 1);

    let headless = &golden()[golden().find("Guiding Begins").expect("guiding")..];
    let log = parse_guide_log(headless);
    assert_eq!(log.sessions.len(), 1);
    assert_eq!(log.sessions[0].app_version, None);
    assert_eq!(log.sessions[0].sections.len(), 1);
    assert_eq!(log.sessions[0].sections[0].samples.len(), 3);

    assert_eq!(parse_guide_log("").sessions.len(), 0);
}

#[test]
fn hfd_column_and_ao_rows() {
    let text = "Guiding Begins at 2026-01-01 20:00:00\n\
Pixel scale = unspecified, Binning = 2, Focal length = unspecified\n\
Frame,Time,mount,dx,dy,RARawDistance,DECRawDistance,RAGuideDistance,DECGuideDistance,RADuration,RADirection,DECDuration,DECDirection,XStep,YStep,StarMass,SNR,HFD,ErrorCode\n\
1,1.0,\"AO\",0.1,0.1,0.1,0.1,0.1,0.1,0,,0,,1,1,100,10.00,2.10,0\n\
1,1.0,\"Mount\",0.1,0.1,0.1,-0.2,0.1,0.0,20,W,0,,,,100,10.00,2.10,0\n";
    let log = parse_guide_log(text);
    let g = &log.sessions[0].sections[0];
    assert_eq!(g.header.pixel_scale_arcsec, None);
    assert_eq!(g.header.binning, Some(2));
    assert_eq!(g.samples.len(), 1);
    assert_eq!(g.samples[0].hfd_px, Some(2.1));
    assert_eq!(g.samples[0].ra_direction, Some(GuideDirection::West));
    assert_eq!(log.skipped_lines, 1, "the AO row is not a mount row");
    assert!(!g.stats.as_ref().expect("stats").pixel_scale_known);
}
