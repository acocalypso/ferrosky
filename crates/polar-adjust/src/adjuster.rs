// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/IPolarAlignmentSystem.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/IPolarAlignmentSystemVM.cs

//! The contract of a two-axis polar alignment adjuster.

use std::ops::RangeInclusive;

use ferrosky_core::error::DeviceResult;
use futures::future::BoxFuture;

use crate::aapa::StepMoves;
use crate::oapa::SelfAligning;
use crate::settings::AdjusterSettings;

/// An axis of the adjuster.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    /// Rotation about the vertical (X on the controller).
    Azimuth,
    /// Tilt of the mount axis (Y on the controller).
    Altitude,
}

impl Axis {
    pub(crate) fn letter(self) -> char {
        match self {
            Self::Azimuth => 'X',
            Self::Altitude => 'Y',
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Azimuth => 0,
            Self::Altitude => 1,
        }
    }
}

/// The side of its play an axis rests on: the direction of its last move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Direction {
    /// Last moved in the negative direction.
    Negative,
    /// Last moved in the positive direction.
    #[default]
    Positive,
}

impl Direction {
    pub(crate) fn of(signed_move: f64) -> Self {
        if signed_move >= 0.0 {
            Self::Positive
        } else {
            Self::Negative
        }
    }
}

/// The supported adjusters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdjusterKind {
    /// Avalon Universal Polar Alignment System.
    AvalonUpa,
    /// Open Automated Polar Alignment.
    Oapa,
    /// `MLAstro` Robotic Polar Alignment.
    MlastroRpa,
    /// Astrophilos Automated Polar Alignment.
    Aapa,
}

/// How far a stop can be relied on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopSupport {
    /// The controller's documented halt command.
    Native,
    /// The jog-cancel byte of the command dialect the controller speaks; the reference
    /// implementation has no stop for it.
    JogCancel,
}

/// What an adjuster can do.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent properties, not states"
)]
pub struct Capabilities {
    /// How the axes are stopped.
    pub stop: StopSupport,
    /// A position can be stored and returned to within one connection.
    pub home: bool,
    /// Backlash of the altitude axis can be configured.
    pub altitude_backlash: bool,
    /// The controller decides the alignment moves itself (known once connected).
    pub self_aligning: bool,
    /// The controller can be reached over the network, see [`crate::Address::parse_network`].
    pub tcp: bool,
    /// Accepted values of [`crate::AxisSettings::speed`].
    pub speed: RangeInclusive<u32>,
    /// Largest move [`PolarAdjuster::move_relative`] accepts, in units of the axis.
    pub max_relative_move: f64,
}

/// What answered on the link.
#[derive(Clone, Debug, PartialEq)]
pub struct AdjusterIdentity {
    /// Family of the controller.
    pub kind: AdjusterKind,
    /// Display name.
    pub name: &'static str,
    /// Port or network address.
    pub address: String,
    /// Reported firmware version.
    pub firmware: Option<String>,
    /// Reported OAPA protocol version, 0 without one.
    pub protocol: u32,
    /// Largest single correction the controller accepts for its own alignment, in arcminutes.
    pub move_cap_limit: f64,
    /// Limitation the user should be told about.
    pub warning: Option<String>,
}

/// Position and state as the controller reports them.
#[derive(Clone, Debug, PartialEq)]
pub struct AdjusterStatus {
    /// State word of the controller, for example `Idle` or `Run`.
    pub state: String,
    /// An axis is moving.
    pub moving: bool,
    /// The controller runs an alignment or a calibration by itself.
    pub controller_run: bool,
    /// Azimuth position in units of the axis, as the controller counts.
    pub azimuth: f64,
    /// Altitude position in units of the axis, as the controller counts.
    pub altitude: f64,
    /// Side of the play each axis rests on: azimuth, altitude.
    pub engaged: [Direction; 2],
    /// Stored home position (azimuth, altitude) under the present factors.
    pub home: Option<[f64; 2]>,
}

/// How a move ended without an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveOutcome {
    /// The axis is at the commanded position.
    Reached,
    /// The controller ended the move short of it, for example at an end stop.
    EndedEarly,
}

/// Permission to move, valid until the next stop.
///
/// Take it when the request arrives: a stop after that refuses every later command of the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionPermit(pub(crate) u64);

/// A motorized two-axis adjuster.
///
/// Moves are in units of the axis: arcminutes on `MLAstro` RPA, on OAPA once calibrated and on AAPA
/// with the right gear ratio, the nudge units defined by the gear ratio on Avalon (nominally
/// arcminutes). A move future that is dropped stops both axes.
pub trait PolarAdjuster: Send + Sync {
    /// Family of the controller.
    fn kind(&self) -> AdjusterKind;
    /// What this adjuster can do.
    fn capabilities(&self) -> Capabilities;
    /// Settings in force.
    fn settings(&self) -> AdjusterSettings;
    /// Replace the settings; refused while an axis moves. Limits are applied, dependent values
    /// follow (see [`AdjusterSettings::reconciled`]) and a connected controller is updated.
    /// Returns the settings now in force, which are the ones to store.
    fn apply_settings(
        &self,
        settings: AdjusterSettings,
    ) -> BoxFuture<'_, DeviceResult<AdjusterSettings>>;
    /// Open the link, identify the controller and send its configuration. Moves nothing.
    fn connect(&self) -> BoxFuture<'_, DeviceResult<AdjusterIdentity>>;
    /// Stop whatever moves and close the link. The link is closed even on an error.
    fn disconnect(&self) -> BoxFuture<'_, DeviceResult<()>>;
    /// The link is open.
    fn is_connected(&self) -> bool;
    /// What answered at the last connect, while connected.
    fn identity(&self) -> Option<AdjusterIdentity>;
    /// Ask the controller for its state and position.
    fn status(&self) -> BoxFuture<'_, DeviceResult<AdjusterStatus>>;
    /// Permission for the moves of one request.
    fn permit(&self) -> MotionPermit;
    /// Move one axis and wait until it is there. A stop makes this `Cancelled`.
    fn move_relative(
        &self,
        permit: MotionPermit,
        axis: Axis,
        amount: f64,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>>;
    /// Move both axes, azimuth first unless the controller moves them together, and wait until
    /// they are there. Meant for alignment corrections: the limit for hand moves does not apply
    /// where the controller takes both axes in one command.
    fn move_axes(
        &self,
        permit: MotionPermit,
        azimuth: f64,
        altitude: f64,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            for (axis, amount) in [(Axis::Azimuth, azimuth), (Axis::Altitude, altitude)] {
                if amount.abs() > 0.0 {
                    let outcome = self.move_relative(permit, axis, amount).await?;
                    if outcome != MoveOutcome::Reached {
                        return Ok(outcome);
                    }
                }
            }
            Ok(MoveOutcome::Reached)
        })
    }
    /// Stop both axes at once and wait until the controller reports them at rest. An error means
    /// that an axis may still be moving.
    fn stop(&self) -> BoxFuture<'_, DeviceResult<()>>;
    /// Stop both axes without waiting; usable in `Drop`. Every permit given so far ends.
    fn request_stop(&self);
    /// Store the present position as home, for this connection.
    fn set_home(&self) -> BoxFuture<'_, DeviceResult<[f64; 2]>>;
    /// Return to the stored home, azimuth first.
    fn go_home(&self, permit: MotionPermit) -> BoxFuture<'_, DeviceResult<MoveOutcome>>;
    /// The interface of a controller that decides the alignment moves itself.
    fn self_aligning(&self) -> Option<&dyn SelfAligning>;
    /// Moves in motor steps, for a controller whose gear ratio has to be measured (AAPA).
    fn step_moves(&self) -> Option<&dyn StepMoves> {
        None
    }
}
