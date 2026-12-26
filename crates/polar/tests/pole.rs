// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The pole method on synthetic solves: its geometry, and a whole session.

use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};

use ferrosky_astrometry::sphere::{along, bearing};
use ferrosky_core::{
    CancellationToken,
    coords::{Equatorial, Horizontal, Site},
    frame::{Pixels, RawFrame, SensorType},
    units::Angle,
};
use ferrosky_imaging::CapturedImage;
use ferrosky_platesolve::{Backend, Geometry, Parity, Solution, SolveError, SolveHint};
use ferrosky_polar::{
    math::{
        determination::PolarError,
        pole::{CameraAttitude, PoleAxis, PoleError},
        position::{ReferenceFrame, equatorial_from_horizontal},
        refraction::RefractionParameters,
        vector3::Vector3,
    },
    workflow::{
        seams::{PaCamera, PaCaptureParams, PaError, PaMount, PaMountSnapshot, PaSolver},
        session::{
            PaControl, PaDevices, PaEstimation, PaEvent, PaMeasurement, PaMethod, PaOptions,
            PaOutcome, PaStep, run,
        },
    },
};
use futures::future::BoxFuture;
use jiff::{SignedDuration, Timestamp};

/// Turn of the Earth in degrees per second.
const SIDEREAL_DEG_S: f64 = 15.041_067 / 3600.0;

fn at(seconds: f64) -> Timestamp {
    let start: Timestamp = "2026-11-26T00:00:00Z".parse().unwrap();
    start + SignedDuration::from_secs_f64(seconds)
}

fn error(azimuth_arcmin: f64, altitude_arcmin: f64) -> PolarError {
    PolarError {
        azimuth: Angle::from_arcmin(azimuth_arcmin),
        altitude: Angle::from_arcmin(altitude_arcmin),
    }
}

/// A camera on a mount whose axis is off by `error`.
#[derive(Clone, Copy)]
struct Rig {
    site: Site,
    refraction: RefractionParameters,
    error: PolarError,
    /// Rate of the mount about its own axis in units of the sidereal rate.
    tracking: f64,
    center: Vector3,
    up: Vector3,
}

impl Rig {
    /// The camera looks `off_axis_deg` beside the axis.
    fn new(latitude_deg: f64, error: PolarError, off_axis_deg: f64) -> Self {
        let site = Site {
            latitude: Angle::from_deg(latitude_deg),
            longitude: Angle::from_deg(7.0),
            elevation_m: 250.0,
        };
        let mut rig = Self {
            site,
            refraction: RefractionParameters::default(),
            error,
            tracking: 1.0,
            center: Vector3::default(),
            up: Vector3::default(),
        };
        let axis = rig.axis();
        let side = axis.cross(Vector3::new(0.3, 0.8, 0.2)).unit();
        rig.center = axis.rotate(side, Angle::from_deg(off_axis_deg));
        rig.up = side.rotate(rig.center, Angle::from_deg(37.0)).unit();
        rig
    }

    fn axis(&self) -> Vector3 {
        let north = self.site.latitude.rad() > 0.0;
        let height = self.site.latitude.deg().abs();
        Vector3::from_horizontal(Horizontal {
            alt: if north {
                Angle::from_deg(height) + self.error.altitude
            } else {
                Angle::from_deg(height) - self.error.altitude
            },
            az: Angle::from_deg(if north { 0.0 } else { 180.0 }) + self.error.azimuth,
        })
    }

    fn turn(&mut self, axis: Vector3, degrees: f64) {
        self.center = self.center.rotate(axis, Angle::from_deg(degrees));
        self.up = self.up.rotate(axis, Angle::from_deg(degrees));
    }

    fn turn_ra(&mut self, degrees: f64) {
        self.turn(self.axis(), degrees);
    }

    /// Let the mount track for some seconds.
    fn wait(&mut self, seconds: f64) {
        self.turn_ra(-self.site.latitude.rad().signum() * SIDEREAL_DEG_S * self.tracking * seconds);
    }

    /// Turn the knobs until the error is `left`: the base tilts about its own horizontal axis
    /// and turns about the vertical.
    fn adjust(&mut self, left: PolarError) {
        let vertical = Vector3::new(0.0, 0.0, 1.0);
        let old = self.axis();
        self.error = left;
        let new = self.axis();
        let height = |direction: Vector3| direction.to_horizontal().alt.deg();
        self.turn(old.cross(vertical).unit(), height(new) - height(old));
        // Azimuth counts clockwise seen from above.
        let azimuth = (old.to_horizontal().az - new.to_horizontal().az).deg();
        self.turn(vertical, (azimuth + 180.0).rem_euclid(360.0) - 180.0);
    }

    /// What a perfect plate solver reports at `seconds`.
    fn solve(&self, seconds: f64) -> (Equatorial, Angle) {
        let sky = |direction: Vector3| {
            equatorial_from_horizontal(
                direction.to_horizontal(),
                &self.site,
                at(seconds),
                0.0,
                self.refraction.atmosphere(),
            )
        };
        let center = sky(self.center);
        let above = sky(self
            .center
            .rotate(self.center.cross(self.up), Angle::from_deg(0.1)));
        (center, bearing(center, above))
    }

    fn attitude_of(&self, (center, angle): (Equatorial, Angle), seconds: f64) -> CameraAttitude {
        let frame = ReferenceFrame {
            coordinates: center,
            at: at(seconds),
            dut1_s: 0.0,
        };
        CameraAttitude::new(frame, angle, &self.site, self.refraction.atmosphere())
    }

    fn attitude(&self, seconds: f64) -> CameraAttitude {
        self.attitude_of(self.solve(seconds), seconds)
    }

    fn axis_after(&mut self, turn_deg: f64) -> Result<PoleAxis, PoleError> {
        let first = self.attitude(0.0);
        self.turn_ra(turn_deg);
        self.wait(60.0);
        let second = self.attitude(60.0);
        PoleAxis::new(&first, &second, self.site, self.refraction, true)
    }
}

#[track_caller]
fn assert_close(actual: PolarError, expected: PolarError, arcsec: f64) {
    let off = (actual.azimuth - expected.azimuth)
        .arcsec()
        .abs()
        .max((actual.altitude - expected.altitude).arcsec().abs());
    assert!(off < arcsec, "{actual:?} instead of {expected:?}: {off}");
}

#[test]
fn the_axis_is_found_and_followed_in_both_hemispheres_with_any_tracking() {
    for latitude in [48.0, 70.0, -33.0, -52.0] {
        // Sidereal, off, lunar, and the wrong way round.
        for tracking in [1.0, 0.0, 0.9763, -1.0] {
            for turn in [90.0, -90.0, 30.0, 175.0] {
                // With the second one the axis is far outside of any picture.
                for off_axis in [0.2, 7.0] {
                    let first = error(75.0, -40.0);
                    let mut rig = Rig::new(latitude, first, off_axis);
                    rig.tracking = tracking;
                    let axis = rig.axis_after(turn).unwrap();
                    assert_close(axis.initial, first, 0.2);
                    let mut seconds = 60.0;
                    for left in [error(20.0, -40.0), error(3.0, 4.0), error(0.0, 0.0)] {
                        rig.adjust(left);
                        rig.wait(300.0);
                        seconds += 300.0;
                        assert_close(
                            axis.error(&rig.attitude(seconds), rig.refraction),
                            left,
                            0.2,
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_refracted_pole_is_the_target_when_refraction_is_not_corrected() {
    let mut rig = Rig::new(48.0, error(10.0, 5.0), 1.0);
    let first = rig.attitude(0.0);
    rig.turn_ra(90.0);
    let second = rig.attitude(30.0);
    let found = |correct| {
        PoleAxis::new(&first, &second, rig.site, rig.refraction, correct)
            .unwrap()
            .initial
    };
    let latitude = rig.site.latitude;
    let lift = rig.refraction.atmosphere().observed_altitude(latitude) - latitude;
    assert!(lift.arcsec() > 40.0);
    assert_close(found(true), error(10.0, 5.0), 0.2);
    let refracted = PolarError {
        altitude: Angle::from_arcmin(5.0) - lift,
        ..error(10.0, 5.0)
    };
    assert_close(found(false), refracted, 0.2);
}

#[test]
fn a_solve_noise_of_one_arcsecond_stays_far_below_a_tolerance_of_one_arcminute() {
    // A solver that misses the corners of a field of 2 degrees by an arcsecond is off by about
    // this much in the angle.
    let angle_noise = 1.0_f64 / 3600.0;
    let mut worst: f64 = 0.0;
    for case in 0..64_u32 {
        let noisy = |rig: &Rig, seconds: f64, salt: u32| {
            let (center, angle) = rig.solve(seconds);
            let bits = (case >> (2 * salt)) & 3;
            let center = along(
                center,
                Angle::from_deg(90.0 * f64::from(bits)),
                Angle::from_arcsec(1.0),
            );
            let sign = if (case + salt).is_multiple_of(2) {
                1.0
            } else {
                -1.0
            };
            rig.attitude_of(
                (center, angle + Angle::from_deg(sign * angle_noise)),
                seconds,
            )
        };
        let mut rig = Rig::new(48.0, error(-30.0, 12.0), 1.5);
        let first = noisy(&rig, 0.0, 0);
        rig.turn_ra(90.0);
        let second = noisy(&rig, 30.0, 1);
        let axis = PoleAxis::new(&first, &second, rig.site, rig.refraction, true).unwrap();
        rig.adjust(error(0.0, 0.0));
        let live = axis.error(&noisy(&rig, 90.0, 2), rig.refraction);
        worst = worst.max(live.total().arcsec());
    }
    assert!((0.5..5.0).contains(&worst), "{worst}");
}

#[test]
fn unusable_fields_and_turns_are_refused() {
    let small = error(10.0, -10.0);
    let refused = |off_axis, turn| {
        Rig::new(48.0, small, off_axis)
            .axis_after(turn)
            .unwrap_err()
    };
    assert!(matches!(refused(12.0, 90.0), PoleError::FarFromPole(d) if (11.0..13.0).contains(&d)));
    assert_eq!(refused(1.0, 0.0), PoleError::SameField);
    assert!(matches!(refused(1.0, 15.0), PoleError::SmallTurn(d) if (d - 15.0).abs() < 0.5));

    // The camera was turned on its tripod head and not with the mount.
    let mut rig = Rig::new(48.0, small, 3.0);
    let head = rig.axis().rotate(rig.up, Angle::from_deg(30.0));
    let center = rig.axis().rotate(head, Angle::from_deg(-10.5));
    rig.up = center.cross(head).unit();
    rig.center = center;
    let first = rig.attitude(0.0);
    rig.turn(head, 21.0);
    let second = rig.attitude(10.0);
    let error = PoleAxis::new(&first, &second, rig.site, rig.refraction, true).unwrap_err();
    assert!(matches!(error, PoleError::OtherAxis(_)), "{error}");
}

struct Camera(Mutex<f64>);

impl PaCamera for Camera {
    fn capture<'a>(
        &'a self,
        params: PaCaptureParams,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Arc<CapturedImage>, PaError>> {
        Box::pin(async move {
            let seconds = {
                let mut seconds = self.0.lock().unwrap();
                *seconds += 10.0;
                *seconds
            };
            Ok(Arc::new(CapturedImage {
                frame: RawFrame {
                    width: 16,
                    height: 16,
                    bit_depth: 16,
                    pixels: Pixels::from_shared(Arc::new([0; 256])),
                    sensor_type: SensorType::Monochrome,
                    bayer_offset: (0, 0),
                    exposure_start: at(seconds),
                    exposure_duration: params.exposure,
                },
                meta: Arc::default(),
            }))
        })
    }
}

/// What happens to the mount before a solve.
#[derive(Clone, Copy)]
enum Before {
    Nothing,
    Turn(f64),
    /// The stars are trails.
    Fails(f64),
    Adjust(PolarError),
}

struct Solver {
    rig: Mutex<Rig>,
    script: Mutex<VecDeque<Before>>,
}

impl Solver {
    fn new(rig: Rig, script: impl IntoIterator<Item = Before>) -> Self {
        Self {
            rig: Mutex::new(rig),
            script: Mutex::new(script.into_iter().collect()),
        }
    }
}

impl PaSolver for Solver {
    fn solve<'a>(
        &'a self,
        image: &'a CapturedImage,
        hint: Option<SolveHint>,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Solution, PaError>> {
        Box::pin(async move {
            assert!(hint.is_some());
            let mut rig = self.rig.lock().unwrap();
            match self.script.lock().unwrap().pop_front() {
                Some(Before::Turn(degrees)) => rig.turn_ra(degrees),
                Some(Before::Fails(degrees)) => {
                    rig.turn_ra(degrees);
                    return Err(SolveError::NoSolution("trails".into()).into());
                }
                Some(Before::Adjust(left)) => rig.adjust(left),
                Some(Before::Nothing) | None => {}
            }
            rig.wait(10.0);
            let seconds = image.frame.exposure_start.duration_since(at(0.0));
            let (center, position_angle) = rig.solve(seconds.as_secs_f64());
            Ok(Solution {
                backend: Backend::Simulator,
                wcs: None,
                geometry: Geometry {
                    center,
                    scale_arcsec_per_px: [4.0, 4.0],
                    position_angle,
                    parity: Parity::Negative,
                },
            })
        })
    }
}

/// Turns the axis of the solver's rig.
struct Mount<'a> {
    solver: &'a Solver,
    /// Turn of the camera for every degree asked for.
    gain: f64,
}

impl PaMount for Mount<'_> {
    fn snapshot(&self) -> PaMountSnapshot {
        PaMountSnapshot {
            connected: true,
            ..PaMountSnapshot::default()
        }
    }

    fn rotate_ra_axis<'a>(
        &'a self,
        delta: Angle,
        _rate: f64,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        self.solver
            .rig
            .lock()
            .unwrap()
            .turn_ra(delta.deg() * self.gain);
        Box::pin(async { Ok(()) })
    }

    fn slew_to_alt_az<'a>(
        &'a self,
        _position: Horizontal,
        _cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<(), PaError>> {
        Box::pin(async { panic!("no start position was asked for") })
    }

    fn stop(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

struct Report {
    result: Result<PaOutcome, PaError>,
    steps: Vec<PaStep>,
    measurements: Vec<PaMeasurement>,
    corrections: Vec<[[f64; 2]; 4]>,
}

/// Run a session with a mount that turns `gain` degrees for each, or by hand without one.
async fn session(solver: &Solver, gain: Option<f64>) -> Report {
    let options = PaOptions {
        method: PaMethod::Pole,
        site: solver.rig.lock().unwrap().site,
        capture: PaCaptureParams {
            exposure: Duration::from_millis(1),
            binning: None,
            gain: None,
            offset: None,
        },
        start: None,
        manual_mode: gain.is_none(),
        rotation: Angle::from_deg(90.0),
        rate_deg_s: 4.0,
        correct_for_refraction: true,
        settle: Duration::ZERO,
        tolerance: Angle::from_arcmin(1.0),
        auto_finish: true,
        required_consecutive: 2,
        wait_between: Duration::ZERO,
    };
    let camera = Camera(Mutex::new(0.0));
    let mount = gain.map(|gain| Mount { solver, gain });
    let devices = PaDevices {
        camera: &camera,
        solver,
        mount: mount.as_ref().map(|mount| mount as &dyn PaMount),
        guider: None,
        weather: None,
        stars: None,
        adjuster: None,
        dut1: &|_| 0.0,
    };
    let control = PaControl::new(CancellationToken::new());
    let (mut steps, mut measurements, mut corrections) = (Vec::new(), Vec::new(), Vec::new());
    let session = run(&options, devices, &control, |event| match event {
        PaEvent::Step { step, .. } => steps.push(step),
        PaEvent::Measurement(measurement) => measurements.push(measurement),
        PaEvent::Frame {
            correction: Some(correction),
            ..
        } => corrections.push(correction.rectangle()),
        _ => {}
    });
    // A script that never gets there must fail and not hang.
    let result = tokio::time::timeout(Duration::from_secs(30), session)
        .await
        .expect("the session never ended");
    Report {
        result,
        steps,
        measurements,
        corrections,
    }
}

const STEPS: [PaStep; 5] = [
    PaStep::Measuring1,
    PaStep::Measuring2,
    PaStep::Adjusting,
    PaStep::Verifying,
    PaStep::Finished,
];

#[tokio::test]
async fn an_automatic_session_turns_once_and_follows_the_knobs() {
    let start = error(-40.0, 25.0);
    let solver = Solver::new(
        Rig::new(-33.0, start, 1.0),
        [
            Before::Nothing,
            Before::Nothing,
            Before::Nothing,
            Before::Adjust(error(0.0, 25.0)),
            Before::Adjust(error(0.0, 0.0)),
        ],
    );
    let report = session(&solver, Some(1.0)).await;
    assert!(report.result.unwrap().achieved);
    assert_eq!(report.steps, STEPS);
    let errors: Vec<_> = report
        .measurements
        .iter()
        .map(|m| m.error.unwrap())
        .collect();
    for (actual, expected) in errors.iter().zip([
        start,
        start,
        error(0.0, 25.0),
        error(0.0, 0.0),
        error(0.0, 0.0),
    ]) {
        assert_close(*actual, expected, 0.5);
    }
    assert_eq!(errors.len(), 5);
    for measurement in &report.measurements {
        assert_eq!(measurement.estimation, PaEstimation::Pole);
        assert_eq!(measurement.turn_mismatch, None);
        assert!(!measurement.northern && !measurement.near_east_west);
    }
    // The drawing leads the reference star to the place where the adjustment will bring it: about
    // as far as the axis moves, 4 arcseconds per pixel.
    let [origin, .., total, _] = report.corrections[0];
    let length = (total[0] - origin[0]).hypot(total[1] - origin[1]) * 4.0 / 60.0;
    assert!((30.0..50.0).contains(&length), "{length}");
    let [origin, .., total, _] = report.corrections[3];
    assert!((total[0] - origin[0]).hypot(total[1] - origin[1]) < 0.5);
}

#[tokio::test]
async fn a_turn_by_hand_needs_no_mount_and_counts_when_the_axis_rests() {
    let start = error(12.0, 9.0);
    let solver = Solver::new(
        Rig::new(52.0, start, 0.5),
        [
            Before::Nothing,
            Before::Nothing,
            Before::Turn(30.0),
            Before::Fails(20.0),
            Before::Turn(28.0),
            Before::Turn(7.0),
            Before::Nothing,
            Before::Adjust(error(0.2, 0.1)),
        ],
    );
    let report = session(&solver, None).await;
    assert!(report.result.unwrap().achieved);
    assert_eq!(report.steps, STEPS);
    assert_close(report.measurements[0].error.unwrap(), start, 0.5);
    // Nothing is left of the script, so the turn ended with the first picture at rest.
    assert_eq!(report.measurements.len(), 3);
}

#[tokio::test]
async fn a_camera_that_moved_against_the_mount_is_reported() {
    let rig = Rig::new(48.0, error(5.0, 5.0), 0.5);
    let script = [
        Before::Nothing,
        Before::Nothing,
        Before::Adjust(error(0.0, 0.0)),
    ];
    let report = session(&Solver::new(rig, script), Some(0.7)).await;
    let mismatch = report.measurements[0].turn_mismatch.unwrap();
    assert!((mismatch.deg() + 27.0).abs() < 0.5, "{mismatch:?}");
}

#[tokio::test]
async fn refusals_carry_a_reason() {
    for (off_axis, gain, expected) in [
        (14.0, 1.0, "polar-field-far-from-pole"),
        (1.0, 0.0, "polar-same-field"),
        (1.0, 0.1, "polar-turn-too-small"),
    ] {
        let rig = Rig::new(48.0, error(5.0, 5.0), off_axis);
        let report = session(&Solver::new(rig, []), Some(gain)).await;
        let Err(PaError::Device(error)) = report.result else {
            panic!("not refused: {expected}");
        };
        assert_eq!(error.reason.unwrap().id, expected);
    }
}
