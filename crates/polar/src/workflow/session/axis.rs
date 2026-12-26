// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What the live correction needs to know about the axis, whichever method found it.

use ferrosky_core::{coords::Equatorial, units::Angle};

use super::{PaEstimation, pole::PoleSweep};
use crate::math::{
    determination::{CorrectionField, PolarError, PolarErrorDetermination},
    position::ReferenceFrame,
    refraction::RefractionParameters,
};

/// The axis of the mount as its method describes it.
#[derive(Clone, Copy, Debug)]
pub(super) enum Axis {
    /// Fitted to the field of the last of three points.
    ThreePoint(PolarErrorDetermination),
    /// A fixed place in the camera.
    Pole(PoleSweep),
}

impl Axis {
    /// Error when the measurement ended.
    pub fn initial(&self) -> PolarError {
        match self {
            Self::ThreePoint(determination) => determination.initial,
            Self::Pole(sweep) => sweep.axis.initial,
        }
    }

    /// Field that was solved last.
    pub fn field(&self) -> Equatorial {
        match self {
            Self::ThreePoint(determination) => determination.reference_frame.coordinates,
            Self::Pole(sweep) => sweep.field,
        }
    }

    /// The estimation behind the first measurement.
    pub fn first_estimation(&self) -> PaEstimation {
        match self {
            Self::ThreePoint(_) => PaEstimation::ThreePoint,
            Self::Pole(_) => PaEstimation::Pole,
        }
    }

    /// The estimation behind every later one.
    pub fn live_estimation(&self) -> PaEstimation {
        match self {
            Self::ThreePoint(_) => PaEstimation::Continuous,
            Self::Pole(_) => PaEstimation::Pole,
        }
    }

    /// Where the field stands, for the three-point method, whose estimate is weak near due east
    /// and west. The pole method has no weak direction.
    pub fn correction_field(
        &self,
        frame: ReferenceFrame,
        refraction: RefractionParameters,
    ) -> Option<CorrectionField> {
        match self {
            Self::ThreePoint(determination) => {
                Some(determination.correction_field(frame, refraction))
            }
            Self::Pole(_) => None,
        }
    }

    /// Declination range of the mount during the measurement in arcseconds.
    pub fn declination_spread_arcsec(&self) -> f64 {
        match self {
            Self::ThreePoint(determination) => determination.declination_spread_arcsec,
            Self::Pole(_) => 0.0,
        }
    }

    /// Unexplained part of the turn, when the camera moved against the mount.
    pub fn turn_mismatch(&self) -> Option<Angle> {
        match self {
            Self::ThreePoint(_) => None,
            Self::Pole(sweep) => sweep.turn_mismatch,
        }
    }
}
