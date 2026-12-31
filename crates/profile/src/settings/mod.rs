// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The typed settings tree.

mod alpaca;
mod app;
mod camera;
mod devices;
mod dome;
mod dome_safety;
mod equipment_hubs;
mod filters;
mod gnss;
mod guiding;
mod imaging;
mod indi;
mod planetarium;
mod polar_adjuster;
mod preview;
mod rotator;
mod scheduler;
mod site;
mod targets;
mod telescope;

pub use alpaca::normalize_alpaca_host;
pub use app::{AppSettings, LOG_LEVELS};
pub use camera::CameraDefaults;
pub use devices::{DeviceSelection, DeviceSelections};
pub use dome::DomeSettings;
pub use dome_safety::DomeSafetySettings;
pub use equipment_hubs::{HubKind, HubSettings, WEATHER_SENSORS, WebWeatherSettings};
pub use filters::FilterSettings;
pub use gnss::{GNSS_BAUD_RATES, GnssSettings, GnssSourceKind};
pub use guiding::{
    BacklashModelChoice, DecAlgorithmSettings, DecGuideModeChoice, DitherMode, DitherSettings,
    GuideAlgorithmChoice, GuidePulseOutput, GuidingSettings, GuidingSource, InternalGuiderOptions,
    NoiseReduction, Phd2Settings, RaAlgorithmSettings, RotatorTurnsGuideCamera, SettleSettings,
    WormPeriodUnit,
};
pub use imaging::{
    FileFormat, FitsCompression, FitsSettings, ImagingSettings, NameTemplates, XisfChecksum,
    XisfCompression, XisfSettings,
};
pub use indi::{IndiMode, IndiServerSettings, valid_indi_driver_id};
pub use planetarium::{PlanetariumEndpoint, PlanetariumKind, PlanetariumSettings};
pub use polar_adjuster::PolarAdjusterProfile;
pub use preview::{PreviewSettings, StretchSettings};
pub use rotator::{RotatorRange, RotatorSettings};
pub use scheduler::{SchedulerOverheads, SchedulerSettings, SchedulerWeights};
pub use site::{HorizonPoint, SiteSettings};
pub use targets::TargetFavorite;
pub use telescope::{MountSiteSync, MountTimeSync, MountType, TelescopeSettings};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, push};

/// Current settings schema version.
pub const SCHEMA_VERSION: u32 = 3;

/// All settings of one profile.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Settings {
    /// Schema version of this document.
    pub schema_version: u32,
    /// Application settings.
    pub app: AppSettings,
    /// Observing site.
    pub site: SiteSettings,
    /// GNSS receiver (M14); off by default.
    pub gnss: GnssSettings,
    /// Planetarium programs (M14); no preferred program by default.
    pub planetarium: PlanetariumSettings,
    /// Selected devices.
    pub devices: DeviceSelections,
    /// Optional INDI server selection for this equipment profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indi_server: Option<IndiServerSettings>,
    /// Additional Alpaca servers for this equipment profile.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alpaca_hosts: Vec<String>,
    /// Telescope.
    pub telescope: TelescopeSettings,
    /// Motorized polar alignment adjuster.
    pub polar_adjuster: PolarAdjusterProfile,
    /// Software dome following geometry. Supply measurements before enabling a real dome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dome: Option<DomeSettings>,
    /// Interlocks between the dome or roof, the mount and the safety monitor.
    pub dome_safety: DomeSafetySettings,
    /// Limits of the camera rotator.
    pub rotator: RotatorSettings,
    /// Web weather services: API keys (write-only secrets) and poll interval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web_weather: Option<WebWeatherSettings>,
    /// Safety, switch and weather hubs built from several devices.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hubs: Vec<HubSettings>,
    /// Main camera defaults.
    pub camera: CameraDefaults,
    /// Guide camera defaults.
    pub guide_camera: CameraDefaults,
    /// Filters.
    pub filters: Vec<FilterSettings>,
    /// Image saving.
    pub imaging: ImagingSettings,
    /// Preview rendering.
    pub preview: PreviewSettings,
    /// Targets saved by this profile.
    pub target_favorites: Vec<TargetFavorite>,
    /// Guiding (schema version 2).
    pub guiding: GuidingSettings,
    /// Autofocus sweep settings.
    pub autofocus: ferrosky_autofocus::run::RunOptions,
    /// Night scheduler preferences (S1).
    pub scheduler: SchedulerSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            app: AppSettings::default(),
            site: SiteSettings::default(),
            gnss: GnssSettings::default(),
            planetarium: PlanetariumSettings::default(),
            devices: DeviceSelections::default(),
            indi_server: None,
            alpaca_hosts: Vec::new(),
            telescope: TelescopeSettings::default(),
            polar_adjuster: PolarAdjusterProfile::default(),
            dome: None,
            dome_safety: DomeSafetySettings::default(),
            rotator: RotatorSettings::default(),
            web_weather: None,
            hubs: Vec::new(),
            camera: CameraDefaults::default(),
            guide_camera: CameraDefaults::default(),
            filters: Vec::new(),
            imaging: ImagingSettings::default(),
            preview: PreviewSettings::default(),
            target_favorites: Vec::new(),
            guiding: GuidingSettings::default(),
            autofocus: ferrosky_autofocus::run::RunOptions::default(),
            scheduler: SchedulerSettings::default(),
        }
    }
}

impl Settings {
    /// Check all cross-field and range rules. Empty = valid.
    #[must_use]
    pub fn validate(&self) -> Vec<Violation> {
        let mut out = Vec::new();
        if self.schema_version != SCHEMA_VERSION {
            push(
                &mut out,
                "/schemaVersion",
                format!("must be {SCHEMA_VERSION}"),
            );
        }
        self.app.validate("/app", &mut out);
        self.site.validate("/site", &mut out);
        self.gnss.validate("/gnss", &mut out);
        self.planetarium.validate("/planetarium", &mut out);
        if let Some(server) = &self.indi_server {
            server.validate(&mut out);
        }
        alpaca::validate(&self.alpaca_hosts, &mut out);
        self.telescope.validate("/telescope", &mut out);
        self.polar_adjuster.validate("/polarAdjuster", &mut out);
        if let Some(dome) = &self.dome {
            dome.validate("/dome", &mut out);
        }
        if let Some(weather) = &self.web_weather {
            weather.validate("/webWeather", &mut out);
        }
        equipment_hubs::validate_hubs(&self.hubs, &mut out);
        self.dome_safety.validate("/domeSafety", &mut out);
        self.rotator.validate("/rotator", &mut out);
        self.camera.validate("/camera", &mut out);
        self.guide_camera.validate("/guideCamera", &mut out);
        filters::validate_all(&self.filters, "/filters", &mut out);
        self.imaging.validate("/imaging", &mut out);
        self.preview.validate("/preview", &mut out);
        targets::validate_all(&self.target_favorites, &mut out);
        self.guiding.validate("/guiding", &mut out);
        if let Err(error) = self.autofocus.validate() {
            push(
                &mut out,
                &format!("/autofocus/{}", error.field),
                error.message.into(),
            );
        }
        self.scheduler.validate("/scheduler", &mut out);
        out
    }
}
