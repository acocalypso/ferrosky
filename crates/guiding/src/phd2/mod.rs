// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! PHD2 as guider source. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/PHD2/*`.

pub mod app_state;
pub mod client;
pub mod events;
pub mod launch;
pub mod methods;
pub mod profile;

pub use app_state::Phd2AppState;
pub use client::{
    Phd2Client, Phd2ClientEvent, Phd2Error, Phd2Guider, Phd2GuiderConfig, Phd2Timings,
};
pub use events::{Phd2Event, Phd2EventMessage};
pub use launch::Phd2Process;
pub use profile::Phd2Profile;
