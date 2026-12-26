// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alignment workflow against in-process camera, solver and mount fixtures.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use ferrosky_core::{
    CancellationToken,
    coords::{Epoch, Equatorial, Horizontal, Site},
    frame::{Pixels, RawFrame, SensorType},
    units::Angle,
};
use ferrosky_imaging::CapturedImage;
use ferrosky_platesolve::{Backend, Geometry, Parity, Solution, SolveError, SolveHint};
use ferrosky_polar::{
    math::{
        determination::PolarError, estimator::topocentric_for_residual,
        position::equatorial_from_horizontal, refraction::RefractionParameters, vector3::Vector3,
    },
    workflow::{
        seams::{PaCamera, PaCaptureParams, PaError, PaMount, PaMountSnapshot, PaSolver},
        session::{
            PaControl, PaDevices, PaEstimation, PaEvent, PaMeasurementStatus, PaMethod, PaOptions,
            PaStep, run,
        },
    },
};
use futures::future::BoxFuture;
use jiff::Timestamp;

fn options(manual_mode: bool) -> PaOptions {
    PaOptions {
        method: PaMethod::ThreePoint,
        site: Site {
            latitude: Angle::from_deg(48.0),
            longitude: Angle::from_deg(7.0),
            elevation_m: 250.0,
        },
        capture: PaCaptureParams {
            exposure: Duration::from_millis(1),
            binning: Some(2),
            gain: None,
            offset: None,
        },
        start: None,
        manual_mode,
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

fn at() -> Timestamp {
    "2026-11-26T00:00:00Z".parse().unwrap()
}

fn sky_sequence(site: &Site) -> ([Equatorial; 3], Equatorial) {
    let initial = PolarError {
        azimuth: Angle::from_deg(2.0),
        altitude: Angle::from_deg(0.5),
    };
    let to_sky = |direction| {
        equatorial_from_horizontal(
            direction,
            site,
            at(),
            0.0,
            RefractionParameters::default().atmosphere(),
        )
    };
    let axis = Vector3::from_horizontal(Horizontal {
        az: initial.azimuth,
        alt: site.latitude + initial.altitude,
    });
    let reference = Horizontal {
        az: Angle::from_deg(60.0),
        alt: Angle::from_deg(55.0),
    };
    let start = Vector3::from_horizontal(reference);
    let points = [60.0, 30.0, 0.0].map(|rotation| {
        to_sky(
            start
                .rotate(axis, Angle::from_deg(rotation))
                .to_horizontal(),
        )
    });
    let corrected = to_sky(topocentric_for_residual(
        reference,
        initial,
        PolarError::default(),
    ));
    (points, corrected)
}

struct Camera;

impl PaCamera for Camera {
    fn capture<'a>(
        &'a self,
        params: PaCaptureParams,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Arc<CapturedImage>, PaError>> {
        Box::pin(async move {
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

struct Solver(Mutex<VecDeque<Option<Equatorial>>>);

impl Solver {
    fn new(points: impl IntoIterator<Item = Option<Equatorial>>) -> Self {
        Self(Mutex::new(points.into_iter().collect()))
    }
}

impl PaSolver for Solver {
    fn solve<'a>(
        &'a self,
        _image: &'a CapturedImage,
        _hint: Option<SolveHint>,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, PaError>> {
        Box::pin(async {
            let center = self
                .0
                .lock()
                .unwrap()
                .pop_front()
                .expect("solver sequence exhausted");
            Ok(Solution {
                backend: Backend::Simulator,
                wcs: None,
                geometry: Geometry {
                    center: center.ok_or_else(|| SolveError::NoSolution("mock outlier".into()))?,
                    scale_arcsec_per_px: [1.5, 1.5],
                    position_angle: Angle::ZERO,
                    parity: Parity::Positive,
                },
            })
        })
    }
}

#[derive(Default)]
struct Mount {
    moves: AtomicUsize,
    stops: AtomicUsize,
    slews: AtomicUsize,
    block_rotation: bool,
}

impl PaMount for Mount {
    fn snapshot(&self) -> PaMountSnapshot {
        let point = self.moves.load(Ordering::Relaxed) as f64;
        PaMountSnapshot {
            connected: true,
            slewing: false,
            pointing: Some(Equatorial {
                ra: Angle::from_deg(120.0 + point * 30.0),
                dec: Angle::from_deg(40.0 + point * 0.01),
                epoch: Epoch::J2000,
            }),
        }
    }

    fn rotate_ra_axis<'a>(
        &'a self,
        delta: Angle,
        _rate: f64,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async move {
            assert!((delta.deg() - 30.0).abs() < 1e-9);
            self.moves.fetch_add(1, Ordering::Relaxed);
            if self.block_rotation {
                cancellation.cancelled().await;
                return Err(PaError::Cancelled);
            }
            Ok(())
        })
    }

    fn slew_to_alt_az<'a>(
        &'a self,
        _position: Horizontal,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async {
            self.slews.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {
            self.stops.fetch_add(1, Ordering::Relaxed);
        })
    }
}

fn devices<'a>(solver: &'a Solver, mount: Option<&'a Mount>) -> PaDevices<'a> {
    PaDevices {
        camera: &Camera,
        solver,
        mount: mount.map(|mount| mount as &dyn PaMount),
        guider: None,
        weather: None,
        stars: None,
        adjuster: None,
        dut1: &|_| 0.0,
    }
}

#[tokio::test]
async fn automatic_session_moves_twice_and_resets_confirmation_on_failed_solve() {
    let mut options = options(false);
    options.start = Some(Horizontal {
        alt: Angle::from_deg(25.0),
        az: Angle::from_deg(180.0),
    });
    let (reference, corrected) = sky_sequence(&options.site);
    let solver = Solver::new(reference.map(Some).into_iter().chain([
        Some(corrected),
        None,
        Some(corrected),
        Some(corrected),
    ]));
    let mount = Mount::default();
    let control = PaControl::new(CancellationToken::new());
    let mut events = Vec::new();
    let outcome = run(
        &options,
        devices(&solver, Some(&mount)),
        &control,
        |event| events.push(event),
    )
    .await
    .unwrap();
    assert!(outcome.achieved);
    let measurements = events
        .iter()
        .filter_map(|event| match event {
            PaEvent::Measurement(measurement) => Some(*measurement),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(measurements.len(), 5);
    assert_eq!(measurements[0].estimation, PaEstimation::ThreePoint);
    let initial = measurements[0].error.unwrap();
    assert!((initial.azimuth.deg() - 2.0).abs() < 1e-8);
    assert!((initial.altitude.deg() - 0.5).abs() < 1e-8);
    assert!(measurements[0].declination_spread_large);
    assert_eq!(measurements[1].consecutive_below_tolerance, 1);
    assert_eq!(measurements[2].status, PaMeasurementStatus::CaptureFailed);
    assert_eq!(measurements[2].consecutive_below_tolerance, 0);
    assert_eq!(measurements[3].consecutive_below_tolerance, 1);
    assert_eq!(measurements[4].consecutive_below_tolerance, 2);
    assert!(measurements[4].auto_finish_met);
    assert!(events.iter().any(|event| matches!(
        event,
        PaEvent::Frame {
            correction: Some(_),
            ..
        }
    )));
    assert_eq!(mount.moves.load(Ordering::Relaxed), 2);
    assert_eq!(mount.slews.load(Ordering::Relaxed), 1);
    assert_eq!(mount.stops.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn blind_manual_session_waits_for_solved_ra_displacement() {
    let options = options(true);
    let ([first, second, third], corrected) = sky_sequence(&options.site);
    let solver = Solver::new([first, first, second, third, corrected, corrected].map(Some));
    let control = PaControl::new(CancellationToken::new());
    let mut images = 0;
    let outcome = run(&options, devices(&solver, None), &control, |event| {
        if matches!(event, PaEvent::Frame { .. }) {
            images += 1;
        }
    })
    .await
    .unwrap();
    assert!(outcome.achieved);
    assert_eq!(images, 5);
}

#[tokio::test]
async fn pause_defers_motion_and_cancellation_stops_the_moving_mount() {
    let options = options(false);
    let (reference, _) = sky_sequence(&options.site);
    let solver = Solver::new(reference.map(Some));
    let mount = Mount {
        block_rotation: true,
        ..Mount::default()
    };
    let control = PaControl::new(CancellationToken::new());
    let (notify, paused) = tokio::sync::oneshot::channel();
    let mut notify = Some(notify);
    let session = run(
        &options,
        devices(&solver, Some(&mount)),
        &control,
        |event| {
            if matches!(
                event,
                PaEvent::Step {
                    step: PaStep::Measuring2,
                    ..
                }
            ) {
                control.pause();
            }
            if matches!(
                event,
                PaEvent::Progress {
                    status: "paused",
                    ..
                }
            ) && let Some(notify) = notify.take()
            {
                notify.send(()).unwrap();
            }
        },
    );
    let check = async {
        paused.await.unwrap();
        assert_eq!(mount.moves.load(Ordering::Relaxed), 0);
        control.resume();
        while mount.moves.load(Ordering::Relaxed) == 0 {
            tokio::task::yield_now().await;
        }
        control.stop();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(session, check)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(PaError::Cancelled)));
    assert_eq!(mount.moves.load(Ordering::Relaxed), 1);
    assert_eq!(mount.stops.load(Ordering::Relaxed), 1);
}
