// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Algorithms/IdentityAlgorithm.cs (PHD2 src/guide_algorithm_identity.cpp a6c02722)

//! Port of `Algorithms/IdentityAlgorithm.cs`: returns its input unchanged ("None" in the PHD2 UI).

use std::any::Any;

use super::guide_algorithm_base::{GuideAlgorithmBase, GuideAlgorithmKind};
use super::i_guide_algorithm::GuideAlgorithm;

/// Returns its input unchanged ("None" in the PHD2 UI). Has no min-move and no parameters.
#[derive(Debug, Clone, Copy, Default)]
pub struct IdentityAlgorithm;

impl IdentityAlgorithm {
    /// A new identity algorithm.
    #[must_use]
    pub fn new() -> Self {
        Self
    }
}

impl GuideAlgorithm for IdentityAlgorithm {
    crate::guide_algorithm_base_lifecycle!();

    fn name(&self) -> &'static str {
        "Identity"
    }

    fn kind(&self) -> GuideAlgorithmKind {
        GuideAlgorithmKind::Identity
    }

    fn min_move(&self) -> f64 {
        -1.0
    }

    fn set_min_move(&mut self, _v: f64) {}

    fn result(&mut self, input: f64) -> f64 {
        input
    }

    fn reset(&mut self) {}

    fn param_names(&self) -> &[&'static str] {
        &[]
    }

    fn try_get_param(&self, _name: &str) -> Option<f64> {
        None
    }

    fn try_set_param(&mut self, _name: &str, _v: f64) -> bool {
        false
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl GuideAlgorithmBase for IdentityAlgorithm {
    fn restore_defaults(&mut self) {}
}
