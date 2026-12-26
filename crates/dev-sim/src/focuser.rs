// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulated focuser.

use std::sync::Arc;
use std::time::Instant;

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_equipment::{FocuserCaps, FocuserDriver, FocuserStatus};

use crate::config::SimConfig;
use crate::world::SimWorld;

/// Physical state of the focuser.
pub struct FocuserModel {
    pos: f64,
    target: f64,
    speed: f64,
    max_step: i32,
    best_focus: i32,
    last: Instant,
    started: Instant,
    /// Temperature compensation switch.
    pub temp_comp: bool,
}

impl FocuserModel {
    /// Model at the configured initial position.
    #[must_use]
    pub fn new(cfg: &SimConfig) -> Self {
        let f = &cfg.focuser;
        let p = f64::from(f.initial_position.clamp(0, f.max_step));
        Self {
            pos: p,
            target: p,
            speed: f.speed_steps_s.max(1.0),
            max_step: f.max_step,
            best_focus: f.best_focus,
            last: Instant::now(),
            started: Instant::now(),
            temp_comp: false,
        }
    }

    fn advance(&mut self, now: Instant) {
        let dt = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let d = self.target - self.pos;
        let step = self.speed * dt;
        self.pos = if d.abs() <= step {
            self.target
        } else {
            self.pos + step.copysign(d)
        };
    }

    /// Current position.
    pub fn position(&mut self) -> i32 {
        self.advance(Instant::now());
        self.pos.round() as i32
    }

    /// Position of best focus (before the filter offset).
    #[must_use]
    pub fn best_focus(&self) -> i32 {
        self.best_focus
    }

    /// Status snapshot.
    pub fn status(&mut self) -> FocuserStatus {
        let now = Instant::now();
        self.advance(now);
        let t = now.saturating_duration_since(self.started).as_secs_f64();
        FocuserStatus {
            position: self.pos.round() as i32,
            moving: (self.target - self.pos).abs() > 0.5,
            temperature_c: Some(12.0 + 0.5 * (t / 600.0).sin()),
            temperature_compensation: self.temp_comp,
        }
    }

    /// Begin moving.
    ///
    /// # Errors
    /// Position outside `0..=max_step`.
    pub fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        if !(0..=self.max_step).contains(&position) {
            return Err(DeviceError::invalid(format!(
                "position {position} outside 0..={}",
                self.max_step
            )));
        }
        self.advance(Instant::now());
        self.target = f64::from(position);
        Ok(())
    }

    /// Stop where it is.
    pub fn halt(&mut self) {
        self.advance(Instant::now());
        self.target = self.pos;
    }
}

/// Focuser driver over the shared world.
pub struct SimFocuser {
    world: Arc<SimWorld>,
    connected: bool,
}

impl SimFocuser {
    /// New driver.
    #[must_use]
    pub fn new(world: Arc<SimWorld>) -> Self {
        Self {
            world,
            connected: false,
        }
    }

    fn check(&self) -> DeviceResult<()> {
        if self.connected {
            Ok(())
        } else {
            Err(DeviceError::not_connected())
        }
    }
}

impl FocuserDriver for SimFocuser {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.connected = false;
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<FocuserCaps> {
        let max = self.world.cfg.focuser.max_step;
        Ok(FocuserCaps {
            absolute: true,
            max_step: max,
            max_increment: max,
            step_size_um: Some(5.0),
            has_temperature: true,
            can_temperature_compensate: true,
        })
    }
    async fn status(&mut self) -> DeviceResult<FocuserStatus> {
        self.check()?;
        Ok(self.world.focuser.lock().status())
    }
    async fn move_to(&mut self, position: i32) -> DeviceResult<()> {
        self.check()?;
        self.world.focuser.lock().move_to(position)
    }
    async fn halt(&mut self) -> DeviceResult<()> {
        self.check()?;
        self.world.focuser.lock().halt();
        Ok(())
    }
    async fn set_temperature_compensation(&mut self, enabled: bool) -> DeviceResult<()> {
        self.check()?;
        self.world.focuser.lock().temp_comp = enabled;
        Ok(())
    }
}
