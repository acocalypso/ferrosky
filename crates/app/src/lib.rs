// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Composition root: config, paths, logging, core, events, prompts, jobs, journal, tokens, guider,
//! shutdown.

pub mod activity;
mod camera_defaults;
pub mod client_data;
pub mod config;
pub mod coord;
pub mod core;
pub mod desktop;
pub mod device_names;
pub mod diagnostics;
pub mod discovery;
pub mod dome_follow;
pub mod events;
pub mod flats;
mod focus_moves;
pub mod gnss;
pub mod guider;
mod indi;
pub mod instance;
pub mod instances;
pub mod jobs;
pub mod journal;
pub mod livestack;
pub mod logging;
mod manual_devices;
pub mod mcp;
mod mount_setup;
mod native_devices;
pub mod notifications;
pub mod paths;
pub mod planetarium;
pub mod platform;
pub mod plugins;
pub mod polar;
pub mod polar_adjuster;
pub mod power;
mod practice;
pub mod prompt;
pub mod scheduler;
pub mod sdk;
pub mod serial_ports;
pub mod setup;
pub mod shutdown;
pub mod system_metrics;
pub mod timesync;
pub mod tokens;
pub mod updates;
mod usb;
pub mod web;

pub use core::{
    Core, CoreHandle, CoreOptions, FilterSelector, FocuserTarget, InstanceIdentity, JOG_DEADMAN,
    LivestackJobError, NotificationJobError, SiteSyncError, TimeSyncFailure, distance_km, run,
    slot_name,
};
pub use events::{Event, JournalEntry, ProfileEvent};
