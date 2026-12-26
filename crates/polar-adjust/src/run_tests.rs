// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/OapaControllerAlignsTest.cs (forwarding, move watch, calibration)

//! Automated runs against a scripted controller.

use std::collections::VecDeque;
use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_core::units::Angle;
use futures::future::BoxFuture;

use crate::adjuster::{AdjusterKind, PolarAdjuster};
use crate::fake::{Fake, Motion, loop_status};
use crate::motor::MotorAdjuster;
use crate::motor_tests::connected;
use crate::oapa::calibration::{CalibrationSample, CalibrationSampler, calibrate};
use crate::run::{AdjustmentRun, AdjustmentSample, AdjustmentStep, SkipReason};
use crate::settings::{BacklashMode, ParameterSource};

const CALIBRATED: &str = "<K|state:done|x:15.02,+1|y:14.98,-1|xplay:6.10,5.90,U|\
                          yplay:0.40,0.60,F|reason:Calibration complete|>";

fn sample(azimuth: f64, altitude: f64) -> AdjustmentSample {
    AdjustmentSample {
        azimuth: Angle::from_deg(azimuth / 60.0),
        altitude: Angle::from_deg(altitude / 60.0),
        tolerance: Angle::from_deg(0.5 / 60.0),
        stable: true,
        near_east_west: false,
    }
}

async fn start(kind: AdjusterKind, fake: &Fake) -> (Arc<MotorAdjuster>, AdjustmentRun) {
    let adjuster = connected(kind, fake).await;
    let run = AdjustmentRun::start(Arc::clone(&adjuster) as _).unwrap();
    (adjuster, run)
}

fn count(commands: &[String], start: &str) -> usize {
    commands
        .iter()
        .filter(|command| command.starts_with(start))
        .count()
}

// ----- Planned here (Avalon) -----

/// The loop against a mechanism with cross-talk: it probes, learns and converges.
#[tokio::test(start_paused = true)]
async fn the_upa_run_converges() {
    let fake = Fake::new();
    let (_, mut run) = start(AdjusterKind::AvalonUpa, &fake).await;
    let cancel = CancellationToken::new();
    let mut error = [f64::NAN; 2];
    for _ in 0..40 {
        let [x, y] = fake.script().position.map(f64::from);
        // Arcminutes; ten steps per unit.
        error = [
            12.0 - 0.3 * x / 10.0 + 0.02 * y / 10.0,
            -9.0 + 0.01 * x / 10.0 + 2.0 * y / 10.0,
        ];
        if error[0].hypot(error[1]) < 0.5 {
            break;
        }
        run.correct(sample(error[0], error[1]), &cancel)
            .await
            .unwrap();
    }
    assert!(error[0].hypot(error[1]) < 0.5, "{error:?}");
    fake.take_commands();
    let held = run.correct(sample(error[0], error[1]), &cancel).await;
    assert!(matches!(held.unwrap(), AdjustmentStep::Held(_)));
    run.finish().await.unwrap();
    assert_eq!(fake.take_commands(), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn unusable_measurements_move_nothing() {
    for kind in [AdjusterKind::AvalonUpa, AdjusterKind::Oapa] {
        let fake = Fake::new();
        let (_, mut run) = start(kind, &fake).await;
        let cancel = CancellationToken::new();
        let unstable = AdjustmentSample {
            stable: false,
            ..sample(10.0, 10.0)
        };
        for unusable in [unstable, sample(f64::NAN, 1.0)] {
            let step = run.correct(unusable, &cancel).await.unwrap();
            assert_eq!(step, AdjustmentStep::Skipped(SkipReason::Unstable));
        }
        assert_eq!(fake.take_commands(), [""; 0]);
    }
    let fake = Fake::new();
    let (_, mut run) = start(AdjusterKind::AvalonUpa, &fake).await;
    let near = AdjustmentSample {
        near_east_west: true,
        ..sample(10.0, 10.0)
    };
    let step = run.correct(near, &CancellationToken::new()).await.unwrap();
    assert_eq!(step, AdjustmentStep::Skipped(SkipReason::NearEastWest));
    assert_eq!(fake.take_commands(), [""; 0]);
}

#[tokio::test(start_paused = true)]
async fn a_motor_that_stays_stuck_ends_the_run() {
    let fake = Fake::new();
    let (_, mut run) = start(AdjusterKind::AvalonUpa, &fake).await;
    fake.script().motion = Motion::Stuck;
    let cancel = CancellationToken::new();
    for _ in 0..2 {
        let step = run.correct(sample(10.0, 10.0), &cancel).await.unwrap();
        assert!(matches!(step, AdjustmentStep::Failed(_)), "{step:?}");
    }
    let error = run.correct(sample(10.0, 10.0), &cancel).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Driver);
    let commands = fake.take_commands();
    assert_eq!(count(&commands, "$J"), 3);
    assert_eq!(commands.last().unwrap(), "0x85");
    let ended = run.correct(sample(10.0, 10.0), &cancel).await.unwrap_err();
    assert_eq!(ended.kind, ErrorKind::Cancelled);
}

#[tokio::test(start_paused = true)]
async fn a_lost_link_is_an_error_and_not_the_end_of_the_alignment() {
    for (kind, start_of_command) in [(AdjusterKind::AvalonUpa, "$J"), (AdjusterKind::Oapa, "$E")] {
        let fake = Fake::new();
        let (_, mut run) = start(kind, &fake).await;
        fake.script().die_on = Some(start_of_command);
        fake.script().revive_on = usize::MAX;
        let error = run
            .correct(sample(10.0, 10.0), &CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected, "{error}");
    }
}

// ----- Cancellation -----

#[tokio::test(start_paused = true)]
async fn cancelling_stops_the_axes_and_ends_the_run() {
    for (kind, moving, last) in [
        (AdjusterKind::AvalonUpa, "$J", "0x85"),
        (AdjusterKind::Oapa, "$E", "$A=0"),
    ] {
        let fake = Fake::new();
        let (_, mut run) = start(kind, &fake).await;
        fake.script().motion = Motion::Creep(0.1);
        fake.script().status = loop_status("moving_x", 1);
        let cancel = CancellationToken::new();
        let correcting = tokio::spawn({
            let cancel = cancel.clone();
            async move { (run.correct(sample(10.0, 10.0), &cancel).await, run) }
        });
        fake.received(moving).await;
        cancel.cancel();
        let (result, mut run) = correcting.await.unwrap();
        assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
        fake.received(last).await;
        fake.take_commands();
        let again = run
            .correct(sample(10.0, 10.0), &CancellationToken::new())
            .await;
        assert_eq!(again.unwrap_err().kind, ErrorKind::Cancelled);
        assert_eq!(count(&fake.take_commands(), "$"), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_dropped_run_stops_the_axes() {
    for (kind, stop) in [(AdjusterKind::AvalonUpa, "0x85"), (AdjusterKind::Oapa, "!")] {
        let fake = Fake::new();
        let (_adjuster, run) = start(kind, &fake).await;
        drop(run);
        fake.received(stop).await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_stop_from_elsewhere_ends_the_run() {
    let fake = Fake::new();
    let (adjuster, mut run) = start(AdjusterKind::Oapa, &fake).await;
    adjuster.stop().await.unwrap();
    fake.take_commands();
    let ended = run
        .correct(sample(10.0, 10.0), &CancellationToken::new())
        .await;
    assert_eq!(ended.unwrap_err().kind, ErrorKind::Cancelled);
    assert_eq!(count(&fake.take_commands(), "$E"), 0);
}

// ----- Planned by the controller (OAPA) -----

#[tokio::test(start_paused = true)]
async fn the_controller_gets_tolerance_and_error_and_its_move_is_awaited() {
    let fake = Fake::new();
    let (_, mut run) = start(AdjusterKind::Oapa, &fake).await;
    {
        let mut script = fake.script();
        script.status = loop_status("waiting", 3);
        script.statuses = [
            ("waiting", 2),
            ("waiting", 2),
            ("moving_y", 3),
            ("moving_y", 3),
        ]
        .map(|(phase, moves)| loop_status(phase, moves))
        .into();
    }
    let cancel = CancellationToken::new();
    let step = run.correct(sample(26.0, -18.0), &cancel).await.unwrap();
    let AdjustmentStep::Controller {
        status,
        still_moving,
        calibrated,
        ..
    } = step
    else {
        panic!("{step:?}");
    };
    assert_eq!((status.moves, still_moving), (3, false));
    assert_eq!(calibrated, None);
    let commands = fake.take_commands();
    assert_eq!(commands[..2], ["$T=0.5", "$E=26.000,-18.000"]);
    assert_eq!(count(&commands, "$L?"), 5);

    // The controller owns the moves, so the end of the alignment ends its run too.
    run.finish().await.unwrap();
    assert_eq!(fake.take_commands(), ["!", "$A=0"]);
}

#[tokio::test(start_paused = true)]
async fn a_move_over_before_the_first_look_is_not_waited_for() {
    let fake = Fake::new();
    let (_, mut run) = start(AdjusterKind::Oapa, &fake).await;
    fake.script().status = loop_status("waiting", 3);
    fake.script().statuses = [loop_status("waiting", 2)].into();
    run.correct(sample(1.0, 0.5), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(count(&fake.take_commands(), "$L?"), 2);
}

#[tokio::test(start_paused = true)]
async fn the_wait_for_a_move_has_a_limit() {
    let fake = Fake::new();
    let (_, mut run) = start(AdjusterKind::Oapa, &fake).await;
    fake.script().status = loop_status("moving_x", 3);
    let step = run
        .correct(sample(30.0, -20.0), &CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(
        step,
        AdjustmentStep::Controller {
            still_moving: true,
            ..
        }
    ));
}

#[tokio::test(start_paused = true)]
async fn a_calibration_the_controller_finished_is_taken_over_once() {
    let fake = Fake::new();
    let (adjuster, mut run) = start(AdjusterKind::Oapa, &fake).await;
    let cancel = CancellationToken::new();
    fake.script().calibration = CALIBRATED.into();
    let before = adjuster.settings();
    // Not calibrating yet: the result is an earlier one.
    run.correct(sample(30.0, -20.0), &cancel).await.unwrap();
    fake.script().status = loop_status("calibrating", 2);
    run.correct(sample(30.0, -20.0), &cancel).await.unwrap();
    assert_eq!(adjuster.settings(), before);

    fake.script().status = loop_status("waiting", 0);
    fake.take_commands();
    let step = run.correct(sample(30.0, -20.0), &cancel).await.unwrap();
    let AdjustmentStep::Controller {
        calibrated: Some(taken),
        ..
    } = step
    else {
        panic!("{step:?}");
    };
    assert_eq!(*taken, adjuster.settings());
    assert!((taken.azimuth.steps_per_unit - 15.02).abs() < 1e-4);
    assert!((taken.altitude.steps_per_unit - 14.98).abs() < 1e-4);
    assert!((taken.azimuth.backlash - 6.0).abs() < 1e-4);
    assert!((taken.altitude.backlash - 0.5).abs() < 1e-4);
    assert_eq!(
        taken.oapa.azimuth.backlash_mode,
        BacklashMode::Unidirectional
    );
    assert_eq!(
        taken.oapa.azimuth.factor_source,
        ParameterSource::Calibrated
    );
    assert_eq!(
        count(&fake.take_commands(), "$F="),
        0,
        "it has them already"
    );
}

#[tokio::test(start_paused = true)]
async fn firmware_without_the_protocol_cannot_run() {
    let fake = Fake::new();
    fake.script().protocol = "ok";
    let adjuster = connected(AdjusterKind::Oapa, &fake).await;
    let Err(error) = AdjustmentRun::start(Arc::clone(&adjuster) as _) else {
        panic!("the run started");
    };
    assert_eq!(error.kind, ErrorKind::NotSupported);
    assert!(error.to_string().contains(crate::oapa::ALIGNMENT_FIRMWARE));
}

// ----- Calibration on own frames -----

/// The last frame repeats; without any, solving fails.
struct Frames {
    queue: VecDeque<CalibrationSample>,
    taken: usize,
}

impl Frames {
    fn new(frames: impl IntoIterator<Item = CalibrationSample>) -> Self {
        Self {
            queue: frames.into_iter().collect(),
            taken: 0,
        }
    }
}

impl CalibrationSampler for Frames {
    fn sample(&mut self) -> BoxFuture<'_, DeviceResult<CalibrationSample>> {
        self.taken += 1;
        let frame = self.queue.front().copied();
        if self.queue.len() > 1 {
            self.queue.pop_front();
        }
        Box::pin(async move {
            frame.ok_or_else(|| DeviceError::new(ErrorKind::Driver, "plate solve failed"))
        })
    }
}

/// Due north at 45 degrees both axes are 1:1.
fn field(azimuth: f64, altitude: f64) -> CalibrationSample {
    CalibrationSample { altitude, azimuth }
}

fn calibration(state: &str) -> String {
    format!("<K|state:{state}|x:-|y:-|xplay:-|yplay:-|reason:r|>")
}

#[tokio::test(start_paused = true)]
async fn the_feed_forwards_the_displacement_until_the_controller_is_done() {
    let fake = Fake::new();
    let adjuster = connected(AdjusterKind::Oapa, &fake).await;
    fake.script().calibrations = ["done", "baseline", "probing"].map(calibration).into();
    fake.script().calibration = CALIBRATED.into();
    let mut frames = Frames::new([
        field(0.0, 45.0),
        field(0.0, 45.0),
        field(0.5, 45.0),
        field(0.5, 45.25),
    ]);
    let mut seen = Vec::new();
    let report = calibrate(
        &*adjuster,
        adjuster.permit(),
        &mut frames,
        &CancellationToken::new(),
        |progress| seen.push(progress.displacement_arcmin),
    )
    .await
    .unwrap();
    assert!(report.result.is_some());
    assert_eq!(seen.len(), 4, "the earlier result does not end the run");
    assert!((seen[2][0] - 30.0).abs() < 1e-6);
    assert!((seen[3][1] - 15.0).abs() < 1e-3);
    let commands = fake.take_commands();
    assert_eq!(commands[0], "$C=2");
    assert_eq!(count(&commands, "$E="), 4);
    assert_eq!(count(&commands, "$T="), 0);
}

#[tokio::test(start_paused = true)]
async fn a_calibration_that_never_starts_ends_within_a_few_frames() {
    let fake = Fake::new();
    let adjuster = connected(AdjusterKind::Oapa, &fake).await;
    fake.script().calibration = calibration("idle");
    let mut frames = Frames::new([field(0.0, 45.0)]);
    let cancel = CancellationToken::new();
    let error = calibrate(&*adjuster, adjuster.permit(), &mut frames, &cancel, |_| {})
        .await
        .unwrap_err();
    assert!(error.to_string().contains("did not start"), "{error}");
    assert!(frames.taken <= 3);
}

#[tokio::test(start_paused = true)]
async fn a_frame_that_cannot_be_solved_stops_the_calibration() {
    let fake = Fake::new();
    let adjuster = connected(AdjusterKind::Oapa, &fake).await;
    let mut frames = Frames::new([]);
    let cancel = CancellationToken::new();
    let error = calibrate(&*adjuster, adjuster.permit(), &mut frames, &cancel, |_| {})
        .await
        .unwrap_err();
    assert!(error.to_string().contains("plate solve failed"));
    assert_eq!(fake.take_commands(), ["$C=2", "!", "$A=0"]);
}
