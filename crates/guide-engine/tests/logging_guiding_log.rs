// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Logging/GuidingLogTests.cs

//! Port of `Logging/GuidingLogTests.cs`.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::calibration::calibration_data::{CalibrationData, GuideParity};
use ferrosky_guide_engine::core::directions::{DecGuideMode, GuideDirection, PierSide};
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::logging::guide_log_records::{
    GuideLogBacklash, GuideLogCalibrationDirection, GuideLogCalibrationSettings,
    GuideLogCalibrationStep, GuideLogCameraSettings, GuideLogFrameDropped, GuideLogGlobalSettings,
    GuideLogGuiderSettings, GuideLogHeader, GuideLogMountSettings, GuideLogNoiseReduction,
    GuideLogPointing, GuideLogStep,
};
use ferrosky_guide_engine::logging::guiding_log::{
    GuideLogAlgorithm, GuidingLog, GuidingLogOptions,
};
use ferrosky_guide_engine::simulation::VirtualClock;
use ferrosky_guide_engine::stars::star::StarFindResult;
use jiff::tz::TimeZone;

/// 2026-09-23T21:30:00Z
fn epoch() -> Time {
    Time::from_second(1_790_199_000).expect("epoch")
}

/// A writer the test can read back.
#[derive(Clone, Default)]
struct Text(Arc<Mutex<Vec<u8>>>);

impl Write for Text {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Text {
    fn get(&self) -> String {
        String::from_utf8(self.0.lock().expect("lock").clone()).expect("utf8")
    }
}

#[test]
fn pulse_model_setting_and_updates_are_logged() {
    use ferrosky_guide_engine::algorithms::pulse_model::{PulseModelValues, PulseResponseEstimate};
    use ferrosky_guide_engine::logging::guide_log_bridge::pulse_model_text;

    let (log, text, _) = create();
    log.enable_logging();
    let mut header = header();
    header.mount.as_mut().expect("mount").pulse_model = Some(true);
    log.guiding_started(&header);
    assert!(
        text.get().contains(
            "Backlash comp = disabled, pulse = 450 ms\nPulse model = on\nMax RA duration"
        )
    );

    let values = PulseModelValues {
        ra_effect: 1.15,
        dec_effect: 0.81,
        ra: Some(PulseResponseEstimate {
            effect: 1.14,
            effect_sigma: 0.012,
            reversal_loss_px: None,
            reversal_loss_sigma_px: None,
            windows: 48.2,
        }),
        dec: Some(PulseResponseEstimate {
            effect: 0.78,
            effect_sigma: 0.031,
            reversal_loss_px: Some(0.3),
            reversal_loss_sigma_px: Some(0.1),
            windows: 48.2,
        }),
    };
    assert_eq!(
        pulse_model_text(values),
        "Pulse model: RA pulses ×0.87 (effect 1.14 ± 0.01), Dec pulses ×1.23 (effect 0.78 ± 0.03), from 48 dithers"
    );
    assert_eq!(
        pulse_model_text(PulseModelValues::NEUTRAL),
        "Pulse model: RA pulses ×1.00 (learning), Dec pulses ×1.00 (learning), from 0 dithers"
    );
}

fn create() -> (GuidingLog, Text, Arc<VirtualClock>) {
    let clock = Arc::new(VirtualClock::new(Some(epoch())));
    let text = Text::default();
    let log = GuidingLog::new(
        text.clone(),
        clock.clone(),
        Some(GuidingLogOptions {
            time_zone: Some(TimeZone::UTC),
            ..GuidingLogOptions::default()
        }),
    );
    (log, text, clock)
}

fn header() -> GuideLogHeader {
    let cal = CalibrationData {
        x_angle: 30.0 * std::f64::consts::PI / 180.0,
        y_angle: 120.0 * std::f64::consts::PI / 180.0,
        x_rate: 0.0045,
        y_rate: 0.0049,
        declination: Some(20.0 * std::f64::consts::PI / 180.0),
        ra_guide_parity: GuideParity::Even,
        dec_guide_parity: GuideParity::Odd,
        pixel_scale: 1.51,
        ..CalibrationData::default()
    };

    GuideLogHeader {
        equipment_profile: "Sim profile".to_string(),
        global: GuideLogGlobalSettings {
            pixel_scale: Some(1.51),
            binning: 1,
            focal_length_mm: Some(800),
            ..GuideLogGlobalSettings::default()
        },
        guider: GuideLogGuiderSettings {
            search_region_px: 15,
            mass_change_threshold: Some(0.5),
            multi_star: true,
            star_list_size: 9,
        },
        camera: Some(GuideLogCameraSettings {
            name: "Simulator".to_string(),
            gain: Some(100),
            full_width: 1936,
            full_height: 1216,
            pixel_size_um: Some(5.86),
            ..GuideLogCameraSettings::default()
        }),
        exposure_ms: 2000,
        mount: Some(GuideLogMountSettings {
            name: "Simulated mount".to_string(),
            calibration: Some(cal),
            ortho_error_deg: Some(0.4),
            x_algorithm: GuideLogAlgorithm::hysteresis(0.1, 0.7, 0.15),
            y_algorithm: GuideLogAlgorithm::resist_switch(0.15, 1.0, true),
            backlash: Some(GuideLogBacklash {
                enabled: false,
                pulse_ms: 450,
                play_model: false,
            }),
            ra_guide_speed_arcsec_per_sec: Some(7.5205),
            dec_guide_speed_arcsec_per_sec: Some(7.5205),
            calibration_timestamp: "2026-09-23 21:30:40".to_string(),
            ..GuideLogMountSettings::default()
        }),
        calibration_settings: Some(GuideLogCalibrationSettings {
            step_ms: 750,
            distance_px: 25,
            assume_orthogonal: false,
        }),
        pointing: GuideLogPointing {
            ra_hours: Some(6.0),
            dec_deg: Some(20.0),
            hour_angle_hours: Some(-1.25),
            pier_side: PierSide::East,
            altitude_deg: Some(45.3),
            azimuth_deg: Some(120.7),
            ..GuideLogPointing::default()
        },
        lock_position: GuidePoint::new(968.123, 607.456),
        star_position: GuidePoint::new(968.2, 607.5),
        hfd: 2.34,
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "faithful port of one C# test")]
fn full_session_matches_phd2_golden_text() {
    let (log, text, clock) = create();
    let header = header();

    log.enable_logging();
    clock.advance(Duration::from_secs(10));
    log.start_calibration(&header);
    log.calibration_step(&GuideLogCalibrationStep {
        direction: GuideLogCalibrationDirection::West,
        step: 1,
        dx: 1.234,
        dy: -0.567,
        x: 969.357,
        y: 606.889,
        distance: 1.358,
    });
    log.calibration_direct_complete(
        "West",
        30.0 * std::f64::consts::PI / 180.0,
        0.0045,
        GuideParity::Even,
    );
    log.notify_star_lost(&GuideLogFrameDropped {
        star_mass: 12.4,
        snr: 2.5,
        error_code: GuidingLog::error_code(StarFindResult::LowSnr),
        status: GuidingLog::star_lost_status(StarFindResult::LowSnr).to_string(),
        ..GuideLogFrameDropped::default()
    });
    log.calibration_complete("Simulated mount");

    clock.advance_to(Duration::from_secs(60));
    log.guiding_started(&header);
    log.guide_step(&GuideLogStep {
        frame_number: 1,
        time_sec: 2.1,
        camera_dx: 0.512,
        camera_dy: -0.221,
        ra_raw_distance: 0.3,
        dec_raw_distance: 0.45,
        ra_guide_distance: 0.21,
        dec_guide_distance: 0.45,
        ra_duration_ms: 47,
        ra_direction: Some(GuideDirection::East),
        dec_duration_ms: 92,
        dec_direction: Some(GuideDirection::North),
        star_mass: 12345.2,
        snr: 45.67,
        error_code: 0,
    });
    log.guide_step(&GuideLogStep {
        frame_number: 2,
        time_sec: 4.2,
        camera_dx: 0.01,
        camera_dy: 0.02,
        ra_raw_distance: 0.015,
        dec_raw_distance: -0.012,
        ra_direction: Some(GuideDirection::West),
        star_mass: 12001.0,
        snr: 44.1,
        ..GuideLogStep::default()
    });
    log.notify_star_lost(&GuideLogFrameDropped {
        frame_number: 3,
        time_sec: 6.3,
        star_mass: 11.0,
        snr: 1.2,
        error_code: 2,
        status: "Star lost - low SNR".to_string(),
    });
    log.notify_guiding_dithered(1.5, -2.25, GuidePoint::new(969.623, 605.206));
    log.notify_settling_state_change(GuidingLog::SETTLING_STARTED);
    log.server_command("PAUSE");
    log.set_guiding_param("Exposure", "2000 ms");
    clock.advance_to(Duration::from_secs(180));
    log.guiding_stopped();
    log.notify_guiding_dithered(1.0, 1.0, GuidePoint::new(0.0, 0.0)); // ignored: not guiding
    clock.advance_to(Duration::from_secs(210));
    log.close();

    let settings = "Equipment Profile = Sim profile\n\
Dither = both axes, Dither scale = 1.000, Image noise reduction = none, Guide-frame time lapse = 0, Server disabled\n\
Pixel scale = 1.51 arc-sec/px, Binning = 1, Focal length = 800 mm\n\
Search region = 15 px, Star mass tolerance = 50.0%, Multi-star mode, list size = 9\n \
Camera = Simulator, gain = 100, full size = 1936 x 1216, no dark, no defect map, pixel size = 5.9 um\n\
Exposure = 2000 ms\n";
    let pointing = "RA = 6.00 hr, Dec = 20.0 deg, Hour angle = -1.25 hr, Pier side = East, Rotator pos = N/A, Alt = 45.3 deg, Az = 120.7 deg\n\
Lock position = 968.123, 607.456, Star position = 968.200, 607.500, HFD = 2.34 px\n";
    let expected = format!(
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
    );

    assert_eq!(text.get(), expected);
}

#[test]
fn uncalibrated_mount_and_unknown_pointing() {
    let (log, text, _) = create();
    log.enable_logging();
    log.guiding_started(&GuideLogHeader {
        equipment_profile: "P".to_string(),
        global: GuideLogGlobalSettings {
            dither_ra_only: true,
            noise_reduction: GuideLogNoiseReduction::Median3x3,
            ..GuideLogGlobalSettings::default()
        },
        guider: GuideLogGuiderSettings {
            mass_change_threshold: None,
            multi_star: false,
            ..GuideLogGuiderSettings::default()
        },
        mount: Some(GuideLogMountSettings {
            name: "M".to_string(),
            is_connected: false,
            dec_guide_mode: DecGuideMode::North,
            ..GuideLogMountSettings::default()
        }),
        pointing: GuideLogPointing {
            rotator_deg: Some(-10.0),
            ..GuideLogPointing::default()
        },
        ..GuideLogHeader::default()
    });

    let all = text.get();
    let lines: Vec<&str> = all.split('\n').collect();
    let has = |l: &str| assert!(lines.contains(&l), "missing line: {l}");
    has(
        "Dither = RA only, Dither scale = 1.000, Image noise reduction = 3x3 median, Guide-frame time lapse = 0, Server disabled",
    );
    has("Pixel scale = unspecified, Binning = 1, Focal length = unspecified");
    has("Search region = 15 px, Star mass tolerance disabled, Single-star mode");
    has("Mount = M, not connected, guiding enabled, not calibrated");
    has("X guide algorithm = None, ");
    has("Max RA duration = 2500, Max DEC duration = 2500, DEC guide mode = North");
    has(
        "RA Guide Speed = Unknown, Dec Guide Speed = Unknown, Cal Dec = Unknown, Last Cal Issue = None, Timestamp = ",
    );
    has(
        "RA/Dec = Unknown, Hour angle = Unknown, Pier side = Unknown, Rotator pos = 350.0, Alt = Unknown, Az = Unknown",
    );
    has("Lock position = 0.000, 0.000, Star position = 0.000, 0.000, HFD = 0.00 px");
    assert!(!lines.iter().any(|l| l.starts_with(" Camera")));
}

#[test]
fn nothing_is_written_while_disabled_and_info_needs_guiding() {
    let (log, text, _) = create();
    log.guide_step(&GuideLogStep::default());
    log.notify_settling_state_change("x");
    assert!(text.get().is_empty(), "no text");

    log.enable_logging();
    log.server_command("STOP");
    log.notify_set_lock_position(GuidePoint::new(1.0, 2.0));
    log.notify_manual_guide(GuideDirection::North, 100);
    assert_eq!(
        text.get().split('\n').count(),
        2,
        "only the version line and the trailing empty split"
    );

    log.guiding_started(&GuideLogHeader::default());
    log.notify_set_lock_position(GuidePoint::new(1.0, 2.0));
    log.notify_manual_guide(GuideDirection::North, 100);
    log.set_guiding_param_f64("Aggression", 0.7);
    log.set_guiding_param_bool("Fast switch", true);
    let t = text.get();
    assert!(t.contains("INFO: SET LOCK POSITION, new lock pos = 1.000, 2.000\n"));
    assert!(t.contains("INFO: Manual guide (Mount) North 100 ms\n"));
    assert!(t.contains("INFO: Guiding parameter change, Aggression = 0.70\n"));
    assert!(t.contains("INFO: Guiding parameter change, Fast switch = true\n"));

    log.disable_logging();
    assert!(
        text.get()
            .ends_with("\nLog disabled at 2026-09-23 21:30:00\n")
    );
}

#[test]
fn settings_changed_while_guiding_logs_only_the_lines_that_changed() {
    let (log, text, _) = create();
    log.enable_logging();
    let header = header();
    log.settings_changed(&header);
    assert!(
        !text.get().contains("Guiding parameter change"),
        "only while guiding"
    );

    log.guiding_started(&header);
    let written = text.get().len();
    log.settings_changed(&header);
    assert_eq!(text.get().len(), written, "nothing changed");

    let mut paced = header.clone();
    paced.exposure_ms = 2500;
    if let Some(m) = paced.mount.as_mut() {
        m.y_algorithm =
            GuideLogAlgorithm::new("Predictive", "Correction pace = 0.50, Minimum move = none");
    }
    log.settings_changed(&paced);
    let added = text.get()[written..].to_string();
    assert_eq!(
        added,
        "INFO: Guiding parameter change, Exposure = 2500 ms\n\
INFO: Guiding parameter change, Y guide algorithm = Predictive, Correction pace = 0.50, Minimum move = none\n"
    );

    log.settings_changed(&paced);
    assert_eq!(
        text.get().len(),
        written + added.len(),
        "a change is shown once"
    );
}

#[test]
fn algorithm_summaries_use_phd2_format() {
    assert_eq!(
        GuideLogAlgorithm::lowpass2(80.0, 0.2).summary,
        "Aggressiveness = 80.000, Minimum move = 0.200"
    );
    assert_eq!(
        GuideLogAlgorithm::lowpass(5.0, 0.2).summary,
        "Slope weight = 5.000, Minimum move = 0.200"
    );
    assert_eq!(
        GuideLogAlgorithm::resist_switch(0.2, 0.85, false).summary,
        "Minimum move = 0.200 Aggression = 85% FastSwitch = disabled"
    );
}

#[test]
fn file_name_follows_phd2_convention() {
    assert_eq!(
        GuidingLog::file_name(jiff::civil::date(2026, 9, 23).at(21, 30, 5, 0), 1),
        "InternalGuider_GuideLog_2026-09-23_213005.txt"
    );
    assert_eq!(
        GuidingLog::file_name(jiff::civil::date(2026, 1, 2).at(3, 4, 5, 0), 2),
        "InternalGuider_GuideLog_2_2026-01-02_030405.txt"
    );
}

#[test]
fn star_lost_status_strings() {
    assert_eq!(
        GuidingLog::star_lost_status(StarFindResult::MassChange),
        "Star lost - mass changed"
    );
    assert_eq!(
        GuidingLog::star_lost_status(StarFindResult::Error),
        "No star found"
    );
    assert_eq!(GuidingLog::error_code(StarFindResult::TooNearEdge), 6);
}
