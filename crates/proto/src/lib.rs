// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ferrosky wire types shared by the API server and client.
//!
//! Every DTO derives `Serialize`, `Deserialize` and `ToSchema`, uses camelCase
//! and normally serializes `None` as `null`. Platform probes omit unavailable readings.

pub mod access;
pub mod auth;
pub mod aux_commands;
pub mod aux_devices;
pub mod camera;
pub mod catalog;
pub mod common;
pub mod coord;
pub mod device;
pub mod diagnostics;
pub mod event;
pub mod files;
pub mod filterwheel;
pub mod flats;
pub mod focuser;
pub mod framing;
pub mod gnss;
pub mod guider;
pub mod guider_advanced;
pub mod image;
pub mod imaging;
pub mod indi;
pub mod instances;
pub mod job;
pub mod livestack;
pub mod mount;
pub mod mount_tilt;
pub mod night;
pub mod night_report;
pub mod notifications;
pub mod observatory;
pub mod pairing;
pub mod phd2;
pub mod planetarium;
pub mod platesolve;
pub mod platform;
pub mod plugin;
pub mod plugins;
pub mod polar;
pub mod polar_adjuster;
pub mod problem;
pub mod profile;
pub mod prompt;
pub mod sequence;
pub mod solar_system;
pub mod surveys;
pub mod system;
pub use access::{AccessLoginRequest, AccessPasswordRequest, AccessStatusDto};
pub use surveys::*;
pub mod mcp;
pub mod update;
pub mod usb;
pub mod web;
pub mod ws;

pub use aux_commands::*;
pub use aux_devices::*;
pub use camera::*;
pub use common::*;
pub use device::*;
pub use diagnostics::*;
pub use event::*;
pub use files::*;
pub use filterwheel::*;
pub use flats::*;
pub use focuser::*;
pub use gnss::*;
pub use guider::*;
pub use guider_advanced::*;
pub use image::*;
pub use imaging::*;
pub use indi::*;
pub use instances::*;
pub use job::*;
pub use livestack::*;
pub use mcp::*;
pub use mount::*;
pub use night_report::*;
pub use notifications::*;
pub use observatory::*;
pub use pairing::*;
pub use phd2::*;
pub use planetarium::*;
pub use platesolve::*;
pub use plugin::{PluginLogEvent, PluginLogStream, PluginRunState, PluginStateEvent};
pub use plugins::*;
pub use polar::*;
pub use polar_adjuster::*;
pub use problem::*;
pub use profile::*;
pub use prompt::*;
pub use sequence::*;
pub use system::*;
pub use update::*;
pub use uuid::Uuid;
pub use web::*;
pub use ws::*;

/// REST API version served by this build.
pub const API_VERSION: &str = "1.0.0";
