// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Read-only weather and safety monitor cards for Rig.

use super::device_card;
use crate::theme::components::{Banner, Readout, ReadoutState, Severity};
use crate::ui_preferences::Language;
use eframe::egui;
use ferrosky_proto::{SafetyMonitorStateDto, WeatherSensorDto, WeatherStateDto, WeatherUnitDto};

/// Show the readings provided by the weather station.
pub(super) fn weather(ui: &mut egui::Ui, state: Option<&WeatherStateDto>, language: Language) {
    device_card(ui, state, language, |ui, _, status| {
        if status.readings.is_empty() {
            ui.label(language.t("devices-no-weather-readings-yet"));
        }
        ui.horizontal_wrapped(|ui| {
            for reading in &status.readings {
                let label = sensor_label(reading.sensor, language);
                if let Some(value) = reading.value.filter(|value| value.is_finite()) {
                    ui.add(
                        Readout::new(label, &language.decimal(value, 1))
                            .unit(unit_label(reading.unit)),
                    );
                } else {
                    ui.add(
                        Readout::new(label, language.t("devices-unavailable"))
                            .state(ReadoutState::Stale),
                    );
                }
            }
        });
    });
}

/// Show the current safety indication.
pub(super) fn safety(ui: &mut egui::Ui, state: Option<&SafetyMonitorStateDto>, language: Language) {
    device_card(ui, state, language, |ui, _, status| {
        let (severity, message) = match status.safe {
            Some(true) => (Severity::Success, language.t("devices-safe")),
            Some(false) => (Severity::Danger, language.t("devices-unsafe")),
            None => (
                Severity::Warning,
                language.t("devices-safety-status-unknown"),
            ),
        };
        Banner::new(severity, message).show(ui);
    });
}

fn sensor_label(sensor: WeatherSensorDto, language: Language) -> &'static str {
    match sensor {
        WeatherSensorDto::CloudCover => language.t("devices-cloud-cover"),
        WeatherSensorDto::DewPoint => language.t("devices-dew-point"),
        WeatherSensorDto::Humidity => language.t("devices-humidity"),
        WeatherSensorDto::Pressure => language.t("devices-pressure"),
        WeatherSensorDto::RainRate => language.t("devices-rain-rate"),
        WeatherSensorDto::SkyBrightness => language.t("devices-sky-brightness"),
        WeatherSensorDto::SkyQuality => language.t("devices-sky-quality"),
        WeatherSensorDto::SkyTemperature => language.t("devices-sky-temperature"),
        WeatherSensorDto::StarFwhm => language.t("devices-star-fwhm"),
        WeatherSensorDto::Temperature => language.t("devices-temperature"),
        WeatherSensorDto::WindDirection => language.t("devices-wind-direction"),
        WeatherSensorDto::WindGust => language.t("devices-wind-gust"),
        WeatherSensorDto::WindSpeed => language.t("devices-wind-speed"),
    }
}

fn unit_label(unit: WeatherUnitDto) -> &'static str {
    match unit {
        WeatherUnitDto::Percent => "%",
        WeatherUnitDto::Celsius => "°C",
        WeatherUnitDto::Hectopascal => "hPa",
        WeatherUnitDto::MillimeterPerHour => "mm/h",
        WeatherUnitDto::Lux => "lx",
        WeatherUnitDto::MagnitudePerSquareArcsecond => "mag/arcsec²",
        WeatherUnitDto::Arcsecond => "arcsec",
        WeatherUnitDto::Degree => "°",
        WeatherUnitDto::MeterPerSecond => "m/s",
    }
}
