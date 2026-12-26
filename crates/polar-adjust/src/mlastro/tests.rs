// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the MLAstroRPA contributors
// Ported-From: pins-mlastro-rpa@0385fc33b974291f1240fd35b52e6fd1ba476158 tests/Pins.MLAstro.PluginChecks/VirtualRpa.cs (replies of the controller)

//! `MLAstro` RPA against a simulated controller in both dialects.

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use serde_json::{Value, json};

use super::link::Timing;
use super::protocol::Dialect;
use super::{AxisMode, MlastroAdjuster, Overshoot};
use crate::adjuster::{AdjusterKind, Axis, MoveOutcome, PolarAdjuster};
use crate::engagement::EngagementState;
use crate::fake_board::{Board, FakePort};
use crate::run::{AdjustmentRun, AdjustmentSample, AdjustmentStep};
use crate::settings::AdjusterSettings;

const DIALECTS: [Dialect; 2] = [Dialect::Serial, Dialect::WebSocket];
const QUESTION: &str = "?";

/// How an align command ends.
#[derive(Clone, Copy, PartialEq)]
enum Ending {
    /// With the token, or `ALIGN_COMPLETED` over the WebSocket.
    Token,
    /// Ready again, without a word.
    Ready,
    Never,
}

struct Rpa {
    dialect: Dialect,
    state: &'static str,
    /// Arcseconds: right and up are positive.
    position: [i32; 2],
    target: [i32; 2],
    /// Arcseconds per report.
    pace: i32,
    ending: Ending,
    /// The handshake gets this answer instead of the right one.
    greeting: Option<&'static str>,
    refuses: Option<&'static str>,
    homed: bool,
    /// The reported positions shrink with positive moves.
    counts_down: bool,
    silent: bool,
    fault: Option<&'static str>,
    level: u32,
}

impl Rpa {
    fn new(dialect: Dialect) -> Self {
        Self {
            dialect,
            state: "READY",
            position: [0; 2],
            target: [0; 2],
            pace: 1_000_000,
            ending: Ending::Token,
            greeting: None,
            refuses: None,
            homed: true,
            counts_down: false,
            silent: false,
            fault: None,
            level: 4,
        }
    }

    fn report(&mut self, replies: &mut Vec<String>) {
        if self.silent {
            return;
        }
        if let Some(code) = self.fault {
            let codes = format!("ERROR:{code}:2");
            replies.push(json!({ "error": codes }).to_string());
        }
        let mut done = false;
        if self.state == "ALIGNING" {
            for (position, target) in self.position.iter_mut().zip(self.target) {
                *position += (target - *position).clamp(-self.pace, self.pace);
            }
            done = self.position == self.target && self.ending != Ending::Never;
        }
        let state = match (done, self.ending, self.dialect) {
            (true, Ending::Token, Dialect::WebSocket) => "ALIGN_COMPLETED",
            _ => self.state,
        };
        let sign = if self.counts_down { -1.0 } else { 1.0 };
        let [azimuth, altitude] = self
            .position
            .map(|arcsec| sign * f64::from(arcsec) / 3600.0);
        replies.push(match self.dialect {
            Dialect::Serial => format!(
                "<{state}|Mpos:0.00000,0.00000|>Scal:1,SLvl:{},Home:{},AzPH:{azimuth},AlPH:{altitude}",
                self.level,
                u8::from(self.homed)
            ),
            Dialect::WebSocket => json!({
                "sys_status": state, "pos_az": azimuth, "pos_alt": altitude, "homed": self.homed,
            })
            .to_string(),
        });
        if done {
            self.state = "READY";
            if self.ending == Ending::Token && self.dialect == Dialect::Serial {
                replies.push("AAll:COMPLETED".into());
            }
        }
    }

    fn align(&mut self, arcsec: [i32; 2], replies: &mut Vec<String>) {
        if let Some(refusal) = self.refuses {
            replies.push(refusal.into());
            return;
        }
        self.state = "ALIGNING";
        for (axis, arcsec) in arcsec.into_iter().enumerate() {
            self.target[axis] = self.position[axis] + arcsec;
        }
    }

    fn stop(&mut self) {
        self.state = "READY";
        self.target = self.position;
    }
}

/// The signed arcseconds of one axis in an align line.
fn angle(line: &str, axis: &str) -> i32 {
    let field = |name: &str| -> i32 {
        let key = format!("{axis}{name}:");
        let value = line.split(',').find_map(|field| field.strip_prefix(&key));
        value.unwrap().parse().unwrap()
    };
    let size = field("ED") * 3600 + field("EM") * 60 + field("ES");
    if field("Di") == 1 { size } else { -size }
}

impl Board for Rpa {
    fn receive(&mut self, line: &str, replies: &mut Vec<String>) {
        if self.dialect == Dialect::Serial {
            match line {
                "[MLAstroRPA-TC]" => {
                    let greeting = self.greeting.unwrap_or("ok,firmware 1.2.43,SN:77");
                    replies.push(greeting.into());
                }
                "?" => self.report(replies),
                "STOP:1" => self.stop(),
                _ if line.ends_with("AAll:1") => {
                    self.align([angle(line, "Az"), angle(line, "Al")], replies);
                }
                _ => replies.push("ok".into()),
            }
            return;
        }
        let message: Value = serde_json::from_str(line).unwrap();
        let arcsec = |name: &str| {
            let value = message["data"][name].as_i64().unwrap();
            i32::try_from(value).unwrap()
        };
        match message["cmd"].as_str().unwrap() {
            "handshake" => {
                let greeting = self.greeting.unwrap_or(
                    r#"{"cmd":"handshakeResult","result":true,"fw_ver":"firmware 1.13.0"}"#,
                );
                replies.push(greeting.into());
            }
            "stop" => self.stop(),
            "align" => self.align([arcsec("ra_error"), arcsec("dec_error")], replies),
            _ => {}
        }
    }

    fn tick(&mut self, replies: &mut Vec<String>) {
        if self.dialect == Dialect::WebSocket {
            self.report(replies);
        }
    }

    fn opened(&mut self) {
        // The board holds its position but ends a move when its client is gone.
        self.stop();
    }
}

type Fake = FakePort<Rpa>;

fn timing() -> Timing {
    let ms = Duration::from_millis;
    Timing {
        tick: ms(2),
        poll: ms(5),
        handshake: ms(100),
        handshakes: 2,
        silence: ms(1500),
        fresh: ms(400),
        settle: ms(30),
        ready: ms(3000),
        align: ms(6000),
        short_move: ms(300),
        halt: ms(3000),
        reopen: vec![Duration::ZERO; 2],
    }
}

fn settings() -> AdjusterSettings {
    let mut settings = AdjusterSettings::defaults(AdjusterKind::MlastroRpa);
    settings.settle = Duration::ZERO;
    settings
}

fn build(fake: &Fake, settings: &AdjusterSettings) -> Arc<MlastroAdjuster> {
    let dialect = fake.board().dialect;
    let adjuster = MlastroAdjuster::with_opener(
        dialect,
        "fake".into(),
        fake.opener(),
        timing(),
        settings,
        EngagementState::default(),
    );
    Arc::new(adjuster.unwrap())
}

async fn connected(fake: &Fake, settings: &AdjusterSettings) -> Arc<MlastroAdjuster> {
    let adjuster = build(fake, settings);
    adjuster.connect().await.unwrap();
    fake.take_commands(QUESTION);
    adjuster
}

async fn go(adjuster: &MlastroAdjuster, axis: Axis, amount: f64) -> DeviceResult<MoveOutcome> {
    adjuster
        .move_relative(adjuster.permit(), axis, amount)
        .await
}

fn is_align(command: &str) -> bool {
    command.ends_with("AAll:1") || command.contains("\"align\"")
}

fn is_stop(command: &str) -> bool {
    command == "STOP:1" || command.contains("\"stop\"")
}

fn aligns(commands: &[String]) -> usize {
    commands.iter().filter(|line| is_align(line)).count()
}

fn stops(commands: &[String]) -> usize {
    commands.iter().filter(|line| is_stop(line)).count()
}

/// Start a long move and wait until the controller has it.
async fn long_move(
    fake: &Fake,
    adjuster: &Arc<MlastroAdjuster>,
) -> tokio::task::JoinHandle<DeviceResult<MoveOutcome>> {
    fake.board().pace = 1;
    let moving = tokio::spawn({
        let adjuster = Arc::clone(adjuster);
        async move { go(&adjuster, Axis::Azimuth, 100.0).await }
    });
    let start = match fake.board().dialect {
        Dialect::Serial => "AzED",
        Dialect::WebSocket => "{\"cmd\":\"align\"",
    };
    fake.received(start).await;
    moving
}

// ----- Connection -----

#[tokio::test]
async fn connecting_proves_the_identity_and_moves_nothing() {
    for (dialect, firmware) in DIALECTS.into_iter().zip(["1.2.43", "1.13.0"]) {
        let fake = Fake::new(Rpa::new(dialect));
        let adjuster = build(&fake, &settings());
        assert!(!adjuster.is_connected());
        let identity = adjuster.connect().await.unwrap();
        assert_eq!(identity.kind, AdjusterKind::MlastroRpa);
        assert_eq!(identity.firmware.as_deref(), Some(firmware));
        assert_eq!(identity.warning, None);
        let commands = fake.take_commands(QUESTION);
        assert_eq!(commands, [dialect.handshake().trim_end()]);
        assert!(adjuster.is_connected());
        let status = adjuster.status().await.unwrap();
        assert!(!status.moving);
        adjuster.disconnect().await.unwrap();
        assert!(!adjuster.is_connected());
        let commands = fake.take_commands(QUESTION);
        assert_eq!(commands, [dialect.release().trim_end()]);
    }
}

#[tokio::test]
async fn another_device_is_refused_and_gets_no_command() {
    let refused = r#"{"cmd":"handshakeResult","result":false,"reason":"in use"}"#;
    for (dialect, greeting, kind) in [
        (Dialect::Serial, "ok", ErrorKind::NotFound),
        (Dialect::Serial, "", ErrorKind::NotFound),
        (Dialect::WebSocket, "{\"hello\":1}", ErrorKind::NotFound),
        (Dialect::WebSocket, refused, ErrorKind::Conflict),
    ] {
        let fake = Fake::new(Rpa::new(dialect));
        fake.board().greeting = Some(greeting);
        let adjuster = build(&fake, &settings());
        assert_eq!(adjuster.connect().await.unwrap_err().kind, kind);
        assert!(!adjuster.is_connected());
        let commands = fake.take_commands(QUESTION);
        assert!(
            commands
                .iter()
                .all(|line| line == dialect.handshake().trim_end())
        );
    }
}

#[tokio::test]
async fn the_speed_level_of_the_device_is_adopted_and_sent_only_when_changed() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let adjuster = connected(&fake, &settings()).await;
    let mut settings = adjuster.settings();
    assert_eq!((settings.azimuth.speed, settings.altitude.speed), (4, 4));
    settings.mlastro.fraction = 0.5;
    adjuster.apply_settings(settings).await.unwrap();
    assert_eq!(fake.take_commands(QUESTION), [""; 0]);
    settings.azimuth.speed = 9;
    let applied = adjuster.apply_settings(settings).await.unwrap();
    assert_eq!(applied.altitude.speed, 5);
    assert_eq!(fake.take_commands(QUESTION), ["SLvl:5"]);
}

// ----- Moves -----

#[tokio::test]
async fn a_move_is_one_command_and_ends_with_its_completion() {
    for dialect in DIALECTS {
        let fake = Fake::new(Rpa::new(dialect));
        let mut settings = settings();
        settings.altitude.reversed = true;
        let adjuster = connected(&fake, &settings).await;
        fake.board().pace = 60;
        let permit = adjuster.permit();
        let outcome = adjuster.move_axes(permit, 10.0, 2.5).await.unwrap();
        assert_eq!(outcome, MoveOutcome::Reached);
        assert_eq!(fake.board().position, [600, -150]);
        let outcome = go(&adjuster, Axis::Azimuth, -1.0).await.unwrap();
        assert_eq!(outcome, MoveOutcome::Reached);
        assert_eq!(fake.board().position, [540, -150]);
        let commands = fake.take_commands(QUESTION);
        assert_eq!((commands.len(), aligns(&commands)), (2, 2));
        let status = adjuster.status().await.unwrap();
        assert!((status.azimuth - 9.0).abs() < 1e-6);
    }
}

#[tokio::test]
async fn hand_moves_are_limited_and_less_than_an_arcsecond_sends_nothing() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let adjuster = connected(&fake, &settings()).await;
    for amount in [120.5, f64::NAN] {
        let error = go(&adjuster, Axis::Azimuth, amount).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::InvalidArgument);
    }
    let outcome = go(&adjuster, Axis::Altitude, 0.005).await.unwrap();
    assert_eq!(outcome, MoveOutcome::Reached);
    assert_eq!(fake.take_commands(QUESTION), [""; 0]);
}

#[tokio::test]
async fn a_target_outside_the_soft_limits_is_an_error() {
    for (dialect, refusal) in [
        (Dialect::Serial, "ERROR:CmdRf:4"),
        (Dialect::Serial, "error: soft limit"),
        (Dialect::WebSocket, r#"{"error":"ERROR:CmdRf:8"}"#),
    ] {
        let fake = Fake::new(Rpa::new(dialect));
        let adjuster = connected(&fake, &settings()).await;
        fake.board().refuses = Some(refusal);
        let error = go(&adjuster, Axis::Azimuth, 90.0).await.unwrap_err();
        assert_eq!(error.reason.unwrap().id, "polar-adjuster-refused");
        let commands = fake.take_commands(QUESTION);
        assert_eq!((aligns(&commands), stops(&commands)), (1, 1));
        assert_eq!(fake.board().position, [0, 0]);
    }
}

#[tokio::test]
async fn a_fault_allows_hand_moves_only_and_a_new_one_ends_a_move() {
    let fake = Fake::new(Rpa::new(Dialect::WebSocket));
    let adjuster = connected(&fake, &settings()).await;
    fake.board().fault = Some("AzHL");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(adjuster.identity().unwrap().warning.is_some());
    let permit = adjuster.permit();
    let error = adjuster.move_axes(permit, 1.0, 1.0).await.unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-fault");
    assert_eq!(aligns(&fake.take_commands(QUESTION)), 0);
    let outcome = go(&adjuster, Axis::Azimuth, -1.0).await.unwrap();
    assert_eq!(outcome, MoveOutcome::Reached);
    fake.take_commands(QUESTION);

    let moving = long_move(&fake, &adjuster).await;
    fake.board().fault = Some("AzNC");
    let error = moving.await.unwrap().unwrap_err();
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-fault");
    assert_eq!(stops(&fake.take_commands(QUESTION)), 1);
}

#[tokio::test]
async fn rest_without_a_completion_is_judged_by_the_dialect() {
    // Over the WebSocket, ready after busy is the normal end; over USB the token is missing.
    for (dialect, expected) in [
        (Dialect::WebSocket, MoveOutcome::Reached),
        (Dialect::Serial, MoveOutcome::EndedEarly),
    ] {
        let fake = Fake::new(Rpa::new(dialect));
        let adjuster = connected(&fake, &settings()).await;
        fake.board().ending = Ending::Ready;
        fake.board().pace = 100;
        let outcome = go(&adjuster, Axis::Azimuth, 10.0).await.unwrap();
        assert_eq!(outcome, expected, "{dialect:?}");
    }
    // Somebody else stopped a homed device short of its target.
    let fake = Fake::new(Rpa::new(Dialect::WebSocket));
    let adjuster = connected(&fake, &settings()).await;
    let moving = long_move(&fake, &adjuster).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    fake.board().stop();
    assert_eq!(moving.await.unwrap().unwrap(), MoveOutcome::EndedEarly);
}

#[tokio::test]
async fn a_move_waits_for_a_ready_controller_with_fresh_reports() {
    let fake = Fake::new(Rpa::new(Dialect::WebSocket));
    let adjuster = connected(&fake, &settings()).await;
    fake.board().state = "MOVING";
    tokio::time::sleep(Duration::from_millis(30)).await;
    let moving = tokio::spawn({
        let adjuster = Arc::clone(&adjuster);
        async move { go(&adjuster, Axis::Azimuth, 1.0).await }
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(aligns(&fake.take_commands(QUESTION)), 0);
    fake.board().state = "READY";
    assert_eq!(moving.await.unwrap().unwrap(), MoveOutcome::Reached);

    // Reports that stopped coming allow nothing.
    fake.take_commands(QUESTION);
    fake.board().silent = true;
    tokio::time::sleep(Duration::from_millis(500)).await;
    go(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(aligns(&fake.take_commands(QUESTION)), 0);
}

#[tokio::test]
async fn home_is_where_it_was_stored() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let mut settings = settings();
    settings.azimuth.reversed = true;
    let adjuster = connected(&fake, &settings).await;
    let permit = adjuster.permit();
    assert!(adjuster.go_home(permit).await.is_err());
    adjuster.move_axes(permit, 3.0, 4.0).await.unwrap();
    adjuster.set_home().await.unwrap();
    adjuster.move_axes(permit, 7.0, -9.0).await.unwrap();
    let outcome = adjuster.go_home(permit).await.unwrap();
    assert_eq!(outcome, MoveOutcome::Reached);
    assert_eq!(fake.board().position, [-180, 240]);
}

#[tokio::test]
async fn home_is_found_whichever_way_the_positions_count() {
    for counts_down in [false, true] {
        let mut board = Rpa::new(Dialect::Serial);
        board.counts_down = counts_down;
        let fake = Fake::new(board);
        let adjuster = connected(&fake, &settings()).await;
        let permit = adjuster.permit();
        adjuster.set_home().await.unwrap();
        // Moved by the hand control of the device: nothing was learned yet.
        let away = [1200, -900];
        fake.board().position = away;
        fake.board().target = away;
        tokio::time::sleep(Duration::from_millis(100)).await;
        fake.take_commands(QUESTION);
        let outcome = adjuster.go_home(permit).await.unwrap();
        assert_eq!(outcome, MoveOutcome::Reached);
        assert_eq!(fake.board().position, [0, 0], "{counts_down}");
        // A short probe and the rest of the way, for each axis.
        assert_eq!(aligns(&fake.take_commands(QUESTION)), 4);
    }
}

// ----- Stops and lost links -----

#[tokio::test]
async fn a_stop_ends_a_move_and_nothing_follows_it() {
    for dialect in DIALECTS {
        let fake = Fake::new(Rpa::new(dialect));
        let adjuster = connected(&fake, &settings()).await;
        let old = adjuster.permit();
        let moving = long_move(&fake, &adjuster).await;
        adjuster.stop().await.unwrap();
        assert_eq!(fake.board().state, "READY");
        let error = moving.await.unwrap().unwrap_err();
        assert_eq!(error.kind, ErrorKind::Cancelled);
        let refused = adjuster.move_relative(old, Axis::Azimuth, 1.0).await;
        assert_eq!(refused.unwrap_err().kind, ErrorKind::Cancelled);
        let commands = fake.take_commands(QUESTION);
        assert_eq!((aligns(&commands), stops(&commands)), (1, 1));
        assert!(is_stop(commands.last().unwrap()));
    }
}

#[tokio::test]
async fn a_dropped_move_stops_the_axes() {
    for dialect in DIALECTS {
        let fake = Fake::new(Rpa::new(dialect));
        let adjuster = connected(&fake, &settings()).await;
        let moving = long_move(&fake, &adjuster).await;
        moving.abort();
        assert!(moving.await.unwrap_err().is_cancelled());
        drop(adjuster);
        fake.received(dialect.stop().trim_end()).await;
        fake.received(dialect.release().trim_end()).await;
        assert_eq!(fake.board().state, "READY");
    }
}

#[tokio::test]
async fn a_lost_link_ends_the_move_and_the_stop_goes_over_a_new_one() {
    for dialect in DIALECTS {
        let fake = Fake::new(Rpa::new(dialect));
        let adjuster = connected(&fake, &settings()).await;
        let moving = long_move(&fake, &adjuster).await;
        fake.die();
        let error = moving.await.unwrap().unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
        assert_ne!(
            error.reason.unwrap().id,
            "polar-adjuster-stop-failed",
            "{}",
            error.message
        );
        assert_eq!(fake.openings(), 2);
        assert!(!adjuster.is_connected());
        let commands = fake.take_commands(QUESTION);
        assert_eq!((aligns(&commands), stops(&commands)), (1, 1));
        adjuster.stop().await.unwrap();
        // Connecting anew is up to the user.
        adjuster.connect().await.unwrap();
        go(&adjuster, Axis::Azimuth, 0.1).await.unwrap();
    }
}

#[tokio::test]
async fn a_stop_that_does_not_arrive_says_so() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let adjuster = connected(&fake, &settings()).await;
    fake.stay_dead();
    fake.die_on("STOP");
    let error = adjuster.stop().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-stop-failed");
}

#[tokio::test]
async fn a_move_lost_with_the_link_is_never_sent_again() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let adjuster = connected(&fake, &settings()).await;
    fake.die_on("AzED");
    let error = go(&adjuster, Axis::Azimuth, 5.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    let commands = fake.take_commands(QUESTION);
    assert_eq!((aligns(&commands), stops(&commands)), (1, 1));
}

#[tokio::test]
async fn a_controller_that_falls_silent_is_lost() {
    let fake = Fake::new(Rpa::new(Dialect::WebSocket));
    let adjuster = connected(&fake, &settings()).await;
    let moving = long_move(&fake, &adjuster).await;
    fake.board().silent = true;
    fake.stay_dead();
    let error = moving.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Disconnected);
    assert_eq!(error.reason.unwrap().id, "polar-adjuster-stop-failed");
    assert!(!adjuster.is_connected());
}

#[tokio::test]
async fn a_move_without_an_end_is_stopped() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let short = Timing {
        align: Duration::from_millis(300),
        ..timing()
    };
    let adjuster = MlastroAdjuster::with_opener(
        Dialect::Serial,
        "fake".into(),
        fake.opener(),
        short,
        &settings(),
        EngagementState::default(),
    )
    .unwrap();
    adjuster.connect().await.unwrap();
    fake.board().ending = Ending::Never;
    let error = go(&adjuster, Axis::Azimuth, 1.0).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Timeout);
    let commands = fake.take_commands(QUESTION);
    assert_eq!((aligns(&commands), stops(&commands)), (1, 1));
}

// ----- Automated runs -----

fn sample(error: [f64; 2]) -> AdjustmentSample {
    AdjustmentSample {
        azimuth: Angle::from_deg(error[0] / 60.0),
        altitude: Angle::from_deg(error[1] / 60.0),
        tolerance: Angle::from_deg(1.0 / 60.0),
        stable: true,
        near_east_west: false,
    }
}

/// Moves to the right and up make the errors larger, as in the north.
fn measured(fake: &Fake, signs: [f64; 2]) -> [f64; 2] {
    let [azimuth, altitude] = fake.board().position.map(|arcsec| f64::from(arcsec) / 60.0);
    [18.0 + signs[0] * azimuth, 25.0 + signs[1] * altitude]
}

/// Run until the alignment holds or fails; returns the number of corrections.
async fn align(fake: &Fake, mut run: AdjustmentRun, signs: [f64; 2]) -> Result<usize, String> {
    let cancel = CancellationToken::new();
    for corrections in 0..30 {
        let step = run.correct(sample(measured(fake, signs)), &cancel).await;
        match step {
            Ok(AdjustmentStep::Moved(_)) => {}
            Ok(AdjustmentStep::Held(_)) => return Ok(corrections),
            Ok(step) => panic!("{step:?}"),
            Err(error) => return Err(error.reason.unwrap().id.into_owned()),
        }
    }
    panic!("no end");
}

#[tokio::test]
async fn a_run_converges_with_and_without_overshoot() {
    for dialect in DIALECTS {
        for overshoot in [Overshoot::Down, Overshoot::Off] {
            let fake = Fake::new(Rpa::new(dialect));
            let mut settings = settings();
            settings.mlastro.overshoot = overshoot;
            let adjuster = connected(&fake, &settings).await;
            let run = AdjustmentRun::start(adjuster).unwrap();
            let corrections = align(&fake, run, [1.0, 1.0]).await.unwrap();
            assert!((2..10).contains(&corrections), "{corrections}");
            let commands = fake.take_commands(QUESTION);
            assert_eq!(aligns(&commands), corrections);
        }
    }
}

#[tokio::test]
async fn altitude_goes_the_other_way_in_the_south() {
    let fake = Fake::new(Rpa::new(Dialect::Serial));
    let mut settings = settings();
    settings.mlastro.overshoot = Overshoot::Off;
    settings.mlastro.axis_mode = AxisMode::Larger;
    let adjuster = connected(&fake, &settings).await;
    let run = AdjustmentRun::start(adjuster)
        .unwrap()
        .with_latitude(Angle::from_deg(-33.0));
    align(&fake, run, [1.0, -1.0]).await.unwrap();
}

#[tokio::test]
async fn an_axis_that_runs_the_wrong_way_ends_the_run_or_is_turned_round_once() {
    for (auto_reverse, signs, expected) in [
        (
            false,
            [-1.0, 1.0],
            Err("polar-adjuster-wrong-direction".to_owned()),
        ),
        (true, [-1.0, 1.0], Ok(())),
    ] {
        let fake = Fake::new(Rpa::new(Dialect::Serial));
        let mut settings = settings();
        settings.mlastro.auto_reverse = auto_reverse;
        let adjuster = connected(&fake, &settings).await;
        let run = AdjustmentRun::start(Arc::clone(&adjuster) as _).unwrap();
        let result = align(&fake, run, signs).await.map(|_| ());
        assert_eq!(result, expected);
        assert_eq!(adjuster.settings().azimuth.reversed, auto_reverse);
    }
}

#[tokio::test]
async fn a_cancelled_correction_stops_the_axes() {
    let fake = Fake::new(Rpa::new(Dialect::WebSocket));
    let adjuster = connected(&fake, &settings()).await;
    fake.board().pace = 1;
    let mut run = AdjustmentRun::start(adjuster).unwrap();
    let cancel = CancellationToken::new();
    let running = tokio::spawn({
        let cancel = cancel.clone();
        async move { run.correct(sample([60.0, 60.0]), &cancel).await }
    });
    fake.received("{\"cmd\":\"align\"").await;
    cancel.cancel();
    let error = running.await.unwrap().unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    assert_eq!(fake.board().state, "READY");
    let commands = fake.take_commands(QUESTION);
    // Released after the last stop, since nobody holds the adjuster any more.
    assert_eq!(aligns(&commands), 1);
    assert!(is_align(&commands[0]) && is_stop(&commands[1]));
}
