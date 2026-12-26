// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A motorized adjuster under the simulated mount: its moves change the polar error that the
//! simulated camera sees.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_dev_sim::SimWorld;
use ferrosky_polar_adjust::oapa::SelfAligning;
use ferrosky_polar_adjust::{
    Address, AdjusterIdentity, AdjusterKind, AdjusterSettings, AdjusterStatus, Axis, Capabilities,
    Direction, EngagementState, MotionPermit, MotorAdjuster, MoveOutcome, PolarAdjuster,
};
use futures::future::BoxFuture;
use parking_lot::Mutex;

/// Between two steps of a moving axis.
const STEP: Duration = Duration::from_millis(100);
/// Arcminutes per second at the default speed of 700.
const RATE: f64 = 5.0;
const DEFAULT_SPEED: f64 = 700.0;

pub(super) struct SimAdjuster {
    /// Keeps the settings and the motion permits. It is never connected, so its port is never
    /// opened.
    rules: MotorAdjuster,
    world: Arc<SimWorld>,
    connected: AtomicBool,
    /// Held while an axis moves.
    motion: tokio::sync::Mutex<()>,
    axes: Mutex<Axes>,
}

#[derive(Default)]
struct Axes {
    position: [f64; 2],
    engaged: [Direction; 2],
    home: Option<[f64; 2]>,
}

fn index(axis: Axis) -> usize {
    match axis {
        Axis::Azimuth => 0,
        Axis::Altitude => 1,
    }
}

impl SimAdjuster {
    pub(super) fn new(world: Arc<SimWorld>, settings: &AdjusterSettings) -> DeviceResult<Self> {
        Ok(Self {
            rules: MotorAdjuster::new(
                AdjusterKind::AvalonUpa,
                &Address::Serial("simulator".into()),
                *settings,
                EngagementState::default(),
            )?,
            world,
            connected: AtomicBool::new(false),
            motion: tokio::sync::Mutex::new(()),
            axes: Mutex::default(),
        })
    }

    fn check(&self, permit: MotionPermit) -> DeviceResult<()> {
        if !self.is_connected() {
            Err(DeviceError::not_connected())
        } else if permit != self.permit() {
            Err(DeviceError::cancelled())
        } else {
            Ok(())
        }
    }

    async fn travel(&self, permit: MotionPermit, axis: Axis, amount: f64) -> DeviceResult<()> {
        let _motion = self.motion.lock().await;
        self.check(permit)?;
        let settings = self.settings();
        let settings = settings.axis(axis);
        let axis = index(axis);
        let step = RATE * STEP.as_secs_f64() * f64::from(settings.speed) / DEFAULT_SPEED;
        self.axes.lock().engaged[axis] = if amount < 0.0 {
            Direction::Negative
        } else {
            Direction::Positive
        };
        let mut left = amount;
        while left.abs() > 0.0 {
            tokio::time::sleep(STEP).await;
            self.check(permit)?;
            let now = left.clamp(-step, step);
            left -= now;
            self.axes.lock().position[axis] += now;
            let mut turn = [0.0; 2];
            turn[axis] = if settings.reversed { -now } else { now };
            self.world.mount.lock().turn_base(turn[0], turn[1]);
        }
        Ok(())
    }
}

impl PolarAdjuster for SimAdjuster {
    fn kind(&self) -> AdjusterKind {
        self.rules.kind()
    }

    fn capabilities(&self) -> Capabilities {
        self.rules.capabilities()
    }

    fn settings(&self) -> AdjusterSettings {
        self.rules.settings()
    }

    fn apply_settings(
        &self,
        settings: AdjusterSettings,
    ) -> BoxFuture<'_, DeviceResult<AdjusterSettings>> {
        self.rules.apply_settings(settings)
    }

    fn connect(&self) -> BoxFuture<'_, DeviceResult<AdjusterIdentity>> {
        Box::pin(async move {
            // Requests from before this connection may not move it.
            self.rules.request_stop();
            self.connected.store(true, Ordering::Release);
            self.identity().ok_or_else(DeviceError::not_connected)
        })
    }

    fn disconnect(&self) -> BoxFuture<'_, DeviceResult<()>> {
        Box::pin(async move {
            self.rules.request_stop();
            self.connected.store(false, Ordering::Release);
            self.axes.lock().home = None;
            Ok(())
        })
    }

    fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn identity(&self) -> Option<AdjusterIdentity> {
        self.is_connected().then(|| AdjusterIdentity {
            kind: self.kind(),
            name: "Simulator",
            address: String::new(),
            firmware: None,
            protocol: 0,
            move_cap_limit: self.capabilities().max_relative_move,
            warning: None,
        })
    }

    fn status(&self) -> BoxFuture<'_, DeviceResult<AdjusterStatus>> {
        Box::pin(async move {
            if !self.is_connected() {
                return Err(DeviceError::not_connected());
            }
            let moving = self.motion.try_lock().is_err();
            let axes = self.axes.lock();
            Ok(AdjusterStatus {
                state: if moving { "Run" } else { "Idle" }.into(),
                moving,
                controller_run: false,
                azimuth: axes.position[0],
                altitude: axes.position[1],
                engaged: axes.engaged,
                home: axes.home,
            })
        })
    }

    fn permit(&self) -> MotionPermit {
        self.rules.permit()
    }

    fn move_relative(
        &self,
        permit: MotionPermit,
        axis: Axis,
        amount: f64,
    ) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            self.travel(permit, axis, amount).await?;
            Ok(MoveOutcome::Reached)
        })
    }

    fn stop(&self) -> BoxFuture<'_, DeviceResult<()>> {
        self.rules.request_stop();
        Box::pin(async move {
            if !self.is_connected() {
                return Err(DeviceError::not_connected());
            }
            // A moving axis notices the stop at its next step.
            drop(self.motion.lock().await);
            Ok(())
        })
    }

    fn request_stop(&self) {
        self.rules.request_stop();
    }

    fn set_home(&self) -> BoxFuture<'_, DeviceResult<[f64; 2]>> {
        Box::pin(async move {
            if !self.is_connected() {
                return Err(DeviceError::not_connected());
            }
            let mut axes = self.axes.lock();
            axes.home = Some(axes.position);
            Ok(axes.position)
        })
    }

    fn go_home(&self, permit: MotionPermit) -> BoxFuture<'_, DeviceResult<MoveOutcome>> {
        Box::pin(async move {
            let home = self.axes.lock().home.ok_or_else(|| {
                DeviceError::new(ErrorKind::Conflict, "no home position is stored")
                    .with_reason("polar-adjuster-no-home")
            })?;
            for axis in [Axis::Azimuth, Axis::Altitude] {
                let left = home[index(axis)] - self.axes.lock().position[index(axis)];
                self.travel(permit, axis, left).await?;
            }
            Ok(MoveOutcome::Reached)
        })
    }

    fn self_aligning(&self) -> Option<&dyn SelfAligning> {
        None
    }
}
