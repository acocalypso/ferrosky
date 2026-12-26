// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIWeatherData.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDISafetyMonitor.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDISwitchHub.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Devices/INDIFlatDevice.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/INDI/INDIFlatDeviceMoveTest.cs

//! Typed INDI equipment for observatory sensors, relays, and flat calibration.

use std::cmp::Ordering;
use std::time::Duration;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    CalibratorState, CoverState, DeviceProperty, FlatDeviceCaps, FlatDeviceDriver,
    FlatDeviceStatus, SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus, SwitchCaps,
    SwitchChannel, SwitchDriver, SwitchStatus, WeatherCaps, WeatherDriver, WeatherReading,
    WeatherSensor, WeatherStatus,
};
use serde_json::{Map, Value};
use tokio::time::Instant;

use crate::client::ControlClient;
use crate::connection::TransportSettings;
use crate::equipment_properties::{VectorWrite, member_path};
use crate::optics::{Link, View};
use crate::property::{
    MemberDefinition, MemberValue, Permission, PropertyState, PropertyStore, SwitchRule,
    VectorDefinition, VectorKind,
};

const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
const COVER_TIMEOUT: Duration = Duration::from_secs(120);
const MEASUREMENTS: &str = "WEATHER_PARAMETERS";
const RAIN_RATE: &str = "WEATHER_RAIN_RATE";
const RAIN_HOUR: &str = "WEATHER_RAIN_HOUR";
/// Status of the critical weather parameters, and the overall status for observatory operations.
const SAFETY_VECTORS: [&str; 2] = ["WEATHER_STATUS", OVERALL_SAFETY];
const OVERALL_SAFETY: &str = "SAFETY_STATUS";
const PARK: &str = "CAP_PARK";
const PARKED: &str = "PARK";
const UNPARKED: &str = "UNPARK";
/// The standard name, then one that older drivers use.
const ABORTS: [(&str, &str); 2] = [("CAP_ABORT", "ABORT"), ("CAP_ABORT_MOTION", "ABORT")];
const LIGHT: &str = "FLAT_LIGHT_CONTROL";
const LIGHT_ON: &str = "FLAT_LIGHT_ON";
const LIGHT_OFF: &str = "FLAT_LIGHT_OFF";
const BRIGHTNESS: (&str, &str) = ("FLAT_LIGHT_INTENSITY", "FLAT_LIGHT_INTENSITY_VALUE");
/// Brightness range offered when the driver does not limit the value.
const UNLIMITED_BRIGHTNESS: f64 = 255.0;

const SENSORS: [(&str, WeatherSensor); 14] = [
    ("WEATHER_CLOUD_COVER", WeatherSensor::CloudCover),
    ("WEATHER_DEW_POINT", WeatherSensor::DewPoint),
    ("WEATHER_HUMIDITY", WeatherSensor::Humidity),
    ("WEATHER_PRESSURE", WeatherSensor::Pressure),
    (RAIN_RATE, WeatherSensor::RainRate),
    // Millimeters in the last hour, used when there is no current rate.
    (RAIN_HOUR, WeatherSensor::RainRate),
    ("WEATHER_SKY_BRIGHTNESS", WeatherSensor::SkyBrightness),
    ("WEATHER_SKY_QUALITY", WeatherSensor::SkyQuality),
    ("WEATHER_SKY_TEMPERATURE", WeatherSensor::SkyTemperature),
    ("WEATHER_STAR_FWHM", WeatherSensor::StarFwhm),
    ("WEATHER_TEMPERATURE", WeatherSensor::Temperature),
    ("WEATHER_WIND_DIRECTION", WeatherSensor::WindDirection),
    ("WEATHER_WIND_GUST", WeatherSensor::WindGust),
    ("WEATHER_WIND_SPEED", WeatherSensor::WindSpeed),
];

const SKIPPED_CHANNEL_VECTORS: [&str; 18] = [
    "CONNECTION",
    "CONNECTION_MODE",
    "DEVICE_PORT",
    "DEVICE_BAUD_RATE",
    "DEVICE_AUTO_SEARCH",
    "DEVICE_ADDRESS",
    "DEVICE_BASE_URL",
    "CONNECTION_TYPE",
    "CONFIG_PROCESS",
    "POLLING_PERIOD",
    "DEBUG",
    "SIMULATION",
    "DRIVER_INFO",
    "DRIVER_EXEC",
    "DEVICE_INFORMATION",
    "ACTIVE_DEVICES",
    "TELESCOPE_INFO",
    "SERVER_INFO",
];

/// Weather readings from the driver's standard observing conditions vector.
pub struct Weather {
    link: Link,
}

impl Weather {
    /// Creates a disconnected weather station driver.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
        }
    }
}

impl WeatherDriver for Weather {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link
            .connect(|view| view.vector(MEASUREMENTS, VectorKind::Number).is_some())
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<WeatherCaps> {
        let snapshot = self.link.connected().await?;
        let sensors = weather_readings(self.link.view(&snapshot))
            .map(|reading| reading.sensor)
            .collect();
        Ok(WeatherCaps { sensors })
    }

    async fn status(&mut self) -> DeviceResult<WeatherStatus> {
        let snapshot = self.link.connected().await?;
        Ok(WeatherStatus {
            readings: weather_readings(self.link.view(&snapshot)).collect(),
        })
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

fn weather_readings(view: View<'_>) -> impl Iterator<Item = WeatherReading> + use<'_> {
    let vector = view.vector(MEASUREMENTS, VectorKind::Number);
    SENSORS.into_iter().filter_map(move |(name, sensor)| {
        let vector = vector?;
        let find = |name| vector.members.iter().find(|member| member.name == name);
        if name == RAIN_HOUR && find(RAIN_RATE).is_some() {
            return None;
        }
        let member = find(name)?;
        let MemberValue::Number(mut value) = member.value else {
            return None;
        };
        if matches!(sensor, WeatherSensor::WindSpeed | WeatherSensor::WindGust)
            && in_kilometers_per_hour(member)
        {
            value /= 3.6;
        }
        let value = (vector.permission != Some(Permission::WriteOnly) && value.is_finite())
            .then_some(value);
        Some(WeatherReading::new(sensor, value))
    })
}

/// INDI wind readings are in m/s or km/h, and only the label can tell which.
fn in_kilometers_per_hour(member: &MemberDefinition) -> bool {
    let label = member.label.as_deref().unwrap_or_default().to_lowercase();
    ["km/h", "kmh", "kph"]
        .iter()
        .any(|unit| label.contains(unit))
}

/// Safety indication provided by the driver's INDI weather and overall safety lights.
pub struct SafetyMonitor {
    link: Link,
}

impl SafetyMonitor {
    /// Creates a disconnected safety monitor driver.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
        }
    }
}

impl SafetyMonitorDriver for SafetyMonitor {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link
            .connect(|view| {
                SAFETY_VECTORS
                    .iter()
                    .any(|name| view.vector(name, VectorKind::Light).is_some())
            })
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<SafetyMonitorCaps> {
        self.link.connected().await?;
        Ok(SafetyMonitorCaps)
    }

    async fn status(&mut self) -> DeviceResult<SafetyMonitorStatus> {
        let snapshot = self.link.connected().await?;
        Ok(SafetyMonitorStatus {
            safe: safety_status(self.link.view(&snapshot)),
        })
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

/// Safe only if every advertised status is safe. One bad status is enough for unsafe. An idle
/// weather status does not count beside the overall status: a station without critical
/// weather limits stays idle for good.
fn safety_status(view: View<'_>) -> Option<bool> {
    let mut verdict = None;
    for vector in SAFETY_VECTORS
        .iter()
        .filter_map(|name| view.vector(name, VectorKind::Light))
    {
        match (vector_safety(vector), verdict) {
            (Some(false), _) => return Some(false),
            (None, _)
                if vector.key.name != OVERALL_SAFETY
                    && view.vector(OVERALL_SAFETY, VectorKind::Light).is_some() => {}
            (safe, None) => verdict = Some(safe),
            (safe, Some(others)) => verdict = Some(safe.and(others)),
        }
    }
    verdict.flatten()
}

fn vector_safety(vector: &VectorDefinition) -> Option<bool> {
    if vector.members.iter().any(|member| {
        matches!(
            member.value,
            MemberValue::Light(PropertyState::Busy | PropertyState::Alert)
        )
    }) {
        return Some(false);
    }
    // The overall status has a single light, and idle means unknown.
    if vector.key.name == OVERALL_SAFETY
        && vector
            .members
            .iter()
            .any(|member| member.value == MemberValue::Light(PropertyState::Idle))
    {
        return None;
    }
    match vector.state {
        PropertyState::Ok => Some(true),
        PropertyState::Busy | PropertyState::Alert => Some(false),
        PropertyState::Idle => None,
    }
}

/// Relay or power hub exposing the driver's independent numeric and switch channels.
pub struct SwitchHub {
    link: Link,
}

impl SwitchHub {
    /// Creates a disconnected relay or power hub driver.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
        }
    }
}

impl SwitchDriver for SwitchHub {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.link.connect(|_| true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<SwitchCaps> {
        self.link.connected().await?;
        Ok(SwitchCaps)
    }

    async fn status(&mut self) -> DeviceResult<SwitchStatus> {
        let snapshot = self.link.connected().await?;
        Ok(SwitchStatus {
            channels: channels(&snapshot.properties, self.link.device())
                .map(|(_, _, channel)| channel)
                .collect(),
        })
    }

    async fn set_channel(&mut self, id: &str, value: f64) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let (vector, member, channel) = channels(&snapshot.properties, self.link.device())
            .find(|(_, _, channel)| channel.id == id)
            .ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    format!("unknown INDI switch channel {id}"),
                )
            })?;
        if !channel.writable {
            return Err(DeviceError::not_supported(
                "writes to this INDI switch channel",
            ));
        }
        if !(channel.min..=channel.max).contains(&value) {
            return Err(DeviceError::invalid(format!(
                "INDI switch channel {id} value is outside its range"
            )));
        }
        if matches!(vector.state, PropertyState::Idle | PropertyState::Ok)
            && channel.value.partial_cmp(&value) == Some(Ordering::Equal)
        {
            return Ok(());
        }
        let mut name = &member.name;
        let value = match &member.value {
            MemberValue::Number(_) => MemberValue::Number(value),
            MemberValue::Switch(_)
                if value == 0.0
                    && let Some((_, off)) = on_off(vector) =>
            {
                name = &off.name;
                MemberValue::Switch(true)
            }
            MemberValue::Switch(_) if matches!(value, 0.0 | 1.0) => {
                MemberValue::Switch(value > 0.0)
            }
            _ => {
                return Err(DeviceError::invalid(format!(
                    "INDI switch channel {id} requires 0 or 1"
                )));
            }
        };
        self.link
            .send(
                snapshot.generation,
                VectorWrite {
                    key: vector.key.clone(),
                    values: vec![(name.clone(), value)],
                },
                WRITE_TIMEOUT,
            )
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

fn channels<'a, 'b>(
    store: &'a PropertyStore,
    device: &'b str,
) -> impl Iterator<Item = (&'a VectorDefinition, &'a MemberDefinition, SwitchChannel)> + use<'a, 'b>
{
    store
        .iter()
        .filter(move |vector| {
            vector.key.device == device
                && matches!(vector.kind, VectorKind::Switch | VectorKind::Number)
                && vector.permission != Some(Permission::WriteOnly)
                && (vector.rule != Some(SwitchRule::OneOfMany) || on_off(vector).is_some())
                && !SKIPPED_CHANNEL_VECTORS
                    .iter()
                    .any(|name| vector.key.name.eq_ignore_ascii_case(name))
                && !vector.group.as_deref().is_some_and(|group| {
                    ["Connection", "Options"]
                        .iter()
                        .any(|excluded| group.eq_ignore_ascii_case(excluded))
                })
        })
        .flat_map(|vector| {
            let line = on_off(vector);
            vector
                .members
                .iter()
                .filter(move |member| line.is_none_or(|(on, _)| on.name == member.name))
                .filter_map(move |member| {
                    channel(vector, member).map(|channel| (vector, member, channel))
                })
        })
}

/// The `ON` and `OFF` members of a digital output or input, which together are one channel.
fn on_off(vector: &VectorDefinition) -> Option<(&MemberDefinition, &MemberDefinition)> {
    if vector.kind != VectorKind::Switch
        || !["DIGITAL_OUTPUT_", "DIGITAL_INPUT_"]
            .iter()
            .any(|prefix| vector.key.name.starts_with(prefix))
    {
        return None;
    }
    let find = |name| vector.members.iter().find(|member| member.name == name);
    find("ON").zip(find("OFF"))
}

fn channel(vector: &VectorDefinition, member: &MemberDefinition) -> Option<SwitchChannel> {
    let (value, min, max, step, has_range) = match member.value {
        MemberValue::Switch(value) => (f64::from(u8::from(value)), 0.0, 1.0, Some(1.0), true),
        MemberValue::Number(value) if value.is_finite() => {
            let (min, max) = member
                .number
                .as_ref()
                .and_then(|number| number.min.zip(number.max))
                .filter(|(min, max)| min.is_finite() && max.is_finite() && min <= max)
                .unwrap_or((value, value));
            let step = member
                .number
                .as_ref()
                .and_then(|number| number.step)
                .filter(|step| step.is_finite() && *step > 0.0);
            (value, min, max, step, min < max)
        }
        _ => return None,
    };
    let description = vector
        .label
        .as_ref()
        .filter(|label| !label.trim().is_empty())
        .unwrap_or(&vector.key.name);
    let name = if on_off(vector).is_some() {
        description
    } else {
        member
            .label
            .as_ref()
            .filter(|label| !label.trim().is_empty())
            .unwrap_or(&member.name)
    };
    Some(SwitchChannel {
        id: member_path(vector, member),
        name: name.clone(),
        description: description.clone(),
        value,
        min,
        max,
        step,
        unit: None,
        writable: has_range && vector.permission == Some(Permission::ReadWrite),
    })
}

/// INDI dust cover, flat illuminator, or combined device.
pub struct FlatDevice {
    link: Link,
    pending: Option<CoverMotion>,
}

struct CoverMotion {
    target: CoverState,
    until: Instant,
}

impl CoverMotion {
    fn status(&self, state: Option<CoverState>, now: Instant) -> DeviceResult<CoverState> {
        match state {
            None => Err(DeviceError::new(
                ErrorKind::Disconnected,
                "INDI cover is no longer advertised",
            )),
            Some(state) if state == self.target || state == CoverState::Error => Ok(state),
            Some(_) if now >= self.until => Err(DeviceError::new(
                ErrorKind::Timeout,
                "INDI cover did not reach its target",
            )),
            Some(_) => Ok(CoverState::Moving),
        }
    }
}

impl FlatDevice {
    /// Creates a disconnected cover and calibrator driver.
    #[must_use]
    pub fn new(
        client: ControlClient,
        device: impl Into<String>,
        transport: TransportSettings,
    ) -> Self {
        Self {
            link: Link::new(client, device.into(), transport),
            pending: None,
        }
    }

    async fn move_cover(&mut self, target: CoverState, member: &'static str) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        if self.pending.is_none() && cover_state(view) == Some(target) {
            return Ok(());
        }
        let write = view.switch_write((PARK, member))?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.pending = Some(CoverMotion {
            target,
            until: Instant::now() + COVER_TIMEOUT,
        });
        Ok(())
    }
}

impl FlatDeviceDriver for FlatDevice {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.link
            .connect(|view| {
                view.vector(PARK, VectorKind::Switch).is_some()
                    || view.vector(LIGHT, VectorKind::Switch).is_some()
                    || view.number(BRIGHTNESS).is_some()
            })
            .await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.pending = None;
        self.link.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<FlatDeviceCaps> {
        let snapshot = self.link.connected().await?;
        Ok(flat_capabilities(self.link.view(&snapshot)))
    }

    async fn status(&mut self) -> DeviceResult<FlatDeviceStatus> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let mut cover = cover_state(view);
        if let Some(pending) = &self.pending {
            let status = pending.status(cover, Instant::now());
            if !matches!(status, Ok(CoverState::Moving)) {
                self.pending = None;
            }
            cover = Some(status?);
        }
        Ok(FlatDeviceStatus {
            cover,
            calibrator: light_state(view),
            brightness: view
                .number(BRIGHTNESS)
                .filter(|number| number.vector.permission != Some(Permission::WriteOnly))
                .and_then(|number| unsigned(number.value)),
        })
    }

    async fn open_cover(&mut self) -> DeviceResult<()> {
        self.move_cover(CoverState::Open, UNPARKED).await
    }

    async fn close_cover(&mut self) -> DeviceResult<()> {
        self.move_cover(CoverState::Closed, PARKED).await
    }

    async fn halt_cover(&mut self) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let write =
            cover_abort(view).ok_or_else(|| DeviceError::not_supported("INDI cover halt"))?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await?;
        self.pending = None;
        Ok(())
    }

    async fn set_light(&mut self, on: bool) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let target = if on {
            CalibratorState::Ready
        } else {
            CalibratorState::Off
        };
        if light_state(view) == Some(target) {
            return Ok(());
        }
        let member = if on { LIGHT_ON } else { LIGHT_OFF };
        let write = view.switch_write((LIGHT, member))?;
        self.link
            .send(snapshot.generation, write, WRITE_TIMEOUT)
            .await
    }

    async fn set_brightness(&mut self, brightness: u32) -> DeviceResult<()> {
        let snapshot = self.link.connected().await?;
        let view = self.link.view(&snapshot);
        let value = f64::from(brightness);
        let number = view
            .number(BRIGHTNESS)
            .ok_or_else(|| DeviceError::not_supported("INDI flat light brightness"))?;
        if number.member.number.as_ref().is_some_and(|range| {
            range.min.is_some_and(|min| value < min) || range.max.is_some_and(|max| value > max)
        }) {
            return Err(DeviceError::invalid(
                "brightness is outside the INDI flat light range",
            ));
        }
        if matches!(number.vector.state, PropertyState::Idle | PropertyState::Ok)
            && number.vector.permission == Some(Permission::ReadWrite)
            && number.value.partial_cmp(&value) == Some(Ordering::Equal)
        {
            return Ok(());
        }
        self.link
            .send(
                snapshot.generation,
                view.number_write(BRIGHTNESS, value)?,
                WRITE_TIMEOUT,
            )
            .await
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.link.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.link.set_properties(&values).await
    }
}

fn flat_capabilities(view: View<'_>) -> FlatDeviceCaps {
    let switch_writable = |vector, member| view.switch_write((vector, member)).is_ok();
    let max_brightness = view
        .number(BRIGHTNESS)
        .filter(|number| {
            matches!(
                number.vector.permission,
                Some(Permission::ReadWrite | Permission::WriteOnly)
            )
        })
        .and_then(|number| number.member.number.as_ref())
        .and_then(|metadata| unsigned(metadata.max.unwrap_or(UNLIMITED_BRIGHTNESS)));
    FlatDeviceCaps {
        can_set_cover: view
            .vector(PARK, VectorKind::Switch)
            .is_some_and(|vector| vector.permission == Some(Permission::ReadWrite))
            && switch_writable(PARK, PARKED)
            && switch_writable(PARK, UNPARKED),
        can_halt_cover: cover_abort(view).is_some(),
        can_set_light: switch_writable(LIGHT, LIGHT_ON) && switch_writable(LIGHT, LIGHT_OFF),
        max_brightness,
    }
}

fn cover_abort(view: View<'_>) -> Option<VectorWrite> {
    ABORTS
        .into_iter()
        .find_map(|member| view.switch_write(member).ok())
}

fn cover_state(view: View<'_>) -> Option<CoverState> {
    let vector = view.vector(PARK, VectorKind::Switch)?;
    if vector.permission == Some(Permission::WriteOnly) {
        return Some(CoverState::Unknown);
    }
    Some(match vector.state {
        PropertyState::Busy => CoverState::Moving,
        PropertyState::Alert => CoverState::Error,
        PropertyState::Idle | PropertyState::Ok => {
            match (view.switch((PARK, PARKED)), view.switch((PARK, UNPARKED))) {
                (Some(true), Some(false)) => CoverState::Closed,
                (Some(false), Some(true)) => CoverState::Open,
                _ => CoverState::Unknown,
            }
        }
    })
}

fn light_state(view: View<'_>) -> Option<CalibratorState> {
    let vector = view.vector(LIGHT, VectorKind::Switch)?;
    if vector.permission == Some(Permission::WriteOnly) {
        return Some(CalibratorState::Unknown);
    }
    Some(match vector.state {
        PropertyState::Busy => CalibratorState::NotReady,
        PropertyState::Alert => CalibratorState::Error,
        PropertyState::Idle | PropertyState::Ok => match (
            view.switch((LIGHT, LIGHT_ON)),
            view.switch((LIGHT, LIGHT_OFF)),
        ) {
            (Some(true), Some(false)) => CalibratorState::Ready,
            (Some(false), Some(true)) => CalibratorState::Off,
            _ => CalibratorState::Unknown,
        },
    })
}

#[allow(
    clippy::cast_sign_loss,
    reason = "Validate the positive range before converting."
)]
fn unsigned(value: f64) -> Option<u32> {
    if (0.0..=f64::from(u32::MAX)).contains(&value) {
        Some(value as u32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::{MockDriver, echo};
    use crate::protocol::{ServerMessage, decode};

    fn define(store: &mut PropertyStore, xml: &str) {
        let ServerMessage::Define(vector) = decode(xml.as_bytes(), 0).unwrap() else {
            panic!("expected property definition");
        };
        store.define(vector);
    }

    #[test]
    fn weather_readings_keep_units_and_safety_rejects_an_alerting_sensor() {
        let mut store = PropertyStore::new();
        define(
            &mut store,
            concat!(
                r#"<defNumberVector device="Weather" name="WEATHER_PARAMETERS" perm="ro">"#,
                r#"<defNumber name="WEATHER_HUMIDITY">84</defNumber>"#,
                r#"<defNumber name="WEATHER_WIND_SPEED">3.2</defNumber>"#,
                r#"<defNumber name="VENDOR_UNKNOWN">15</defNumber></defNumberVector>"#,
            ),
        );
        assert_eq!(
            weather_readings(View::new(&store, "Weather")).collect::<Vec<_>>(),
            [
                WeatherReading::new(WeatherSensor::Humidity, Some(84.0)),
                WeatherReading::new(WeatherSensor::WindSpeed, Some(3.2)),
            ]
        );
        assert_eq!(safety_status(View::new(&store, "Weather")), None);
        for (state, lamp, expected) in [
            ("Idle", "Idle", None),
            ("Ok", "Ok", Some(true)),
            ("Ok", "Alert", Some(false)),
            ("Busy", "Ok", Some(false)),
            ("Alert", "Ok", Some(false)),
        ] {
            define(
                &mut store,
                &format!(
                    r#"<defLightVector device="Weather" name="WEATHER_STATUS" state="{state}"><defLight name="RAIN">{lamp}</defLight></defLightVector>"#,
                ),
            );
            assert_eq!(safety_status(View::new(&store, "Weather")), expected);
        }
    }

    #[test]
    fn rain_of_the_last_hour_and_wind_in_kilometers_per_hour_are_read() {
        let mut store = PropertyStore::new();
        let station = |members: &str| {
            format!(
                r#"<defNumberVector device="Weather" name="WEATHER_PARAMETERS" perm="ro">{members}</defNumberVector>"#
            )
        };
        let mut read = |members: &str| {
            define(&mut store, &station(members));
            weather_readings(View::new(&store, "Weather"))
                .map(|reading| (reading.sensor, reading.value))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            read(concat!(
                r#"<defNumber name="WEATHER_RAIN_HOUR" label="Rain (mm)">2</defNumber>"#,
                r#"<defNumber name="WEATHER_WIND_GUST" label="Gust (km/h)">36</defNumber>"#,
                r#"<defNumber name="WEATHER_WIND_SPEED" label="Wind (m/s)">36</defNumber>"#,
            )),
            [
                (WeatherSensor::RainRate, Some(2.0)),
                (WeatherSensor::WindGust, Some(10.0)),
                (WeatherSensor::WindSpeed, Some(36.0)),
            ]
        );
        assert_eq!(
            read(concat!(
                r#"<defNumber name="WEATHER_RAIN_HOUR">2</defNumber>"#,
                r#"<defNumber name="WEATHER_RAIN_RATE">5</defNumber>"#,
            )),
            [(WeatherSensor::RainRate, Some(5.0))]
        );
    }

    #[test]
    fn every_advertised_safety_status_must_be_safe() {
        let light = |name: &str, state: &str, lamp: &str| {
            format!(
                r#"<defLightVector device="Sky" name="{name}" state="{state}"><defLight name="SAFETY">{lamp}</defLight></defLightVector>"#
            )
        };
        for (state, lamp, expected) in [
            ("Ok", "Ok", Some(true)),
            ("Ok", "Idle", None),
            ("Idle", "Ok", None),
            ("Busy", "Busy", Some(false)),
            ("Ok", "Alert", Some(false)),
        ] {
            let mut store = PropertyStore::new();
            define(&mut store, &light(OVERALL_SAFETY, state, lamp));
            assert_eq!(safety_status(View::new(&store, "Sky")), expected);
        }
        for (weather, overall, expected) in [
            ("Ok", "Ok", Some(true)),
            ("Alert", "Ok", Some(false)),
            ("Ok", "Alert", Some(false)),
            ("Idle", "Alert", Some(false)),
            // A driver without own weather limits leaves the weather light idle.
            ("Idle", "Ok", Some(true)),
            ("Idle", "Idle", None),
            ("Ok", "Idle", None),
        ] {
            let mut store = PropertyStore::new();
            define(&mut store, &light("WEATHER_STATUS", weather, weather));
            define(&mut store, &light(OVERALL_SAFETY, overall, overall));
            assert_eq!(
                safety_status(View::new(&store, "Sky")),
                expected,
                "{weather} {overall}"
            );
        }
    }

    #[tokio::test]
    async fn a_device_with_only_the_overall_status_connects_as_safety_monitor() {
        let driver = MockDriver::start(
            r#"<defLightVector device="Rig" name="SAFETY_STATUS" state="Ok"><defLight name="SAFETY">Ok</defLight></defLightVector>"#,
            |frame| echo(frame, "Ok"),
        )
        .await;
        let mut monitor =
            SafetyMonitor::new(driver.client.clone(), "Rig", TransportSettings::Current);
        monitor.connect().await.unwrap();
        assert_eq!(monitor.status().await.unwrap().safe, Some(true));
        driver
            .send(r#"<setLightVector device="Rig" name="SAFETY_STATUS" state="Alert"><oneLight name="SAFETY">Alert</oneLight></setLightVector>"#)
            .await;
        assert_eq!(monitor.status().await.unwrap().safe, Some(false));
    }

    #[tokio::test]
    async fn a_digital_output_is_one_channel_and_an_input_is_read_only() {
        let driver = MockDriver::start(
            r#"<defSwitchVector device="Rig" name="DIGITAL_OUTPUT_1" label="Fan" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="OFF">On</defSwitch><defSwitch name="ON">Off</defSwitch></defSwitchVector>
            <defSwitchVector device="Rig" name="DIGITAL_INPUT_1" state="Ok" perm="ro" rule="OneOfMany"><defSwitch name="OFF">Off</defSwitch><defSwitch name="ON">On</defSwitch></defSwitchVector>"#,
            |frame| echo(frame, "Ok"),
        )
        .await;
        let mut hub = SwitchHub::new(driver.client.clone(), "Rig", TransportSettings::Current);
        hub.connect().await.unwrap();
        let channels = hub.status().await.unwrap().channels;
        let seen: Vec<_> = channels
            .iter()
            .map(|channel| (channel.id.as_str(), channel.value, channel.writable))
            .collect();
        assert_eq!(
            seen,
            [
                ("DIGITAL_INPUT_1/ON", 1.0, false),
                ("DIGITAL_OUTPUT_1/ON", 0.0, true),
            ]
        );
        assert_eq!(channels[1].name, "Fan");
        hub.set_channel("DIGITAL_OUTPUT_1/ON", 1.0).await.unwrap();
        hub.set_channel("DIGITAL_OUTPUT_1/ON", 0.0).await.unwrap();
        assert_eq!(
            driver.writes(),
            ["DIGITAL_OUTPUT_1.ON", "DIGITAL_OUTPUT_1.OFF"]
        );
    }

    #[tokio::test]
    async fn a_cover_is_halted_with_either_abort_name() {
        for name in ["CAP_ABORT", "CAP_ABORT_MOTION"] {
            // Drivers reset the switch in their reply, so it does not echo the request.
            let driver = MockDriver::start(
                &format!(
                    r#"<defSwitchVector device="Rig" name="CAP_PARK" state="Ok" perm="rw" rule="OneOfMany"><defSwitch name="PARK">On</defSwitch><defSwitch name="UNPARK">Off</defSwitch></defSwitchVector>
                    <defSwitchVector device="Rig" name="{name}" state="Ok" perm="rw" rule="AtMostOne"><defSwitch name="ABORT">Off</defSwitch></defSwitchVector>"#
                ),
                |frame| echo(frame, "Ok").replace(">On<", ">Off<"),
            )
            .await;
            let mut cover =
                FlatDevice::new(driver.client.clone(), "Rig", TransportSettings::Current);
            cover.connect().await.unwrap();
            assert!(cover.capabilities().await.unwrap().can_halt_cover);
            cover.halt_cover().await.unwrap();
            assert_eq!(driver.writes(), [format!("{name}.ABORT")]);
        }
    }

    #[test]
    fn an_unlimited_light_can_be_dimmed() {
        let mut store = PropertyStore::new();
        define(
            &mut store,
            r#"<defNumberVector device="Lamp" name="FLAT_LIGHT_INTENSITY" perm="rw"><defNumber name="FLAT_LIGHT_INTENSITY_VALUE" min="0" max="0">20</defNumber></defNumberVector>"#,
        );
        let caps = flat_capabilities(View::new(&store, "Lamp"));
        assert_eq!(caps.max_brightness, Some(255));
    }

    #[test]
    fn switch_channels_keep_stable_paths_and_filter_infrastructure() {
        let mut store = PropertyStore::new();
        define(
            &mut store,
            r#"<defNumberVector device="Hub" name="POLLING_PERIOD" perm="rw"><defNumber name="PERIOD">10</defNumber></defNumberVector>"#,
        );
        define(
            &mut store,
            r#"<defSwitchVector device="Hub" name="MODE" rule="OneOfMany" perm="rw"><defSwitch name="MODE0">On</defSwitch></defSwitchVector>"#,
        );
        define(
            &mut store,
            r#"<defSwitchVector device="Hub" name="RELAYS" rule="AnyOfMany" perm="rw"><defSwitch name="B">On</defSwitch><defSwitch name="A">Off</defSwitch></defSwitchVector>"#,
        );
        define(
            &mut store,
            r#"<defNumberVector device="Hub" name="PWM/A" perm="ro"><defNumber name="DUTY%" min="0" max="100" step="5">15</defNumber></defNumberVector>"#,
        );
        let first = channels(&store, "Hub")
            .map(|(_, _, channel)| channel)
            .collect::<Vec<_>>();
        let names = |channels: &[SwitchChannel]| {
            channels
                .iter()
                .map(|channel| channel.id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&first), ["PWM%2FA/DUTY%25", "RELAYS/B", "RELAYS/A"]);
        assert!(!first[0].writable);
        assert!(first[1].writable);
        define(
            &mut store,
            r#"<defSwitchVector device="Hub" name="RELAYS" rule="AnyOfMany" perm="rw"><defSwitch name="A">On</defSwitch><defSwitch name="B">Off</defSwitch></defSwitchVector>"#,
        );
        let after = channels(&store, "Hub")
            .map(|(_, _, channel)| channel)
            .collect::<Vec<_>>();
        assert_eq!(names(&after), ["PWM%2FA/DUTY%25", "RELAYS/A", "RELAYS/B"]);
    }

    #[test]
    fn covers_and_flat_lights_can_be_advertised_independently() {
        let mut store = PropertyStore::new();
        define(
            &mut store,
            r#"<defSwitchVector device="Cover" name="CAP_PARK" perm="rw" state="Busy"><defSwitch name="PARK">On</defSwitch><defSwitch name="UNPARK">Off</defSwitch></defSwitchVector>"#,
        );
        define(
            &mut store,
            r#"<defSwitchVector device="Lamp" name="FLAT_LIGHT_CONTROL" perm="rw" state="Ok"><defSwitch name="FLAT_LIGHT_ON">On</defSwitch><defSwitch name="FLAT_LIGHT_OFF">Off</defSwitch></defSwitchVector>"#,
        );
        define(
            &mut store,
            r#"<defNumberVector device="Lamp" name="FLAT_LIGHT_INTENSITY" perm="rw"><defNumber name="FLAT_LIGHT_INTENSITY_VALUE" min="1" max="255">20</defNumber></defNumberVector>"#,
        );
        let cover = View::new(&store, "Cover");
        let lamp = View::new(&store, "Lamp");
        assert_eq!(
            flat_capabilities(cover),
            FlatDeviceCaps {
                can_set_cover: true,
                ..FlatDeviceCaps::default()
            }
        );
        assert_eq!(cover_state(cover), Some(CoverState::Moving));
        assert_eq!(light_state(cover), None);
        assert_eq!(
            flat_capabilities(lamp),
            FlatDeviceCaps {
                can_set_light: true,
                max_brightness: Some(255),
                ..FlatDeviceCaps::default()
            }
        );
        assert_eq!(cover_state(lamp), None);
        assert_eq!(light_state(lamp), Some(CalibratorState::Ready));
    }

    #[test]
    fn cover_move_ignores_the_old_end_and_neither_switch_until_the_target() {
        let now = Instant::now();
        let movement = CoverMotion {
            target: CoverState::Closed,
            until: now + COVER_TIMEOUT,
        };
        for state in [
            CoverState::Open,
            CoverState::Moving,
            CoverState::Open,
            CoverState::Unknown,
        ] {
            assert_eq!(
                movement.status(Some(state), now).unwrap(),
                CoverState::Moving
            );
        }
        assert_eq!(
            movement.status(Some(CoverState::Closed), now).unwrap(),
            CoverState::Closed
        );
        assert_eq!(
            movement.status(Some(CoverState::Error), now).unwrap(),
            CoverState::Error
        );
        assert_eq!(
            movement.status(None, now).unwrap_err().kind,
            ErrorKind::Disconnected
        );
        assert_eq!(
            movement
                .status(Some(CoverState::Open), now + COVER_TIMEOUT)
                .unwrap_err()
                .kind,
            ErrorKind::Timeout
        );
    }
}
