// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native serial device drivers: flat panels (Alnitak/Geoptik, Artesky, Pegasus `FlatMaster`,
//! Wanderer cover), rotators (Wanderer, Nitecrawler) and the Nitecrawler focuser.
//!
//! The protocols are ported from the flat device SDKs of N.I.N.A. and the Wanderer and
//! Nitecrawler libraries of PI.N.S. All serial I/O runs on a dedicated
//! [`ferrosky_equipment::DeviceThread`] per device, never on a Tokio worker.

pub mod flat;
pub mod focuser;
pub mod link;
mod nitecrawler;
mod port;
pub mod provider;
pub mod rotator;

pub use flat::{FlatModel, SerialFlatDevice, WandererCover};
pub use focuser::NitecrawlerFocuser;
pub use provider::{BACKEND, SerialProvider, UsbSerialPort, flat_id};
pub use rotator::{NitecrawlerRotator, WandererRotator};
