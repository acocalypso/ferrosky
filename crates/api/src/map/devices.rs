// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Device snapshots, capabilities and status on the wire.

use super::aux_devices;
use crate::routes::camera::{capabilities_dto, status_dto};
use ferrosky_app::CoreHandle;
use ferrosky_app::core::slot_name;
use ferrosky_app::jobs::ResourceId;
use ferrosky_core::coords::{Epoch, Equatorial, Horizontal, PierSide};
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{
    AlignmentMode, CameraActivity, DeviceDescriptor, DeviceProperty, DeviceState, EquatorialSystem,
    FilterWheelCaps, FocuserCaps, FocuserStatus, GuideDirection, MountCaps, MountStatus,
    PropertyType, TrackingMode, default_to_j2000,
};
use ferrosky_proto::{
    AlignmentModeDto, AltAzDto, AnyJson, AxisRateDto, CameraStateDto, Coordinates,
    DeviceDescriptorDto, DeviceKindDto, DevicePropertyDto, DeviceStateDto, DeviceStateEvent,
    DeviceSummaryDto, DevicesSummaryDto, EpochDto, FilterDto, FilterWheelCapabilitiesDto,
    FilterWheelStateDto, FilterWheelStatusDto, FocuserCapabilitiesDto, FocuserStateDto,
    FocuserStatusDto, GenericDeviceStateDto, MountCapabilitiesDto, MountStateDto, MountStatusDto,
    PierSideDto, PropertyTypeDto, PulseDirectionDto, SiteDto, TrackingModeDto, TrackingOffsetDto,
};
use serde::Serialize;
use std::collections::BTreeMap;

/// Wire kind of an equipment slot.
#[must_use]
pub fn kind(kind: DeviceKind) -> DeviceKindDto {
    match kind {
        DeviceKind::Camera => DeviceKindDto::Camera,
        DeviceKind::GuideCamera => DeviceKindDto::GuideCamera,
        DeviceKind::Mount => DeviceKindDto::Mount,
        DeviceKind::Focuser => DeviceKindDto::Focuser,
        DeviceKind::FilterWheel => DeviceKindDto::FilterWheel,
        DeviceKind::Rotator => DeviceKindDto::Rotator,
        DeviceKind::Dome => DeviceKindDto::Dome,
        DeviceKind::FlatDevice => DeviceKindDto::FlatDevice,
        DeviceKind::Guider => DeviceKindDto::Guider,
        DeviceKind::SafetyMonitor => DeviceKindDto::SafetyMonitor,
        DeviceKind::Switch => DeviceKindDto::Switch,
        DeviceKind::Weather => DeviceKindDto::Weather,
    }
}

fn optional(text: &str) -> Option<String> {
    (!text.is_empty()).then(|| text.to_owned())
}

/// Wire device descriptor with the user's own name, and empty optional strings omitted as null.
#[must_use]
pub fn descriptor(core: &CoreHandle, value: &DeviceDescriptor) -> DeviceDescriptorDto {
    let own = core.device_names().get(&value.id);
    DeviceDescriptorDto {
        renamed: own.is_some(),
        unverified: value.unverified,
        id: value.id.clone(),
        kind: kind(value.kind),
        backend: value.backend.clone(),
        name: value.name.clone(),
        display_name: own.unwrap_or_else(|| value.display_name.clone()),
        description: optional(&value.description),
        driver_info: optional(&value.driver_info),
        driver_version: optional(&value.driver_version),
        has_setup_dialog: value.has_setup_dialog,
        supported_actions: value.supported_actions.clone(),
        claimed_by: value
            .claimed_by
            .as_ref()
            .map(|owner| ferrosky_proto::DeviceClaimOwnerDto {
                instance: owner.instance.clone(),
                pid: owner.pid,
            }),
    }
}

/// Wire driver property.
#[must_use]
pub fn property(value: DeviceProperty) -> DevicePropertyDto {
    DevicePropertyDto {
        name: value.name,
        label: value.label,
        type_: match value.ty {
            PropertyType::Boolean => PropertyTypeDto::Boolean,
            PropertyType::Integer => PropertyTypeDto::Integer,
            PropertyType::Number => PropertyTypeDto::Number,
            PropertyType::String => PropertyTypeDto::String,
            PropertyType::Choice => PropertyTypeDto::Choice,
        },
        value: value.value,
        writable: value.writable,
        min: value.min,
        max: value.max,
        step: value.step,
        choices: value
            .choices
            .map(|choices| choices.into_iter().map(serde_json::Value::String).collect()),
        unit: value.unit,
    }
}

pub(super) fn disconnected<C, S>(slot: DeviceKind) -> DeviceStateDto<C, S> {
    DeviceStateDto {
        kind: kind(slot),
        connected: false,
        faulted: false,
        last_error: None,
        last_error_reason: None,
        last_error_reason_args: BTreeMap::new(),
        device: None,
        capabilities: None,
        status: None,
    }
}

pub(super) fn from_state<C, S, WireCaps, WireStatus>(
    core: &CoreHandle,
    value: DeviceState<C, S>,
    map_caps: impl FnOnce(&C) -> WireCaps,
    map_status: impl FnOnce(&S, Option<&C>) -> WireStatus,
) -> DeviceStateDto<WireCaps, WireStatus> {
    let caps = value.capabilities.as_ref().filter(|_| value.connected);
    let (last_error_reason, last_error_reason_args) = value
        .last_error_reason
        .map_or_else(Default::default, |reason| {
            (Some(reason.id.into_owned()), reason.args)
        });
    DeviceStateDto {
        kind: kind(value.device.kind),
        connected: value.connected,
        faulted: value.faulted,
        last_error: value.last_error,
        last_error_reason,
        last_error_reason_args,
        device: value.connected.then(|| descriptor(core, &value.device)),
        capabilities: caps.map(map_caps),
        status: value
            .status
            .as_ref()
            .filter(|_| value.connected)
            .map(|status| map_status(status, caps)),
    }
}

/// Latest camera or guide-camera snapshot, enriched with the current exposure job ID.
#[must_use]
pub fn camera_state(core: &CoreHandle, slot: DeviceKind) -> CameraStateDto {
    let Some(camera) = core.equipment().handle(slot) else {
        return disconnected(slot);
    };
    let Some(camera) = camera.as_camera() else {
        return disconnected(slot);
    };
    from_state(core, camera.state(), capabilities_dto, |status, _| {
        let job = status.exposure.as_ref().and_then(|_| {
            let id = core.jobs().holder(&ResourceId(slot_name(slot)))?;
            core.jobs()
                .get(id)
                .filter(|job| job.kind == "camera.capture")
                .map(|job| job.id)
        });
        status_dto(status, job)
    })
}

/// Wire coordinates. Fixed epochs outside the API's two supported epochs are converted to J2000.
#[must_use]
pub fn coordinates(value: &Equatorial) -> Coordinates {
    let (position, epoch) = match value.epoch {
        Epoch::JNow => (*value, EpochDto::Jnow),
        Epoch::J2000 => (*value, EpochDto::J2000),
        Epoch::B1950 | Epoch::J2050 => (
            default_to_j2000(*value, jiff::Timestamp::UNIX_EPOCH),
            EpochDto::J2000,
        ),
    };
    Coordinates {
        ra_deg: position.ra.wrap_0_360().deg(),
        dec_deg: position.dec.deg(),
        epoch,
    }
}

/// Wire horizontal coordinates.
#[must_use]
pub fn alt_az(value: &Horizontal) -> AltAzDto {
    AltAzDto {
        alt_deg: value.alt.deg(),
        az_deg: value.az.wrap_0_360().deg(),
    }
}

/// Wire tracking rate.
#[must_use]
pub fn tracking_mode(value: TrackingMode) -> TrackingModeDto {
    match value {
        TrackingMode::Sidereal => TrackingModeDto::Sidereal,
        TrackingMode::Lunar => TrackingModeDto::Lunar,
        TrackingMode::Solar => TrackingModeDto::Solar,
        TrackingMode::King => TrackingModeDto::King,
        TrackingMode::Stopped => TrackingModeDto::Stopped,
    }
}

/// Driver guide direction from a wire direction.
#[must_use]
pub fn pulse_direction(value: PulseDirectionDto) -> GuideDirection {
    match value {
        PulseDirectionDto::North => GuideDirection::North,
        PulseDirectionDto::South => GuideDirection::South,
        PulseDirectionDto::East => GuideDirection::East,
        PulseDirectionDto::West => GuideDirection::West,
    }
}

fn mount_caps(value: &MountCaps) -> MountCapabilitiesDto {
    MountCapabilitiesDto {
        can_slew: value.can_slew,
        can_slew_alt_az: value.can_slew_alt_az,
        can_sync: value.can_sync,
        can_park: value.can_park,
        can_unpark: value.can_unpark,
        can_set_park: value.can_set_park,
        can_find_home: value.can_find_home,
        can_pulse_guide: value.can_pulse_guide,
        can_set_pier_side: value.can_set_pier_side,
        can_set_tracking: value.can_set_tracking,
        can_set_tracking_offset: value.can_set_tracking_offset,
        can_move_primary_axis: value.can_move_primary_axis,
        can_move_secondary_axis: value.can_move_secondary_axis,
        axis_rates_deg_s: value
            .axis_rates
            .iter()
            .map(|rate| AxisRateDto {
                min_deg_s: rate.min_deg_s,
                max_deg_s: rate.max_deg_s,
            })
            .collect(),
        tracking_modes: value
            .tracking_modes
            .iter()
            .copied()
            .map(tracking_mode)
            .collect(),
        alignment_mode: match value.alignment_mode {
            AlignmentMode::AltAz => AlignmentModeDto::AltAz,
            AlignmentMode::Polar => AlignmentModeDto::Polar,
            AlignmentMode::GermanPolar => AlignmentModeDto::GermanPolar,
        },
        equatorial_system: match value.equatorial_system {
            EquatorialSystem::Other | EquatorialSystem::JNow => EpochDto::Jnow,
            EquatorialSystem::J2000 | EquatorialSystem::J2050 | EquatorialSystem::B1950 => {
                EpochDto::J2000
            }
        },
    }
}

fn mount_status(value: &MountStatus) -> MountStatusDto {
    let finite = |angle: ferrosky_core::units::Angle| Some(angle.deg()).filter(|a| a.is_finite());
    let pointing = value.pointing();
    MountStatusDto {
        pointing_known: pointing.is_some(),
        coordinates: if pointing.is_some() {
            coordinates(&value.coordinates)
        } else {
            Coordinates {
                ra_deg: 0.0,
                dec_deg: 0.0,
                epoch: EpochDto::J2000,
            }
        },
        coordinates_j2000: pointing.as_ref().map(coordinates),
        alt_deg: finite(value.alt),
        az_deg: finite(value.az.wrap_0_360()),
        sidereal_time_deg: finite(value.sidereal_time.wrap_0_360()),
        hour_angle_deg: finite(value.hour_angle),
        pier_side: match value.pier_side {
            PierSide::East => PierSideDto::East,
            PierSide::West => PierSideDto::West,
            PierSide::Unknown => PierSideDto::Unknown,
        },
        slewing: value.slewing,
        tracking: value.tracking,
        tracking_mode: tracking_mode(value.tracking_mode),
        tracking_offset: value.tracking_offset.map(|offset| TrackingOffsetDto {
            ra_arcsec_per_s: offset.ra_arcsec_per_s,
            dec_arcsec_per_s: offset.dec_arcsec_per_s,
        }),
        at_park: value.at_park,
        at_home: value.at_home,
        pulse_guiding: value.pulse_guiding,
        time_to_meridian_s: value.time_to_meridian_s,
        time_to_flip_s: value.time_to_flip_s,
        site: value.site.as_ref().map(|site| SiteDto {
            latitude_deg: site.latitude.deg(),
            longitude_deg: site.longitude.deg(),
            elevation_m: site.elevation_m,
        }),
        utc: value.utc.map(Into::into),
        clock_offset_s: value.clock_offset_s,
        site_offset_km: None,
        guide_rate_ra_x_sidereal: value.guide_rate_ra_sidereal,
        guide_rate_dec_x_sidereal: value.guide_rate_dec_sidereal,
    }
}

/// Latest mount snapshot.
#[must_use]
pub fn mount_state(core: &CoreHandle) -> MountStateDto {
    core.equipment().mount().map_or_else(
        || disconnected(DeviceKind::Mount),
        |handle| {
            from_state(core, handle.state(), mount_caps, |status, _| {
                let mut dto = mount_status(status);
                // The simulator stands somewhere else on purpose.
                let real = !handle.descriptor().id.starts_with("sim:");
                dto.site_offset_km = dto.site.as_ref().filter(|_| real).map(|site| {
                    let own = &core.profiles().active().settings.site;
                    ferrosky_app::core::distance_km(
                        site.latitude_deg,
                        site.longitude_deg,
                        own.latitude_deg,
                        own.longitude_deg,
                    )
                });
                dto
            })
        },
    )
}

fn focuser_caps(value: &FocuserCaps) -> FocuserCapabilitiesDto {
    FocuserCapabilitiesDto {
        absolute: value.absolute,
        max_step: i64::from(value.max_step),
        max_increment: (value.max_increment > 0).then(|| i64::from(value.max_increment)),
        step_size_um: value.step_size_um,
        temp_comp_available: value.can_temperature_compensate,
    }
}

fn focuser_status(value: &FocuserStatus, caps: Option<&FocuserCaps>) -> FocuserStatusDto {
    FocuserStatusDto {
        position: i64::from(value.position),
        moving: value.moving,
        temperature_c: value.temperature_c,
        temperature_compensation: caps
            .filter(|caps| caps.can_temperature_compensate)
            .map(|_| value.temperature_compensation),
        max_step: caps.map_or(0, |caps| i64::from(caps.max_step)),
        step_size_um: caps.and_then(|caps| caps.step_size_um),
    }
}

/// Latest focuser snapshot.
#[must_use]
pub fn focuser_state(core: &CoreHandle) -> FocuserStateDto {
    core.equipment().focuser().map_or_else(
        || disconnected(DeviceKind::Focuser),
        |handle| from_state(core, handle.state(), focuser_caps, focuser_status),
    )
}

fn wheel_caps(caps: &FilterWheelCaps) -> FilterWheelCapabilitiesDto {
    FilterWheelCapabilitiesDto {
        slot_count: u32::try_from(caps.names.len()).unwrap_or(u32::MAX),
        filter_names: caps.names.clone(),
    }
}

/// ID of a wheel-reported filter without a profile entry.
#[must_use]
pub fn wheel_filter_id(slot: u16) -> String {
    format!("slot:{slot}")
}

/// Latest filter wheel snapshot, with profile filter names and IDs where available.
#[must_use]
pub fn filter_wheel_state(core: &CoreHandle) -> FilterWheelStateDto {
    core.equipment().filter_wheel().map_or_else(
        || disconnected(DeviceKind::FilterWheel),
        |handle| {
            from_state(core, handle.state(), wheel_caps, |status, caps| {
                let profile = core.profiles().active();
                let filter = status
                    .slot
                    .and_then(|slot| profile.settings.filters.iter().find(|f| f.slot == slot));
                FilterWheelStatusDto {
                    slot: status.slot.map(i32::from),
                    filter_id: filter
                        .map(|f| f.id.to_string())
                        .or_else(|| status.slot.map(wheel_filter_id)),
                    filter_name: filter.map(|f| f.name.clone()).or_else(|| {
                        status
                            .filter_name
                            .clone()
                            .or_else(|| caps?.names.get(usize::from(status.slot?)).cloned())
                    }),
                    moving: status.moving,
                }
            })
        },
    )
}

/// Merged profile and wheel filters, in slot order.
#[must_use]
pub fn filters(core: &CoreHandle) -> Vec<FilterDto> {
    let state = core.equipment().filter_wheel().map(|handle| handle.state());
    let current = state.as_ref().and_then(|s| s.status.as_ref()?.slot);
    let mut slots = BTreeMap::new();
    if let Some(caps) = state.and_then(|s| s.capabilities) {
        for (slot, name) in (0..=u16::MAX).zip(caps.names) {
            slots.insert(
                slot,
                FilterDto {
                    id: wheel_filter_id(slot),
                    name,
                    slot: i32::from(slot),
                    focus_offset_steps: caps
                        .focus_offsets
                        .get(usize::from(slot))
                        .copied()
                        .unwrap_or(0),
                    current: current == Some(slot),
                },
            );
        }
    }
    for entry in &core.profiles().active().settings.filters {
        slots.insert(
            entry.slot,
            FilterDto {
                id: entry.id.to_string(),
                name: entry.name.clone(),
                slot: i32::from(entry.slot),
                focus_offset_steps: entry.focus_offset_steps,
                current: current == Some(entry.slot),
            },
        );
    }
    slots.into_values().collect()
}

fn json(value: impl Serialize) -> Option<AnyJson> {
    match serde_json::to_value(value) {
        Ok(value) => Some(AnyJson(value)),
        Err(error) => {
            tracing::error!(%error, "could not encode device snapshot");
            None
        }
    }
}

fn erase<C: Serialize, S: Serialize>(state: DeviceStateDto<C, S>) -> GenericDeviceStateDto {
    DeviceStateDto {
        kind: state.kind,
        connected: state.connected,
        faulted: state.faulted,
        last_error: state.last_error,
        last_error_reason: state.last_error_reason,
        last_error_reason_args: state.last_error_reason_args,
        device: state.device,
        capabilities: state.capabilities.and_then(json),
        status: state.status.and_then(json),
    }
}

/// State of any slot, using the slot-specific snapshot shape.
#[must_use]
pub fn state(core: &CoreHandle, slot: DeviceKind) -> GenericDeviceStateDto {
    match slot {
        DeviceKind::Camera | DeviceKind::GuideCamera => erase(camera_state(core, slot)),
        DeviceKind::Mount => erase(mount_state(core)),
        DeviceKind::Focuser => erase(focuser_state(core)),
        DeviceKind::FilterWheel => erase(filter_wheel_state(core)),
        DeviceKind::Rotator => erase(aux_devices::rotator_state(core)),
        DeviceKind::Dome => erase(aux_devices::dome_state(core)),
        DeviceKind::FlatDevice => erase(aux_devices::flat_device_state(core)),
        DeviceKind::Switch => erase(aux_devices::switch_state(core)),
        DeviceKind::Weather => erase(aux_devices::weather_state(core)),
        DeviceKind::SafetyMonitor => erase(aux_devices::safety_monitor_state(core)),
        DeviceKind::Guider => disconnected(slot),
    }
}

/// State-event payload uses the same status mapping as the HTTP snapshot.
#[must_use]
pub fn state_event(core: &CoreHandle, slot: DeviceKind) -> DeviceStateEvent {
    let snapshot = state(core, slot);
    DeviceStateEvent {
        kind: snapshot.kind,
        connected: snapshot.connected,
        status: snapshot.status,
    }
}

fn activity(core: &CoreHandle, slot: DeviceKind) -> Option<&'static str> {
    let handle = core.equipment().handle(slot)?;
    let activity = if let Some(camera) = handle.as_camera() {
        match camera.state().status?.state {
            CameraActivity::Idle => "idle",
            CameraActivity::Exposing => "exposing",
            CameraActivity::Reading => "reading",
            CameraActivity::Error => "error",
        }
    } else if let Some(mount) = handle.as_mount() {
        let status = mount.state().status?;
        if status.at_park {
            "parked"
        } else if status.slewing {
            "slewing"
        } else if status.tracking {
            "tracking"
        } else {
            "idle"
        }
    } else if handle
        .as_focuser()
        .and_then(|focuser| focuser.state().status)
        .is_some_and(|s| s.moving)
        || handle
            .as_filter_wheel()
            .and_then(|wheel| wheel.state().status)
            .is_some_and(|s| s.moving)
    {
        "moving"
    } else {
        "idle"
    };
    Some(activity)
}

/// Summaries for all equipment slots, including disconnected and unsupported slots.
#[must_use]
pub fn summaries(core: &CoreHandle) -> DevicesSummaryDto {
    let profile = core.profiles().active();
    let summary = |slot| {
        let summary = core.equipment().summary(slot);
        let selected = &profile.settings.devices.get(slot).device_id;
        let (device_id, name) = if summary.connected || summary.device_id == *selected {
            (summary.device_id, summary.name)
        } else {
            let name = selected.as_ref().and_then(|id| {
                core.equipment()
                    .available(slot)
                    .into_iter()
                    .find(|device| device.id == *id)
                    .map(|device| device.name)
            });
            (selected.clone(), name)
        };
        let own = device_id
            .as_deref()
            .and_then(|id| core.device_names().get(id));
        DeviceSummaryDto {
            kind: kind(slot),
            connected: summary.connected,
            device_id,
            renamed: own.is_some(),
            display_name: own.or_else(|| name.clone()),
            name,
            state: summary
                .connected
                .then(|| activity(core, slot))
                .flatten()
                .map(str::to_owned),
            faulted: summary.faulted,
        }
    };
    let guide = core.guider().status();
    let guider = if guide.connected {
        let (id, name) = match guide.source {
            ferrosky_guiding::GuiderSource::Internal => ("guider:internal", "Native guider"),
            ferrosky_guiding::GuiderSource::Phd2 => ("guider:phd2", "PHD2"),
            ferrosky_guiding::GuiderSource::Direct => ("guider:direct", "Direct guiding"),
            ferrosky_guiding::GuiderSource::Simulator => ("guider:simulator", "Simulator"),
            ferrosky_guiding::GuiderSource::Peer => ("guider:peer", "Leader guider"),
            ferrosky_guiding::GuiderSource::Mgen2 => ("guider:mgen2", "Lacerta MGEN-2"),
            ferrosky_guiding::GuiderSource::Mgen3 => ("guider:mgen3", "Lacerta MGEN-3"),
        };
        DeviceSummaryDto {
            kind: DeviceKindDto::Guider,
            connected: true,
            device_id: Some(id.to_owned()),
            name: Some(name.to_owned()),
            display_name: Some(name.to_owned()),
            renamed: false,
            state: None,
            faulted: guide.state == ferrosky_guiding::GuiderState::Failed,
        }
    } else {
        summary(DeviceKind::Guider)
    };
    DevicesSummaryDto {
        camera: summary(DeviceKind::Camera),
        guide_camera: summary(DeviceKind::GuideCamera),
        mount: summary(DeviceKind::Mount),
        focuser: summary(DeviceKind::Focuser),
        filter_wheel: summary(DeviceKind::FilterWheel),
        rotator: summary(DeviceKind::Rotator),
        dome: summary(DeviceKind::Dome),
        flat_device: summary(DeviceKind::FlatDevice),
        guider,
        safety_monitor: summary(DeviceKind::SafetyMonitor),
        switch: summary(DeviceKind::Switch),
        weather: summary(DeviceKind::Weather),
    }
}
