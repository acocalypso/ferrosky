// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Alpaca safety and weather devices.

use crate::device::Device;
use ferrosky_ascom_model::AscomError;
use ferrosky_core::error::{DeviceResult, ErrorKind};
use ferrosky_equipment::{
    SafetyMonitorCaps, SafetyMonitorDriver, SafetyMonitorStatus, WeatherCaps, WeatherDriver,
    WeatherReading, WeatherSensor, WeatherStatus, properties::DeviceProperty,
};
use serde_json::{Map, Value};

pub(super) struct SafetyMonitor(Device);

impl SafetyMonitor {
    pub(super) fn new(device: Device) -> Self {
        Self(device)
    }
}

impl SafetyMonitorDriver for SafetyMonitor {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.0.connect(true).await
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.0.connect(false).await
    }
    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<SafetyMonitorCaps>> + Send {
        std::future::ready(Ok(SafetyMonitorCaps))
    }
    async fn status(&mut self) -> DeviceResult<SafetyMonitorStatus> {
        Ok(SafetyMonitorStatus {
            safe: Some(self.0.read("issafe").await?),
        })
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.0.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.0.set_properties(values).await
    }
}

const SENSORS: [(WeatherSensor, &str); 13] = [
    (WeatherSensor::CloudCover, "cloudcover"),
    (WeatherSensor::DewPoint, "dewpoint"),
    (WeatherSensor::Humidity, "humidity"),
    (WeatherSensor::Pressure, "pressure"),
    (WeatherSensor::RainRate, "rainrate"),
    (WeatherSensor::SkyBrightness, "skybrightness"),
    (WeatherSensor::SkyQuality, "skyquality"),
    (WeatherSensor::SkyTemperature, "skytemperature"),
    (WeatherSensor::StarFwhm, "starfwhm"),
    (WeatherSensor::Temperature, "temperature"),
    (WeatherSensor::WindDirection, "winddirection"),
    (WeatherSensor::WindGust, "windgust"),
    (WeatherSensor::WindSpeed, "windspeed"),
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
    async fn connect(&mut self) -> DeviceResult<()> {
        self.device.connect(true).await
    }
    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.device.connect(false).await
    }
    async fn capabilities(&mut self) -> DeviceResult<WeatherCaps> {
        self.sensors.clear();
        for (sensor, member) in SENSORS {
            match self.device.read::<f64>(member).await {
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
            let value = match self.device.read::<f64>(member).await {
                Ok(value) => Some(value),
                Err(error) if value_unset(&error) => None,
                Err(error) => return Err(error),
            };
            readings.push(WeatherReading::new(sensor, value));
        }
        Ok(WeatherStatus { readings })
    }

    async fn properties(&mut self) -> DeviceResult<Vec<DeviceProperty>> {
        self.device.properties().await
    }

    async fn set_properties(&mut self, values: Map<String, Value>) -> DeviceResult<()> {
        self.device.set_properties(values).await
    }
}

fn value_unset(error: &ferrosky_core::error::DeviceError) -> bool {
    error
        .source
        .as_ref()
        .and_then(|source| source.downcast_ref::<AscomError>())
        .is_some_and(|error| error.raw() == 0x402)
}
