// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The camera sections of the profile: applied when a camera connects, and again when the user
//! changes them while it is connected.

use crate::CoreHandle;
use crate::core::{Preemption, dev, slot_name};
use crate::jobs::ResourceId;
use ferrosky_core::error::DeviceResult;
use ferrosky_core::frame::SensorType;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{CameraCaps, CameraConfig, CameraHandle, ImageRules, RangeCaps};
use ferrosky_profile::settings::{CameraDefaults, Settings};
use serde_json::Value;
use std::time::Duration;

const SLOTS: [DeviceKind; 2] = [DeviceKind::Camera, DeviceKind::GuideCamera];

/// How often a change is tried again while the camera is in use.
const RETRY: Duration = Duration::from_secs(2);

fn section(settings: &Settings, kind: DeviceKind) -> &CameraDefaults {
    if kind == DeviceKind::GuideCamera {
        &settings.guide_camera
    } else {
        &settings.camera
    }
}

/// What to send to a camera with `caps`. `before` is what the camera has already; without it the
/// camera was just connected and keeps its own value where the profile has none. A value the
/// camera cannot take is left out: a profile may be used with another camera.
fn config(
    new: &CameraDefaults,
    before: Option<&CameraDefaults>,
    caps: &CameraCaps,
) -> CameraConfig {
    let number = |value: Option<i32>, old: Option<Option<i32>>, range: &RangeCaps| {
        if !range.can_set || old == Some(value) {
            return None;
        }
        value
            .or_else(|| old.is_some().then_some(range.default))
            .filter(|value| (range.min..=range.max).contains(value))
    };
    let mode = new
        .readout_mode
        .or_else(|| before.is_some().then_some(0))
        .filter(|_| before.is_none_or(|old| old.readout_mode != new.readout_mode))
        .filter(|mode| usize::try_from(*mode).is_ok_and(|mode| mode < caps.readout_modes.len()));
    CameraConfig {
        gain: number(new.gain, before.map(|old| old.gain), &caps.gain),
        offset: number(new.offset, before.map(|old| old.offset), &caps.offset),
        binning: Some(new.binning)
            .filter(|binning| before.is_none_or(|old| old.binning != *binning))
            .filter(|binning| caps.binning_modes.contains(binning)),
        readout_mode: mode,
        image_rules: Some(ImageRules {
            patience: Duration::try_from_secs_f64(new.download_timeout_s).ok(),
            sensor_type: new.bayer_override.as_deref().and_then(pattern),
        }),
        ..CameraConfig::default()
    }
}

fn pattern(name: &str) -> Option<SensorType> {
    match name {
        "rggb" => Some(SensorType::Rggb),
        "bggr" => Some(SensorType::Bggr),
        "grbg" => Some(SensorType::Grbg),
        "gbrg" => Some(SensorType::Gbrg),
        _ => None,
    }
}

impl CoreHandle {
    fn connected_camera(&self, kind: DeviceKind) -> Option<CameraHandle> {
        match kind {
            DeviceKind::Camera => self.equipment().camera(),
            DeviceKind::GuideCamera => self.equipment().guide_camera(),
            _ => None,
        }
        .filter(|camera| camera.state().connected)
    }

    /// Give a freshly connected camera the defaults of the profile. A failure is logged and does
    /// not undo the connection.
    pub(crate) async fn prepare_camera(&self, kind: DeviceKind) {
        if !SLOTS.contains(&kind) {
            return;
        }
        let profile = self.profiles().active();
        if let Err(error) = self
            .apply_camera_defaults(kind, section(&profile.settings, kind), None)
            .await
        {
            tracing::warn!(slot = kind.api_path(), %error, "the camera did not take the defaults of the profile");
        }
    }

    async fn apply_camera_defaults(
        &self,
        kind: DeviceKind,
        new: &CameraDefaults,
        before: Option<&CameraDefaults>,
    ) -> DeviceResult<()> {
        let Some(camera) = self.connected_camera(kind) else {
            return Ok(());
        };
        let Some(caps) = camera.state().capabilities else {
            return Ok(());
        };
        camera.configure(config(new, before, &caps)).await
    }

    /// Pass changes of the camera sections on to the connected cameras. A camera in use gets them
    /// when it is free.
    pub(crate) fn watch_camera_defaults(&self) {
        let core = self.clone();
        let mut profile = self.profiles().subscribe();
        let shutdown = self.shutdown_token();
        tokio::spawn(async move {
            let mut sent = profile.borrow_and_update().clone();
            loop {
                let open = SLOTS.into_iter().any(|kind| {
                    section(&sent.settings, kind) != section(&profile.borrow().settings, kind)
                });
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    changed = profile.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(RETRY), if open => {}
                }
                let now = profile.borrow_and_update().clone();
                if now.id != sent.id {
                    // Another profile connects its cameras itself.
                    sent = now;
                    continue;
                }
                let mut next = (*sent).clone();
                for kind in SLOTS {
                    let new = section(&now.settings, kind).clone();
                    let old = section(&sent.settings, kind).clone();
                    if new == old || core.pass_on_camera_defaults(kind, new.clone(), old) {
                        match kind {
                            DeviceKind::GuideCamera => next.settings.guide_camera = new,
                            _ => next.settings.camera = new,
                        }
                    }
                }
                sent = std::sync::Arc::new(next);
            }
        });
    }

    /// Whether the change needs no other attempt.
    fn pass_on_camera_defaults(
        &self,
        kind: DeviceKind,
        new: CameraDefaults,
        old: CameraDefaults,
    ) -> bool {
        if self.connected_camera(kind).is_none() {
            // The next connection applies all of them.
            return true;
        }
        self.run_job(
            "camera.configure",
            vec![ResourceId(slot_name(kind))],
            Preemption::Never,
            move |core, _| async move {
                dev(core.apply_camera_defaults(kind, &new, Some(&old)).await)?;
                Ok(Value::Null)
            },
        )
        .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps() -> CameraCaps {
        let range = |max, default| RangeCaps {
            can_set: true,
            min: 0,
            max,
            default,
            ..RangeCaps::default()
        };
        CameraCaps {
            gain: range(500, 100),
            offset: RangeCaps::default(),
            binning_modes: vec![1, 2],
            readout_modes: vec!["Normal".into(), "Low noise".into()],
            ..CameraCaps::default()
        }
    }

    #[test]
    fn a_new_connection_keeps_what_the_profile_leaves_open() {
        let sent = config(&CameraDefaults::default(), None, &caps());
        assert_eq!((sent.gain, sent.readout_mode), (None, None));
        assert_eq!(sent.binning, Some(1));
        assert_eq!(
            sent.image_rules.unwrap().patience,
            Some(Duration::from_mins(1))
        );
    }

    #[test]
    fn values_of_another_camera_are_left_out() {
        let defaults = CameraDefaults {
            gain: Some(600),
            offset: Some(10),
            binning: 4,
            readout_mode: Some(7),
            bayer_override: Some("gbrg".into()),
            ..CameraDefaults::default()
        };
        let sent = config(&defaults, None, &caps());
        assert_eq!((sent.gain, sent.offset), (None, None));
        assert_eq!((sent.binning, sent.readout_mode), (None, None));
        assert_eq!(
            sent.image_rules.unwrap().sensor_type,
            Some(SensorType::Gbrg)
        );
    }

    #[test]
    fn only_a_change_is_sent_and_an_emptied_value_becomes_the_camera_default() {
        let old = CameraDefaults {
            gain: Some(300),
            binning: 2,
            readout_mode: Some(1),
            ..CameraDefaults::default()
        };
        let new = CameraDefaults {
            gain: None,
            readout_mode: None,
            ..old.clone()
        };
        let sent = config(&new, Some(&old), &caps());
        assert_eq!((sent.gain, sent.readout_mode), (Some(100), Some(0)));
        assert_eq!(sent.binning, None);
        let same = config(&old, Some(&old), &caps());
        assert_eq!((same.gain, same.readout_mode), (None, None));
    }
}
