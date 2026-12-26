// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The connected adjuster as the motors of an alignment session.

use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind, ErrorReason};
use ferrosky_core::units::Angle;
use ferrosky_polar::workflow::seams::{
    PaAdjuster, PaAdjusterOutcome, PaAdjusterSample, PaAdjusterStep,
};
use ferrosky_polar_adjust::{
    AdjustmentRun, AdjustmentSample, AdjustmentStep, MotionPermit, PolarAdjuster, SkipReason,
};
use futures::future::BoxFuture;
use parking_lot::Mutex;
use uuid::Uuid;

use super::kinds::gear_ratio_missing;
use super::{Operating, PolarAdjusterService};

/// Begin a run. An AAPA without its gear ratio would make moves of the wrong length.
fn start_run(adjuster: Arc<dyn PolarAdjuster>, latitude: Angle) -> DeviceResult<AdjustmentRun> {
    if !gear_ratio_missing(&*adjuster).is_empty() {
        return Err(DeviceError::new(
            ErrorKind::Conflict,
            "the gear ratio of the polar adjuster is not set: enter or calibrate it first",
        )
        .with_reason("polar-adjuster-gear-ratio"));
    }
    Ok(AdjustmentRun::start(adjuster)?.with_latitude(latitude))
}

struct Active {
    run: AdjustmentRun,
    /// Profile that gets the settings of a calibration.
    profile: Uuid,
    /// Moves a controller of its own has reported.
    moves: u64,
    /// Refuses hand control while the run lasts.
    _operating: Operating,
}

/// The adjuster within one session.
pub(crate) struct SessionMotors {
    service: Arc<PolarAdjusterService>,
    job: Uuid,
    /// Where the mount stands.
    latitude: Angle,
    /// Permission from the request that started the session: a stop since then keeps the motors
    /// out of it.
    first: Mutex<Option<(Arc<dyn PolarAdjuster>, MotionPermit)>>,
    active: tokio::sync::Mutex<Option<Active>>,
}

impl SessionMotors {
    /// The motors for the session of `job`, given permission at the time of its request.
    pub(super) fn new(
        service: Arc<PolarAdjusterService>,
        job: Uuid,
        latitude: Angle,
        permission: (Arc<dyn PolarAdjuster>, MotionPermit),
    ) -> Self {
        Self {
            service,
            job,
            latitude,
            first: Mutex::new(Some(permission)),
            active: tokio::sync::Mutex::new(None),
        }
    }

    fn step(&self, active: &mut Active, step: AdjustmentStep, within: bool) -> PaAdjusterStep {
        let explained = |outcome, id: &'static str, detail: Option<String>| PaAdjusterStep {
            reason: Some(ErrorReason {
                id: id.into(),
                ..ErrorReason::default()
            }),
            detail,
            ..PaAdjusterStep::new(outcome)
        };
        match step {
            AdjustmentStep::Skipped(SkipReason::Unstable) => {
                explained(PaAdjusterOutcome::Skipped, "unstable", None)
            }
            AdjustmentStep::Skipped(SkipReason::NearEastWest) => {
                explained(PaAdjusterOutcome::Skipped, "near-east-west", None)
            }
            AdjustmentStep::Held(why) => explained(
                PaAdjusterOutcome::Held,
                if within {
                    "within-tolerance"
                } else {
                    "no-useful-move"
                },
                Some(why.to_owned()),
            ),
            AdjustmentStep::Moved(plan) => PaAdjusterStep {
                azimuth: Some(plan.azimuth),
                altitude: Some(plan.altitude),
                probe: plan.probe,
                detail: Some(plan.reason.to_owned()),
                ..PaAdjusterStep::new(PaAdjusterOutcome::Moved)
            },
            AdjustmentStep::Failed(why) => {
                let error = DeviceError::new(ErrorKind::Driver, why.clone())
                    .with_reason("polar-adjuster-move-failed")
                    .with_arg("detail", why);
                self.service.note_error(&error);
                PaAdjusterStep::failure(PaAdjusterOutcome::Failed, &error)
            }
            AdjustmentStep::Controller {
                status,
                calibrated,
                events,
                ..
            } => {
                if let Some(settings) = calibrated {
                    self.service.store_settings(active.profile, &settings);
                }
                for event in events {
                    tracing::debug!(event, "polar adjuster");
                }
                let moves = u64::from(status.moves);
                let moved = moves != active.moves && moves > 0;
                active.moves = moves;
                if moved {
                    PaAdjusterStep {
                        detail: Some(status.description),
                        ..PaAdjusterStep::new(PaAdjusterOutcome::Moved)
                    }
                } else {
                    explained(
                        PaAdjusterOutcome::Held,
                        if within {
                            "within-tolerance"
                        } else {
                            "no-useful-move"
                        },
                        Some(status.description),
                    )
                }
            }
        }
    }
}

impl PaAdjuster for SessionMotors {
    fn begin(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let first = self.first.lock().take();
            let (adjuster, profile) = self.service.connected()?;
            if let Some((asked, permit)) = first
                && (!Arc::ptr_eq(&asked, &adjuster) || permit != adjuster.permit())
            {
                return Err(DeviceError::cancelled());
            }
            let operating = self.service.begin_alignment(self.job)?;
            let run = start_run(adjuster, self.latitude)
                .inspect_err(|error| self.service.note_error(error))?;
            *self.active.lock().await = Some(Active {
                run,
                profile,
                moves: 0,
                _operating: operating,
            });
            Ok(())
        })
    }

    fn correct<'a>(
        &'a self,
        sample: PaAdjusterSample,
        cancellation: &'a CancellationToken,
    ) -> BoxFuture<'a, DeviceResult<PaAdjusterStep>> {
        Box::pin(async move {
            let mut slot = self.active.lock().await;
            let active = slot.as_mut().ok_or_else(DeviceError::cancelled)?;
            let total = sample.azimuth.arcmin().hypot(sample.altitude.arcmin());
            let within = sample.stable && total <= sample.tolerance.arcmin();
            let sample = AdjustmentSample {
                azimuth: sample.azimuth,
                altitude: sample.altitude,
                tolerance: sample.tolerance,
                stable: sample.stable,
                near_east_west: sample.near_east_west,
            };
            match active.run.correct(sample, cancellation).await {
                Ok(step) => Ok(self.step(active, step, within)),
                Err(error) => {
                    *slot = None;
                    self.service.note_error(&error);
                    Err(error)
                }
            }
        })
    }

    fn finish(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let Some(active) = self.active.lock().await.take() else {
                return Ok(());
            };
            let result = active.run.finish().await;
            result.inspect_err(|error| self.service.note_error(error))
        })
    }

    fn cancel(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            let Some(active) = self.active.lock().await.take() else {
                return Ok(());
            };
            let result = active.run.cancel().await;
            result.inspect_err(|error| self.service.note_error(error))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_polar_adjust::aapa::StepMoves;
    use ferrosky_polar_adjust::oapa::SelfAligning;
    use ferrosky_polar_adjust::{
        Address, AdjusterIdentity, AdjusterKind, AdjusterSettings, AdjusterStatus, Axis,
        Capabilities, EngagementState, MoveOutcome, create_adjuster,
    };

    /// An adjuster of any kind without a device: it notes the corrections it is asked for.
    struct Noted {
        rules: Arc<dyn PolarAdjuster>,
        corrections: Mutex<Vec<[f64; 2]>>,
    }

    impl Noted {
        fn new(kind: AdjusterKind, change: impl FnOnce(&mut AdjusterSettings)) -> Arc<Self> {
            let mut settings = AdjusterSettings::defaults(kind);
            settings.settle = std::time::Duration::ZERO;
            change(&mut settings);
            let port = Address::Serial("none".into());
            Arc::new(Self {
                rules: create_adjuster(kind, &port, settings, EngagementState::default()).unwrap(),
                corrections: Mutex::default(),
            })
        }
    }

    impl PolarAdjuster for Noted {
        fn kind(&self) -> AdjusterKind {
            self.rules.kind()
        }
        fn capabilities(&self) -> Capabilities {
            self.rules.capabilities()
        }
        fn settings(&self) -> AdjusterSettings {
            self.rules.settings()
        }
        fn apply_settings(
            &self,
            settings: AdjusterSettings,
        ) -> BoxFuture<'_, DeviceResult<AdjusterSettings>> {
            self.rules.apply_settings(settings)
        }
        fn connect(&self) -> BoxFuture<'_, DeviceResult<AdjusterIdentity>> {
            self.rules.connect()
        }
        fn disconnect(&self) -> BoxFuture<'_, DeviceResult<()>> {
            self.rules.disconnect()
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn identity(&self) -> Option<AdjusterIdentity> {
            Some(AdjusterIdentity {
                kind: self.kind(),
                name: "noted",
                address: String::new(),
                firmware: None,
                protocol: 0,
                move_cap_limit: 0.0,
                warning: None,
            })
        }
        fn status(&self) -> BoxFuture<'_, DeviceResult<AdjusterStatus>> {
            self.rules.status()
        }
        fn permit(&self) -> MotionPermit {
            self.rules.permit()
        }
        fn move_relative(
            &self,
            permit: MotionPermit,
            axis: Axis,
            amount: f64,
        ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
            self.rules.move_relative(permit, axis, amount)
        }
        fn move_axes(
            &self,
            _permit: MotionPermit,
            azimuth: f64,
            altitude: f64,
        ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
            self.corrections.lock().push([azimuth, altitude]);
            Box::pin(async { Ok(MoveOutcome::Reached) })
        }
        fn stop(&self) -> BoxFuture<'_, DeviceResult<()>> {
            self.rules.request_stop();
            Box::pin(async { Ok(()) })
        }
        fn request_stop(&self) {
            self.rules.request_stop();
        }
        fn set_home(&self) -> BoxFuture<'_, DeviceResult<[f64; 2]>> {
            self.rules.set_home()
        }
        fn go_home(&self, permit: MotionPermit) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
            self.rules.go_home(permit)
        }
        fn self_aligning(&self) -> Option<&dyn SelfAligning> {
            None
        }
        fn step_moves(&self) -> Option<&dyn StepMoves> {
            self.rules.step_moves()
        }
    }

    #[tokio::test]
    async fn every_run_knows_the_hemisphere_of_the_site() {
        let mut altitudes = Vec::new();
        for latitude in [48.0, -33.0] {
            let adjuster = Noted::new(AdjusterKind::MlastroRpa, |_| {});
            let mut run = start_run(adjuster.clone(), Angle::from_deg(latitude)).unwrap();
            let sample = AdjustmentSample {
                azimuth: Angle::from_arcmin(20.0),
                altitude: Angle::from_arcmin(20.0),
                tolerance: Angle::from_arcmin(1.0),
                stable: true,
                near_east_west: false,
            };
            run.correct(sample, &CancellationToken::new())
                .await
                .unwrap();
            altitudes.push(adjuster.corrections.lock()[0][1]);
        }
        assert!(altitudes[0] * altitudes[1] < 0.0, "{altitudes:?}");
    }

    #[test]
    fn an_aapa_without_its_gear_ratios_does_not_align() {
        let start = |ratios: [f64; 2]| {
            let adjuster = Noted::new(AdjusterKind::Aapa, |settings| {
                settings.aapa.azimuth.gear.ratio = ratios[0];
                settings.aapa.altitude.gear.ratio = ratios[1];
            });
            start_run(adjuster, Angle::from_deg(48.0)).map(drop)
        };
        for ratios in [[1.0, 1.0], [100.0, 1.0]] {
            let error = start(ratios).unwrap_err();
            assert_eq!(error.reason.unwrap().id, "polar-adjuster-gear-ratio");
        }
        start([100.0, 120.0]).unwrap();
    }
}
