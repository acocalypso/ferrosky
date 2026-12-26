// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device selection section.

use ferrosky_core::kind::DeviceKind;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Selected device for one equipment slot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct DeviceSelection {
    /// Device id such as `sim:camera`; `null` = none selected.
    pub device_id: Option<String>,
    /// Connect this device automatically when the profile is activated.
    pub auto_connect: bool,
    /// Open this slot's device read-only (`readOnly`, mounts only; honoured for `alpaca` and
    /// `indi` devices). Reads work, every write is refused with `409 peer-read-only`, and the
    /// hardware claim is not taken. Written only when `true`, so existing documents and the
    /// default settings stay unchanged.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub read_only: bool,
}

/// Selections for all 12 device kinds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
#[allow(missing_docs)]
pub struct DeviceSelections {
    pub camera: DeviceSelection,
    pub guide_camera: DeviceSelection,
    pub mount: DeviceSelection,
    pub focuser: DeviceSelection,
    pub filter_wheel: DeviceSelection,
    pub rotator: DeviceSelection,
    pub dome: DeviceSelection,
    pub flat_device: DeviceSelection,
    pub guider: DeviceSelection,
    pub safety_monitor: DeviceSelection,
    pub switch: DeviceSelection,
    pub weather: DeviceSelection,
}

impl Default for DeviceSelections {
    fn default() -> Self {
        let none = DeviceSelection::default();
        Self {
            camera: DeviceSelection {
                device_id: Some("sim:camera".into()),
                ..DeviceSelection::default()
            },
            guide_camera: none.clone(),
            mount: none.clone(),
            focuser: none.clone(),
            filter_wheel: none.clone(),
            rotator: none.clone(),
            dome: none.clone(),
            flat_device: none.clone(),
            guider: none.clone(),
            safety_monitor: none.clone(),
            switch: none.clone(),
            weather: none,
        }
    }
}

impl DeviceSelections {
    /// Selection for `kind`.
    #[must_use]
    pub fn get(&self, kind: DeviceKind) -> &DeviceSelection {
        match kind {
            DeviceKind::Camera => &self.camera,
            DeviceKind::GuideCamera => &self.guide_camera,
            DeviceKind::Mount => &self.mount,
            DeviceKind::Focuser => &self.focuser,
            DeviceKind::FilterWheel => &self.filter_wheel,
            DeviceKind::Rotator => &self.rotator,
            DeviceKind::Dome => &self.dome,
            DeviceKind::FlatDevice => &self.flat_device,
            DeviceKind::Guider => &self.guider,
            DeviceKind::SafetyMonitor => &self.safety_monitor,
            DeviceKind::Switch => &self.switch,
            DeviceKind::Weather => &self.weather,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_only_round_trips_and_old_documents_load() {
        let selection = DeviceSelection {
            device_id: Some("alpaca:mount".into()),
            auto_connect: true,
            read_only: true,
        };
        let json = serde_json::to_value(&selection).unwrap();
        assert_eq!(json["readOnly"], true);
        assert!(
            serde_json::to_value(DeviceSelection::default())
                .unwrap()
                .get("readOnly")
                .is_none()
        );
        let back: DeviceSelection = serde_json::from_value(json).unwrap();
        assert_eq!(back, selection);
        // A document written before M11 has no `readOnly` and loads as writable.
        let old: DeviceSelection =
            serde_json::from_str(r#"{"deviceId":"sim:mount","autoConnect":true}"#).unwrap();
        assert!(!old.read_only);
        assert!(!DeviceSelections::default().mount.read_only);
    }
}
