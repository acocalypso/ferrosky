// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Find the axis from two fields next to the pole with one turn of the RA axis between them.

use ferrosky_core::{
    coords::{Epoch, Equatorial},
    error::{DeviceError, ErrorKind},
    units::Angle,
};
use ferrosky_platesolve::SolveHint;

use super::{
    PaEvent, PaStep,
    sweep::{MANUAL_POLL, SessionContext},
};
use crate::{
    math::pole::{
        CameraAttitude, MAX_FIELD_DISTANCE_DEG, MIN_TURN_DEG, PoleAxis, PoleError, check_field,
    },
    workflow::{acquisition::SolvedObservation, seams::PaError},
};

/// Share of the asked turn after which a turn by hand counts. Nobody turns to the degree, and
/// the exact angle does not matter.
const MANUAL_SHARE: f64 = 0.8;
/// Two pictures in a row that differ by less than this show an axis at rest, in degrees. Tracking
/// needs two minutes for it.
const AT_REST_DEG: f64 = 0.5;
/// Difference to the commanded turn that no gear and no ramp explains, in degrees.
const MISMATCH_DEG: f64 = 8.0;

/// The axis and what was noticed while it was measured.
#[derive(Clone, Copy, Debug)]
pub(super) struct PoleSweep {
    pub axis: PoleAxis,
    /// Field of the second solve.
    pub field: Equatorial,
    pub turn_mismatch: Option<Angle>,
}

impl<F: FnMut(PaEvent) + Send> SessionContext<'_, F> {
    /// How the camera stood when `observation` was taken.
    pub(super) fn attitude(&self, observation: &SolvedObservation) -> CameraAttitude {
        CameraAttitude::new(
            self.reference_frame(observation),
            observation.solution.geometry.position_angle,
            &self.options.site,
            self.weather().atmosphere(),
        )
    }

    /// The part of the sky this method can use, for the solver.
    fn around_pole(&self) -> SolveHint {
        let northern = self.options.site.latitude.rad() > 0.0;
        SolveHint {
            center: Equatorial {
                ra: Angle::ZERO,
                dec: Angle::from_deg(if northern { 90.0 } else { -90.0 }),
                epoch: Epoch::J2000,
            },
            radius: Angle::from_deg(MAX_FIELD_DISTANCE_DEG),
        }
    }

    pub(super) async fn turn_at_pole(&mut self) -> Result<PoleSweep, PaError> {
        // The mount knows better when the telescope looks elsewhere, and then the user should
        // hear that and not that nothing could be solved.
        let hint = self.mount_snapshot().pointing.map_or_else(
            || self.around_pole(),
            |center| SolveHint {
                center,
                radius: Angle::from_deg(5.0),
            },
        );
        let observation = self.capture_reference_near(Some(hint)).await?;
        let first = self.attitude(&observation);
        self.show(observation);
        check_field(&first, &self.options.site).map_err(refused)?;

        self.step(PaStep::Measuring2, 2);
        let observation = if self.options.manual_mode {
            self.turned_by_hand(&first).await?
        } else {
            self.rotate_axis().await?;
            self.progress("measuring", None);
            let hint = self.around_pole();
            self.capture_reference_near(Some(hint)).await?
        };
        let second = self.attitude(&observation);
        let field = observation.solution.geometry.center;
        self.show(observation);
        let axis = PoleAxis::new(
            &first,
            &second,
            self.options.site,
            self.weather(),
            self.options.correct_for_refraction,
        )
        .map_err(refused)?;
        let difference = axis.turn.deg() - self.options.rotation.deg().abs();
        let turn_mismatch = (!self.options.manual_mode && difference.abs() > MISMATCH_DEG)
            .then(|| Angle::from_deg(difference));
        Ok(PoleSweep {
            axis,
            field,
            turn_mismatch,
        })
    }

    /// Take pictures until the axis was turned far enough and rests again.
    async fn turned_by_hand(
        &mut self,
        first: &CameraAttitude,
    ) -> Result<SolvedObservation, PaError> {
        let asked = self.options.rotation.deg().abs();
        let enough = (asked * MANUAL_SHARE).max(MIN_TURN_DEG);
        let hint = self.around_pole();
        let mut last: Option<CameraAttitude> = None;
        self.progress("waitingForManualRotation", Some(0.0));
        loop {
            match self.capture_near(Some(hint)).await {
                Ok(observation) => {
                    let now = self.attitude(&observation);
                    let turn = now.turn_since(first).deg();
                    let rests = last
                        .replace(now)
                        .is_some_and(|last| now.turn_since(&last).deg() < AT_REST_DEG);
                    if turn >= enough && rests {
                        return Ok(observation);
                    }
                    self.progress("waitingForManualRotation", Some((turn / asked).min(1.0)));
                }
                Err(error) if error.is_cancelled() => return Err(PaError::Cancelled),
                // Stars are trails while the axis turns.
                Err(_) => {
                    last = None;
                    self.progress("waitingForManualRotation", None);
                }
            }
            self.control.delay(MANUAL_POLL).await?;
        }
    }
}

/// The refusal with a reason that clients can translate.
fn refused(error: PoleError) -> PaError {
    let refusal = DeviceError::new(ErrorKind::Conflict, error.to_string());
    let degrees = |degrees: f64| format!("{degrees:.0}");
    PaError::Device(match error {
        PoleError::FarFromPole(distance) => refusal
            .with_reason("polar-field-far-from-pole")
            .with_arg("degrees", degrees(distance))
            .with_arg("limit", degrees(MAX_FIELD_DISTANCE_DEG)),
        PoleError::SameField => refusal.with_reason("polar-same-field"),
        PoleError::SmallTurn(turn) => refusal
            .with_reason("polar-turn-too-small")
            .with_arg("degrees", degrees(turn))
            .with_arg("limit", degrees(MIN_TURN_DEG)),
        PoleError::OtherAxis(distance) => refusal
            .with_reason("polar-turned-other-axis")
            .with_arg("degrees", degrees(distance)),
    })
}
