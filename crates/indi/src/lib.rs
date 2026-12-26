// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Streaming INDI protocol and device property state.

pub mod blob;
pub mod camera;
pub mod capture;
pub mod client;
pub mod connection;
pub mod discovery;
pub mod equipment_properties;
pub mod framing;
#[cfg(any(target_os = "linux", test))]
pub mod managed;
#[cfg(any(target_os = "linux", test))]
pub mod managed_session;
#[cfg(test)]
mod mock;
pub mod mount;
pub mod observatory;
pub mod optics;
pub mod positioning;
pub mod property;
pub mod protocol;
pub mod provider;
pub mod recovery;
pub mod session;
pub mod transport;
pub mod write;
mod xml;
