// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A weather station driver trait.

use crate::state::{WeatherCaps, WeatherStatus};

/// Driver for a weather station.
pub trait WeatherDriver: Send + 'static {
    crate::traits::device_methods!(WeatherCaps, WeatherStatus);
}

crate::traits::common_driver!(WeatherDriver, WeatherWrap, WeatherCaps, WeatherStatus, true);
