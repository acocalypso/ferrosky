// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/IOapaAlignmentController.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a PolarAlignment/OAPA/UniversalPolarAlignmentOAPA.cs (family parameters and limits)

//! OAPA: controllers that calibrate and align by themselves from the errors they are given.

pub mod calibration;
mod commands;
mod events;
mod status;

use std::time::Duration;

use ferrosky_core::error::DeviceResult;
use futures::future::BoxFuture;

use crate::adjuster::{AdjusterKind, MotionPermit};
use crate::frame::Frame;
use crate::port::ControlLines;
use crate::session::Family;
use crate::settings::AdjusterSettings;

pub(crate) use commands::{controller_parameters, driver_configuration, tolerance, wire};
pub(crate) use events::{BoardEvents, Event, MAX_PER_DRAIN};
pub use status::{CalibrationReport, CalibrationResult, ControllerStatus};
pub(crate) use status::{Fields, parse_move_cap_limit, parse_protocol_version, protocol_warning};

/// TCP port of the controller.
pub const DEFAULT_TCP_PORT: u16 = 2323;
/// Protocol version a controller must report to be driven for alignment.
pub const ALIGNMENT_PROTOCOL: u32 = 1;
/// First OAPA firmware that reports the protocol.
pub const ALIGNMENT_FIRMWARE: &str = "1.3.3";
/// Ask the user before accepting a larger move cap.
pub const MOVE_CAP_WARN_ABOVE: f64 = 120.0;
/// Limit of firmware that cannot report one.
pub(crate) const LEGACY_MOVE_CAP_LIMIT: f64 = 120.0;

pub(crate) const FAMILY: Family = Family {
    kind: AdjusterKind::Oapa,
    name: "OAPA",
    stop: b"!\n",
    end_run: b"$A=0\n",
    question: "?",
    parse: |line| Frame::parse(line, true),
    acknowledges_frame: true,
    // Decided in sky units and never below the one step a motor can do.
    tolerance_arcmin: Some(0.01),
    idle_ends_move: true,
    dropout_ends_move: false,
    keeps_engagement: true,
    control_lines: ControlLines::Raised,
    reply_timeout: Duration::from_millis(1500),
    // The board restarts when the port opens and needs about 1.5 s until it answers.
    boot_delay: Duration::from_millis(1500),
    // A USB adapter next to a stalling stepper can drop out for a moment.
    reopen_delays: &[
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(3),
    ],
    max_relative_move: 30.0,
};

/// What a requested calibration does afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CalibrationRequest {
    /// Calibrate on the polar errors that follow, then align.
    ThenAlign,
    /// Calibrate on field displacements and stop there.
    Only,
}

/// A controller that decides every alignment move itself.
///
/// It is given the measured error and plans axis, distance, backlash and the end. Whatever makes
/// it move takes a [`MotionPermit`]; [`crate::PolarAdjuster::stop`] also ends its run.
pub trait SelfAligning: Send + Sync {
    /// The connected controller reports the protocol; otherwise only hand moves work.
    fn runs_alignment(&self) -> bool;
    /// Give the controller the tolerance to finish at, in arcminutes, when it changed.
    fn sync_tolerance(&self, arcmin: f64) -> BoxFuture<'_, DeviceResult<()>>;
    /// Hand over one measured error in arcminutes. The controller may start to move.
    fn forward_error(
        &self,
        permit: MotionPermit,
        azimuth_arcmin: f64,
        altitude_arcmin: f64,
    ) -> BoxFuture<'_, DeviceResult<()>>;
    /// State of the controller's run.
    fn controller_status(&self) -> BoxFuture<'_, DeviceResult<ControllerStatus>>;
    /// Ask for a calibration; it starts with the next forwarded error.
    fn request_calibration(
        &self,
        permit: MotionPermit,
        request: CalibrationRequest,
    ) -> BoxFuture<'_, DeviceResult<()>>;
    /// End a calibration and leave a run going.
    fn stop_calibration(&self) -> BoxFuture<'_, DeviceResult<()>>;
    /// State and result of the calibration.
    fn calibration_report(&self) -> BoxFuture<'_, DeviceResult<CalibrationReport>>;
    /// Take the result of a finished calibration into the settings. Returns the settings to
    /// store, or `None` when there is no complete result.
    fn take_calibration(&self) -> BoxFuture<'_, DeviceResult<Option<AdjusterSettings>>>;
    /// What the controller logged since the last call, oldest first.
    fn drain_events(&self) -> BoxFuture<'_, DeviceResult<Vec<String>>>;
}
