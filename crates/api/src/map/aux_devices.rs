// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Wire mapping for the auxiliary equipment states.

use ferrosky_app::CoreHandle;
use ferrosky_core::kind::DeviceKind;
use ferrosky_equipment::{CalibratorState, CoverState, ShutterState, WeatherSensor, WeatherUnit};
use ferrosky_proto::aux_devices::{
    CalibratorStateDto, CoverStateDto, DomeCapabilitiesDto, DomeStateDto, DomeStatusDto,
    FlatDeviceCapabilitiesDto, FlatDeviceStateDto, FlatDeviceStatusDto, RotatorCapabilitiesDto,
    RotatorStateDto, RotatorStatusDto, SafetyMonitorCapabilitiesDto, SafetyMonitorStateDto,
    SafetyMonitorStatusDto, ShutterStateDto, SwitchCapabilitiesDto, SwitchChannelDto,
    SwitchStateDto, SwitchStatusDto, WeatherCapabilitiesDto, WeatherReadingDto, WeatherSensorDto,
    WeatherStateDto, WeatherStatusDto, WeatherUnitDto,
};

use super::devices::{disconnected, from_state};

/// Latest rotator snapshot.
#[must_use]
pub fn rotator_state(core: &CoreHandle) -> RotatorStateDto {
    let Some(handle) = core.equipment().rotator() else {
        return disconnected(DeviceKind::Rotator);
    };
    from_state(
        core,
        handle.state(),
        |caps| RotatorCapabilitiesDto {
            can_move: caps.can_move,
            can_move_mechanical: caps.can_move_mechanical,
            can_sync: caps.can_sync,
            can_halt: caps.can_halt,
            can_reverse: caps.can_reverse,
        },
        |status, _| RotatorStatusDto {
            position_deg: status.position_deg,
            mechanical_position_deg: status.mechanical_position_deg,
            target_position_deg: status.target_position_deg,
            moving: status.moving,
            reversed: status.reversed,
        },
    )
}

/// Latest dome snapshot.
#[must_use]
pub fn dome_state(core: &CoreHandle) -> DomeStateDto {
    let Some(handle) = core.equipment().dome() else {
        return disconnected(DeviceKind::Dome);
    };
    from_state(
        core,
        handle.state(),
        |caps| DomeCapabilitiesDto {
            can_set_shutter: caps.can_set_shutter,
            can_slew: caps.can_slew,
            can_sync: caps.can_sync,
            can_park: caps.can_park,
            can_find_home: caps.can_find_home,
            can_halt: caps.can_halt,
        },
        |status, _| DomeStatusDto {
            azimuth_deg: status.azimuth_deg,
            shutter: status.shutter.map(shutter_state),
            slewing: status.slewing,
            at_park: status.at_park,
            at_home: status.at_home,
            following: core.dome_follower().is_active(core),
        },
    )
}

/// Latest flat device snapshot.
#[must_use]
pub fn flat_device_state(core: &CoreHandle) -> FlatDeviceStateDto {
    let Some(handle) = core.equipment().flat_device() else {
        return disconnected(DeviceKind::FlatDevice);
    };
    from_state(
        core,
        handle.state(),
        |caps| FlatDeviceCapabilitiesDto {
            can_set_cover: caps.can_set_cover,
            can_halt_cover: caps.can_halt_cover,
            can_set_light: caps.can_set_light,
            max_brightness: caps.max_brightness,
        },
        |status, _| FlatDeviceStatusDto {
            cover: status.cover.map(cover_state),
            calibrator: status.calibrator.map(calibrator_state),
            brightness: status.brightness,
        },
    )
}

/// Latest switch snapshot.
#[must_use]
pub fn switch_state(core: &CoreHandle) -> SwitchStateDto {
    let Some(handle) = core.equipment().switch() else {
        return disconnected(DeviceKind::Switch);
    };
    from_state(
        core,
        handle.state(),
        |_| SwitchCapabilitiesDto {},
        |status, _| SwitchStatusDto {
            channels: status
                .channels
                .iter()
                .map(|channel| SwitchChannelDto {
                    id: channel.id.clone(),
                    name: channel.name.clone(),
                    description: channel.description.clone(),
                    value: channel.value,
                    min: channel.min,
                    max: channel.max,
                    step: channel.step,
                    unit: channel.unit.clone(),
                    writable: channel.writable,
                })
                .collect(),
        },
    )
}

/// Latest weather snapshot.
#[must_use]
pub fn weather_state(core: &CoreHandle) -> WeatherStateDto {
    let Some(handle) = core.equipment().weather() else {
        return disconnected(DeviceKind::Weather);
    };
    from_state(
        core,
        handle.state(),
        |caps| WeatherCapabilitiesDto {
            sensors: caps.sensors.iter().copied().map(weather_sensor).collect(),
        },
        |status, _| WeatherStatusDto {
            readings: status
                .readings
                .iter()
                .map(|reading| WeatherReadingDto {
                    sensor: weather_sensor(reading.sensor),
                    value: reading.value,
                    unit: weather_unit(reading.unit),
                })
                .collect(),
        },
    )
}

/// Latest safety monitor snapshot.
#[must_use]
pub fn safety_monitor_state(core: &CoreHandle) -> SafetyMonitorStateDto {
    let Some(handle) = core.equipment().safety_monitor() else {
        return disconnected(DeviceKind::SafetyMonitor);
    };
    from_state(
        core,
        handle.state(),
        |_| SafetyMonitorCapabilitiesDto {},
        |status, _| SafetyMonitorStatusDto { safe: status.safe },
    )
}

fn shutter_state(value: ShutterState) -> ShutterStateDto {
    match value {
        ShutterState::Open => ShutterStateDto::Open,
        ShutterState::Closed => ShutterStateDto::Closed,
        ShutterState::Opening => ShutterStateDto::Opening,
        ShutterState::Closing => ShutterStateDto::Closing,
        ShutterState::Error => ShutterStateDto::Error,
    }
}

fn cover_state(value: CoverState) -> CoverStateDto {
    match value {
        CoverState::Open => CoverStateDto::Open,
        CoverState::Closed => CoverStateDto::Closed,
        CoverState::Moving => CoverStateDto::Moving,
        CoverState::Unknown => CoverStateDto::Unknown,
        CoverState::Error => CoverStateDto::Error,
    }
}

fn calibrator_state(value: CalibratorState) -> CalibratorStateDto {
    match value {
        CalibratorState::Off => CalibratorStateDto::Off,
        CalibratorState::NotReady => CalibratorStateDto::NotReady,
        CalibratorState::Ready => CalibratorStateDto::Ready,
        CalibratorState::Unknown => CalibratorStateDto::Unknown,
        CalibratorState::Error => CalibratorStateDto::Error,
    }
}

fn weather_sensor(value: WeatherSensor) -> WeatherSensorDto {
    match value {
        WeatherSensor::CloudCover => WeatherSensorDto::CloudCover,
        WeatherSensor::DewPoint => WeatherSensorDto::DewPoint,
        WeatherSensor::Humidity => WeatherSensorDto::Humidity,
        WeatherSensor::Pressure => WeatherSensorDto::Pressure,
        WeatherSensor::RainRate => WeatherSensorDto::RainRate,
        WeatherSensor::SkyBrightness => WeatherSensorDto::SkyBrightness,
        WeatherSensor::SkyQuality => WeatherSensorDto::SkyQuality,
        WeatherSensor::SkyTemperature => WeatherSensorDto::SkyTemperature,
        WeatherSensor::StarFwhm => WeatherSensorDto::StarFwhm,
        WeatherSensor::Temperature => WeatherSensorDto::Temperature,
        WeatherSensor::WindDirection => WeatherSensorDto::WindDirection,
        WeatherSensor::WindGust => WeatherSensorDto::WindGust,
        WeatherSensor::WindSpeed => WeatherSensorDto::WindSpeed,
    }
}

fn weather_unit(value: WeatherUnit) -> WeatherUnitDto {
    match value {
        WeatherUnit::Percent => WeatherUnitDto::Percent,
        WeatherUnit::Celsius => WeatherUnitDto::Celsius,
        WeatherUnit::Hectopascal => WeatherUnitDto::Hectopascal,
        WeatherUnit::MillimeterPerHour => WeatherUnitDto::MillimeterPerHour,
        WeatherUnit::Lux => WeatherUnitDto::Lux,
        WeatherUnit::MagnitudePerSquareArcsecond => WeatherUnitDto::MagnitudePerSquareArcsecond,
        WeatherUnit::Arcsecond => WeatherUnitDto::Arcsecond,
        WeatherUnit::Degree => WeatherUnitDto::Degree,
        WeatherUnit::MeterPerSecond => WeatherUnitDto::MeterPerSecond,
    }
}
