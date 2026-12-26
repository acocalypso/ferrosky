// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/GuideAlgorithmFactory.cs (PHD2 src/mount.cpp a6c02722)

//! Port of `Algorithms/GuideAlgorithmFactory.cs` (PHD2 `Mount::CreateGuideAlgorithm`), including
//! the engine's own Predictive algorithm. The C# `Register` extension hook (for `GaussianProcess`
//! in v2) is not ported.

use super::guide_algorithm_base::GuideAlgorithmKind;
use super::hysteresis::HysteresisAlgorithm;
use super::i_guide_algorithm::GuideAlgorithm;
use super::identity::IdentityAlgorithm;
use super::lowpass::LowpassAlgorithm;
use super::lowpass2::Lowpass2Algorithm;
use super::predictive::PredictiveAlgorithm;
use super::resist_switch::ResistSwitchAlgorithm;
use crate::core::directions::GuideAxis;

/// PHD2 default RA (X) algorithm for mounts.
pub const DEFAULT_RA_ALGORITHM: GuideAlgorithmKind = GuideAlgorithmKind::Hysteresis;

/// PHD2 default Dec (Y) algorithm for mounts.
pub const DEFAULT_DEC_ALGORITHM: GuideAlgorithmKind = GuideAlgorithmKind::ResistSwitch;

/// The requested guide algorithm kind is not available (C# `NotSupportedException`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Guide algorithm {} is not available", .0.name())]
pub struct UnsupportedAlgorithm(pub GuideAlgorithmKind);

/// True when [`create`] can build `kind` (all but `GaussianProcess` and `ZFilter`).
#[must_use]
pub fn is_supported(kind: GuideAlgorithmKind) -> bool {
    matches!(
        kind,
        GuideAlgorithmKind::None
            | GuideAlgorithmKind::Identity
            | GuideAlgorithmKind::Hysteresis
            | GuideAlgorithmKind::Lowpass
            | GuideAlgorithmKind::Lowpass2
            | GuideAlgorithmKind::ResistSwitch
            | GuideAlgorithmKind::Predictive
    )
}

/// Creates an algorithm with PHD2 default parameters. [`GuideAlgorithmKind::None`] yields
/// Identity as in PHD2. `axis` only matters for Predictive, which learns the periodic error on
/// the RA axis.
///
/// # Errors
///
/// [`UnsupportedAlgorithm`] when the kind is not available (`GaussianProcess`, `ZFilter`).
pub fn create(
    kind: GuideAlgorithmKind,
    axis: GuideAxis,
) -> Result<Box<dyn GuideAlgorithm>, UnsupportedAlgorithm> {
    Ok(match kind {
        GuideAlgorithmKind::None | GuideAlgorithmKind::Identity => {
            Box::new(IdentityAlgorithm::new())
        }
        GuideAlgorithmKind::Hysteresis => Box::new(HysteresisAlgorithm::new()),
        GuideAlgorithmKind::Lowpass => Box::new(LowpassAlgorithm::new()),
        GuideAlgorithmKind::Lowpass2 => Box::new(Lowpass2Algorithm::new()),
        GuideAlgorithmKind::ResistSwitch => Box::new(ResistSwitchAlgorithm::new()),
        GuideAlgorithmKind::Predictive => Box::new(PredictiveAlgorithm::new(axis == GuideAxis::Ra)),
        other => return Err(UnsupportedAlgorithm(other)),
    })
}

/// Creates an algorithm and, if it has a min-move, sets it to `min_move` (typically
/// [`smart_default`](super::min_move::smart_default)).
///
/// # Errors
///
/// [`UnsupportedAlgorithm`] when the kind is not available.
pub fn create_with_min_move(
    kind: GuideAlgorithmKind,
    axis: GuideAxis,
    min_move: f64,
) -> Result<Box<dyn GuideAlgorithm>, UnsupportedAlgorithm> {
    let mut algo = create(kind, axis)?;
    if algo.min_move() >= 0.0 {
        algo.set_min_move(min_move);
    }
    Ok(algo)
}

/// Kind of an algorithm instance ([`GuideAlgorithmKind::None`] for no algorithm).
#[must_use]
pub fn kind_of(algo: Option<&dyn GuideAlgorithm>) -> GuideAlgorithmKind {
    algo.map_or(GuideAlgorithmKind::None, GuideAlgorithm::kind)
}
