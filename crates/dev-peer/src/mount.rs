// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `peer:mount`: the leader's mount as a read-only device.

use crate::mirror::{PeerMirror, blank_caps, blank_status};
use ferrosky_core::coords::{Equatorial, Horizontal, PierSide};
use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_equipment::{
    DeviceProperty, GuideDirection, MountAxis, MountCaps, MountDriver, MountStatus, PropertyType,
    TrackingMode,
};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use std::time::Duration;

/// Driver of `peer:mount`. Status and capabilities come from the [`PeerMirror`]; every write is
/// refused with `409 peer-read-only`.
pub struct PeerMount {
    mirror: Arc<PeerMirror>,
}

impl PeerMount {
    /// A driver reading from `mirror`.
    #[must_use]
    pub fn new(mirror: Arc<PeerMirror>) -> Self {
        Self { mirror }
    }

    fn refused(&self) -> DeviceError {
        DeviceError::peer_read_only(Some(&self.mirror.leader()))
    }
}

impl MountDriver for PeerMount {
    async fn connect(&mut self) -> DeviceResult<()> {
        // The device stays connected while the link is down: the status is then stale.
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        Ok(())
    }

    async fn capabilities(&mut self) -> DeviceResult<MountCaps> {
        if self.mirror.mount_snapshot().caps.is_none() && self.mirror.link_is_up() {
            self.mirror.refresh().await;
        }
        Ok(self.mirror.mount_snapshot().caps.unwrap_or_else(blank_caps))
    }

    async fn status(&mut self) -> DeviceResult<MountStatus> {
        if !self.mirror.link_is_up() {
            return Ok(blank_status());
        }
        Ok(self
            .mirror
            .mount_snapshot()
            .status
            .unwrap_or_else(blank_status))
    }

    async fn slew_to(&mut self, _target: Equatorial) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn slew_to_alt_az(&mut self, _target: Horizontal) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn abort_slew(&mut self) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn sync(&mut self, _target: Equatorial) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn park(&mut self) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn unpark(&mut self) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn set_park_position(&mut self) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn find_home(&mut self) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn set_tracking(&mut self, _mode: TrackingMode) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn set_tracking_offset(&mut self, _ra: f64, _dec: f64) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn set_pier_side(&mut self, _side: PierSide) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn pulse_guide(
        &mut self,
        _direction: GuideDirection,
        _duration: Duration,
    ) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn move_axis(&mut self, _axis: MountAxis, _rate_deg_s: f64) -> DeviceResult<()> {
        Err(self.refused())
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        let property = |name: &str, label: &str, ty, value: Value| DeviceProperty {
            name: name.to_owned(),
            label: label.to_owned(),
            ty,
            value,
            writable: false,
            min: None,
            max: None,
            step: None,
            choices: None,
            unit: None,
        };
        Ok(vec![
            property(
                "peer.leader",
                "Leader",
                PropertyType::String,
                json!(self.mirror.leader()),
            ),
            property(
                "peer.stale",
                "Stale (leader link lost)",
                PropertyType::Boolean,
                json!(!self.mirror.link_is_up()),
            ),
        ])
    }

    async fn set_properties(&mut self, _values: Map<String, Value>) -> DeviceResult<()> {
        Err(self.refused())
    }
}
