// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulated filter wheel.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_equipment::{FilterWheelCaps, FilterWheelDriver, FilterWheelStatus};

use crate::config::{FilterCfg, SimConfig};
use crate::world::SimWorld;

/// Physical state of the wheel.
pub struct FilterModel {
    filters: Vec<FilterCfg>,
    slot: u16,
    moving_until: Option<Instant>,
    change: Duration,
}

impl FilterModel {
    /// Model at slot 0.
    #[must_use]
    pub fn new(cfg: &SimConfig) -> Self {
        let mut filters = cfg.filters.clone();
        if filters.is_empty() {
            filters.push(FilterCfg::default());
        }
        Self {
            filters,
            slot: 0,
            moving_until: None,
            change: Duration::from_secs_f64(cfg.filter_change_seconds.max(0.0)),
        }
    }

    fn settle(&mut self) {
        if self.moving_until.is_some_and(|t| Instant::now() >= t) {
            self.moving_until = None;
        }
    }

    /// The filter in the beam (the target while the wheel is moving).
    #[must_use]
    pub fn current(&self) -> &FilterCfg {
        &self.filters[usize::from(self.slot).min(self.filters.len() - 1)]
    }

    /// Status snapshot.
    pub fn status(&mut self) -> FilterWheelStatus {
        self.settle();
        if self.moving_until.is_some() {
            FilterWheelStatus {
                slot: None,
                filter_name: None,
                moving: true,
            }
        } else {
            FilterWheelStatus {
                slot: Some(self.slot),
                filter_name: Some(self.current().name.clone()),
                moving: false,
            }
        }
    }

    /// Start moving to `slot`.
    ///
    /// # Errors
    /// Unknown slot.
    pub fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        if usize::from(slot) >= self.filters.len() {
            return Err(DeviceError::invalid(format!("slot {slot} does not exist")));
        }
        if slot != self.slot {
            self.slot = slot;
            self.moving_until = Some(Instant::now() + self.change);
        }
        Ok(())
    }
}

/// Filter wheel driver over the shared world.
pub struct SimFilterWheel {
    world: Arc<SimWorld>,
    connected: bool,
}

impl SimFilterWheel {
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

impl FilterWheelDriver for SimFilterWheel {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.connected = true;
        Ok(())
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.connected = false;
        Ok(())
    }
    async fn capabilities(&mut self) -> DeviceResult<FilterWheelCaps> {
        let f = &self.world.cfg.filters;
        Ok(FilterWheelCaps {
            names: f.iter().map(|x| x.name.clone()).collect(),
            focus_offsets: f.iter().map(|x| x.focus_offset).collect(),
        })
    }
    async fn status(&mut self) -> DeviceResult<FilterWheelStatus> {
        self.check()?;
        Ok(self.world.filter.lock().status())
    }
    async fn set_slot(&mut self, slot: u16) -> DeviceResult<()> {
        self.check()?;
        self.world.filter.lock().set_slot(slot)
    }
}
