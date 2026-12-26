// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Solar-system and comet ephemerides shared by acquisition and planning.

mod ae;
pub mod catalog;
pub mod comets;

pub(crate) use ae::observer_velocity_in_c;
pub use ae::{Body, BodyPosition, equator_j2000_to_horizon, position};
pub use comets::{CometElements, CometPosition, comet_position};

#[cfg(test)]
mod tests;
