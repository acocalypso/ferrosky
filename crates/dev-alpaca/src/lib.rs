// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! ASCOM Alpaca discovery and device API transport.

mod camera;
mod device;
pub mod discovery;
pub mod image;
mod mount;
mod optics;
mod panels;
mod positioning;
pub mod provider;
mod sensors;
pub mod transport;

pub use provider::{AlpacaConfig, AlpacaProvider};

#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod optics_tests;
