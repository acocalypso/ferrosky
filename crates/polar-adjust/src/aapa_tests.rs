// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! AAPA against a simulated controller that answers like the original firmware.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use futures::future::BoxFuture;

use crate::aapa::calibration::calibrate_ratio;
use crate::aapa::{FAMILY, StepMoves};
use crate::adjuster::{AdjusterKind, Axis, Direction, MoveOutcome, PolarAdjuster};
use crate::engagement::EngagementState;
use crate::fake::timing;
use crate::fake_board::{Board, FakePort};
use crate::motor::MotorAdjuster;
use crate::oapa::calibration::{CalibrationSample, CalibrationSampler};
use crate::run::{AdjustmentRun, AdjustmentSample, AdjustmentStep, SkipReason};
use crate::settings::AdjusterSettings;
use crate::wire::Timing;

const STATUS: &str = ":STATUS";
/// Ten steps per arcminute with the microsteps of the factory settings.
const RATIO: f64 = 67.5;

struct Aapa {
    position: [i32; 2],
    target: [i32; 2],
    /// Steps between two status questions.
    pace: i32,
    /// Steps an axis runs on after a stop.
    coast: i32,
    limits: [i32; 2],
    homed: bool,
    microsteps: u16,
    /// Only the fields and commands every firmware has.
    bare: bool,
    /// The motor stops by itself after so many steps.
    jam: Option<i32>,
}

impl Aapa {
    fn new() -> Self {
        Self {
            position: [0; 2],
            target: [0; 2],
            pace: 1_000_000,
            coast: 0,
            limits: [-100_000, 100_000],
            homed: true,
            microsteps: 16,
            bare: false,
            jam: None,
        }
    }

    fn status(&mut self) -> String {
        for (position, target) in self.position.iter_mut().zip(self.target) {
            *position += (target - *position).clamp(-self.pace, self.pace);
        }
        let [x, y] = self.position;
        let busy = |axis: usize| u8::from(self.position[axis] != self.target[axis]);
        let status = format!("POSX:{x} POSY:{y} BUSYX:{} BUSYY:{}", busy(0), busy(1));
        if self.bare {
            return status;
        }
        let [low, high] = self.limits;
        let (homed, ms) = (u8::from(self.homed), self.microsteps);
        format!(
            "{status} HOMED:{homed} OFFY:200 MINY:{low} MAXY:{high} SGY:80 DIRY:-1 HSPY:400 \
             SGRES:0 DIAGY:0 SPDX:1500 ACCX:500 SPDY:1500 ACCY:500 MSX:{ms} MSY:{ms}"
        )
    }

    fn go(&mut self, axis: usize, steps: i32) -> String {
        let mut target = self.position[axis] + steps;
        if axis == 1 && self.homed {
            target = target.clamp(self.limits[0], self.limits[1]);
        }
        let actual = target - self.position[axis];
        self.target[axis] = match self.jam {
            Some(jam) => self.position[axis] + actual.clamp(-jam, jam),
            None => target,
        };
        match (axis, actual == steps) {
            (0, _) => format!("X: {steps}"),
            (_, true) => format!("Y: {steps}"),
            _ => format!("Y CLAMPED: {actual} (req {steps})"),
        }
    }
}

impl Board for Aapa {
    fn receive(&mut self, line: &str, replies: &mut Vec<String>) {
        let steps = line.get(1..).and_then(|steps| steps.parse().ok());
        replies.push(match (line, line.chars().next(), steps) {
            (STATUS, ..) => self.status(),
            (":STOP", ..) => {
                for (target, position) in self.target.iter_mut().zip(self.position) {
                    *target = position + (*target - position).clamp(-self.coast, self.coast);
                }
                "OK STOPPED".into()
            }
            (_, Some('X'), Some(steps)) => self.go(0, steps),
            (_, Some('Y'), Some(steps)) => self.go(1, steps),
            _ if self.bare => "ERR: unknown :cmd".into(),
            _ => format!("OK {}", &line[1..]),
        });
    }
}

type Fake = FakePort<Aapa>;

fn settings() -> AdjusterSettings {
    let mut settings = AdjusterSettings::defaults(AdjusterKind::Aapa);
    settings.aapa.azimuth.gear.ratio = RATIO;
    settings.aapa.altitude.gear.ratio = RATIO;
    settings
}

fn build(fake: &Fake, settings: &AdjusterSettings, timing: Timing) -> Arc<MotorAdjuster> {
    let engagement = EngagementState::default();
    let opener = fake.opener();
    let adjuster =
        MotorAdjuster::with_opener(&FAMILY, "fake".into(), opener, timing, settings, engagement);
    Arc::new(adjuster.unwrap())
}

async fn connected(fake: &Fake, settings: &AdjusterSettings) -> Arc<MotorAdjuster> {
    let adjuster = build(fake, settings, timing());
    adjuster.connect().await.unwrap();
    fake.take_commands(STATUS);
    adjuster
}

async fn go(adjuster: &MotorAdjuster, axis: Axis, amount: f64) -> DeviceResult<MoveOutcome> {
    adjuster
        .move_relative(adjuster.permit(), axis, amount)
        .await
}

fn moves(commands: &[String]) -> Vec<&str> {
    commands
        .iter()
        .map(String::as_str)
        .filter(|command| command.starts_with(['X', 'Y']))
        .collect()
}

// ----- Connection -----

#[tokio::test(start_paused = true)]
async fn connecting_identifies_configures_and_moves_nothing() {
    let fake = Fake::new(Aapa::new());
    let adjuster = build(&fake, &settings(), timing());
    let identity = adjuster.connect().await.unwrap();
    assert_eq!((identity.kind, identity.name), (AdjusterKind::Aapa, "AAPA"));
    assert_eq!(identity.warning, None);
    assert_eq!(
        fake.take_commands(STATUS),
        [":SPDX 1500", ":SPDY 1500", ":ACCX 500", ":ACCY 500"]
    );
    assert!((adjuster.settings().azimuth.steps_per_unit - 10.0).abs() < 1e-9);
    assert!(adjuster.self_aligning().is_none());
    assert!(adjuster.step_moves().is_some());
}

#[tokio::test(start_paused = true)]
async fn another_controller_is_not_an_aapa() {
    let other = crate::fake::Fake::new();
    let adjuster = MotorAdjuster::with_opener(
        &FAMILY,
        "fake".into(),
        other.opener(),
        timing(),
        &settings(),
        EngagementState::default(),
    )
    .unwrap();
    assert_eq!(
        adjuster.connect().await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(other.script().log.iter().all(|line| line == STATUS));

    let fake = Fake::new(Aapa::new());
    fake.hold(STATUS);
    let adjuster = build(&fake, &settings(), timing());
    assert_eq!(
        adjuster.connect().await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert!(!adjuster.is_connected());
}

#[tokio::test(start_paused = true)]
async fn the_microsteps_of_the_controller_win() {
    let fake = Fake::new(Aapa::new());
    fake.board().microsteps = 32;
    fake.board().homed = false;
    let adjuster = build(&fake, &settings(), timing());
    let warning = adjuster.connect().await.unwrap().warning.unwrap();
    assert!(warning.contains("microsteps") && warning.contains("limits"));
    fake.take_commands(STATUS);
    go(&adjuster, Axis::Azimuth, 1.0).await.unwrap();
    assert_eq!(fake.take_commands(STATUS), ["X20"]);
    let applied = adjuster.apply_settings(settings()).await.unwrap();
    assert_eq!(applied.aapa.azimuth.microsteps, 32);
    fake.take_commands(STATUS);
    // Changed behind our back.
    fake.board().microsteps = 64;
    let error = go(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(moves(&fake.take_commands(STATUS)), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_firmware_with_the_bare_commands_works() {
    let fake = Fake::new(Aapa::new());
    fake.board().bare = true;
    let adjuster = connected(&fake, &settings()).await;
    fake.board().pace = 30;
    go(&adjuster, Axis::Altitude, -12.0).await.unwrap();
    assert_eq!(fake.board().position, [0, -120]);
    adjuster.stop().await.unwrap();
    adjuster.disconnect().await.unwrap();
    assert_eq!(fake.take_commands(STATUS), ["Y-120", ":STOP"]);
}

// ----- Moves -----

#[tokio::test(start_paused = true)]
async fn a_reversal_is_longer_by_the_play() {
    let fake = Fake::new(Aapa::new());
    let mut settings = settings();
    settings.azimuth.backlash = 2.0;
    let adjuster = connected(&fake, &settings).await;
    for amount in [-3.0, -3.0, 4.0, 4.0, -0.5] {
        go(&adjuster, Axis::Azimuth, amount).await.unwrap();
    }
    assert_eq!(
        fake.take_commands(STATUS),
        ["X-30", "X-30", "X60", "X40", "X-25"]
    );
    let status = adjuster.status().await.unwrap();
    assert_eq!(status.engaged[0], Direction::Negative);
    assert!((status.azimuth - 1.5).abs() < 1e-6);
}

#[tokio::test(start_paused = true)]
async fn a_reversed_axis_turns_the_other_way_but_raw_steps_do_not() {
    let fake = Fake::new(Aapa::new());
    let mut settings = settings();
    settings.altitude.reversed = true;
    let adjuster = connected(&fake, &settings).await;
    go(&adjuster, Axis::Altitude, 2.0).await.unwrap();
    let permit = adjuster.permit();
    adjuster
        .move_steps(permit, Axis::Altitude, 7)
        .await
        .unwrap();
    assert_eq!(fake.take_commands(STATUS), ["Y-20", "Y7"]);
    let refused = adjuster.move_steps(permit, Axis::Azimuth, 1_000_001).await;
    assert_eq!(refused.unwrap_err().kind, ErrorKind::InvalidArgument);
}

#[tokio::test(start_paused = true)]
async fn impossible_moves_are_refused_before_anything_moves() {
    let fake = Fake::new(Aapa::new());
    fake.board().limits = [-50, 50];
    let adjuster = connected(&fake, &settings()).await;
    let error = go(&adjuster, Axis::Altitude, 5.1).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Conflict);
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-limit");
    for amount in [0.04, 120.5, f64::NAN] {
        let error = go(&adjuster, Axis::Azimuth, amount).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument, "{amount}");
    }
    assert_eq!(moves(&fake.take_commands(STATUS)), [""; 0]);
    go(&adjuster, Axis::Altitude, 5.0).await.unwrap();
    assert_eq!(moves(&fake.take_commands(STATUS)), ["Y50"]);
}

#[tokio::test(start_paused = true)]
async fn a_move_the_motor_does_not_finish_ended_early() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.board().jam = Some(12);
    let outcome = go(&adjuster, Axis::Azimuth, 5.0).await.unwrap();
    assert_eq!(outcome, MoveOutcome::EndedEarly);
}

#[tokio::test(start_paused = true)]
async fn home_is_reached_by_the_counters_without_resetting_them() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    go(&adjuster, Axis::Azimuth, 3.0).await.unwrap();
    adjuster.set_home().await.unwrap();
    go(&adjuster, Axis::Azimuth, 5.0).await.unwrap();
    go(&adjuster, Axis::Altitude, -5.0).await.unwrap();
    fake.take_commands(STATUS);
    let permit = adjuster.permit();
    assert_eq!(
        adjuster.go_home(permit).await.unwrap(),
        MoveOutcome::Reached
    );
    assert_eq!(fake.take_commands(STATUS), ["X-50", "Y50"]);
    assert_eq!(
        adjuster.go_home(permit).await.unwrap(),
        MoveOutcome::Reached
    );
    assert_eq!(fake.take_commands(STATUS), [""; 0]);
}

// ----- Stops and lost links -----

#[tokio::test(start_paused = true)]
async fn a_stop_ends_a_move_and_waits_until_the_axis_has_braked() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.board().pace = 1;
    fake.board().coast = 40;
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { go(&adjuster, Axis::Azimuth, 100.0).await }
    });
    fake.received("X").await;
    adjuster.stop().await.unwrap();
    {
        let board = fake.board();
        assert_eq!(board.position, board.target);
    }
    let error = moving.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(fake.take_commands(STATUS), ["X1000", ":STOP"]);
}

#[tokio::test(start_paused = true)]
async fn a_stop_does_not_wait_for_a_reply() {
    let fake = Fake::new(Aapa::new());
    let slow = Timing {
        reply: Duration::from_secs(20),
        ..timing()
    };
    let adjuster = build(&fake, &settings(), slow);
    adjuster.connect().await.unwrap();
    fake.take_commands(STATUS);
    fake.board().pace = 1;
    fake.hold("X");
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { go(&adjuster, Axis::Azimuth, 100.0).await }
    });
    fake.received("X").await;
    let began = std::time::Instant::now();
    adjuster.stop().await.unwrap();
    assert!(began.elapsed() < Duration::from_secs(10));
    assert!(moving.await.unwrap().is_err());
    assert_eq!(moves(&fake.take_commands(STATUS)), ["X1000"]);
}

#[tokio::test(start_paused = true)]
async fn a_dropped_move_stops_the_axes() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.board().pace = 1;
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { go(&adjuster, Axis::Altitude, 100.0).await }
    });
    fake.received("Y").await;
    moving.abort();
    assert!(moving.await.unwrap_err().is_cancelled());
    fake.received(":STOP").await;
    assert_eq!(fake.take_commands(STATUS), ["Y1000", ":STOP"]);
}

#[tokio::test(start_paused = true)]
async fn a_dropout_ends_the_move_and_stops_the_axis() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.board().pace = 1;
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { go(&adjuster, Axis::Azimuth, 100.0).await }
    });
    fake.received("X").await;
    fake.die();
    let error = moving.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    let commands = fake.take_commands(STATUS);
    assert_eq!(moves(&commands), ["X1000"]);
    assert_eq!(commands.last().unwrap(), ":STOP");
    assert_ne!(fake.board().position[0], 1000);
}

#[tokio::test(start_paused = true)]
async fn a_move_is_never_sent_twice() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.die_on("X");
    let error = go(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(moves(&fake.take_commands(STATUS)), ["X10"]);
    // Nor when only the reply is missing.
    fake.hold("X");
    let error = go(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    let commands = fake.take_commands(STATUS);
    assert_eq!(moves(&commands), ["X10"]);
    assert_eq!(commands.last().unwrap(), ":STOP");
}

#[tokio::test(start_paused = true)]
async fn a_link_that_stays_dead_is_an_error() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.stay_dead();
    fake.die();
    let error = go(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert!(!adjuster.is_connected());
    let error = adjuster.stop().await.unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-stop-failed");
}

#[tokio::test(start_paused = true)]
async fn the_position_is_stored_when_a_homed_axis_has_moved() {
    for (homed, moved, expected) in [(true, true, 1), (true, false, 0), (false, true, 0)] {
        let fake = Fake::new(Aapa::new());
        fake.board().homed = homed;
        let adjuster = connected(&fake, &settings()).await;
        if moved {
            go(&adjuster, Axis::Altitude, 1.0).await.unwrap();
        }
        adjuster.disconnect().await.unwrap();
        let commands = fake.take_commands(STATUS);
        let saves = commands.iter().filter(|line| *line == ":SAVE").count();
        assert_eq!(saves, expected);
    }
}

// ----- Automated runs -----

fn sample(azimuth: f64, altitude: f64) -> AdjustmentSample {
    AdjustmentSample {
        azimuth: Angle::from_deg(azimuth / 60.0),
        altitude: Angle::from_deg(altitude / 60.0),
        tolerance: Angle::from_deg(0.5 / 60.0),
        stable: true,
        near_east_west: false,
    }
}

/// The error after the moves made so far; `sign` -1 is a mechanism connected the right way.
fn measured(fake: &Fake, sign: f64) -> [f64; 2] {
    let [x, y] = fake.board().position.map(f64::from);
    [25.0 + sign * 0.095 * x, -48.0 + sign * 0.105 * y]
}

#[tokio::test(start_paused = true)]
async fn a_run_converges() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let cancel = CancellationToken::new();
    let mut steps = 0;
    loop {
        let [azimuth, altitude] = measured(&fake, -1.0);
        let step = run.correct(sample(azimuth, altitude), &cancel).await;
        match step.unwrap() {
            AdjustmentStep::Moved(plan) => {
                assert!(plan.azimuth.abs() <= 30.0 && plan.altitude.abs() <= 30.0);
                steps += 1;
            }
            AdjustmentStep::Held(_) => break,
            step => panic!("{step:?}"),
        }
    }
    assert!(steps <= 4, "{steps}");
    let commands = fake.take_commands(STATUS);
    assert_eq!(moves(&commands)[..2], ["X250", "Y-300"]);
    run.finish().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn a_run_moves_nothing_on_unusable_measurements() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let near = AdjustmentSample {
        near_east_west: true,
        ..sample(10.0, 10.0)
    };
    let step = run.correct(near, &CancellationToken::new()).await.unwrap();
    assert_eq!(step, AdjustmentStep::Skipped(SkipReason::NearEastWest));
    assert_eq!(fake.take_commands(STATUS), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_run_that_makes_it_worse_ends() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let cancel = CancellationToken::new();
    let error = loop {
        let [azimuth, altitude] = measured(&fake, 1.0);
        if let Err(error) = run.correct(sample(azimuth, altitude), &cancel).await {
            break error;
        }
    };
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-wrong-direction");
    assert_eq!(moves(&fake.take_commands(STATUS)).len(), 4);
}

#[tokio::test(start_paused = true)]
async fn a_run_ends_at_its_limits() {
    let fake = Fake::new(Aapa::new());
    let mut limited = settings();
    limited.aapa.max_iterations = 2;
    let adjuster = connected(&fake, &limited).await;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let cancel = CancellationToken::new();
    for _ in 0..2 {
        run.correct(sample(5.0, 5.0), &cancel).await.unwrap();
    }
    let error = run.correct(sample(5.0, 5.0), &cancel).await.unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-not-converging");

    // One step of the factory settings is 6.75'.
    let fake = Fake::new(Aapa::new());
    let factory = AdjusterSettings::defaults(AdjusterKind::Aapa);
    let adjuster = connected(&fake, &factory).await;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let error = run.correct(sample(2.0, 2.0), &cancel).await.unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-gear-ratio");
    assert_eq!(moves(&fake.take_commands(STATUS)), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_correction_stops_the_axes() {
    let fake = Fake::new(Aapa::new());
    let adjuster = connected(&fake, &settings()).await;
    fake.board().pace = 1;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let cancel = CancellationToken::new();
    let running = tokio::spawn({
        let cancel = cancel.clone();
        async move { run.correct(sample(20.0, 20.0), &cancel).await }
    });
    fake.received("X").await;
    cancel.cancel();
    let error = running.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    let commands = fake.take_commands(STATUS);
    assert_eq!(moves(&commands), ["X200"]);
    assert!(commands[1..].iter().all(|command| command == ":STOP"));
}

// ----- Gear ratio -----

/// A field in the north that follows the axes, `arcmin` per step.
struct Sky {
    fake: Fake,
    arcmin: f64,
}

impl CalibrationSampler for Sky {
    fn sample(&mut self) -> BoxFuture<'_, DeviceResult<CalibrationSample>> {
        let [x, y] = self
            .fake
            .board()
            .position
            .map(|steps| f64::from(steps) * self.arcmin / 60.0);
        Box::pin(async move {
            Ok(CalibrationSample {
                altitude: 45.0 + y,
                azimuth: x,
            })
        })
    }
}

#[tokio::test(start_paused = true)]
async fn the_gear_ratio_is_measured_on_the_sky() {
    let fake = Fake::new(Aapa::new());
    let factory = AdjusterSettings::defaults(AdjusterKind::Aapa);
    let adjuster = connected(&fake, &factory).await;
    // 200 x 16 steps per motor turn at 100:1.
    let mut sky = Sky {
        fake: fake.clone(),
        arcmin: 21_600.0 / 320_000.0,
    };
    let cancel = CancellationToken::new();
    for (axis, steps, index) in [(Axis::Azimuth, 1000, 0), (Axis::Altitude, -1000, 1)] {
        let permit = adjuster.permit();
        let result = calibrate_ratio(&*adjuster, permit, axis, steps, &mut sky, &cancel)
            .await
            .unwrap();
        assert!((result.ratio - 100.0).abs() < 0.5, "{result:?}");
        assert_eq!(result.displacement_arcmin > 0.0, steps > 0);
        let settings = result.apply(adjuster.settings());
        let applied = adjuster.apply_settings(settings).await.unwrap();
        let steps_per_unit = [applied.azimuth, applied.altitude][index].steps_per_unit;
        assert!((steps_per_unit - 14.8148).abs() < 0.1);
    }
    assert_eq!(moves(&fake.take_commands(STATUS)), ["X1000", "Y-1000"]);

    sky.arcmin = 1e-5;
    let permit = adjuster.permit();
    let error = calibrate_ratio(&*adjuster, permit, Axis::Azimuth, 1000, &mut sky, &cancel)
        .await
        .unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-calibration");
    assert_eq!(
        fake.take_commands(STATUS).last().map(String::as_str),
        Some(":STOP")
    );
}
