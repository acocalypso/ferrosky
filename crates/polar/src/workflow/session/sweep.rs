// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/Instructions/PolarAlignment.cs (three reference measurements)

//! Capture three observations separated by automatic or manual right ascension moves.

use std::time::Duration;

use ferrosky_core::{coords::Equatorial, units::Angle};
use ferrosky_platesolve::SolveHint;

use super::{
    PaControl, PaDevices, PaEvent, PaMethod, PaOptions, PaStep, axis::Axis, motors::Motors,
};
use crate::{
    math::{
        determination::PolarErrorDetermination,
        position::{Position, ReferenceFrame},
        refraction::RefractionParameters,
    },
    workflow::{
        acquisition::{SolvedObservation, capture_and_solve},
        seams::{PaError, PaMountSnapshot, PaWeather},
    },
};

const REFERENCE_ATTEMPTS: usize = 3;
pub(super) const MANUAL_POLL: Duration = Duration::from_millis(500);

pub(super) struct SessionContext<'a, F> {
    pub options: &'a PaOptions,
    pub devices: PaDevices<'a>,
    pub control: &'a PaControl,
    pub emit: &'a mut F,
    pub motion_started: bool,
    pub motors: Motors,
}

#[derive(Clone, Copy)]
struct Point {
    frame: ReferenceFrame,
    position: Position,
    mount: PaMountSnapshot,
}

impl<F: FnMut(PaEvent) + Send> SessionContext<'_, F> {
    pub(super) fn weather(&self) -> RefractionParameters {
        self.devices
            .weather
            .and_then(PaWeather::refraction)
            .unwrap_or_default()
    }

    pub(super) fn step(&mut self, step: PaStep, index: u32) {
        (self.emit)(PaEvent::Step { step, index });
    }

    pub(super) fn progress(&mut self, status: &'static str, fraction: Option<f64>) {
        (self.emit)(PaEvent::Progress { status, fraction });
    }

    pub(super) fn mount_snapshot(&self) -> PaMountSnapshot {
        self.devices.mount.map_or_else(
            PaMountSnapshot::default,
            crate::workflow::seams::PaMount::snapshot,
        )
    }

    pub(super) fn reference_frame(&self, observation: &SolvedObservation) -> ReferenceFrame {
        let image = &observation.image;
        let at = image
            .meta
            .image
            .exposure_mid
            .unwrap_or(image.frame.exposure_start);
        ReferenceFrame {
            coordinates: observation.solution.geometry.center,
            at,
            dut1_s: (self.devices.dut1)(at),
        }
    }

    pub(super) async fn capture(
        &mut self,
        hint: Option<Equatorial>,
    ) -> Result<SolvedObservation, PaError> {
        let hint = hint.map(|center| SolveHint {
            center,
            radius: Angle::from_deg(5.0),
        });
        self.capture_near(hint).await
    }

    pub(super) async fn capture_near(
        &mut self,
        hint: Option<SolveHint>,
    ) -> Result<SolvedObservation, PaError> {
        self.ready().await?;
        let observation = capture_and_solve(
            self.devices.camera,
            self.devices.solver,
            self.options.capture.clone(),
            hint,
            self.control.cancellation(),
        )
        .await?;
        let sky = observation.solution.geometry.center;
        if observation.image.frame.width == 0
            || observation.image.frame.height == 0
            || !sky.ra.rad().is_finite()
            || !(-90.0..=90.0).contains(&sky.dec.deg())
        {
            return Err(PaError::Invalid("solved frame geometry"));
        }
        Ok(observation)
    }

    async fn capture_reference(
        &mut self,
        hint: Option<Equatorial>,
    ) -> Result<SolvedObservation, PaError> {
        let hint = hint.map(|center| SolveHint {
            center,
            radius: Angle::from_deg(5.0),
        });
        self.capture_reference_near(hint).await
    }

    pub(super) async fn capture_reference_near(
        &mut self,
        hint: Option<SolveHint>,
    ) -> Result<SolvedObservation, PaError> {
        for _ in 1..REFERENCE_ATTEMPTS {
            match self.capture_near(hint).await {
                Ok(observation) => return Ok(observation),
                Err(error) if error.is_cancelled() => return Err(PaError::Cancelled),
                Err(_) => {
                    self.progress("retryingReference", None);
                    self.control
                        .delay(self.options.wait_between.max(MANUAL_POLL))
                        .await?;
                }
            }
        }
        self.capture_near(hint).await
    }

    pub(super) async fn settle(&mut self) -> Result<(), PaError> {
        if !self.options.settle.is_zero() {
            self.progress("settling", None);
        }
        self.control.delay(self.options.settle).await?;
        self.ready().await
    }

    /// Publish a frame without anything drawn on it.
    pub(super) fn show(&mut self, observation: SolvedObservation) {
        (self.emit)(PaEvent::Frame {
            image: observation.image,
            reference_star: None,
            correction: None,
            scale_arcsec_per_px: None,
        });
    }

    fn measure(
        &mut self,
        observation: SolvedObservation,
        refraction: RefractionParameters,
    ) -> Point {
        let frame = self.reference_frame(&observation);
        let position = Position::from_horizontal(
            frame.to_horizontal(&self.options.site, refraction.atmosphere()),
        );
        self.show(observation);
        Point {
            frame,
            position,
            mount: self.mount_snapshot(),
        }
    }

    /// Go to the start position and find the axis with the chosen method.
    pub(super) async fn find_axis(&mut self) -> Result<Axis, PaError> {
        self.ready().await?;
        if let Some(guider) = self.devices.guider {
            guider.stop_guiding(self.control.cancellation()).await?;
        }
        if let Some(start) = self.options.start {
            self.ready().await?;
            let mount = self.devices.mount.ok_or(PaError::MountUnavailable)?;
            self.progress("slewingToStart", None);
            self.motion_started = true;
            mount
                .slew_to_alt_az(start, self.control.cancellation())
                .await?;
            self.settle().await?;
        }
        self.step(PaStep::Measuring1, 1);
        self.progress("measuring", Some(0.0));
        match self.options.method {
            PaMethod::ThreePoint => self.execute_sweep().await.map(Axis::ThreePoint),
            PaMethod::Pole => self.turn_at_pole().await.map(Axis::Pole),
        }
    }

    async fn execute_sweep(&mut self) -> Result<PolarErrorDetermination, PaError> {
        let weather = self.weather();
        let start = self
            .capture_reference(self.mount_snapshot().pointing)
            .await?;
        let first = self.measure(start, weather);
        let second = self
            .next_point(first, PaStep::Measuring2, 2, weather)
            .await?;
        let third = self
            .next_point(second, PaStep::Measuring3, 3, weather)
            .await?;
        let points = [first, second, third];
        PolarErrorDetermination::new(
            third.frame,
            points.map(|point| point.position),
            self.options.site,
            weather,
            self.options.correct_for_refraction,
            declination_spread(&points),
        )
        .map_err(|_| PaError::Invalid("three reference points do not determine a polar axis"))
    }

    async fn next_point(
        &mut self,
        previous: Point,
        step: PaStep,
        index: u32,
        weather: RefractionParameters,
    ) -> Result<Point, PaError> {
        self.step(step, index);
        let target =
            (self.options.rotation.deg().abs() - 1.0).max(self.options.rotation.deg().abs() * 0.5);
        let observed = if self.options.manual_mode {
            self.manual_next_point(previous, target).await?
        } else {
            self.automatic_next_point(previous, target).await?
        };
        let point = self.measure(observed, weather);
        Ok(point)
    }

    async fn automatic_next_point(
        &mut self,
        previous: Point,
        target: f64,
    ) -> Result<SolvedObservation, PaError> {
        self.rotate_axis().await?;
        let pointing = self.mount_snapshot().pointing;
        self.progress("measuring", None);
        let current = self.capture_reference(pointing).await?;
        let measured = distance_ra(previous.frame.coordinates, current.solution.geometry.center);
        if measured < target * 0.25 {
            return Err(PaError::Invalid(
                "automatic move produced too little measured RA rotation",
            ));
        }
        let short = previous
            .mount
            .pointing
            .zip(pointing)
            .is_some_and(|(start, end)| distance_ra(start, end) < target);
        if short {
            self.progress("shortRotation", None);
        }
        Ok(current)
    }

    /// Turn the RA axis with the mount and wait until the picture is steady.
    pub(super) async fn rotate_axis(&mut self) -> Result<(), PaError> {
        self.ready().await?;
        let mount = self.devices.mount.ok_or(PaError::MountUnavailable)?;
        self.motion_started = true;
        self.progress("rotatingRa", None);
        mount
            .rotate_ra_axis(
                self.options.rotation,
                self.options.rate_deg_s,
                self.control.cancellation(),
            )
            .await?;
        self.settle().await
    }

    async fn manual_next_point(
        &mut self,
        previous: Point,
        target: f64,
    ) -> Result<SolvedObservation, PaError> {
        loop {
            self.ready().await?;
            let current = self.mount_snapshot();
            if let Some((start, pointing)) = previous.mount.pointing.zip(current.pointing)
                && current.connected
            {
                let displacement = distance_ra(start, pointing);
                if displacement >= target && !current.slewing {
                    self.settle().await?;
                    return self.capture_reference(Some(pointing)).await;
                }
                self.progress(
                    "waitingForManualRotation",
                    Some((displacement / target).min(1.0)),
                );
            } else {
                self.progress("waitingForManualRotation", None);
                let observation = self.capture_reference(None).await?;
                if distance_ra(
                    previous.frame.coordinates,
                    observation.solution.geometry.center,
                ) >= target
                {
                    if self.options.settle.is_zero() {
                        return Ok(observation);
                    }
                    self.settle().await?;
                    return self.capture_reference(None).await;
                }
            }
            self.control.delay(MANUAL_POLL).await?;
        }
    }
}

fn distance_ra(left: Equatorial, right: Equatorial) -> f64 {
    (left.ra - right.ra).wrap_pm180().deg().abs()
}

fn declination_spread(points: &[Point; 3]) -> f64 {
    let declinations = points.map(|point| {
        point
            .mount
            .pointing
            .filter(|_| point.mount.connected)
            .map(|pointing| pointing.dec.arcsec())
    });
    if let [Some(first), Some(second), Some(third)] = declinations {
        first.max(second).max(third) - first.min(second).min(third)
    } else {
        0.0
    }
}
