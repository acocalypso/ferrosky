// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Cloneable, type-erased handles to device actors.
//!
//! Handles never touch drivers: state reads come from the actor's published snapshot, and
//! commands travel through a channel. Methods that take a [`CancellationToken`] also cancel
//! the operation when the returned future is dropped.

use std::ops::Deref;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::coords::{Equatorial, Horizontal, Site};
use ferrosky_core::error::DeviceResult;
use ferrosky_core::frame::RawFrame;
use ferrosky_core::kind::DeviceKind;
use tokio::sync::{mpsc, oneshot, watch};

use crate::actor::PointingModel;
use crate::actor::camera::{CameraCmd, Ramp};
use crate::actor::core::{CommonCmd, Reply, gone};
use crate::actor::dome::{DomeCmd, DomeMotion};
use crate::actor::filterwheel::FilterWheelCmd;
use crate::actor::flat_device::FlatDeviceCmd;
use crate::actor::focuser::FocuserCmd;
use crate::actor::mount::MountCmd;
use crate::actor::rotator::RotatorCmd;
use crate::actor::switch::SwitchCmd;
use crate::descriptor::{DeviceDescriptor, DeviceSummary, DisconnectReason};
use crate::event::SlewTarget;
use crate::explain::explain;
use crate::properties::DeviceProperty;
use crate::state::{
    CameraCaps, CameraStatus, DeviceState, DomeCaps, DomeStatus, FilterWheelCaps,
    FilterWheelStatus, FlatDeviceCaps, FlatDeviceStatus, FocuserCaps, FocuserStatus, MountCaps,
    MountStatus, RotatorCaps, RotatorStatus, SafetyMonitorCaps, SafetyMonitorStatus, SwitchCaps,
    SwitchStatus, TrackingMode, WeatherCaps, WeatherStatus,
};
use crate::traits::camera::{CameraConfig, ExposureRequest, FrameSink, StreamRequest};
use crate::traits::mount::{GuideDirection, MountAxis, MountStopper};

/// Channel and snapshot shared by all handle kinds.
pub struct DeviceLink<Cmd, C, S> {
    tx: mpsc::Sender<Cmd>,
    state: watch::Receiver<DeviceState<C, S>>,
    kind: DeviceKind,
    descriptor: DeviceDescriptor,
    stopper: Option<MountStopper>,
}

impl<Cmd, C, S> Clone for DeviceLink<Cmd, C, S> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            state: self.state.clone(),
            kind: self.kind,
            descriptor: self.descriptor.clone(),
            stopper: self.stopper.clone(),
        }
    }
}

/// A token that is cancelled when dropped, plus the child token to hand to the actor.
fn linked(ct: &CancellationToken) -> (CancellationToken, tokio_util::sync::DropGuard) {
    let child = ct.child_token();
    let guard = child.clone().drop_guard();
    (child, guard)
}

impl<Cmd, C: Clone, S: Clone> DeviceLink<Cmd, C, S>
where
    Cmd: From<CommonCmd> + Send + 'static,
{
    pub(crate) fn new(
        tx: mpsc::Sender<Cmd>,
        state: watch::Receiver<DeviceState<C, S>>,
        kind: DeviceKind,
        descriptor: DeviceDescriptor,
    ) -> Self {
        Self {
            tx,
            state,
            kind,
            descriptor,
            stopper: None,
        }
    }

    async fn request<T>(&self, make: impl FnOnce(Reply<T>) -> Cmd) -> DeviceResult<T> {
        let (reply, rx) = oneshot::channel();
        self.tx.send(make(reply)).await.map_err(|_| gone())?;
        rx.await.map_err(|_| gone())?.map_err(explain)
    }

    /// Slot this handle serves.
    #[must_use]
    pub fn kind(&self) -> DeviceKind {
        self.kind
    }

    /// Identity of the device.
    #[must_use]
    pub fn descriptor(&self) -> &DeviceDescriptor {
        &self.descriptor
    }

    /// Latest published snapshot (never calls the driver).
    #[must_use]
    pub fn state(&self) -> DeviceState<C, S> {
        self.state.borrow().clone()
    }

    /// Subscribe to snapshot changes.
    #[must_use]
    pub fn watch(&self) -> watch::Receiver<DeviceState<C, S>> {
        self.state.clone()
    }

    /// Whether the actor is still running.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.tx.is_closed()
    }

    /// Whether the driver is connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.state.borrow().connected
    }

    /// Whether the actor panicked.
    #[must_use]
    pub fn is_faulted(&self) -> bool {
        self.state.borrow().faulted
    }

    /// Connect the driver (idempotent). Cancelling `ct` aborts the connect.
    pub async fn connect(&self, ct: &CancellationToken) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        self.request(|reply| CommonCmd::Connect { ct: child, reply }.into())
            .await
    }

    /// Disconnect the driver; completes once the driver is closed. An already stopped actor
    /// counts as disconnected.
    pub async fn disconnect(&self, reason: DisconnectReason) -> DeviceResult<()> {
        match self
            .request(|reply| CommonCmd::Disconnect { reason, reply }.into())
            .await
        {
            Err(e) if e.kind == ferrosky_core::error::ErrorKind::Disconnected => Ok(()),
            r => r,
        }
    }

    /// Driver-specific properties.
    pub async fn properties(&self) -> DeviceResult<Vec<DeviceProperty>> {
        self.request(|reply| CommonCmd::Properties { reply }.into())
            .await
    }

    /// Write driver-specific properties; unknown or invalid values are rejected by the driver.
    pub async fn set_properties(
        &self,
        values: serde_json::Map<String, serde_json::Value>,
    ) -> DeviceResult<()> {
        self.request(|reply| CommonCmd::SetProperties { values, reply }.into())
            .await
    }
}

macro_rules! handle_type {
    ($(#[$m:meta])* $name:ident, $cmd:ty, $caps:ty, $status:ty $(, $linked:ident)?) => {
        $(#[$m])*
        #[derive(Clone)]
        pub struct $name(DeviceLink<$cmd, $caps, $status>);

        handle_type!(@constructor $name, $cmd, $caps, $status $(, $linked)?);

        impl Deref for $name {
            type Target = DeviceLink<$cmd, $caps, $status>;
            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }
    };
    (@constructor $name:ident, $cmd:ty, $caps:ty, $status:ty) => {
        impl $name {
            pub(crate) fn new(
                tx: mpsc::Sender<$cmd>,
                state: watch::Receiver<DeviceState<$caps, $status>>,
                kind: DeviceKind,
                descriptor: DeviceDescriptor,
            ) -> Self {
                Self(DeviceLink::new(tx, state, kind, descriptor))
            }
        }
    };
    (@constructor $name:ident, $cmd:ty, $caps:ty, $status:ty, linked) => {
        impl From<DeviceLink<$cmd, $caps, $status>> for $name {
            fn from(link: DeviceLink<$cmd, $caps, $status>) -> Self {
                Self(link)
            }
        }
    };
}

handle_type!(
    /// Handle to a camera (or guide camera) actor.
    CameraHandle,
    CameraCmd,
    CameraCaps,
    CameraStatus
);
handle_type!(
    /// Handle to a mount actor.
    MountHandle,
    MountCmd,
    MountCaps,
    MountStatus
);
handle_type!(
    /// Handle to a focuser actor.
    FocuserHandle,
    FocuserCmd,
    FocuserCaps,
    FocuserStatus
);
handle_type!(
    /// Handle to a filter wheel actor.
    FilterWheelHandle,
    FilterWheelCmd,
    FilterWheelCaps,
    FilterWheelStatus
);

handle_type!(
    /// Handle to a rotator actor.
    RotatorHandle,
    RotatorCmd,
    RotatorCaps,
    RotatorStatus,
    linked
);
handle_type!(
    /// Handle to a dome actor.
    DomeHandle,
    DomeCmd,
    DomeCaps,
    DomeStatus,
    linked
);
handle_type!(
    /// Handle to a flat device actor.
    FlatDeviceHandle,
    FlatDeviceCmd,
    FlatDeviceCaps,
    FlatDeviceStatus,
    linked
);
handle_type!(
    /// Handle to a switch actor.
    SwitchHandle,
    SwitchCmd,
    SwitchCaps,
    SwitchStatus,
    linked
);
handle_type!(
    /// Handle to a weather actor.
    WeatherHandle,
    CommonCmd,
    WeatherCaps,
    WeatherStatus,
    linked
);
handle_type!(
    /// Handle to a safety monitor actor.
    SafetyMonitorHandle,
    CommonCmd,
    SafetyMonitorCaps,
    SafetyMonitorStatus,
    linked
);

impl CameraHandle {
    /// Apply configuration fields in order (gain, offset, binning, readout, USB, dew, cooler).
    pub async fn configure(&self, cfg: CameraConfig) -> DeviceResult<()> {
        self.0
            .request(|reply| CameraCmd::Configure { cfg, reply })
            .await
    }

    /// Expose and download one frame. Cancelling aborts the exposure and returns `Cancelled`.
    pub async fn expose(
        &self,
        req: ExposureRequest,
        ct: &CancellationToken,
    ) -> DeviceResult<RawFrame> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| CameraCmd::Expose {
                req,
                ct: child,
                reply,
            })
            .await
    }

    /// Expose one frame after the other into `frames` until `ct` is cancelled (the result is
    /// `Cancelled`) or the receiver is dropped (the result is `Ok`). Uses the video mode of the
    /// camera where the driver has one. A receiver that is too slow loses frames, which the
    /// [`FrameSink`] counts. Gain and binning go back to their old values at the end.
    pub async fn stream(
        &self,
        req: StreamRequest,
        frames: impl Into<FrameSink>,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        let frames = frames.into();
        self.0
            .request(|reply| CameraCmd::Stream {
                req,
                frames,
                ct: child,
                reply,
            })
            .await
    }

    /// Ramp the set point to `target_c` over `duration` with the cooler on. Exposures can start
    /// and go on during the ramp.
    pub async fn cool(
        &self,
        target_c: f64,
        duration: Duration,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        self.ramp(target_c, duration, true, ct).await
    }

    /// Ramp the set point to `to_c` (ambient) over `duration`, then switch the cooler off.
    pub async fn warm(
        &self,
        to_c: f64,
        duration: Duration,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        self.ramp(to_c, duration, false, ct).await
    }

    async fn ramp(
        &self,
        target_c: f64,
        duration: Duration,
        cooling: bool,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        let start_c = self.state().status.and_then(|s| s.temperature_c);
        let start_c = start_c.unwrap_or(target_c);
        self.0
            .request(|reply| {
                CameraCmd::Ramp(Ramp::new(
                    start_c, target_c, duration, cooling, child, reply,
                ))
            })
            .await
    }

    /// Switch the cooler.
    pub async fn set_cooler(&self, on: bool) -> DeviceResult<()> {
        self.0
            .request(|reply| CameraCmd::SetCooler { on, reply })
            .await
    }

    /// Abort the running exposure (`Conflict` when none is running). The pending `expose`
    /// returns `Cancelled`.
    pub async fn abort(&self) -> DeviceResult<()> {
        self.0.request(|reply| CameraCmd::Abort { reply }).await
    }

    /// ST4 pulse guide.
    pub async fn pulse_guide(
        &self,
        direction: GuideDirection,
        duration: Duration,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| CameraCmd::PulseGuide {
                direction,
                duration,
                ct: child,
                reply,
            })
            .await
    }
}

impl MountHandle {
    pub(crate) fn with_stopper(mut self, stopper: Option<MountStopper>) -> Self {
        self.0.stopper = stopper;
        self
    }

    /// Slew to equatorial coordinates (any epoch); completes when the slew has finished.
    pub async fn slew(&self, target: Equatorial, ct: &CancellationToken) -> DeviceResult<()> {
        self.slew_to(SlewTarget::Equatorial(target), ct).await
    }

    /// Slew to horizontal coordinates.
    pub async fn slew_alt_az(
        &self,
        target: Horizontal,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        self.slew_to(SlewTarget::AltAz(target), ct).await
    }

    async fn slew_to(&self, target: SlewTarget, ct: &CancellationToken) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| MountCmd::Slew {
                target,
                ct: child,
                reply,
            })
            .await
    }

    /// Sync the mount model.
    pub async fn sync(&self, target: Equatorial) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::Sync { target, reply })
            .await
    }

    /// Set the mount's clock to the daemon clock.
    pub async fn set_clock(&self) -> DeviceResult<()> {
        self.0.request(|reply| MountCmd::SetClock { reply }).await
    }

    /// Tell the mount where it stands.
    pub async fn set_site(&self, site: Site) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::SetSite { site, reply })
            .await
    }

    /// Park; completes when parked.
    pub async fn park(&self, ct: &CancellationToken) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| MountCmd::Park { ct: child, reply })
            .await
    }

    /// Unpark.
    pub async fn unpark(&self) -> DeviceResult<()> {
        self.0.request(|reply| MountCmd::Unpark { reply }).await
    }

    /// Find home; completes when finished.
    pub async fn find_home(&self, ct: &CancellationToken) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| MountCmd::FindHome { ct: child, reply })
            .await
    }

    /// Store the current position as park position.
    pub async fn set_park_position(&self) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::SetParkPosition { reply })
            .await
    }

    /// Meridian flip to the opposite pier side; returns whether the side changed.
    pub async fn flip(&self, ct: &CancellationToken) -> DeviceResult<bool> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| MountCmd::Flip { ct: child, reply })
            .await
    }

    /// Abort slews and stop axis motion; the pending slew returns `Cancelled`.
    pub async fn stop(&self) -> DeviceResult<()> {
        let ahead = async {
            // Do not wait for a status poll or guide pulse that is running.
            if let Some(stopper) = &self.0.stopper
                && self.is_connected()
                && !self.descriptor().read_only
                && let Err(error) = stopper().await
            {
                tracing::debug!(%error, "the stop ahead of the running call failed");
            }
        };
        let (result, ()) = tokio::join!(self.0.request(|reply| MountCmd::Stop { reply }), ahead);
        result
    }

    /// Select the tracking mode (`Stopped` stops tracking).
    pub async fn set_tracking(&self, mode: TrackingMode) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::SetTracking { mode, reply })
            .await
    }

    /// Track at a rate on top of sidereal, in arcseconds per second; zeros stop it. Starts
    /// sidereal tracking first when needed.
    pub async fn set_tracking_offset(
        &self,
        ra_arcsec_per_s: f64,
        dec_arcsec_per_s: f64,
    ) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::SetTrackingOffset {
                ra_arcsec_per_s,
                dec_arcsec_per_s,
                reply,
            })
            .await
    }

    /// Give the mount a measured pointing model, or take it away. An `active` one corrects every
    /// goto and the reported J2000 position, and a sync then changes the model and not the mount.
    /// The model ends with the connection.
    pub async fn set_pointing_model(
        &self,
        model: Option<std::sync::Arc<dyn PointingModel>>,
        active: bool,
    ) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::SetPointingModel {
                model,
                active,
                reply,
            })
            .await
    }

    /// Track at a rate that makes up for a predicted drift, in arcseconds per second, on top of
    /// [`Self::set_tracking_offset`]. Needs sidereal tracking and never starts it; a slew to
    /// another target and a change of the tracking mode end it. The status does not show it.
    pub async fn set_drift_rate(
        &self,
        ra_arcsec_per_s: f64,
        dec_arcsec_per_s: f64,
    ) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::SetDriftRate {
                ra_arcsec_per_s,
                dec_arcsec_per_s,
                reply,
            })
            .await
    }

    /// Pulse guide; completes when the pulse has ended and the status snapshot is current.
    pub async fn pulse_guide(
        &self,
        direction: GuideDirection,
        duration: Duration,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        self.pulse(direction, duration, false, ct).await
    }

    /// Pulse guide for closed-loop guiding: completes as soon as the pulse has ended. The
    /// status snapshot (`pulse_guiding` in particular) is refreshed right after the reply, so
    /// it may lag the return by one status read.
    pub async fn pulse_guide_lean(
        &self,
        direction: GuideDirection,
        duration: Duration,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        self.pulse(direction, duration, true, ct).await
    }

    async fn pulse(
        &self,
        direction: GuideDirection,
        duration: Duration,
        lean: bool,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| MountCmd::PulseGuide {
                direction,
                duration,
                ct: child,
                lean,
                reply,
            })
            .await
    }

    /// Move an axis at a signed rate (deg/s); 0 stops it. Callers implement deadman timing.
    pub async fn move_axis(&self, axis: MountAxis, rate_deg_s: f64) -> DeviceResult<()> {
        self.0
            .request(|reply| MountCmd::MoveAxis {
                axis,
                rate_deg_s,
                reply,
            })
            .await
    }
}

impl FocuserHandle {
    /// Move to an absolute position; returns the final position.
    pub async fn move_to(&self, position: i32, ct: &CancellationToken) -> DeviceResult<i32> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| FocuserCmd::MoveTo {
                position,
                ct: child,
                reply,
            })
            .await
    }

    /// Move relative to the current position; returns the final position.
    pub async fn move_relative(&self, delta: i32, ct: &CancellationToken) -> DeviceResult<i32> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| FocuserCmd::MoveBy {
                delta,
                ct: child,
                reply,
            })
            .await
    }

    /// Halt; the pending move returns `Cancelled`.
    pub async fn halt(&self) -> DeviceResult<()> {
        self.0.request(|reply| FocuserCmd::Halt { reply }).await
    }

    /// Enable or disable temperature compensation.
    pub async fn set_temperature_compensation(&self, enabled: bool) -> DeviceResult<()> {
        self.0
            .request(|reply| FocuserCmd::SetTempComp { enabled, reply })
            .await
    }
}

impl FilterWheelHandle {
    /// Move to `slot`; returns the slot reached.
    pub async fn select(&self, slot: u16, ct: &CancellationToken) -> DeviceResult<u16> {
        let (child, _g) = linked(ct);
        self.0
            .request(|reply| FilterWheelCmd::Select {
                slot,
                ct: child,
                reply,
            })
            .await
    }
}

impl RotatorHandle {
    /// Move to a logical angle in degrees and wait for the motion to finish.
    pub async fn move_to(&self, angle_deg: f64, ct: &CancellationToken) -> DeviceResult<()> {
        self.rotate(angle_deg, false, ct).await
    }

    /// Move to a mechanical angle in degrees and wait for the motion to finish.
    pub async fn move_mechanical(
        &self,
        angle_deg: f64,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        self.rotate(angle_deg, true, ct).await
    }

    async fn rotate(
        &self,
        angle_deg: f64,
        mechanical: bool,
        ct: &CancellationToken,
    ) -> DeviceResult<()> {
        let (child, _guard) = linked(ct);
        self.0
            .request(|reply| RotatorCmd::Move {
                angle_deg,
                mechanical,
                ct: child,
                reply,
            })
            .await
    }

    /// Sync the logical angle without moving the rotator.
    pub async fn sync(&self, angle_deg: f64) -> DeviceResult<()> {
        self.0
            .request(|reply| RotatorCmd::Sync { angle_deg, reply })
            .await
    }

    /// Halt motion. A pending move returns `Cancelled` after an accepted halt.
    pub async fn halt(&self) -> DeviceResult<()> {
        self.0.request(|reply| RotatorCmd::Halt { reply }).await
    }

    /// Set whether the direction of rotation is reversed.
    pub async fn set_reverse(&self, reversed: bool) -> DeviceResult<()> {
        self.0
            .request(|reply| RotatorCmd::Reverse { reversed, reply })
            .await
    }
}

impl DomeHandle {
    /// Open the shutter and wait for it to be fully open.
    pub async fn open_shutter(&self, ct: &CancellationToken) -> DeviceResult<()> {
        self.motion(DomeMotion::Shutter(true), ct).await
    }

    /// Close the shutter and wait for it to be fully closed.
    pub async fn close_shutter(&self, ct: &CancellationToken) -> DeviceResult<()> {
        self.motion(DomeMotion::Shutter(false), ct).await
    }

    /// Slew to an azimuth in degrees and wait for motion to finish.
    pub async fn slew_to(&self, azimuth_deg: f64, ct: &CancellationToken) -> DeviceResult<()> {
        self.motion(DomeMotion::Slew(azimuth_deg), ct).await
    }

    /// Park the dome and wait for it to be parked.
    pub async fn park(&self, ct: &CancellationToken) -> DeviceResult<()> {
        self.motion(DomeMotion::Park, ct).await
    }

    /// Find the home position and wait for it to be reached.
    pub async fn find_home(&self, ct: &CancellationToken) -> DeviceResult<()> {
        self.motion(DomeMotion::Home, ct).await
    }

    async fn motion(&self, motion: DomeMotion, ct: &CancellationToken) -> DeviceResult<()> {
        let (child, _guard) = linked(ct);
        self.0
            .request(|reply| DomeCmd::Move {
                motion,
                ct: child,
                reply,
            })
            .await
    }

    /// Sync the dome azimuth without moving it.
    pub async fn sync(&self, azimuth_deg: f64) -> DeviceResult<()> {
        self.0
            .request(|reply| DomeCmd::Sync { azimuth_deg, reply })
            .await
    }

    /// Halt dome motion. A pending move returns `Cancelled` after an accepted halt.
    pub async fn halt(&self) -> DeviceResult<()> {
        self.0.request(|reply| DomeCmd::Halt { reply }).await
    }
}

impl FlatDeviceHandle {
    /// Open the cover and wait for it to be fully open.
    pub async fn open_cover(&self, ct: &CancellationToken) -> DeviceResult<()> {
        self.move_cover(true, ct).await
    }

    /// Close the cover and wait for it to be fully closed.
    pub async fn close_cover(&self, ct: &CancellationToken) -> DeviceResult<()> {
        self.move_cover(false, ct).await
    }

    async fn move_cover(&self, open: bool, ct: &CancellationToken) -> DeviceResult<()> {
        let (child, _guard) = linked(ct);
        self.0
            .request(|reply| FlatDeviceCmd::Cover {
                open,
                ct: child,
                reply,
            })
            .await
    }

    /// Halt cover motion. A pending move returns `Cancelled` after an accepted halt.
    pub async fn halt_cover(&self) -> DeviceResult<()> {
        self.0
            .request(|reply| FlatDeviceCmd::HaltCover { reply })
            .await
    }

    /// Set illuminator power. The status reports when the illuminator has stabilized.
    pub async fn set_light(&self, on: bool) -> DeviceResult<()> {
        self.0
            .request(|reply| FlatDeviceCmd::Light { on, reply })
            .await
    }

    /// Set the brightness in the driver's integer scale.
    pub async fn set_brightness(&self, brightness: u32) -> DeviceResult<()> {
        self.0
            .request(|reply| FlatDeviceCmd::Brightness { brightness, reply })
            .await
    }
}

impl SwitchHandle {
    /// Write a channel by stable ID.
    pub async fn set_channel(&self, id: &str, value: f64) -> DeviceResult<()> {
        self.0
            .request(|reply| SwitchCmd::SetChannel {
                id: id.to_owned(),
                value,
                reply,
            })
            .await
    }
}

/// Type-erased handle of any supported kind.
#[derive(Clone)]
pub enum AnyHandle {
    /// Camera or guide camera.
    Camera(CameraHandle),
    /// Mount.
    Mount(MountHandle),
    /// Focuser.
    Focuser(FocuserHandle),
    /// Filter wheel.
    FilterWheel(FilterWheelHandle),
    /// Rotator.
    Rotator(RotatorHandle),
    /// Dome.
    Dome(DomeHandle),
    /// Flat device.
    FlatDevice(FlatDeviceHandle),
    /// Switch.
    Switch(SwitchHandle),
    /// Weather.
    Weather(WeatherHandle),
    /// Safety monitor.
    SafetyMonitor(SafetyMonitorHandle),
}

macro_rules! any_dispatch {
    ($self:ident, $h:ident => $e:expr) => {
        match $self {
            AnyHandle::Camera($h) => $e,
            AnyHandle::Mount($h) => $e,
            AnyHandle::Focuser($h) => $e,
            AnyHandle::FilterWheel($h) => $e,
            AnyHandle::Rotator($h) => $e,
            AnyHandle::Dome($h) => $e,
            AnyHandle::FlatDevice($h) => $e,
            AnyHandle::Switch($h) => $e,
            AnyHandle::Weather($h) => $e,
            AnyHandle::SafetyMonitor($h) => $e,
        }
    };
}

impl AnyHandle {
    /// Slot kind.
    #[must_use]
    pub fn kind(&self) -> DeviceKind {
        any_dispatch!(self, h => h.kind())
    }

    /// Device identity.
    #[must_use]
    pub fn descriptor(&self) -> &DeviceDescriptor {
        any_dispatch!(self, h => h.descriptor())
    }

    /// Whether the driver is connected.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        any_dispatch!(self, h => h.is_connected())
    }

    /// Whether the actor panicked.
    #[must_use]
    pub fn is_faulted(&self) -> bool {
        any_dispatch!(self, h => h.is_faulted())
    }

    /// Whether the actor still runs.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        any_dispatch!(self, h => h.is_alive())
    }

    /// Connect the driver.
    pub async fn connect(&self, ct: &CancellationToken) -> DeviceResult<()> {
        any_dispatch!(self, h => h.connect(ct).await)
    }

    /// Disconnect the driver.
    pub async fn disconnect(&self, reason: DisconnectReason) -> DeviceResult<()> {
        any_dispatch!(self, h => h.disconnect(reason).await)
    }

    /// Driver-specific properties.
    pub async fn properties(&self) -> DeviceResult<Vec<DeviceProperty>> {
        any_dispatch!(self, h => h.properties().await)
    }

    /// Write driver-specific properties.
    pub async fn set_properties(
        &self,
        values: serde_json::Map<String, serde_json::Value>,
    ) -> DeviceResult<()> {
        any_dispatch!(self, h => h.set_properties(values).await)
    }

    /// Summary of the slot for listings.
    #[must_use]
    pub fn summary(&self) -> DeviceSummary {
        let (connected, faulted) = (self.is_connected(), self.is_faulted());
        let d = self.descriptor();
        DeviceSummary {
            kind: self.kind(),
            connected,
            device_id: Some(d.id.clone()),
            name: Some(d.name.clone()),
            faulted,
        }
    }

    /// The camera handle, if this is one.
    #[must_use]
    pub fn as_camera(&self) -> Option<&CameraHandle> {
        match self {
            Self::Camera(h) => Some(h),
            _ => None,
        }
    }

    /// The mount handle, if this is one.
    #[must_use]
    pub fn as_mount(&self) -> Option<&MountHandle> {
        match self {
            Self::Mount(h) => Some(h),
            _ => None,
        }
    }

    /// The focuser handle, if this is one.
    #[must_use]
    pub fn as_focuser(&self) -> Option<&FocuserHandle> {
        match self {
            Self::Focuser(h) => Some(h),
            _ => None,
        }
    }

    /// The filter wheel handle, if this is one.
    #[must_use]
    pub fn as_filter_wheel(&self) -> Option<&FilterWheelHandle> {
        match self {
            Self::FilterWheel(h) => Some(h),
            _ => None,
        }
    }

    /// The rotator handle, if this is one.
    #[must_use]
    pub fn as_rotator(&self) -> Option<&RotatorHandle> {
        match self {
            Self::Rotator(h) => Some(h),
            _ => None,
        }
    }

    /// The dome handle, if this is one.
    #[must_use]
    pub fn as_dome(&self) -> Option<&DomeHandle> {
        match self {
            Self::Dome(h) => Some(h),
            _ => None,
        }
    }

    /// The flat device handle, if this is one.
    #[must_use]
    pub fn as_flat_device(&self) -> Option<&FlatDeviceHandle> {
        match self {
            Self::FlatDevice(h) => Some(h),
            _ => None,
        }
    }

    /// The switch handle, if this is one.
    #[must_use]
    pub fn as_switch(&self) -> Option<&SwitchHandle> {
        match self {
            Self::Switch(h) => Some(h),
            _ => None,
        }
    }

    /// The weather handle, if this is one.
    #[must_use]
    pub fn as_weather(&self) -> Option<&WeatherHandle> {
        match self {
            Self::Weather(h) => Some(h),
            _ => None,
        }
    }

    /// The safety monitor handle, if this is one.
    #[must_use]
    pub fn as_safety_monitor(&self) -> Option<&SafetyMonitorHandle> {
        match self {
            Self::SafetyMonitor(h) => Some(h),
            _ => None,
        }
    }
}

impl From<CameraHandle> for AnyHandle {
    fn from(h: CameraHandle) -> Self {
        Self::Camera(h)
    }
}
impl From<MountHandle> for AnyHandle {
    fn from(h: MountHandle) -> Self {
        Self::Mount(h)
    }
}
impl From<FocuserHandle> for AnyHandle {
    fn from(h: FocuserHandle) -> Self {
        Self::Focuser(h)
    }
}
impl From<FilterWheelHandle> for AnyHandle {
    fn from(h: FilterWheelHandle) -> Self {
        Self::FilterWheel(h)
    }
}

impl From<RotatorHandle> for AnyHandle {
    fn from(h: RotatorHandle) -> Self {
        Self::Rotator(h)
    }
}
impl From<DomeHandle> for AnyHandle {
    fn from(h: DomeHandle) -> Self {
        Self::Dome(h)
    }
}
impl From<FlatDeviceHandle> for AnyHandle {
    fn from(h: FlatDeviceHandle) -> Self {
        Self::FlatDevice(h)
    }
}
impl From<SwitchHandle> for AnyHandle {
    fn from(h: SwitchHandle) -> Self {
        Self::Switch(h)
    }
}
impl From<WeatherHandle> for AnyHandle {
    fn from(h: WeatherHandle) -> Self {
        Self::Weather(h)
    }
}
impl From<SafetyMonitorHandle> for AnyHandle {
    fn from(h: SafetyMonitorHandle) -> Self {
        Self::SafetyMonitor(h)
    }
}
