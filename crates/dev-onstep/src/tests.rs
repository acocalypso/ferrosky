// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/OnStepX/FakeOnStepXPort.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/OnStepX/OnStepXTelescopeTest.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/OnStepX/OnStepXTransportTest.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/OnStepX/OnStepXCommandsTest.cs

//! The driver and its actor against a controller on a TCP port.

mod controller;
mod transport;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::clock::SystemClock;
use ferrosky_core::coords::{Epoch, Equatorial, PierSide, Site};
use ferrosky_core::error::{DeviceError, ErrorKind};
use ferrosky_core::kind::DeviceKind;
use ferrosky_core::units::Angle;
use ferrosky_equipment::{
    ActorCtx, DeviceDescriptor, GuideDirection, MountAxis, MountDriver, MountHandle, TrackingMode,
    spawn_mount,
};
use serde_json::{Map, Value, json};

use crate::motion::Timing;
use crate::mount::OnStepMount;
use crate::port::Address;
use controller::Controller;

const PATIENCE: Duration = Duration::from_secs(10);

fn timing() -> Timing {
    Timing {
        reply: Duration::from_millis(250),
        tracking_settle: Duration::from_millis(150),
        motion_start: Duration::from_millis(600),
        stop: Duration::from_secs(2),
        motion: Duration::from_secs(20),
        home_standstill: Duration::from_millis(300),
        lost: Duration::from_millis(300),
        reopen: Duration::from_millis(50),
    }
}

fn driver(controller: &Controller) -> OnStepMount {
    OnStepMount::with_timing(controller.address(), Arc::new(SystemClock), timing())
}

async fn connected(controller: &Controller) -> OnStepMount {
    let mut mount = driver(controller);
    mount.connect().await.unwrap();
    mount.status().await.unwrap();
    controller.forget_commands();
    mount
}

async fn actor(controller: &Controller) -> MountHandle {
    actor_of(controller, driver(controller)).await
}

async fn actor_of(controller: &Controller, driver: OnStepMount) -> MountHandle {
    let descriptor = DeviceDescriptor::new("onstep:test", "OnStep", "onstep", DeviceKind::Mount);
    let mut ctx = ActorCtx::new(DeviceKind::Mount, descriptor);
    ctx.poll_interval = Duration::from_millis(40);
    let handle = spawn_mount(driver, ctx);
    handle.connect(&CancellationToken::new()).await.unwrap();
    controller.forget_commands();
    handle
}

fn at(ra_hours: f64, dec: f64) -> Equatorial {
    Equatorial {
        ra: Angle::from_hours(ra_hours),
        dec: Angle::from_deg(dec),
        epoch: Epoch::JNow,
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < PATIENCE, "timed out: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Poll like the actor until the motion has ended.
async fn settle(mount: &mut OnStepMount) -> Result<(), DeviceError> {
    let start = Instant::now();
    while mount.status().await?.slewing {
        assert!(start.elapsed() < PATIENCE, "the motion never ended");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

// Handshake

#[tokio::test]
async fn connects_without_setting_time_or_site() {
    let controller = Controller::start();
    let mut mount = driver(&controller);
    mount.connect().await.unwrap();
    let status = mount.status().await.unwrap();
    assert!(!status.slewing && !status.tracking && !status.at_park);
    assert_eq!(status.pier_side, PierSide::West);
    assert_eq!(status.coordinates.epoch, Epoch::JNow);
    assert_eq!(status.guide_rate_ra_sidereal, Some(1.0));
    let written = controller.commands();
    assert_eq!(written[0], "\u{6}");
    assert!(
        !written.iter().any(|c| [":S", ":M", ":h", ":T", ":R"]
            .iter()
            .any(|p| c.starts_with(p))),
        "{written:?}"
    );
    let caps = mount.capabilities().await.unwrap();
    assert!(caps.can_slew && caps.can_park && !caps.can_slew_alt_az && !caps.can_set_pier_side);
    assert_eq!(caps.axis_rates.len(), 10);
    assert!((caps.axis_rates[9].max_deg_s - 3.5).abs() < 1e-9);
}

#[tokio::test]
async fn startup_garbage_is_cleared() {
    let controller = Controller::start();
    controller.answer("\u{6}", &[None, None]);
    controller.answer(":GVP#", &[Some("0")]);
    driver(&controller).connect().await.unwrap();
    assert_eq!(
        controller.commands()[..5],
        ["\u{6}", "\u{6}", ":GVP#", ":GVP#", "\u{6}"]
    );
}

#[tokio::test]
async fn refuses_other_devices() {
    for (command, reply, message) in [
        (":GVN#", "3.16#", "firmware"),
        (":GVP#", "10micron GM1000HPS#", "not an OnStep mount"),
    ] {
        let controller = Controller::start();
        controller.answer(command, &[Some(reply)]);
        let error = driver(&controller).connect().await.unwrap_err();
        assert!(error.message.contains(message), "{error}");
    }
    let silent = Controller::start();
    silent.mute(true);
    let mut mount = driver(&silent);
    let error = mount.connect().await.unwrap_err();
    assert!(error.message.contains("no OnStep controller answers"));
    let error = mount.status().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotConnected);
}

// Slews

#[tokio::test]
async fn a_slew_switches_tracking_on_and_arrives() {
    let controller = Controller::start();
    let mount = actor(&controller).await;
    mount
        .slew(at(8.5, 30.0), &CancellationToken::new())
        .await
        .unwrap();
    let status = mount.state().status.unwrap();
    assert!(!status.slewing && status.tracking);
    assert!((status.coordinates.ra.hours() - 8.5).abs() < 0.001);
    let commands = controller.commands();
    let place = |c: &str| commands.iter().position(|x| x == c).unwrap();
    assert!(place(":Te#") < place(":Sr08:30:00.0000#"));
    assert!(place(":Sr08:30:00.0000#") < place(":Sd+30*00:00.000#"));
    assert!(place(":Sd+30*00:00.000#") < place(":MS#"));
}

#[tokio::test]
async fn a_j2000_target_is_sent_of_date() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mut mount = connected(&controller).await;
    let target = Equatorial {
        epoch: Epoch::J2000,
        ..at(8.5, 30.0)
    };
    mount.slew_to(target).await.unwrap();
    // More than twenty years of precession.
    let sent = controller.commands();
    let ra = sent.iter().find(|c| c.starts_with(":Sr")).unwrap();
    assert!(ra.starts_with(":Sr08:31:"), "{ra}");
}

#[tokio::test]
async fn refused_gotos_fail_with_the_reason() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mount = actor(&controller).await;
    for (code, reason) in [
        ("1", "below the horizon"),
        ("3", "standby"),
        ("6", "outside limits"),
        ("7", "hardware fault"),
    ] {
        controller.answer(":MS#", &[Some(code)]);
        let error = mount
            .slew(at(8.5, 30.0), &CancellationToken::new())
            .await
            .unwrap_err();
        assert!(error.message.contains(reason), "{error}");
    }
    controller.answer(":Sd+30*00:00.000#", &[Some("0")]);
    controller.answer(":GE#", &[Some("04#")]);
    controller.forget_commands();
    let error = mount
        .slew(at(8.5, 30.0), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(error.message.contains("parameter out of range"), "{error}");
    assert!(!controller.sent(":MS#"));
}

#[tokio::test]
async fn a_refusal_right_after_tracking_on_is_tried_once_more() {
    let controller = Controller::start();
    let mount = actor(&controller).await;
    controller.answer(":MS#", &[Some("1")]);
    mount
        .slew(at(8.5, 30.0), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(controller.count(":MS#"), 2);

    controller.edit(|c| c.tracking = false);
    until("tracking off", || {
        mount.state().status.is_some_and(|s| !s.tracking)
    })
    .await;
    controller.answer(":MS#", &[Some("1"), Some("1")]);
    let error = mount
        .slew(at(9.5, 30.0), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(error.message.contains("below the horizon"), "{error}");
}

#[tokio::test]
async fn an_unanswered_goto_is_stopped_and_an_error() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mount = actor(&controller).await;
    // The goto runs, only its answer is lost.
    controller.swallow(":MS#");
    let error = mount
        .slew(at(8.5, 30.0), &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    until("the stop", || !controller.moving()).await;
    assert!(controller.sent(":Q#"));
}

#[tokio::test]
async fn a_goto_that_stops_on_the_way_is_no_arrival() {
    let controller = Controller::start();
    controller.edit(|c| {
        c.tracking = true;
        c.goto_time = Duration::from_millis(800);
    });
    let mount = actor(&controller).await;
    let other = controller.clone();
    let slew = tokio::spawn({
        let mount = mount.clone();
        async move { mount.slew(at(12.0, 30.0), &CancellationToken::new()).await }
    });
    until("the goto runs", || other.moving()).await;
    // A limit or a hand controller.
    controller.edit(controller::Mount::halt);
    let error = slew.await.unwrap().unwrap_err();
    assert!(error.message.contains("from the target"), "{error}");
}

#[tokio::test]
async fn a_parked_mount_refuses_motion() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    controller.edit(|c| c.park = 'P');
    let parked = |error: DeviceError| {
        assert_eq!(error.kind, ErrorKind::Conflict);
        assert_eq!(error.reason.unwrap().id, "mount-parked");
    };
    parked(mount.slew_to(at(8.0, 30.0)).await.unwrap_err());
    parked(mount.find_home().await.unwrap_err());
    parked(mount.sync(at(8.0, 30.0)).await.unwrap_err());
    parked(mount.move_axis(MountAxis::Primary, 1.0).await.unwrap_err());
    parked(
        mount
            .pulse_guide(GuideDirection::North, Duration::from_millis(50))
            .await
            .unwrap_err(),
    );
    assert!(controller.commands().iter().all(|c| c == ":GU#"));
}

// Stopping

#[tokio::test]
async fn a_stop_ends_a_running_slew() {
    let controller = Controller::start();
    controller.edit(|c| {
        c.tracking = true;
        c.goto_time = Duration::from_secs(8);
    });
    let mount = actor(&controller).await;
    let slew = tokio::spawn({
        let mount = mount.clone();
        async move { mount.slew(at(12.0, 30.0), &CancellationToken::new()).await }
    });
    until("the goto runs", || controller.moving()).await;
    mount.stop().await.unwrap();
    assert!(!controller.moving());
    let error = slew.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
}

#[tokio::test]
async fn a_stop_does_not_wait_for_an_unanswered_poll() {
    let controller = Controller::start();
    let patient = Timing {
        reply: Duration::from_secs(5),
        ..timing()
    };
    let driver = OnStepMount::with_timing(controller.address(), Arc::new(SystemClock), patient);
    let mount = actor_of(&controller, driver).await;
    controller.mute(true);
    tokio::time::sleep(Duration::from_millis(100)).await;
    controller.forget_commands();
    let asked = Instant::now();
    let stop = tokio::spawn(async move { mount.stop().await });
    until("the stop", || controller.sent(":Q#")).await;
    assert!(asked.elapsed() < Duration::from_millis(500));
    stop.abort();
}

#[tokio::test]
async fn a_stop_while_tracking_settles_keeps_the_goto_from_going_out() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    mount.slew_to(at(8.5, 30.0)).await.unwrap();
    assert!(mount.status().await.unwrap().slewing);
    mount.abort_slew().await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    settle(&mut mount).await.unwrap();
    assert!(!controller.sent(":MS#"));
}

#[test]
fn a_stop_overtakes_a_command_waiting_for_its_reply() {
    let controller = Controller::start();
    let transport = Arc::new(controller.transport(Duration::from_secs(3)));
    controller.delay(":GR#", Duration::from_millis(1200));
    let reader = std::thread::spawn({
        let transport = transport.clone();
        move || transport.send_for_string(":GR#").unwrap()
    });
    while !controller.sent(":GR#") {
        std::thread::sleep(Duration::from_millis(2));
    }
    let asked = Instant::now();
    transport.send_stop(":Q#").unwrap();
    transport.send_blind_now(":Mgn0100#").unwrap();
    while !controller.sent(":Mgn0100#") {
        assert!(asked.elapsed() < Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(2));
    }
    while !controller.sent(":Q#") {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!reader.is_finished(), "the read should still be waiting");
    assert!(reader.join().unwrap().terminated);
}

#[test]
fn a_stop_does_not_wait_for_the_reason_of_a_refusal_but_a_pulse_does() {
    let controller = Controller::start();
    let transport = Arc::new(controller.transport(Duration::from_secs(3)));
    controller.answer(":hP#", &[Some("0")]);
    controller.answer(":GE#", &[Some("12#")]);
    controller.delay(":hP#", Duration::from_millis(500));
    let park = std::thread::spawn({
        let transport = transport.clone();
        move || transport.send_for_char_with_error(":hP#", None).unwrap()
    });
    while !controller.sent(":hP#") {
        std::thread::sleep(Duration::from_millis(2));
    }
    let pulse = std::thread::spawn({
        let transport = transport.clone();
        move || transport.send_blind_now(":Mgn0100#").unwrap()
    });
    transport.send_stop(":Q#").unwrap();
    let (reply, error) = park.join().unwrap();
    assert_eq!((reply, error.map(|e| e.0)), (Some('0'), Some(12)));
    pulse.join().unwrap();
    while !controller.sent(":Mgn0100#") {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(controller.commands(), [":hP#", ":Q#", ":GE#", ":Mgn0100#"]);
}

#[test]
fn a_motion_asked_for_before_a_stop_is_not_sent_after_it() {
    let controller = Controller::start();
    let transport = controller.transport(Duration::from_secs(1));
    let stops = transport.stops();
    transport.send_stop(":Q#").unwrap();
    let error = transport.send_for_char(":MS#", Some(stops)).unwrap_err();
    assert_eq!(DeviceError::from(error).kind, ErrorKind::Cancelled);
    assert!(!controller.sent(":MS#"));
}

// Guiding

#[tokio::test]
async fn a_pulse_lasts_until_the_controller_ends_it() {
    let controller = Controller::start();
    controller.edit(|c| {
        c.tracking = true;
        c.pulse_extra = Duration::from_millis(60);
    });
    let mut mount = connected(&controller).await;
    for (direction, command) in [
        (GuideDirection::North, ":Mgn0100#"),
        (GuideDirection::South, ":Mgs0100#"),
        (GuideDirection::East, ":Mge0100#"),
        (GuideDirection::West, ":Mgw0100#"),
    ] {
        controller.forget_commands();
        let start = Instant::now();
        mount
            .pulse_guide(direction, Duration::from_millis(100))
            .await
            .unwrap();
        assert!(start.elapsed() >= Duration::from_millis(155));
        assert_eq!(controller.commands()[0], command);
    }
    assert!(!mount.status().await.unwrap().pulse_guiding);
}

#[tokio::test]
async fn a_pulse_never_blocks_the_runtime() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mut mount = connected(&controller).await;
    let ticks = async {
        for _ in 0..10 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Instant::now()
    };
    // Both on the one thread of this runtime.
    let (pulse, ticked) = tokio::join!(
        async {
            mount
                .pulse_guide(GuideDirection::East, Duration::from_millis(600))
                .await
                .unwrap();
            Instant::now()
        },
        ticks
    );
    assert!(ticked < pulse);
}

#[tokio::test]
async fn pulses_the_controller_would_refuse_are_not_sent() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mut mount = connected(&controller).await;
    let pulse = Duration::from_millis(50);
    // Zero would run for days.
    mount
        .pulse_guide(GuideDirection::North, Duration::ZERO)
        .await
        .unwrap();
    controller.edit(|c| c.error = '1');
    mount.status().await.unwrap();
    let error = mount
        .pulse_guide(GuideDirection::North, pulse)
        .await
        .unwrap_err();
    assert!(error.message.contains("motor fault"));
    controller.edit(|c| c.error = '0');
    mount.slew_to(at(8.5, 30.0)).await.unwrap();
    let error = mount
        .pulse_guide(GuideDirection::North, pulse)
        .await
        .unwrap_err();
    assert!(error.message.contains("goto"));
    assert!(!controller.commands().iter().any(|c| c.starts_with(":Mg")));
}

// Tracking and sync

#[tokio::test]
async fn tracking_rates_and_compensation() {
    let controller = Controller::start();
    controller.edit(|c| c.compensation = "r");
    let mut mount = connected(&controller).await;
    for (mode, command) in [
        (TrackingMode::Lunar, ":TL#"),
        (TrackingMode::Solar, ":TS#"),
        (TrackingMode::King, ":TK#"),
        (TrackingMode::Sidereal, ":TQ#"),
    ] {
        mount.set_tracking(mode).await.unwrap();
        until(command, || controller.sent(command)).await;
        let status = mount.status().await.unwrap();
        assert!(status.tracking);
        assert_eq!(status.tracking_mode, mode);
    }
    // Back at the sidereal rate the refraction compensation returns.
    assert!(controller.sent(":Tr#") && controller.sent(":T2#"));
    assert_eq!(controller.count(":Te#"), 1);
    mount.set_tracking(TrackingMode::Stopped).await.unwrap();
    let status = mount.status().await.unwrap();
    assert_eq!(status.tracking_mode, TrackingMode::Stopped);

    controller.answer(":Te#", &[Some("0")]);
    controller.answer(":GE#", &[Some("17#")]);
    let error = mount
        .set_tracking(TrackingMode::Sidereal)
        .await
        .unwrap_err();
    assert!(error.message.contains("standby"));
}

#[tokio::test]
async fn rate_offsets_go_out_per_sidereal_second() {
    let controller = Controller::start();
    controller.answer(":GXTR#", &[Some("0.000000#")]);
    controller.answer(":GXTD#", &[Some("0.000000#")]);
    let mut mount = connected(&controller).await;
    assert!(mount.capabilities().await.unwrap().can_set_tracking_offset);
    controller.answer(":SXTR,1.000000#", &[Some("1")]);
    controller.answer(":SXTD,-2.000000#", &[Some("1")]);
    let scale = ferrosky_equipment::SIDEREAL_SECONDS_PER_SECOND;
    mount.set_tracking(TrackingMode::Sidereal).await.unwrap();
    mount
        .set_tracking_offset(scale, -2.0 * scale)
        .await
        .unwrap();
    let offset = mount.status().await.unwrap().tracking_offset.unwrap();
    assert!((offset.ra_arcsec_per_s - scale).abs() < 1e-9);
    assert!((offset.dec_arcsec_per_s + 2.0 * scale).abs() < 1e-9);
}

#[tokio::test]
async fn syncs_while_tracking_only() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    let error = mount.sync(at(5.0, 20.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert!(!controller.sent(":CM#"));
    controller.edit(|c| c.tracking = true);
    mount.sync(at(5.0, 20.0)).await.unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let status = mount.status().await.unwrap();
    assert!((status.coordinates.ra.hours() - 5.0).abs() < 0.001);
    assert!(!status.slewing, "the jump of the coordinates is no motion");
    controller.answer(":CM#", &[Some("E6#")]);
    let error = mount.sync(at(5.0, 20.0)).await.unwrap_err();
    assert!(error.message.contains("outside limits"));
}

// Park and home

#[tokio::test]
async fn parks_unparks_and_homes() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mount = actor(&controller).await;
    let ct = CancellationToken::new();
    mount.park(&ct).await.unwrap();
    let status = mount.state().status.unwrap();
    assert!(status.at_park && !status.slewing);
    let error = mount.slew(at(8.0, 30.0), &ct).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    mount.unpark().await.unwrap();
    assert!(!mount.state().status.unwrap().at_park);
    mount.find_home(&ct).await.unwrap();
    assert!(mount.state().status.unwrap().at_home);
    mount.set_park_position().await.unwrap();
    until(":hQ#", || controller.sent(":hQ#")).await;
}

#[tokio::test]
async fn park_refusals_and_failures_are_errors() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    controller.answer(":hP#", &[Some("0")]);
    controller.answer(":GE#", &[Some("12#")]);
    let error = mount.park().await.unwrap_err();
    assert!(error.message.contains("no park position set"));

    mount.park().await.unwrap();
    until("parking", || controller.moving()).await;
    controller.edit(|c| {
        c.halt();
        c.park = 'F';
    });
    let error = settle(&mut mount).await.unwrap_err();
    assert!(error.message.contains("parking failed"));

    controller.edit(|c| c.park = 'P');
    controller.answer(":hR#", &[Some("0")]);
    controller.answer(":GE#", &[Some("09#")]);
    let error = mount.unpark().await.unwrap_err();
    assert!(error.message.contains("date and time not set"));
    // A lost answer leaves it to the status.
    controller.swallow(":hR#");
    mount.unpark().await.unwrap();
    assert!(!mount.status().await.unwrap().at_park);

    controller.answer(":GE#", &[Some("17#")]);
    controller.answer(":hC#", &[None]);
    let error = mount.find_home().await.unwrap_err();
    assert!(error.message.contains("standby"));
}

#[tokio::test]
async fn a_park_during_a_manual_move_stops_the_mount_first() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    mount.move_axis(MountAxis::Primary, 3.5).await.unwrap();
    assert!(mount.status().await.unwrap().slewing);
    mount.park().await.unwrap();
    settle(&mut mount).await.unwrap();
    assert!(mount.status().await.unwrap().at_park);
    let commands = controller.commands();
    let place = |c: &str| commands.iter().position(|x| x == c).unwrap();
    assert!(place(":Me#") < place(":Q#") && place(":Q#") < place(":hP#"));
}

// Manual moves

#[tokio::test]
async fn moves_an_axis_at_the_nearest_rate() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    let moves = |controller: &Controller| {
        let mut commands = controller.commands();
        commands.retain(|c| [":R", ":M", ":Q"].iter().any(|p| c.starts_with(p)));
        controller.forget_commands();
        commands
    };
    mount.move_axis(MountAxis::Secondary, 0.03).await.unwrap();
    until("the move north", || controller.sent(":Mn#")).await;
    assert_eq!(moves(&controller), [":R5#", ":Mn#"]);
    // A repeated command would turn the mount back and forth around home.
    mount.move_axis(MountAxis::Secondary, 0.03).await.unwrap();
    assert_eq!(moves(&controller), Vec::<String>::new());
    mount.move_axis(MountAxis::Secondary, -3.5).await.unwrap();
    // Nor does it answer the start of a move.
    until("the move south", || controller.sent(":Ms#")).await;
    assert_eq!(moves(&controller), [":Qn#", ":R9#", ":Ms#"]);
    mount.move_axis(MountAxis::Secondary, 0.0).await.unwrap();
    // The controller does not answer a stop, so it may read the last one a moment later.
    until("both stops", || controller.sent(":Qs#")).await;
    assert_eq!(moves(&controller), [":Qn#", ":Qs#"]);
    until("the end of the move", || !controller.moving()).await;
    assert!(mount.move_axis(MountAxis::Primary, f64::NAN).await.is_err());
    // A slow move shows as a pulse but is a move.
    mount.move_axis(MountAxis::Primary, -0.004).await.unwrap();
    let status = mount.status().await.unwrap();
    assert!(status.slewing && !status.pulse_guiding);
    controller.forget_commands();
    mount.disconnect().await.unwrap();
    assert_eq!(moves(&controller), [":Qw#"], "a move must not run on");
}

// Pier side and meridian

#[tokio::test]
async fn pier_side_and_time_to_the_meridian() {
    let controller = Controller::start();
    controller.edit(|c| {
        c.tracking = true;
        c.pier = 'T';
        c.ra = 7.0;
    });
    let mut mount = connected(&controller).await;
    let status = mount.status().await.unwrap();
    assert_eq!(status.pier_side, PierSide::East);
    // The controller's sidereal time is 6 h.
    assert!((status.hour_angle.hours() + 1.0).abs() < 1e-6);
    let to_meridian = status.time_to_meridian_s.unwrap();
    assert!((to_meridian - 3600.0 / 1.002_738).abs() < 0.1);
    controller.edit(|c| c.pier = 'o');
    let status = mount.status().await.unwrap();
    assert_eq!(status.pier_side, PierSide::Unknown);
    let error = mount.set_pier_side(PierSide::West).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::NotSupported);
}

// Clock, site and settings

#[tokio::test]
async fn reads_and_writes_clock_and_site() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    let status = mount.status().await.unwrap();
    let site = status.site.unwrap();
    assert!((site.latitude.deg() - (48.0 + 40.0 / 60.0)).abs() < 1e-6);
    assert!((site.longitude.deg() - (8.0 + 14.0 / 60.0)).abs() < 1e-6);
    let utc = status.utc.unwrap().to_string();
    assert!(utc.starts_with("2026-10-09T20:57:0"), "{utc}");

    // Known already, so its memory is spared.
    mount.set_site(site).await.unwrap();
    assert!(!controller.commands().iter().any(|c| c.starts_with(":S")));
    mount
        .set_site(Site {
            latitude: Angle::from_deg(-33.5),
            longitude: Angle::from_deg(-70.5),
            elevation_m: 512.5,
        })
        .await
        .unwrap();
    let mut written = controller.commands();
    written.retain(|c| c.starts_with(":S"));
    assert_eq!(
        written,
        [":Sg070:30:0.00#", ":St-33:30:0.00#", ":Sv+512.5#"]
    );
    let site = mount.status().await.unwrap().site.unwrap();
    assert!((site.longitude.deg() + 70.5).abs() < 1e-6);

    let now = jiff::Timestamp::now();
    mount.set_utc(now).await.unwrap();
    let mut written = controller.commands();
    written.retain(|c| c.starts_with(":S"));
    let order: Vec<_> = written[3..].iter().map(|c| &c[..3]).collect();
    assert_eq!(order, [":SG", ":SL", ":SC"]);
    let utc = mount.status().await.unwrap().utc.unwrap();
    assert!(utc.duration_since(now).as_secs_f64().abs() < 3.0);
}

#[tokio::test]
async fn a_forgotten_clock_and_site_are_reported_as_missing() {
    let controller = Controller::start();
    controller.edit(|c| {
        c.clock_set = false;
        c.latitude = "+00*00:00.000".into();
        c.longitude = "+000*00:00.000".into();
    });
    let mut mount = connected(&controller).await;
    let status = mount.status().await.unwrap();
    assert_eq!((status.utc, status.site), (None, None));
    mount.set_utc(jiff::Timestamp::now()).await.unwrap();
    assert!(mount.status().await.unwrap().utc.is_some());
}

#[tokio::test]
async fn mount_settings_are_properties() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    let value = |properties: &[ferrosky_equipment::DeviceProperty], name: &str| {
        properties
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.value.clone())
    };
    let properties = mount.properties().await.unwrap();
    assert_eq!(value(&properties, "horizonLimitDeg"), Some(json!(-10)));
    assert_eq!(value(&properties, "overheadLimitDeg"), Some(json!(85)));
    assert_eq!(
        value(&properties, "meridianLimitEastDeg"),
        Some(json!(15.0))
    );
    assert_eq!(value(&properties, "preferredPierSide"), Some(json!("East")));
    assert_eq!(value(&properties, "model"), None);
    let set = |name: &str, value: Value| Map::from_iter([(name.to_owned(), value)]);
    for (name, wanted, command) in [
        ("horizonLimitDeg", json!(5), ":Sh+05#"),
        ("overheadLimitDeg", json!(90), ":So90#"),
        ("meridianLimitWestDeg", json!(-2.5), ":SXEA,-10#"),
        ("preferredPierSide", json!("West"), ":SX96,W#"),
    ] {
        controller.answer(command, &[Some("1")]);
        mount.set_properties(set(name, wanted)).await.unwrap();
        assert!(controller.sent(command), "{command}");
    }
    controller.forget_commands();
    for (name, wrong) in [
        ("horizonLimitDeg", json!(31)),
        ("overheadLimitDeg", json!(59)),
        ("meridianLimitEastDeg", json!(361)),
        ("preferredPierSide", json!("Up")),
        ("firmware", json!("x")),
    ] {
        let error = mount.set_properties(set(name, wrong)).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument);
    }
    assert_eq!(controller.commands(), Vec::<String>::new());
}

// Bad connections

#[tokio::test]
async fn a_late_reply_is_not_taken_for_the_next_ones() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    controller.edit(|c| c.ra = 9.0);
    // Longer than the driver waits: "09:00:00#" arrives while the next command waits.
    controller.delay(":GR#", Duration::from_millis(330));
    let start = Instant::now();
    while (mount.status().await.unwrap().coordinates.ra.hours() - 9.0).abs() > 0.001 {
        assert!(start.elapsed() < PATIENCE);
    }
    let status = mount.status().await.unwrap();
    assert!((status.coordinates.dec.deg() - 40.0).abs() < 0.001);
    assert!((status.alt.deg() - 48.0).abs() < 0.001);
    assert!((status.sidereal_time.hours() - 6.0).abs() < 0.001);
}

#[tokio::test]
async fn a_short_stall_during_a_slew_is_neither_arrival_nor_loss() {
    let controller = Controller::start();
    controller.edit(|c| c.tracking = true);
    let mut mount = connected(&controller).await;
    mount.slew_to(at(8.5, 30.0)).await.unwrap();
    controller.answer(":GU#", &[Some("0"), Some("0")]);
    assert!(mount.status().await.unwrap().slewing);
    assert!(mount.status().await.unwrap().slewing);
    settle(&mut mount).await.unwrap();
    let ra = mount.status().await.unwrap().coordinates.ra.hours();
    assert!((ra - 8.5).abs() < 0.001);
}

#[tokio::test]
async fn a_silent_mount_is_lost() {
    let controller = Controller::start();
    let mut mount = connected(&controller).await;
    controller.mute(true);
    let start = Instant::now();
    let error = loop {
        match mount.status().await {
            Ok(_) => assert!(start.elapsed() < PATIENCE),
            Err(error) => break error,
        }
    };
    assert_eq!(error.kind, ErrorKind::Disconnected);
    let error = mount.slew_to(at(8.5, 30.0)).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
}

#[tokio::test]
async fn an_unplugged_mount_does_not_finish_its_slew_and_connects_again() {
    let controller = Controller::start();
    controller.edit(|c| {
        c.tracking = true;
        c.goto_time = Duration::from_millis(600);
    });
    let mount = actor(&controller).await;
    let slew = tokio::spawn({
        let mount = mount.clone();
        async move { mount.slew(at(12.0, 30.0), &CancellationToken::new()).await }
    });
    until("the goto runs", || controller.moving()).await;
    controller.unplug();
    let error = slew.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected, "{error}");
    until("disconnected", || !mount.state().connected).await;

    let mut again = driver(&controller);
    again.connect().await.unwrap();
    assert!(again.status().await.unwrap().tracking);
    controller.unplug();
    assert_eq!(
        again.status().await.unwrap_err().kind,
        ErrorKind::Disconnected
    );
    again.connect().await.unwrap();
    again.status().await.unwrap();
    again.disconnect().await.unwrap();
    assert_eq!(
        again.status().await.unwrap_err().kind,
        ErrorKind::NotConnected
    );
}

#[tokio::test]
async fn nobody_at_the_address() {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    let address = Address::Tcp {
        host: "127.0.0.1".into(),
        port,
    };
    let mut mount = OnStepMount::with_timing(address, Arc::new(SystemClock), timing());
    let error = mount.connect().await.unwrap_err();
    assert!(error.message.contains("cannot connect"), "{error}");
}
