// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Core types shared by every part of the engine (port of `NINA.GuideEngine/Core`).

pub mod clock;
pub mod directions;
pub mod guide_frame;
pub mod guide_point;
pub mod hardware;
pub mod int_rect;
pub mod optics;
pub mod param_value;
pub mod pulse_command;
pub mod sidereal;

pub use clock::{Cancelled, Clock, SystemClock, Time};
pub use directions::{DecGuideDirection, DecGuideMode, GuideAxis, GuideDirection, PierSide};
pub use guide_frame::{GuideFrame, GuideFrameError};
pub use guide_point::GuidePoint;
pub use hardware::{
    CameraSource, CaptureRequest, GainRange, GuideCameraError, MountSnapshot, MountState,
    PulseError, PulseOutput,
};
pub use int_rect::IntRect;
pub use optics::GuideOptics;
pub use param_value::{ParamMap, ParamValue};
pub use pulse_command::PulseCommand;
