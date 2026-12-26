// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: https://github.com/isbeorn/nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Equipment/Equipment/MyWeatherData/WeatherDataHub.cs

//! Weather hub: one set of readings merged from several weather devices.
//!
//! As in N.I.N.A., members may connect partially (at least one must) and a sensor can be
//! bound to one member. Beyond N.I.N.A., unbound sensors are taken from the first member in
//! configuration order that has a value, so the member order is the priority.

use std::sync::Arc;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{
    AnyHandle, DeviceProperty, WeatherCaps, WeatherDriver, WeatherReading, WeatherSensor,
    WeatherStatus,
};

use crate::config::HubConfig;
use crate::members::{MemberOpener, Members};

/// Weather hub driver.
pub struct WeatherHub {
    members: Members,
    sources: Vec<(WeatherSensor, String)>,
}

impl WeatherHub {
    /// Hub for `config` opening members with `opener`.
    pub fn new(config: &HubConfig, opener: Arc<dyn MemberOpener>) -> Self {
        Self {
            members: Members::new(config.kind, &config.members, opener),
            sources: config.sensor_sources.clone(),
        }
    }

    fn sensors(&self) -> Vec<WeatherSensor> {
        let mut sensors: Vec<WeatherSensor> = Vec::new();
        for (_, handle) in self.members.iter() {
            let caps = handle
                .and_then(AnyHandle::as_weather)
                .and_then(|weather| weather.state().capabilities);
            for sensor in caps.map_or_default(|caps| caps.sensors) {
                if !sensors.contains(&sensor) {
                    sensors.push(sensor);
                }
            }
        }
        sensors
    }

    fn merged(&self) -> Vec<WeatherReading> {
        let statuses: Vec<(&str, Option<WeatherStatus>)> = self
            .members
            .iter()
            .map(|(id, handle)| {
                let status = handle
                    .and_then(AnyHandle::as_weather)
                    .and_then(|weather| weather.state().status);
                (id, status)
            })
            .collect();
        let value = |status: &WeatherStatus, sensor| {
            status
                .readings
                .iter()
                .find(|reading| reading.sensor == sensor)
                .and_then(|reading| reading.value)
        };
        self.sensors()
            .into_iter()
            .map(|sensor| {
                let bound = self
                    .sources
                    .iter()
                    .find(|(s, _)| *s == sensor)
                    .map(|(_, member)| member.as_str());
                let reading = statuses
                    .iter()
                    .filter(|(id, _)| bound.is_none_or(|member| member == *id))
                    .find_map(|(_, status)| status.as_ref().and_then(|s| value(s, sensor)));
                WeatherReading::new(sensor, reading)
            })
            .collect()
    }
}

impl WeatherDriver for WeatherHub {
    async fn connect(&mut self) -> DeviceResult<()> {
        self.members.connect(true).await
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.members.close().await;
        Ok(())
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<WeatherCaps>> + Send {
        std::future::ready(Ok(WeatherCaps {
            sensors: self.sensors(),
        }))
    }

    fn status(&mut self) -> impl Future<Output = DeviceResult<WeatherStatus>> + Send {
        let result = if self.members.iter().any(|(_, handle)| handle.is_some()) {
            Ok(WeatherStatus {
                readings: self.merged(),
            })
        } else {
            Err(DeviceError::new(
                ErrorKind::Driver,
                "no weather hub member is connected",
            ))
        };
        std::future::ready(result)
    }

    fn properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send {
        std::future::ready(Ok(self.members.properties(|handle| {
            match handle.as_weather().and_then(|w| w.state().status) {
                Some(status) => format!("{} readings", status.readings.len()),
                None => "no readings".to_owned(),
            }
        })))
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::CancellationToken;
    use ferrosky_core::kind::DeviceKind;
    use ferrosky_equipment::{ActorCtx, DeviceDescriptor, WeatherHandle, spawn_weather};

    use super::*;
    use crate::members::testing::{Probes, eventually};

    fn spawn(hub: WeatherHub) -> WeatherHandle {
        let kind = DeviceKind::Weather;
        let mut ctx = ActorCtx::new(
            kind,
            DeviceDescriptor::new("hub:wx", "Weather", "hub", kind),
        );
        ctx.poll_interval = std::time::Duration::from_millis(20);
        spawn_weather(hub, ctx)
    }

    fn reading(handle: &WeatherHandle, sensor: WeatherSensor) -> Option<f64> {
        handle
            .state()
            .status?
            .readings
            .into_iter()
            .find(|r| r.sensor == sensor)?
            .value
    }

    #[tokio::test]
    async fn merges_by_priority_and_binding_with_partial_connect() {
        use WeatherSensor as S;
        let probes = Probes::default();
        let station = probes.add("station");
        let web = probes.add("web");
        *station.readings.lock() = vec![(S::Temperature, Some(4.0)), (S::CloudCover, None)];
        *web.readings.lock() = vec![
            (S::Temperature, Some(6.0)),
            (S::CloudCover, Some(80.0)),
            (S::Humidity, Some(90.0)),
        ];
        let config = HubConfig {
            id: "wx".into(),
            name: "Weather".into(),
            kind: DeviceKind::Weather,
            members: vec!["station".into(), "web".into(), "missing".into()],
            safety_rule: crate::SafetyRule::AllSafe,
            sensor_sources: vec![(S::Humidity, "station".into())],
        };
        let handle = spawn(WeatherHub::new(&config, Arc::new(probes)));
        handle.connect(&CancellationToken::new()).await.unwrap();
        let caps = handle.state().capabilities.unwrap();
        assert_eq!(caps.sensors, [S::Temperature, S::CloudCover, S::Humidity]);
        eventually(|| reading(&handle, S::Temperature) == Some(4.0)).await;
        // The station has no cloud value: the next member supplies it.
        assert_eq!(reading(&handle, S::CloudCover), Some(80.0));
        // Humidity is bound to the station, which has none.
        assert_eq!(reading(&handle, S::Humidity), None);
        // The station goes away: its sensors fall back to the web source.
        *station.fail_status.lock() = true;
        eventually(|| reading(&handle, S::Temperature) == Some(6.0)).await;
        let props = handle.properties().await.unwrap();
        assert!(props[2].value.as_str().unwrap().contains("not found"));
    }
}
