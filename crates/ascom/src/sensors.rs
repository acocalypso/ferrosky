// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::future::ready;

use ferrosky_ascom_model::AscomError;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus, WeatherCaps, WeatherDriver,
    WeatherReading, WeatherSensor, WeatherStatus,
};

use ferrosky_equipment::DeviceProperty;
use serde_json::{Map, Value};

use crate::driver::Device;

pub(super) struct SafetyMonitor(pub(super) Device);

impl SafetyMonitorDriver for SafetyMonitor {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.0.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.0.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.disconnect().await
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SafetyMonitorCaps>> + Send {
        ready(Ok(SafetyMonitorCaps))
    }

    async fn status(&mut self) -> DeviceResult<SafetyMonitorStatus> {
        Ok(SafetyMonitorStatus {
            safe: Some(self.0.read_bool("IsSafe").await?),
        })
    }
}

const SENSORS: [(WeatherSensor, &str); 13] = [
    (WeatherSensor::CloudCover, "CloudCover"),
    (WeatherSensor::DewPoint, "DewPoint"),
    (WeatherSensor::Humidity, "Humidity"),
    (WeatherSensor::Pressure, "Pressure"),
    (WeatherSensor::RainRate, "RainRate"),
    (WeatherSensor::SkyBrightness, "SkyBrightness"),
    (WeatherSensor::SkyQuality, "SkyQuality"),
    (WeatherSensor::SkyTemperature, "SkyTemperature"),
    (WeatherSensor::StarFwhm, "StarFWHM"),
    (WeatherSensor::Temperature, "Temperature"),
    (WeatherSensor::WindDirection, "WindDirection"),
    (WeatherSensor::WindGust, "WindGust"),
    (WeatherSensor::WindSpeed, "WindSpeed"),
];

pub(super) struct Weather {
    device: Device,
    sensors: Vec<(WeatherSensor, &'static str)>,
}

impl Weather {
    pub(super) fn new(device: Device) -> Self {
        Self {
            device,
            sensors: Vec::new(),
        }
    }
}

impl WeatherDriver for Weather {
    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }

    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect().await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.disconnect().await
    }

    async fn capabilities(&mut self) -> DeviceResult<WeatherCaps> {
        self.sensors.clear();
        for (sensor, member) in SENSORS {
            match self.device.read_float(member).await {
                Ok(_) => self.sensors.push((sensor, member)),
                Err(error) if error.kind == ErrorKind::NotSupported => {}
                Err(error) if value_unset(&error) => self.sensors.push((sensor, member)),
                Err(error) => return Err(error),
            }
        }
        Ok(WeatherCaps {
            sensors: self.sensors.iter().map(|(sensor, _)| *sensor).collect(),
        })
    }

    async fn status(&mut self) -> DeviceResult<WeatherStatus> {
        let mut readings = Vec::with_capacity(self.sensors.len());
        for &(sensor, member) in &self.sensors {
            let value = match self.device.read_float(member).await {
                Ok(value) => Some(value).filter(|value| value.is_finite()),
                Err(error) if value_unset(&error) => None,
                Err(error) => return Err(error),
            };
            readings.push(WeatherReading::new(sensor, value));
        }
        Ok(WeatherStatus { readings })
    }
}

fn value_unset(error: &DeviceError) -> bool {
    error
        .source
        .as_ref()
        .and_then(|source| source.downcast_ref::<AscomError>())
        .is_some_and(|error| error.raw().cast_unsigned() == 0x8004_0402)
}
