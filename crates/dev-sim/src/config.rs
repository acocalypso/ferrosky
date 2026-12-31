// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Simulator configuration (`sim` section of the daemon config).

use serde::{Deserialize, Serialize};

pub(crate) const MAX_POLAR_ERROR_ARCMIN: f64 = 600.0;

fn polar_error_arcmin<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = f64::deserialize(deserializer)?;
    if !(-MAX_POLAR_ERROR_ARCMIN..=MAX_POLAR_ERROR_ARCMIN).contains(&value) {
        return Err(serde::de::Error::custom(
            "simulator polar error must be within ±600 arcminutes",
        ));
    }
    Ok(value)
}

/// Observing site.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SiteCfg {
    /// Latitude, degrees north.
    pub latitude_deg: f64,
    /// Longitude, degrees east.
    pub longitude_deg: f64,
    /// Elevation in metres.
    pub elevation_m: f64,
}

impl Default for SiteCfg {
    fn default() -> Self {
        Self {
            latitude_deg: 49.8,
            longitude_deg: 15.5,
            elevation_m: 400.0,
        }
    }
}

/// One simulated sensor with its optics.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct CameraCfg {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Pixel size in micrometres.
    pub pixel_size_um: f64,
    /// ADC bit depth (8..=16).
    pub bit_depth: u8,
    /// RGGB colour sensor instead of monochrome.
    pub color: bool,
    /// Maximum binning.
    pub max_bin: u8,
    /// Read noise in electrons.
    pub read_noise_e: f64,
    /// Dark current at 0 degrees C in electrons per pixel per second.
    pub dark_current_e_s: f64,
    /// Full well in electrons (sets e-/ADU at gain 0).
    pub full_well_e: f64,
    /// Focal length of the optics in front of this sensor, millimetres.
    pub focal_length_mm: f64,
    /// Aperture in millimetres.
    pub aperture_mm: f64,
    /// Blur of the optics in unbinned pixels (FWHM), added to the seeing.
    pub blur_px: f64,
    /// Camera rotation on the sky in degrees.
    pub rotation_deg: f64,
    /// Ambient temperature in degrees C.
    pub ambient_c: f64,
    /// Maximum cooling below ambient.
    pub max_delta_c: f64,
    /// Temperature change rate in degrees per second.
    pub cooling_rate_c_s: f64,
    /// Report a mechanical shutter; omit for the default (cooled main cameras have one).
    pub mechanical_shutter: Option<bool>,
    /// Light of the flat panel in red, green and blue as a colour camera sees it, 1 = nominal.
    pub panel_color: [f32; 3],
}

impl Default for CameraCfg {
    fn default() -> Self {
        Self {
            width: 6248,
            height: 4176,
            pixel_size_um: 3.76,
            bit_depth: 16,
            color: false,
            max_bin: 4,
            read_noise_e: 1.6,
            dark_current_e_s: 0.002,
            full_well_e: 50_000.0,
            focal_length_mm: 800.0,
            aperture_mm: 80.0,
            blur_px: 0.0,
            rotation_deg: 0.0,
            ambient_c: 20.0,
            max_delta_c: 35.0,
            cooling_rate_c_s: 2.0,
            mechanical_shutter: None,
            panel_color: [1.0; 3],
        }
    }
}

impl CameraCfg {
    /// Default guide camera: 1280x960, 12 bit, 200 mm guide scope.
    #[must_use]
    pub fn guide_default() -> Self {
        Self {
            width: 1280,
            height: 960,
            pixel_size_um: 3.75,
            bit_depth: 12,
            max_bin: 2,
            read_noise_e: 2.5,
            dark_current_e_s: 0.05,
            full_well_e: 10_000.0,
            focal_length_mm: 200.0,
            aperture_mm: 50.0,
            // A guide scope has wide pixels and simple optics: about 2.5 pixels per star.
            blur_px: 2.4,
            ..Self::default()
        }
    }

    /// Plate scale in arcseconds per unbinned pixel.
    #[must_use]
    pub fn scale_arcsec_px(&self) -> f64 {
        206.264_806 * self.pixel_size_um / self.focal_length_mm
    }
}

/// Sky and seeing model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SkyCfg {
    /// Catalogue density in stars per square degree down to the limiting magnitude.
    pub star_density_per_sq_deg: f64,
    /// Faintest catalogue magnitude.
    pub limiting_mag: f64,
    /// Sky background in electrons per square arcsecond per second (80 mm aperture).
    pub sky_e_per_arcsec2_s: f64,
    /// Seeing FWHM in arcseconds.
    pub seeing_fwhm_arcsec: f64,
    /// Extra FWHM in arcseconds per focuser step away from best focus.
    pub defocus_arcsec_per_step: f64,
    /// Exponential change of the sky background per second since the simulator started, for
    /// twilight: negative darkens (dusk), positive brightens (dawn). Default 0 (constant).
    pub sky_change_per_s: f64,
}

impl Default for SkyCfg {
    fn default() -> Self {
        Self {
            star_density_per_sq_deg: 1500.0,
            limiting_mag: 17.5,
            sky_e_per_arcsec2_s: 0.5,
            seeing_fwhm_arcsec: 2.5,
            defocus_arcsec_per_step: 0.01,
            sky_change_per_s: 0.0,
        }
    }
}

/// Mount model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct MountCfg {
    /// Slew rate in degrees per second.
    pub slew_rate_deg_s: f64,
    /// Seconds a meridian flip takes.
    pub flip_seconds: f64,
    /// Initial pointing, J2000 right ascension in degrees (default: M31).
    pub initial_ra_deg: f64,
    /// Initial pointing, J2000 declination in degrees.
    pub initial_dec_deg: f64,
    /// Pointing-model error until the first sync: reported minus true right ascension, in
    /// arcseconds of RA (default 0).
    pub pointing_error_ra_arcsec: f64,
    /// Reported minus true declination until the first sync, in arcseconds (default 0).
    pub pointing_error_dec_arcsec: f64,
    /// The mount does not know where it points and refuses to slew until the first sync.
    pub unsynced: bool,
    /// Initial polar-axis azimuth error in arcminutes, east-positive about the selected pole.
    #[serde(deserialize_with = "polar_error_arcmin")]
    pub polar_azimuth_error_arcmin: f64,
    /// Initial polar-axis altitude error in arcminutes, higher-positive in the north and
    /// lower-positive in the south, matching TPPA.
    #[serde(deserialize_with = "polar_error_arcmin")]
    pub polar_altitude_error_arcmin: f64,
    /// Lean of the base towards east in arcminutes. The altitude error is the lean towards south.
    #[serde(deserialize_with = "polar_error_arcmin")]
    pub east_lean_arcmin: f64,
    /// The mount moves in altitude and azimuth: it says so, has no pier side, and the picture
    /// turns while it tracks.
    pub alt_azimuth: bool,
    /// The mount takes a tracking rate offset (default true).
    pub tracking_offset: bool,
    /// The mount takes guide pulses (default true).
    pub pulse_guiding: bool,
    /// Every attempt to park fails, as with a mount that lost its position.
    pub park_fails: bool,
    /// The daemon may only read this mount, as in a group whose leader owns it.
    pub read_only: bool,
}

impl Default for MountCfg {
    fn default() -> Self {
        Self {
            slew_rate_deg_s: 8.0,
            flip_seconds: 3.0,
            initial_ra_deg: 10.684,
            initial_dec_deg: 41.269,
            pointing_error_ra_arcsec: 0.0,
            pointing_error_dec_arcsec: 0.0,
            unsynced: false,
            polar_azimuth_error_arcmin: 0.0,
            polar_altitude_error_arcmin: 0.0,
            east_lean_arcmin: 0.0,
            alt_azimuth: false,
            tracking_offset: true,
            pulse_guiding: true,
            park_fails: false,
            read_only: false,
        }
    }
}

/// Dome model.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct DomeCfg {
    /// A roof that rolls off instead of a rotating dome: it only opens and closes, and parking
    /// closes it.
    pub roll_off_roof: bool,
}

/// Focuser model.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct FocuserCfg {
    /// Maximum position.
    pub max_step: i32,
    /// Speed in steps per second.
    pub speed_steps_s: f64,
    /// Position of best focus (with a filter offset of 0).
    pub best_focus: i32,
    /// Initial position.
    pub initial_position: i32,
}

impl Default for FocuserCfg {
    fn default() -> Self {
        Self {
            max_step: 100_000,
            speed_steps_s: 2000.0,
            best_focus: 50_000,
            initial_position: 50_000,
        }
    }
}

/// One filter slot.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct FilterCfg {
    /// Slot name.
    pub name: String,
    /// Focus offset relative to the reference filter, steps.
    pub focus_offset: i32,
    /// Response to the red, green and blue content of a star (the mean star colour is 1:1:1).
    pub response: [f32; 3],
}

impl Default for FilterCfg {
    fn default() -> Self {
        Self {
            name: "L".into(),
            focus_offset: 0,
            response: [1.0 / 3.0; 3],
        }
    }
}

fn default_filters() -> Vec<FilterCfg> {
    let f = |n: &str, o: i32, r: [f32; 3]| FilterCfg {
        name: n.into(),
        focus_offset: o,
        response: r,
    };
    vec![
        f("L", 0, [1.0 / 3.0; 3]),
        f("R", 20, [0.45, 0.04, 0.0]),
        f("G", 10, [0.02, 0.45, 0.04]),
        f("B", -10, [0.0, 0.05, 0.45]),
        f("Ha", 30, [0.08, 0.0, 0.0]),
        f("OIII", -20, [0.0, 0.05, 0.03]),
        f("SII", 35, [0.06, 0.0, 0.0]),
    ]
}

/// Safety monitor behaviour.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SafetyCfg {
    /// The monitor reports unsafe while this file exists, so tests can toggle it across
    /// processes without a new API.
    #[serde(alias = "unsafe_flag_file")]
    pub unsafe_flag_file: Option<std::path::PathBuf>,
}

/// Whole simulator configuration. Every field has a default, so `{}` is valid.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct SimConfig {
    /// Seed of the synthetic sky and noise.
    pub seed: u64,
    /// Observing site.
    pub site: SiteCfg,
    /// Main camera.
    pub camera: CameraCfg,
    /// Guide camera.
    pub guide_camera: CameraCfg,
    /// Sky model.
    pub sky: SkyCfg,
    /// Mount.
    pub mount: MountCfg,
    /// Dome.
    pub dome: DomeCfg,
    /// Focuser.
    pub focuser: FocuserCfg,
    /// Filter wheel slots.
    pub filters: Vec<FilterCfg>,
    /// Seconds a filter change takes.
    pub filter_change_seconds: f64,
    /// Safety monitor.
    pub safety: SafetyCfg,
}

impl Default for SimConfig {
    fn default() -> Self {
        Self {
            seed: 1,
            site: SiteCfg::default(),
            camera: CameraCfg::default(),
            guide_camera: CameraCfg::guide_default(),
            sky: SkyCfg::default(),
            mount: MountCfg::default(),
            dome: DomeCfg::default(),
            focuser: FocuserCfg::default(),
            filters: default_filters(),
            filter_change_seconds: 0.5,
            safety: SafetyCfg::default(),
        }
    }
}

impl SimConfig {
    /// Parse the `sim` config value; `Null` gives the defaults.
    ///
    /// # Errors
    /// Unknown or mistyped fields.
    pub fn from_value(v: &serde_json::Value) -> Result<Self, serde_json::Error> {
        if v.is_null() {
            return Ok(Self::default());
        }
        serde_json::from_value(v.clone())
    }
}
