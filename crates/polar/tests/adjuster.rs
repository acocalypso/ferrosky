// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The motorized adjuster within an alignment session, against a scripted one.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use ferrosky_core::{
    CancellationToken,
    coords::{Epoch, Equatorial, Horizontal, Site},
    error::{DeviceError, DeviceResult, ErrorKind},
    frame::{Pixels, RawFrame, SensorType},
    units::Angle,
};
use ferrosky_imaging::CapturedImage;
use ferrosky_platesolve::{Backend, Geometry, Parity, Solution, SolveHint};
use ferrosky_polar::{
    math::{
        determination::PolarError, estimator::topocentric_for_residual,
        position::equatorial_from_horizontal, refraction::RefractionParameters, vector3::Vector3,
    },
    workflow::{
        seams::{
            PaAdjuster, PaAdjusterOutcome, PaAdjusterSample, PaAdjusterStep, PaCamera,
            PaCaptureParams, PaError, PaMount, PaMountSnapshot, PaSolver,
        },
        session::{PaControl, PaDevices, PaEvent, PaMethod, PaOptions, PaOutcome, run},
    },
};
use futures::future::BoxFuture;
use jiff::Timestamp;

fn at() -> Timestamp {
    "2026-11-26T00:00:00Z".parse().unwrap()
}

fn options() -> PaOptions {
    PaOptions {
        method: PaMethod::ThreePoint,
        site: Site {
            latitude: Angle::from_deg(48.0),
            longitude: Angle::from_deg(7.0),
            elevation_m: 250.0,
        },
        capture: PaCaptureParams {
            exposure: Duration::from_millis(1),
            binning: None,
            gain: None,
            offset: None,
        },
        start: None,
        manual_mode: false,
        rotation: Angle::from_deg(30.0),
        rate_deg_s: 4.0,
        correct_for_refraction: true,
        settle: Duration::ZERO,
        tolerance: Angle::from_arcmin(1.0),
        auto_finish: true,
        required_consecutive: 2,
        wait_between: Duration::ZERO,
    }
}

/// The mount base: the sky it sees depends on the polar error left.
struct Base {
    residual: Mutex<PolarError>,
    reference: Mutex<VecDeque<Equatorial>>,
}

const INITIAL: [f64; 2] = [2.0, 0.5];

fn error(azimuth: f64, altitude: f64) -> PolarError {
    PolarError {
        azimuth: Angle::from_deg(azimuth),
        altitude: Angle::from_deg(altitude),
    }
}

fn to_sky(direction: Horizontal) -> Equatorial {
    equatorial_from_horizontal(
        direction,
        &options().site,
        at(),
        0.0,
        RefractionParameters::default().atmosphere(),
    )
}

fn reference() -> Horizontal {
    Horizontal {
        az: Angle::from_deg(60.0),
        alt: Angle::from_deg(55.0),
    }
}

impl Base {
    fn new() -> Self {
        let initial = error(INITIAL[0], INITIAL[1]);
        let axis = Vector3::from_horizontal(Horizontal {
            az: initial.azimuth,
            alt: options().site.latitude + initial.altitude,
        });
        let start = Vector3::from_horizontal(reference());
        Self {
            residual: Mutex::new(initial),
            reference: Mutex::new(
                [60.0, 30.0, 0.0]
                    .map(|rotation| {
                        to_sky(
                            start
                                .rotate(axis, Angle::from_deg(rotation))
                                .to_horizontal(),
                        )
                    })
                    .into(),
            ),
        }
    }
}

struct Camera;

impl PaCamera for Camera {
    fn capture<'a>(
        &'a self,
        params: PaCaptureParams,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Arc<CapturedImage>, PaError>> {
        Box::pin(async move {
            tokio::task::yield_now().await;
            Ok(Arc::new(CapturedImage {
                frame: RawFrame {
                    width: 16,
                    height: 16,
                    bit_depth: 16,
                    pixels: Pixels::from_shared(Arc::new([0; 256])),
                    sensor_type: SensorType::Monochrome,
                    bayer_offset: (0, 0),
                    exposure_start: at(),
                    exposure_duration: params.exposure,
                },
                meta: Arc::default(),
            }))
        })
    }
}

impl PaSolver for Base {
    fn solve<'a>(
        &'a self,
        _image: &'a CapturedImage,
        _hint: Option<SolveHint>,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, PaError>> {
        Box::pin(async {
            let center = self.reference.lock().unwrap().pop_front();
            let center = center.unwrap_or_else(|| {
                to_sky(topocentric_for_residual(
                    reference(),
                    error(INITIAL[0], INITIAL[1]),
                    *self.residual.lock().unwrap(),
                ))
            });
            Ok(Solution {
                backend: Backend::Simulator,
                wcs: None,
                geometry: Geometry {
                    center,
                    scale_arcsec_per_px: [1.5, 1.5],
                    position_angle: Angle::ZERO,
                    parity: Parity::Positive,
                },
            })
        })
    }
}

struct Mount;

impl PaMount for Mount {
    fn snapshot(&self) -> PaMountSnapshot {
        PaMountSnapshot {
            connected: true,
            slewing: false,
            pointing: Some(Equatorial {
                ra: Angle::from_deg(120.0),
                dec: Angle::from_deg(40.0),
                epoch: Epoch::J2000,
            }),
        }
    }

    fn rotate_ra_axis<'a>(
        &'a self,
        _delta: Angle,
        _rate: f64,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async { Ok(()) })
    }

    fn slew_to_alt_az<'a>(
        &'a self,
        _position: Horizontal,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async { Ok(()) })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// What the scripted adjuster does with a measurement above the tolerance.
#[derive(Clone, Copy)]
enum Script {
    /// Take away half of the error.
    Halve,
    /// Remove the whole error, as the operator does after a failure.
    FailButFix,
    /// Move until cancelled, then remove the whole error in the next run.
    MoveOnFirst,
}

struct Motors<'a> {
    base: &'a Base,
    script: Script,
    finish_fails: Mutex<bool>,
    log: Mutex<Vec<&'static str>>,
}

impl<'a> Motors<'a> {
    fn new(base: &'a Base, script: Script) -> Self {
        Self {
            base,
            script,
            finish_fails: Mutex::new(false),
            log: Mutex::default(),
        }
    }

    fn note(&self, call: &'static str) {
        self.log.lock().unwrap().push(call);
    }

    fn count(&self, call: &str) -> usize {
        let log = self.log.lock().unwrap();
        log.iter().filter(|entry| **entry == call).count()
    }
}

impl PaAdjuster for Motors<'_> {
    fn begin(&self) -> BoxFuture<'_, DeviceResult<()>> {
        self.note("begin");
        Box::pin(async { Ok(()) })
    }

    fn correct<'a>(
        &'a self,
        sample: PaAdjusterSample,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, DeviceResult<PaAdjusterStep>> {
        Box::pin(async move {
            assert!(sample.stable);
            if sample.azimuth.arcmin().hypot(sample.altitude.arcmin()) <= sample.tolerance.arcmin()
            {
                self.note("hold");
                return Ok(PaAdjusterStep::new(PaAdjusterOutcome::Held));
            }
            self.note("move");
            match self.script {
                Script::Halve => {
                    let mut residual = self.base.residual.lock().unwrap();
                    *residual = error(residual.azimuth.deg() / 2.0, residual.altitude.deg() / 2.0);
                }
                Script::FailButFix => {
                    *self.base.residual.lock().unwrap() = PolarError::default();
                    return Err(
                        DeviceError::new(ErrorKind::Disconnected, "the cable is out")
                            .with_reason("device-not-connected"),
                    );
                }
                Script::MoveOnFirst => {
                    if self.count("begin") == 1 {
                        cancellation.cancelled().await;
                        self.note("rest");
                        return Err(DeviceError::cancelled());
                    }
                    *self.base.residual.lock().unwrap() = PolarError::default();
                }
            }
            Ok(PaAdjusterStep {
                azimuth: Some(1.0),
                ..PaAdjusterStep::new(PaAdjusterOutcome::Moved)
            })
        })
    }

    fn finish(&self) -> BoxFuture<'_, DeviceResult<()>> {
        self.note("finish");
        let fails = std::mem::take(&mut *self.finish_fails.lock().unwrap());
        Box::pin(async move {
            if fails {
                Err(DeviceError::new(ErrorKind::Timeout, "still moving"))
            } else {
                Ok(())
            }
        })
    }

    fn cancel(&self) -> BoxFuture<'_, DeviceResult<()>> {
        self.note("cancel");
        Box::pin(async { Ok(()) })
    }
}

async fn align(
    motors: &Motors<'_>,
    control: &PaControl,
    mut observe: impl FnMut(&PaEvent) + Send,
) -> (
    Result<PaOutcome, PaError>,
    Vec<(PaAdjusterOutcome, bool, Option<String>)>,
) {
    let mut steps = Vec::new();
    let devices = PaDevices {
        camera: &Camera,
        solver: motors.base,
        mount: Some(&Mount),
        guider: None,
        weather: None,
        stars: None,
        adjuster: Some(motors),
        dut1: &|_| 0.0,
    };
    let result = tokio::time::timeout(
        Duration::from_secs(20),
        run(&options(), devices, control, |event| {
            observe(&event);
            if let PaEvent::Adjuster {
                step, automatic, ..
            } = event
            {
                steps.push((step.outcome, automatic, step.detail));
            }
        }),
    )
    .await
    .unwrap();
    (result, steps)
}

fn control() -> PaControl {
    PaControl::new(CancellationToken::new())
}

#[tokio::test]
async fn the_motors_converge_and_the_session_finishes_with_them_at_rest() {
    let base = Base::new();
    let motors = Motors::new(&base, Script::Halve);
    let (result, steps) = align(&motors, &control(), |_| {}).await;
    let outcome = result.unwrap();
    assert!(outcome.achieved);
    assert!(
        outcome
            .final_measurement
            .unwrap()
            .error
            .unwrap()
            .total()
            .arcmin()
            <= 1.0
    );
    assert_eq!(steps.first().unwrap().0, PaAdjusterOutcome::Started);
    assert_eq!(steps.last().unwrap().0, PaAdjusterOutcome::Finished);
    assert!(steps.iter().all(|step| step.1));
    assert_eq!(motors.count("begin"), 1);
    assert_eq!(motors.count("move"), 7);
    assert_eq!(motors.count("finish"), 1);
    assert_eq!(motors.count("cancel"), 0);
}

#[tokio::test]
async fn a_lost_adjuster_leaves_the_session_to_the_operator() {
    let base = Base::new();
    let motors = Motors::new(&base, Script::FailButFix);
    let (result, steps) = align(&motors, &control(), |_| {}).await;
    assert!(result.unwrap().achieved);
    assert_eq!(steps.len(), 2);
    assert_eq!(
        steps[1],
        (
            PaAdjusterOutcome::Failed,
            false,
            Some("the cable is out".into())
        )
    );
    // Nothing more is asked of it.
    assert_eq!(*motors.log.lock().unwrap(), ["begin", "move"]);
}

#[tokio::test]
async fn axes_that_do_not_come_to_rest_keep_the_session_from_finishing() {
    let base = Base::new();
    *base.residual.lock().unwrap() = PolarError::default();
    let motors = Motors::new(&base, Script::Halve);
    *motors.finish_fails.lock().unwrap() = true;
    let mut met = Vec::new();
    let (result, steps) = align(&motors, &control(), |event| {
        if let PaEvent::Measurement(measurement) = event {
            met.push(measurement.auto_finish_met);
        }
    })
    .await;
    // The operator confirms it afterwards with two more measurements.
    assert!(result.unwrap().achieved);
    assert_eq!(met, [false, false, false, false, true]);
    assert_eq!(steps.last().unwrap().0, PaAdjusterOutcome::Failed);
    assert!(!steps.last().unwrap().1);
}

#[tokio::test]
async fn a_pause_rests_the_axes_first_and_resume_starts_a_new_run() {
    let base = Base::new();
    let motors = Motors::new(&base, Script::MoveOnFirst);
    let control = control();
    let mut rested = false;
    let session = align(&motors, &control, |event| {
        if matches!(
            event,
            PaEvent::Progress {
                status: "paused",
                ..
            }
        ) {
            rested = motors.count("rest") == 1;
            control.resume();
        }
    });
    let pause = async {
        while motors.count("move") == 0 {
            tokio::task::yield_now().await;
        }
        control.pause();
    };
    let ((result, steps), ()) = tokio::join!(session, pause);
    assert!(result.unwrap().achieved);
    assert!(rested, "paused was reported before the axes rested");
    assert_eq!(motors.count("begin"), 2);
    assert!(steps.iter().all(|step| step.1));
}

#[tokio::test]
async fn a_pause_that_is_over_at_once_still_starts_a_new_run() {
    let base = Base::new();
    let motors = Motors::new(&base, Script::MoveOnFirst);
    let control = control();
    let pause = async {
        while motors.count("move") == 0 {
            tokio::task::yield_now().await;
        }
        control.pause();
        control.resume();
    };
    let ((result, steps), ()) = tokio::join!(align(&motors, &control, |_| {}), pause);
    assert!(result.unwrap().achieved);
    assert_eq!(motors.count("rest"), 1);
    assert_eq!(motors.count("begin"), 2);
    assert!(steps.iter().all(|step| step.1));
}

#[tokio::test]
async fn stopping_the_session_during_a_move_waits_for_the_axes() {
    let base = Base::new();
    let motors = Motors::new(&base, Script::MoveOnFirst);
    let control = control();
    let stop = async {
        while motors.count("move") == 0 {
            tokio::task::yield_now().await;
        }
        control.stop();
    };
    let ((result, _), ()) = tokio::join!(align(&motors, &control, |_| {}), stop);
    assert!(matches!(result, Err(PaError::Cancelled)));
    assert_eq!(*motors.log.lock().unwrap(), ["begin", "move", "rest"]);
}
