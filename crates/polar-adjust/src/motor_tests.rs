// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/AxisEngagementStateTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/FineNudgeBacklashTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/SharedRelativeMoveContractTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/UniversalPolarAlignmentVMBacklashTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/UniversalPolarAlignmentDefaultsTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/SerialLinkRecoveryTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaWireIntegrationTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaStopCommandTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaHomePositionTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaMicrostepTest.cs (value on the wire)
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaControllerAlignsTest.cs (parameters)

//! The adjusters against a scripted controller.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceResult, ErrorKind};

use crate::adjuster::{AdjusterKind, Axis, Direction, MoveOutcome, PolarAdjuster};
use crate::engagement::EngagementState;
use crate::fake::{Fake, Motion, timing};
use crate::motor::MotorAdjuster;
use crate::oapa::{CalibrationRequest, SelfAligning};
use crate::settings::{AdjusterSettings, BacklashMode, ParameterSource};
use crate::wire::Timing;

pub(crate) fn build(
    kind: AdjusterKind,
    fake: &Fake,
    settings: &AdjusterSettings,
    timing: Timing,
    engagement: EngagementState,
) -> Arc<MotorAdjuster> {
    let family = match kind {
        AdjusterKind::AvalonUpa => &crate::avalon::FAMILY,
        AdjusterKind::Oapa => &crate::oapa::FAMILY,
        AdjusterKind::Aapa => &crate::aapa::FAMILY,
        AdjusterKind::MlastroRpa => unreachable!(),
    };
    let opener = fake.opener();
    let adjuster =
        MotorAdjuster::with_opener(family, "fake".into(), opener, timing, settings, engagement);
    Arc::new(adjuster.unwrap())
}

/// Ten steps per unit on both axes.
pub(crate) fn settings(kind: AdjusterKind) -> AdjusterSettings {
    let mut settings = AdjusterSettings::defaults(kind);
    settings.azimuth.steps_per_unit = 10.0;
    settings.altitude.steps_per_unit = 10.0;
    settings.oapa.azimuth.factor_source = ParameterSource::Calibrated;
    settings.oapa.altitude.factor_source = ParameterSource::Calibrated;
    settings
}

/// Connected, with the log of the connection cleared.
pub(crate) async fn connected(kind: AdjusterKind, fake: &Fake) -> Arc<MotorAdjuster> {
    let adjuster = build(
        kind,
        fake,
        &settings(kind),
        timing(),
        EngagementState::default(),
    );
    adjuster.connect().await.unwrap();
    fake.take_commands();
    adjuster
}

async fn upa(fake: &Fake, azimuth_play: f64) -> Arc<MotorAdjuster> {
    let adjuster = connected(AdjusterKind::AvalonUpa, fake).await;
    let mut settings = adjuster.settings();
    settings.azimuth.backlash = azimuth_play;
    adjuster.apply_settings(settings).await.unwrap();
    adjuster
}

async fn oapa(fake: &Fake) -> Arc<MotorAdjuster> {
    connected(AdjusterKind::Oapa, fake).await
}

async fn nudge(adjuster: &MotorAdjuster, axis: Axis, amount: f64) -> DeviceResult<MoveOutcome> {
    adjuster.nudge(adjuster.permit(), axis, amount).await
}

fn moves_anything(commands: &[String]) -> bool {
    let starts = ["$J", "$E", "$C", "$H"];
    commands
        .iter()
        .any(|command| starts.iter().any(|start| command.starts_with(start)))
}

// ----- Connection -----

#[tokio::test(start_paused = true)]
async fn connecting_identifies_configures_and_moves_nothing() {
    let fake = Fake::new();
    let mut stored = settings(AdjusterKind::Oapa);
    stored.oapa.azimuth.hold_percent = 40;
    stored.oapa.altitude.run_current_ma = 1200;
    let adjuster = build(
        AdjusterKind::Oapa,
        &fake,
        &stored,
        timing(),
        EngagementState::default(),
    );
    assert!(!adjuster.is_connected());
    assert_eq!(fake.script().log, [""; 0]);
    let identity = adjuster.connect().await.unwrap();
    assert_eq!(identity.firmware.as_deref(), Some("1.3.3"));
    assert_eq!(identity.protocol, 1);
    assert!((identity.move_cap_limit - 180.0).abs() < 1e-9);
    assert_eq!(identity.warning, None);
    assert_eq!(
        fake.take_commands(),
        [
            "$P?",
            "$M?",
            "SX16",
            "SY16",
            "CX600",
            "HX40",
            "CY1200",
            "HY50",
            "$F=10,10",
            "$B=X,F,0,0",
            "$B=Y,F,0,0",
            "$M=30"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn the_upa_gets_only_status_questions_on_connect() {
    let fake = Fake::new();
    let kind = AdjusterKind::AvalonUpa;
    let adjuster = build(
        kind,
        &fake,
        &settings(kind),
        timing(),
        EngagementState::default(),
    );
    adjuster.connect().await.unwrap();
    assert!(fake.script().log.iter().all(|line| line == "?"));
    assert!(adjuster.self_aligning().is_none());
}

#[tokio::test(start_paused = true)]
async fn old_firmware_connects_for_hand_moves_only() {
    let fake = Fake::new();
    fake.script().protocol = "ok";
    let kind = AdjusterKind::Oapa;
    let adjuster = build(
        kind,
        &fake,
        &settings(kind),
        timing(),
        EngagementState::default(),
    );
    let identity = adjuster.connect().await.unwrap();
    assert_eq!(identity.protocol, 0);
    assert!(identity.warning.is_some());
    let commands = fake.take_commands();
    assert!(!commands.iter().any(|command| command.starts_with("$F")));
    assert!(!adjuster.capabilities().self_aligning);
    let refused = adjuster.forward_error(adjuster.permit(), 1.0, 1.0).await;
    assert_eq!(refused.unwrap_err().kind, ErrorKind::NotSupported);
    nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap();
    assert_eq!(fake.take_commands(), ["$J=G91G21X10F1000"]);
}

#[tokio::test(start_paused = true)]
async fn a_silent_port_is_not_an_adjuster() {
    let fake = Fake::new();
    fake.script().hold = Some("?");
    let kind = AdjusterKind::Oapa;
    let adjuster = build(
        kind,
        &fake,
        &settings(kind),
        timing(),
        EngagementState::default(),
    );
    assert_eq!(
        adjuster.connect().await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(!adjuster.is_connected());
}

#[tokio::test(start_paused = true)]
async fn the_upa_uses_its_factory_speed_and_ratios() {
    let fake = Fake::new();
    let kind = AdjusterKind::AvalonUpa;
    let defaults = AdjusterSettings::defaults(kind);
    let adjuster = build(kind, &fake, &defaults, timing(), EngagementState::default());
    adjuster.connect().await.unwrap();
    fake.take_commands();
    nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap();
    nudge(&adjuster, Axis::Altitude, 1.0).await.unwrap();
    assert_eq!(
        fake.take_commands(),
        ["$J=G91G21X2F700", "$J=G91G21Y22F700"]
    );
}

// ----- Moves and backlash -----

#[tokio::test(start_paused = true)]
async fn a_positive_upa_nudge_is_the_move_alone() {
    let fake = Fake::new();
    let adjuster = upa(&fake, 3.0).await;
    nudge(&adjuster, Axis::Azimuth, 15.0).await.unwrap();
    assert_eq!(fake.take_commands(), ["$J=G91G21X150F700"]);
}

#[tokio::test(start_paused = true)]
async fn a_negative_upa_nudge_of_any_size_is_followed_by_the_overtravel_pair() {
    let fake = Fake::new();
    let adjuster = upa(&fake, 3.0).await;
    for (amount, steps) in [(-10.0, "-100"), (-0.5, "-5")] {
        nudge(&adjuster, Axis::Azimuth, 15.0).await.unwrap();
        fake.take_commands();
        nudge(&adjuster, Axis::Azimuth, amount).await.unwrap();
        assert_eq!(
            fake.take_commands(),
            [
                format!("$J=G91G21X{steps}F700"),
                "$J=G91G21X-30F700".into(),
                "$J=G91G21X30F700".into()
            ]
        );
    }
}

#[tokio::test(start_paused = true)]
async fn the_upa_altitude_and_an_axis_without_play_are_never_compensated() {
    let fake = Fake::new();
    let adjuster = upa(&fake, 3.0).await;
    nudge(&adjuster, Axis::Altitude, 15.0).await.unwrap();
    nudge(&adjuster, Axis::Altitude, -10.0).await.unwrap();
    assert_eq!(
        fake.take_commands(),
        ["$J=G91G21Y150F700", "$J=G91G21Y-100F700"]
    );
    let fake = Fake::new();
    let adjuster = upa(&fake, 0.0).await;
    nudge(&adjuster, Axis::Azimuth, -10.0).await.unwrap();
    assert_eq!(fake.take_commands(), ["$J=G91G21X-100F700"]);
}

#[tokio::test(start_paused = true)]
async fn oapa_hand_moves_are_plain_because_the_controller_owns_the_play() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    let mut edit = adjuster.settings();
    edit.azimuth.backlash = 3.0;
    edit.altitude.backlash = 5.0;
    adjuster.apply_settings(edit).await.unwrap();
    fake.take_commands();
    for axis in [Axis::Azimuth, Axis::Altitude] {
        nudge(&adjuster, axis, 15.0).await.unwrap();
        nudge(&adjuster, axis, -15.0).await.unwrap();
    }
    assert_eq!(
        fake.take_commands(),
        [
            "$J=G91G21X150F1000",
            "$J=G91G21X-150F1000",
            "$J=G91G21Y150F1000",
            "$J=G91G21Y-150F1000"
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_reversed_axis_turns_the_other_way() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    let mut edit = adjuster.settings();
    edit.altitude.reversed = true;
    adjuster.apply_settings(edit).await.unwrap();
    fake.take_commands();
    nudge(&adjuster, Axis::Altitude, 2.0).await.unwrap();
    assert_eq!(fake.take_commands(), ["$J=G91G21Y-20F1000"]);
}

#[tokio::test(start_paused = true)]
async fn a_fraction_of_a_step_ends_at_the_whole_step_the_firmware_reaches() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().motion = Motion::Short(15.0);
    let outcome = nudge(&adjuster, Axis::Azimuth, 1.53).await.unwrap();
    assert_eq!(outcome, MoveOutcome::Reached);
    assert_eq!(fake.take_commands(), ["$J=G91G21X15.3F1000"]);
}

#[tokio::test(start_paused = true)]
async fn idle_short_of_the_target_ends_the_move_early() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().motion = Motion::Short(7.0);
    let outcome = nudge(&adjuster, Axis::Azimuth, 1.5).await.unwrap();
    assert_eq!(outcome, MoveOutcome::EndedEarly);
}

#[tokio::test(start_paused = true)]
async fn a_stalled_motor_is_an_error_and_is_stopped() {
    for (kind, stop) in [(AdjusterKind::Oapa, "!"), (AdjusterKind::AvalonUpa, "0x85")] {
        let fake = Fake::new();
        let adjuster = connected(kind, &fake).await;
        fake.script().motion = Motion::Stuck;
        let permit = adjuster.permit();
        let error = nudge(&adjuster, Axis::Azimuth, 1.5).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Timeout);
        assert!(error.to_string().contains("stuck"), "{error}");
        assert_eq!(fake.take_commands().last().unwrap(), stop);
        assert_eq!(adjuster.permit(), permit, "a run may go on");
    }
}

#[tokio::test(start_paused = true)]
async fn hand_moves_are_limited_and_zero_sends_nothing() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    let permit = adjuster.permit();
    for amount in [30.5, -31.0, f64::NAN, f64::INFINITY] {
        let refused = adjuster.move_relative(permit, Axis::Azimuth, amount).await;
        assert_eq!(refused.unwrap_err().kind, ErrorKind::InvalidArgument);
    }
    let zero = adjuster.move_relative(permit, Axis::Azimuth, 0.0).await;
    assert_eq!(zero.unwrap(), MoveOutcome::Reached);
    assert_eq!(fake.take_commands(), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_new_adjuster_inherits_the_engagement_of_the_mechanism() {
    let kind = AdjusterKind::Oapa;
    let state = EngagementState::default();
    let build = || build(kind, &Fake::new(), &settings(kind), timing(), state.clone());
    let panel = build();
    panel.connect().await.unwrap();
    nudge(&panel, Axis::Altitude, -10.0).await.unwrap();
    let fresh = build();
    fresh.connect().await.unwrap();
    assert_eq!(
        fresh.status().await.unwrap().engaged,
        [Direction::Positive, Direction::Negative]
    );
}

// ----- Stop -----

#[tokio::test]
async fn a_stop_overtakes_a_reply_that_is_awaited() {
    let fake = Fake::new();
    let kind = AdjusterKind::Oapa;
    let slow = Timing {
        reply: Duration::from_secs(20),
        ..timing()
    };
    let adjuster = build(
        kind,
        &fake,
        &settings(kind),
        slow,
        EngagementState::default(),
    );
    adjuster.connect().await.unwrap();
    fake.script().hold = Some("$J");
    fake.script().motion = Motion::Stuck;
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { nudge(&adjuster, Axis::Azimuth, 5.0).await }
    });
    fake.received("$J").await;
    let began = Instant::now();
    adjuster.stop().await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(10));
    let error = moving.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(fake.take_commands().last().unwrap(), "!");
}

#[tokio::test(start_paused = true)]
async fn nothing_moves_after_a_stop_until_it_is_asked_anew() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    let old = adjuster.permit();
    adjuster.stop().await.unwrap();
    assert_eq!(fake.take_commands(), ["!"]);
    let refused = adjuster.move_relative(old, Axis::Azimuth, 1.0).await;
    assert_eq!(refused.unwrap_err().kind, ErrorKind::Cancelled);
    for refused in [
        adjuster.forward_error(old, 1.0, 1.0).await,
        adjuster
            .request_calibration(old, CalibrationRequest::Only)
            .await,
    ] {
        assert_eq!(refused.unwrap_err().kind, ErrorKind::Cancelled);
    }
    assert!(!moves_anything(&fake.take_commands()));
    nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap();
    assert!(moves_anything(&fake.take_commands()));
}

#[tokio::test(start_paused = true)]
async fn a_dropped_move_stops_the_axes_and_the_compensation_never_runs() {
    let fake = Fake::new();
    let adjuster = upa(&fake, 3.0).await;
    fake.script().motion = Motion::Creep(0.5);
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { nudge(&adjuster, Axis::Azimuth, -9.0).await }
    });
    fake.received("$J").await;
    moving.abort();
    assert!(moving.await.unwrap_err().is_cancelled());
    fake.received("0x85").await;
    assert_eq!(fake.take_commands(), ["$J=G91G21X-90F700", "0x85"]);
}

#[tokio::test(start_paused = true)]
async fn a_stop_that_does_not_arrive_says_so() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().die_on = Some("!");
    fake.script().revive_on = usize::MAX;
    let error = adjuster.stop().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-stop-failed");
    assert_eq!(fake.take_commands(), ["!"]);
}

#[tokio::test(start_paused = true)]
async fn a_stop_over_a_dropped_link_goes_out_when_the_link_is_back() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().die_on = Some("!");
    adjuster.stop().await.unwrap();
    assert_eq!(fake.take_commands(), ["!", "!"]);
}

#[tokio::test(start_paused = true)]
async fn disconnecting_ends_the_run_of_the_controller() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    adjuster
        .forward_error(adjuster.permit(), 5.0, 5.0)
        .await
        .unwrap();
    let busy = nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(busy.kind, ErrorKind::Busy);
    fake.take_commands();
    adjuster.disconnect().await.unwrap();
    assert_eq!(fake.take_commands(), ["!", "$A=0"]);
    assert!(!adjuster.is_connected());
    let error = nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotConnected);
}

#[tokio::test(start_paused = true)]
async fn dropping_the_adjuster_ends_the_run_of_the_controller() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    adjuster
        .forward_error(adjuster.permit(), 5.0, 5.0)
        .await
        .unwrap();
    fake.take_commands();
    drop(adjuster);
    fake.received("$A=0").await;
}

// ----- Link recovery -----

#[tokio::test(start_paused = true)]
async fn a_dropout_during_a_move_is_bridged_and_the_move_completes() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().motion = Motion::Creep(40.0);
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { nudge(&adjuster, Axis::Azimuth, 10.0).await }
    });
    fake.received("$J").await;
    fake.script().die_on = Some("?");
    assert_eq!(moving.await.unwrap().unwrap(), MoveOutcome::Reached);
    assert_eq!(fake.script().reopen_calls, 1);
    assert_eq!(fake.take_commands(), ["$J=G91G21X100F1000"]);
    // The board may have restarted: it gets its configuration before it moves again.
    nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap();
    let commands = fake.take_commands();
    assert_eq!(commands.first().unwrap(), "SX16");
    assert_eq!(commands.last().unwrap(), "$J=G91G21X10F1000");
}

#[tokio::test(start_paused = true)]
async fn a_link_that_stays_dead_is_an_error_after_three_attempts() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().die_on = Some("?");
    fake.script().revive_on = usize::MAX;
    let error = adjuster.status().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(fake.script().reopen_calls, 3);
    assert!(!adjuster.is_connected());
}

#[tokio::test(start_paused = true)]
async fn a_jog_is_not_sent_twice_when_the_link_drops_with_it() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().die_on = Some("$J");
    let error = nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(fake.take_commands(), ["$J=G91G21X10F1000", "!"]);
}

#[tokio::test(start_paused = true)]
async fn a_lost_upa_is_an_error() {
    let fake = Fake::new();
    let kind = AdjusterKind::AvalonUpa;
    let timing = Timing {
        reopen: Vec::new(),
        ..timing()
    };
    let adjuster = build(
        kind,
        &fake,
        &settings(kind),
        timing,
        EngagementState::default(),
    );
    adjuster.connect().await.unwrap();
    fake.script().die_on = Some("$J");
    let error = nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert!(!adjuster.is_connected());
    adjuster.connect().await.unwrap();
    nudge(&adjuster, Axis::Azimuth, 1.0).await.unwrap();
}

// ----- Home -----

#[tokio::test(start_paused = true)]
async fn home_is_a_place_of_the_controller_whatever_the_factor() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    let missing = adjuster.go_home(adjuster.permit()).await.unwrap_err();
    assert_eq!(missing.kind, ErrorKind::Conflict);
    fake.script().position = [200.0, 300.0];
    assert_eq!(adjuster.set_home().await.unwrap(), [20.0, 30.0]);
    let mut edit = adjuster.settings();
    edit.azimuth.steps_per_unit = 20.0;
    edit.altitude.steps_per_unit = 30.0;
    adjuster.apply_settings(edit).await.unwrap();
    assert_eq!(adjuster.status().await.unwrap().home, Some([10.0, 10.0]));
    nudge(&adjuster, Axis::Azimuth, 5.0).await.unwrap();
    fake.take_commands();
    adjuster.go_home(adjuster.permit()).await.unwrap();
    assert_eq!(fake.script().position, [200.0, 300.0]);
    assert_eq!(fake.take_commands(), ["$J=G53X200F1000", "$J=G53Y300F1000"]);
}

#[tokio::test(start_paused = true)]
async fn home_does_not_survive_a_new_connection() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    adjuster.set_home().await.unwrap();
    adjuster.disconnect().await.unwrap();
    adjuster.connect().await.unwrap();
    assert_eq!(adjuster.status().await.unwrap().home, None);
}

#[tokio::test(start_paused = true)]
async fn settings_cannot_change_while_an_axis_moves() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    fake.script().motion = Motion::Stuck;
    fake.script().hold = Some("$J");
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { nudge(&adjuster, Axis::Azimuth, 5.0).await }
    });
    fake.received("$J").await;
    let before = adjuster.settings();
    let mut edit = before;
    edit.azimuth.steps_per_unit = 30.0;
    let refused = adjuster.apply_settings(edit).await.unwrap_err();
    assert_eq!(refused.kind, ErrorKind::Busy);
    assert_eq!(adjuster.settings(), before);
    adjuster.stop().await.unwrap();
    assert!(moving.await.unwrap().is_err());
}

// ----- Settings on the wire -----

#[tokio::test(start_paused = true)]
async fn changed_settings_reach_the_controller() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    let mut edit = adjuster.settings();
    edit.oapa.azimuth.microsteps = 8;
    edit.altitude.backlash = 4.0;
    edit.oapa.altitude.backlash_mode = BacklashMode::Soft;
    edit.oapa.move_cap = 250.0;
    let applied = adjuster.apply_settings(edit).await.unwrap();
    let commands = fake.take_commands();
    // Half the microsteps, half the steps per arcminute.
    for expected in ["SX8", "$F=5,10", "$B=Y,S,4,4", "$M=180"] {
        assert!(commands.iter().any(|command| command == expected));
    }
    assert!((applied.oapa.move_cap - 180.0).abs() < 1e-9);
    assert_eq!(adjuster.settings(), applied);
}

#[tokio::test(start_paused = true)]
async fn the_tolerance_is_sent_when_it_changes() {
    let fake = Fake::new();
    let adjuster = oapa(&fake).await;
    for tolerance in [0.5, 0.5, 0.0, f64::NAN, 1.0] {
        adjuster.sync_tolerance(tolerance).await.unwrap();
    }
    assert_eq!(fake.take_commands(), ["$T=0.5", "$T=1"]);
}
