// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Weather devices backed by web services: Open-Meteo, `OpenWeatherMap`, Weather Underground
//! and The Weather Company.
//!
//! The request and mapping rules are ported from N.I.N.A.'s weather data clients. Location
//! comes from the profile's site; API keys come from the profile and are never logged.
//! Each device fetches at most once per poll interval (at least the service's limit),
//! however often the actor polls it.

pub mod driver;
pub mod provider;
pub mod sources;

pub use driver::{Fetch, HttpFetch, WebWeather, WebWeatherSettings};
pub use provider::{BACKEND, WebWeatherConfig, WebWeatherProvider};
pub use sources::{Credentials, Site, Source};
