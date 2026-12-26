// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Hub devices: one logical safety monitor, switch or weather device built from several
//! member devices of the same kind, configured in the profile.
//!
//! - Safety hub: safe only when every member is connected and safe, or a configured quorum.
//! - Weather hub: readings merged by member priority, optionally bound per sensor.
//! - Switch hub: the union of all member channels with IDs `<member number>:<channel id>`.
//!
//! Members are opened through the device manager outside its slots
//! ([`ferrosky_equipment::DeviceManager::open_detached`]), so discovery, aliases and
//! hardware claims apply to them as to any device. The semantics follow N.I.N.A.'s
//! equipment hubs.

pub mod config;
pub mod members;
pub mod provider;
pub mod safety;
pub mod switch;
pub mod weather;

/// Backend key and ID prefix.
pub const BACKEND: &str = "hub";

pub use config::{HubConfig, SafetyRule, sensor_from_key};
pub use members::{ManagerMembers, Member, MemberOpener};
pub use provider::HubProvider;
pub use safety::SafetyHub;
pub use switch::SwitchHub;
pub use weather::WeatherHub;
