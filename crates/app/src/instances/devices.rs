// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Which device belongs to which instance of the computer, and the choice of a device for
//! another instance. The main instance asks the others over their line, so no credential of
//! another instance is needed; it reads the files of the ones that do not run.

use std::collections::BTreeMap;
use std::sync::Arc;

use ferrosky_core::kind::DeviceKind;
use ferrosky_profile::{Profile, ProfileError, ProfileStore};
use ferrosky_proto::instances::{AssignedDeviceDto, DevicesOfInstanceDto};
use ferrosky_proto::{DeviceKindDto, ProblemCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Refusal;
use crate::core::CoreHandle;
use crate::events::ProfileEvent;

/// What an instance is set up for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Rig {
    profile: String,
    devices: Vec<RigDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RigDevice {
    kind: DeviceKind,
    id: String,
    name: Option<String>,
    connected: bool,
    /// Physical identity, when only one instance can use the device.
    claim: Option<String>,
}

fn connected(core: &CoreHandle, kind: DeviceKind) -> bool {
    if kind == DeviceKind::Guider {
        core.guider().status().connected
    } else {
        core.equipment()
            .handle(kind)
            .is_some_and(|handle| handle.is_connected())
    }
}

impl Rig {
    /// The devices of the instance `core` belongs to.
    pub(super) fn of(core: &CoreHandle) -> Self {
        let mut rig = Self::saved(core, &core.profiles().active());
        for device in &mut rig.devices {
            device.connected = connected(core, device.kind);
        }
        rig
    }

    /// The devices in a profile. `core` helps to name and identify them.
    pub(super) fn saved(core: &CoreHandle, profile: &Profile) -> Self {
        let equipment = core.equipment();
        let devices = DeviceKind::ALL
            .into_iter()
            .filter_map(|kind| {
                let selection = profile.settings.devices.get(kind);
                let id = selection.device_id.clone()?;
                let known = equipment.available(kind).into_iter().find(|d| d.id == id);
                Some(RigDevice {
                    kind,
                    name: known.map(|device| device.display_name),
                    connected: false,
                    claim: if selection.read_only {
                        None
                    } else {
                        equipment.claim_key(kind, &id)
                    },
                    id,
                })
            })
            .collect();
        Self {
            profile: profile.name.clone(),
            devices,
        }
    }
}

/// The answer for clients: `rigs` holds name, whether its devices can be chosen, and the devices.
pub(super) fn overview(
    core: &CoreHandle,
    rigs: Vec<(String, bool, Option<Rig>)>,
) -> Vec<DevicesOfInstanceDto> {
    let mut users: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (instance, _, rig) in &rigs {
        for claim in rig
            .iter()
            .flat_map(|rig| &rig.devices)
            .filter_map(|d| d.claim.as_ref())
        {
            let names = users.entry(claim.clone()).or_default();
            if !names.contains(instance) {
                names.push(instance.clone());
            }
        }
    }
    // One instance may have found a device that another one only knows by its id.
    let found: BTreeMap<String, String> = rigs
        .iter()
        .filter_map(|(_, _, rig)| rig.as_ref())
        .flat_map(|rig| &rig.devices)
        .filter_map(|device| Some((device.id.clone(), device.name.clone()?)))
        .collect();
    rigs.into_iter()
        .map(|(instance, assignable, rig)| {
            let known = rig.is_some();
            let rig = rig.unwrap_or_default();
            let devices = rig
                .devices
                .into_iter()
                .filter_map(|device| {
                    let shared_with = device
                        .claim
                        .as_ref()
                        .and_then(|claim| users.get(claim))
                        .into_iter()
                        .flatten()
                        .filter(|name| **name != instance)
                        .cloned()
                        .collect();
                    Some(AssignedDeviceDto {
                        kind: DeviceKindDto::from_path(device.kind.api_path())?,
                        name: core
                            .device_names()
                            .get(&device.id)
                            .or(device.name)
                            .or_else(|| found.get(&device.id).cloned()),
                        connected: device.connected,
                        device_id: device.id,
                        shared_with,
                    })
                })
                .collect();
            DevicesOfInstanceDto {
                instance,
                known,
                assignable,
                profile: known.then_some(rig.profile),
                devices,
            }
        })
        .collect()
}

/// The change of the settings that chooses `device` for a slot.
fn patch(kind: DeviceKind, device: Option<&str>) -> Result<Value, Refusal> {
    let invalid = |message: &str| {
        Refusal::new(ProblemCode::ValidationFailed, "value-invalid", message)
            .with("detail", message)
    };
    if device.is_some_and(|id| id.trim().is_empty()) {
        return Err(invalid("the device id is empty"));
    }
    let slot = DeviceKindDto::from_path(kind.api_path()).map(DeviceKindDto::json_name);
    let slot = slot.ok_or_else(|| invalid("unknown device kind"))?;
    let mut patch = json!({ "devices": { slot: { "deviceId": device } } });
    if kind == DeviceKind::Guider
        && let Some(device) = device
    {
        let source = device
            .strip_prefix("guider:")
            .ok_or_else(|| invalid("not a guider"))?;
        patch["guiding"] = json!({ "source": source });
    }
    Ok(patch)
}

fn change(store: &ProfileStore, patch: &Value) -> Result<(Arc<Profile>, Vec<String>), Refusal> {
    store
        .patch_settings(store.active().id, patch, None)
        .map_err(|error| match error {
            ProfileError::Validation(items) => {
                let text: Vec<_> = items.into_iter().map(|item| item.message).collect();
                let text = text.join(", ");
                Refusal::new(ProblemCode::ValidationFailed, "value-invalid", &text)
                    .with("detail", text)
            }
            error => Refusal::internal(error),
        })
}

/// Choose the device of a slot in the active profile of a running instance.
pub(super) fn assign(
    core: &CoreHandle,
    kind: DeviceKind,
    device: Option<&str>,
) -> Result<(), Refusal> {
    let patch = patch(kind, device)?;
    let current = core.profiles().active();
    let current = current.settings.devices.get(kind).device_id.as_deref();
    if connected(core, kind) && current != device {
        let name = &core.instance().name;
        return Err(Refusal::new(
            ProblemCode::InvalidState,
            "instance-device-connected",
            format!("the instance {name} has a device connected in this slot"),
        )
        .with("instance", name));
    }
    let (profile, pointers) = change(core.profiles(), &patch)?;
    if !pointers.is_empty() {
        core.emit_profile(ProfileEvent::SettingsChanged {
            id: profile.id,
            pointers,
        });
    }
    Ok(())
}

/// The same for an instance that does not run, in its files.
pub(super) async fn assign_saved(
    core: &CoreHandle,
    profiles: std::path::PathBuf,
    kind: DeviceKind,
    device: Option<&str>,
) -> Result<(), Refusal> {
    let patch = patch(kind, device)?;
    let clock = core.clock().clone();
    let store = tokio::task::spawn_blocking(move || ProfileStore::open(&profiles, clock))
        .await
        .map_err(Refusal::internal)?
        .map_err(Refusal::internal)?;
    change(&store, &patch)?;
    store.flush().await.map_err(Refusal::internal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_changes_only_its_slot() {
        let camera = patch(DeviceKind::GuideCamera, Some("zwo:sn:1")).unwrap();
        assert_eq!(
            camera,
            json!({"devices": {"guideCamera": {"deviceId": "zwo:sn:1"}}})
        );
        let none = patch(DeviceKind::Mount, None).unwrap();
        assert_eq!(none, json!({"devices": {"mount": {"deviceId": null}}}));
        let guider = patch(DeviceKind::Guider, Some("guider:phd2")).unwrap();
        assert_eq!(guider["guiding"]["source"], "phd2");
        for (kind, wrong) in [(DeviceKind::Guider, "phd2"), (DeviceKind::Camera, " ")] {
            assert_eq!(
                patch(kind, Some(wrong)).unwrap_err().reason,
                "value-invalid"
            );
        }
    }
}
