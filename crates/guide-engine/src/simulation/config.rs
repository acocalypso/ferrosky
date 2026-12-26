// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/SimulatorConfig.cs

//! Configuration records of the simulator: sky offsets, the mount, the sky and the camera.
//!
//! The C# records are immutable and derived with `with`; here every config is `Clone` and has a
//! `Default` with the C# defaults, so a variant is `Config { field: x, ..base.clone() }`.

use std::fmt;
use std::ops::{Add, Mul, Sub};

use crate::core::PierSide;
use crate::core::sidereal;

/// An offset on the sky in arcseconds, measured along great circles: `ra` is positive
/// towards East (increasing right ascension, already multiplied by cos(dec)), `dec` is
/// positive towards North.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SkyOffset {
    /// East offset, arcsec.
    pub ra: f64,
    /// North offset, arcsec.
    pub dec: f64,
}

impl SkyOffset {
    /// The zero offset.
    pub const ZERO: Self = Self { ra: 0.0, dec: 0.0 };

    /// An offset of `ra` arcsec East and `dec` arcsec North.
    #[must_use]
    pub const fn new(ra: f64, dec: f64) -> Self {
        Self { ra, dec }
    }

    /// Length of the offset, arcsec.
    #[must_use]
    pub fn magnitude(&self) -> f64 {
        (self.ra * self.ra + self.dec * self.dec).sqrt()
    }
}

impl Add for SkyOffset {
    type Output = Self;

    fn add(self, b: Self) -> Self {
        Self::new(self.ra + b.ra, self.dec + b.dec)
    }
}

impl Sub for SkyOffset {
    type Output = Self;

    fn sub(self, b: Self) -> Self {
        Self::new(self.ra - b.ra, self.dec - b.dec)
    }
}

impl Mul<f64> for SkyOffset {
    type Output = Self;

    fn mul(self, f: f64) -> Self {
        Self::new(self.ra * f, self.dec * f)
    }
}

impl fmt::Display for SkyOffset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(RA {:.3}\", Dec {:.3}\")", self.ra, self.dec)
    }
}

/// One periodic error harmonic of the RA drive: `A·sin(2π·t/P + φ)`, optionally with an amplitude and a phase that
/// change slowly along the gear (a strain-wave gear's curve changes from cycle to cycle).
///
/// The changes are smooth random curves over the same time as the sine (the RA axis angle with
/// [`MountSimConfig::periodic_error_follows_axis`]): values drawn evenly within ± the given size at knots
/// `amplitude_change_sec` or `phase_change_sec` apart, hashed from [`MountSimConfig::seed`],
/// the term's position in the list and the knot, and joined by a smoothstep. So the same gear angle gives the same curve
/// again, and the curve stays within the bounds. Size 0 (the default) leaves the term a plain sine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeriodicErrorTerm {
    /// Semi-amplitude (half of peak-to-peak) in arcsec of RA axis angle, i.e. on the sky at dec 0.
    pub amplitude_arcsec: f64,
    /// Period in seconds (worm period for the fundamental).
    pub period_sec: f64,
    /// Phase at t = 0 in radians.
    pub phase_rad: f64,
    /// The amplitude changes by up to ± this fraction (0.1 = ±10 %).
    pub amplitude_change: f64,
    /// Distance of the amplitude's knots in seconds; about the time over which it changes.
    pub amplitude_change_sec: f64,
    /// The phase changes by up to ± this many radians.
    pub phase_change_rad: f64,
    /// Distance of the phase's knots in seconds.
    pub phase_change_sec: f64,
}

impl PeriodicErrorTerm {
    /// A plain sine term (no slow changes).
    #[must_use]
    pub const fn new(amplitude_arcsec: f64, period_sec: f64, phase_rad: f64) -> Self {
        Self {
            amplitude_arcsec,
            period_sec,
            phase_rad,
            amplitude_change: 0.0,
            amplitude_change_sec: 0.0,
            phase_change_rad: 0.0,
            phase_change_sec: 0.0,
        }
    }
}

/// Random wind gusts: Poisson arrivals, each a half-sine bump in a random direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindGustConfig {
    /// Mean arrival rate.
    pub gusts_per_minute: f64,
    /// Peak displacement of a full-strength gust (each gust draws 50..100 %).
    pub amplitude_arcsec: f64,
    /// Duration of one gust.
    pub duration_sec: f64,
}

impl WindGustConfig {
    /// A wind configuration.
    #[must_use]
    pub const fn new(gusts_per_minute: f64, amplitude_arcsec: f64, duration_sec: f64) -> Self {
        Self {
            gusts_per_minute,
            amplitude_arcsec,
            duration_sec,
        }
    }
}

/// Configuration of the simulated mount and its tracking errors. All angles in arcsec on the sky unless noted.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::struct_excessive_bools, reason = "1:1 port of the C# record")]
pub struct MountSimConfig {
    /// Display name.
    pub name: String,
    /// Declination, degrees.
    pub declination_deg: f64,
    /// Right ascension, hours.
    pub right_ascension_hours: f64,
    /// Initial pier side. The camera orientation is defined for [`PierSide::East`] (and Unknown);
    /// on [`PierSide::West`] the image is rotated by 180°.
    pub pier_side: PierSide,
    /// RA guide rate as a multiple of sidereal.
    pub guide_rate_ra: f64,
    /// Dec guide rate as a multiple of sidereal.
    pub guide_rate_dec: f64,
    /// Whether RA and Dec pulses may run at the same time.
    pub supports_simultaneous_pulses: bool,
    /// RA periodic error harmonics (RA axis angle; the on-sky effect is scaled by cos(dec)).
    pub periodic_error: Vec<PeriodicErrorTerm>,
    /// Constant RA drift on the sky, arcsec per minute (positive = pointing drifts East).
    pub ra_drift_arcsec_per_min: f64,
    /// Constant Dec drift (polar misalignment), arcsec per minute (positive = pointing drifts North).
    pub dec_drift_arcsec_per_min: f64,
    /// Change of the Dec drift per hour (arcsec per minute per hour): the drift of a polar misalignment changes with the
    /// hour angle and can reverse. The drift at t seconds is `dec_drift_arcsec_per_min` + this · t / 3600.
    pub dec_drift_change_per_hour: f64,
    /// Random-walk tracking noise per axis, arcsec per sqrt(second).
    pub random_walk_arcsec_per_sqrt_sec: f64,
    /// Wind gusts, if any.
    pub wind: Option<WindGustConfig>,
    /// Dec gear backlash dead band (arcsec) taken up on every Dec reversal.
    pub dec_backlash_arcsec: f64,
    /// The first `ra_stiction_ms` of every RA pulse produce no motion.
    pub ra_stiction_ms: f64,
    /// The first `dec_stiction_ms` of every Dec pulse produce no motion (before any backlash take-up).
    pub dec_stiction_ms: f64,
    /// Speed factor of West pulses (asymmetric guide rates: gear mesh, balance); 1 = nominal.
    pub ra_west_efficiency: f64,
    /// Speed factor of East pulses.
    pub ra_east_efficiency: f64,
    /// Speed factor of North pulses (motor direction).
    pub dec_north_efficiency: f64,
    /// Speed factor of South pulses (motor direction).
    pub dec_south_efficiency: f64,
    /// When true (typical GEM behaviour, matching PHD2's default of not flipping Dec calibration), a North
    /// pulse moves the pointing South on the sky while on [`PierSide::West`], so that together
    /// with the 180° image rotation the star moves in the same sensor direction on both pier sides.
    pub dec_guide_reversed_on_west_pier: bool,
    /// When true the periodic error follows the RA axis angle, as on a real mount: its phase is the hour angle
    /// (sidereal time − true right ascension, plus 12 h on the West pier side) in tracking seconds, so it jumps with slews
    /// and flips and stands still while tracking is off. False (default): it runs with time, as in the existing scenarios.
    pub periodic_error_follows_axis: bool,
    /// Local sidereal time at t = 0 in hours; `None` = `right_ascension_hours` (the target on the meridian).
    pub sidereal_time_at_start_hours: Option<f64>,
    /// Seed for random walk and wind gusts.
    pub seed: i32,
}

impl Default for MountSimConfig {
    fn default() -> Self {
        Self {
            name: "Simulated mount".to_owned(),
            declination_deg: 20.0,
            right_ascension_hours: 6.0,
            pier_side: PierSide::East,
            guide_rate_ra: 0.5,
            guide_rate_dec: 0.5,
            supports_simultaneous_pulses: false,
            periodic_error: Vec::new(),
            ra_drift_arcsec_per_min: 0.0,
            dec_drift_arcsec_per_min: 0.0,
            dec_drift_change_per_hour: 0.0,
            random_walk_arcsec_per_sqrt_sec: 0.0,
            wind: None,
            dec_backlash_arcsec: 0.0,
            ra_stiction_ms: 0.0,
            dec_stiction_ms: 0.0,
            ra_west_efficiency: 1.0,
            ra_east_efficiency: 1.0,
            dec_north_efficiency: 1.0,
            dec_south_efficiency: 1.0,
            dec_guide_reversed_on_west_pier: true,
            periodic_error_follows_axis: false,
            sidereal_time_at_start_hours: None,
            seed: 1,
        }
    }
}

impl MountSimConfig {
    /// The dead band as pulse time at the Dec guide rate (ms): what a backlash measurement should find.
    #[must_use]
    pub fn dec_backlash_ms(&self) -> f64 {
        if self.guide_rate_dec > 0.0 {
            self.dec_backlash_arcsec / (self.guide_rate_dec * sidereal::ARCSEC_PER_SECOND) * 1000.0
        } else {
            0.0
        }
    }
}

/// A star at a fixed sky position relative to the nominal field centre.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimStar {
    /// Offset East of the field centre (great circle).
    pub east_arcsec: f64,
    /// Offset North of the field centre.
    pub north_arcsec: f64,
    /// Instrumental magnitude; flux via [`CameraSimConfig::zero_point_magnitude`].
    pub magnitude: f64,
}

impl SimStar {
    /// A star at the given offsets and magnitude.
    #[must_use]
    pub const fn new(east_arcsec: f64, north_arcsec: f64, magnitude: f64) -> Self {
        Self {
            east_arcsec,
            north_arcsec,
            magnitude,
        }
    }
}

/// Transparency change (clouds) between two times, with optional linear ramps at both ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransparencyWindow {
    /// Start, seconds.
    pub start_sec: f64,
    /// End, seconds.
    pub end_sec: f64,
    /// Transmission (0..1) inside the window.
    pub transmission: f64,
    /// Length of the linear ramps at both ends, seconds.
    pub ramp_sec: f64,
}

impl TransparencyWindow {
    /// A window; `ramp_sec` 0 gives hard edges.
    #[must_use]
    pub const fn new(start_sec: f64, end_sec: f64, transmission: f64, ramp_sec: f64) -> Self {
        Self {
            start_sec,
            end_sec,
            transmission,
            ramp_sec,
        }
    }
}

/// One layer of slow seeing ([`SkySimConfig::seeing_layers`]): all stars move together by a value that is
/// constant within cells of `cell_sec` and independent from cell to cell.
///
/// Common to all stars, a simplification on the safe side for multi-star guiding: motion this slow comes from
/// turbulence on scales of the wind speed times the cell, tens of metres, which in the ground layer the light of all
/// guide stars crosses together and in a layer at 5 km still largely (a 10′ field there is 15 m wide).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeeingLayer {
    /// Length of a cell in seconds.
    pub cell_sec: f64,
    /// Standard deviation per axis of a cell's displacement, arcsec.
    pub sigma_arcsec: f64,
}

impl SeeingLayer {
    /// A layer.
    #[must_use]
    pub const fn new(cell_sec: f64, sigma_arcsec: f64) -> Self {
        Self {
            cell_sec,
            sigma_arcsec,
        }
    }
}

/// Star flux forced to zero between two times (star lost). `star_index` `None` = all stars.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StarOcclusion {
    /// Start, seconds.
    pub start_sec: f64,
    /// End, seconds.
    pub end_sec: f64,
    /// The occluded star, or `None` for all.
    pub star_index: Option<i32>,
}

impl StarOcclusion {
    /// An occlusion.
    #[must_use]
    pub const fn new(start_sec: f64, end_sec: f64, star_index: Option<i32>) -> Self {
        Self {
            start_sec,
            end_sec,
            star_index,
        }
    }
}

/// Configuration of the sky: star field, atmosphere (seeing, transparency).
#[derive(Debug, Clone, PartialEq)]
pub struct SkySimConfig {
    /// Explicit star list; when `None` a random field is generated from the fields below.
    pub stars: Option<Vec<SimStar>>,
    /// Number of stars of a generated field.
    pub random_star_count: i32,
    /// Brightest magnitude of a generated field.
    pub brightest_magnitude: f64,
    /// Faintest magnitude of a generated field.
    pub faintest_magnitude: f64,
    /// Seed of a generated field.
    pub star_field_seed: i32,
    /// Star FWHM (seeing + optics) in arcsec, Moffat profile.
    pub fwhm_arcsec: f64,
    /// Moffat beta.
    pub moffat_beta: f64,
    /// Seeing-induced image motion: standard deviation per axis (arcsec) of the mean star position over a
    /// 1 s exposure. Longer exposures average down as 1/sqrt(T) (for T ≫ coherence time).
    pub seeing_jitter_arcsec: f64,
    /// Coherence time of the seeing image motion in ms.
    pub seeing_coherence_ms: f64,
    /// Fraction of the seeing motion variance common to all stars (1 = fully correlated field).
    pub seeing_common_fraction: f64,
    /// Seed of the seeing.
    pub seeing_seed: i32,
    /// Slow seeing on top of the fast motion above: layers of image motion that is constant within cells of seconds, so
    /// successive frames are correlated (the tilt spectrum falls only as f^(−2/3) at low frequencies; Conan, Rousset and
    /// Madec 1995, JOSA A 12, 1559). Empty (the default): only the fast motion.
    pub seeing_layers: Vec<SeeingLayer>,
    /// Transparency windows (clouds).
    pub transparency: Vec<TransparencyWindow>,
    /// Star occlusions.
    pub occlusions: Vec<StarOcclusion>,
}

impl Default for SkySimConfig {
    fn default() -> Self {
        Self {
            stars: None,
            random_star_count: 25,
            brightest_magnitude: 8.0,
            faintest_magnitude: 12.5,
            star_field_seed: 42,
            fwhm_arcsec: 3.5,
            moffat_beta: 3.0,
            seeing_jitter_arcsec: 0.4,
            seeing_coherence_ms: 50.0,
            seeing_common_fraction: 0.5,
            seeing_seed: 7,
            seeing_layers: Vec::new(),
            transparency: Vec::new(),
            occlusions: Vec::new(),
        }
    }
}

/// Configuration of the simulated guide camera and optics.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraSimConfig {
    /// Display name.
    pub name: String,
    /// Sensor width, unbinned pixels.
    pub sensor_width: i32,
    /// Sensor height, unbinned pixels.
    pub sensor_height: i32,
    /// Pixel size, µm.
    pub pixel_size_um: f64,
    /// Focal length, mm.
    pub focal_length_mm: f64,
    /// Angle of the +RA (East) direction on the sensor, degrees from +x towards +y, for pier side East.
    pub camera_angle_deg: f64,
    /// Mirror image (odd parity): the North direction is flipped relative to East.
    pub mirrored: bool,
    /// Conversion gain in electrons per ADU at gain 0 (see `gain_units_per_decade`).
    pub gain_electrons_per_adu: f64,
    /// Lowest gain setting (native units) reported through the gain range.
    pub gain_min: i32,
    /// Highest gain setting reported through the gain range.
    pub gain_max: i32,
    /// Gain used until a capture request asks for another one.
    pub default_gain: i32,
    /// Gain units per factor 10 of amplification: electrons per ADU = `gain_electrons_per_adu` /
    /// 10^(gain / `gain_units_per_decade`). With the defaults gain 100 amplifies 10×. Read noise (electrons) does not change.
    pub gain_units_per_decade: f64,
    /// Read noise, electrons.
    pub read_noise_electrons: f64,
    /// Dark current per unbinned pixel, electrons per second.
    pub dark_current_electrons_per_sec: f64,
    /// Sky background per unbinned pixel, electrons per second.
    pub sky_background_electrons_per_sec: f64,
    /// Bias / offset level in ADU.
    pub bias_adu: f64,
    /// Saturation level in ADU (clamped to 2^`bits_per_pixel` − 1).
    pub max_adu: u16,
    /// Bits per pixel.
    pub bits_per_pixel: i32,
    /// Largest binning.
    pub max_binning: i32,
    /// Magnitude producing 1 electron per second.
    pub zero_point_magnitude: f64,
    /// Number of hot pixels.
    pub hot_pixel_count: i32,
    /// Number of cold pixels.
    pub cold_pixel_count: i32,
    /// Seed of the defect pattern.
    pub defect_seed: i32,
    /// Seed of the noise.
    pub noise_seed: i32,
    /// Download time after the exposure, ms.
    pub download_ms: f64,
    /// Probability that an exposure fails (error after the exposure time).
    pub exposure_failure_probability: f64,
    /// Probability that an exposure times out (error after exposure + `timeout_ms`).
    pub exposure_timeout_probability: f64,
    /// Time a timed-out exposure takes beyond its exposure, ms.
    pub timeout_ms: f64,
    /// PSF sub-pixel sampling per axis; 0 = automatic (3 when FWHM < 2.5 px, else 1).
    pub psf_oversampling: i32,
    /// Maximum number of PSF copies used to integrate motion (seeing, mount) over an exposure.
    pub max_motion_sub_samples: i32,
}

impl Default for CameraSimConfig {
    fn default() -> Self {
        Self {
            name: "Simulator".to_owned(),
            sensor_width: 1936,
            sensor_height: 1216,
            pixel_size_um: 5.86,
            focal_length_mm: 800.0,
            camera_angle_deg: 30.0,
            mirrored: false,
            gain_electrons_per_adu: 1.0,
            gain_min: 0,
            gain_max: 100,
            default_gain: 0,
            gain_units_per_decade: 100.0,
            read_noise_electrons: 3.5,
            dark_current_electrons_per_sec: 0.05,
            sky_background_electrons_per_sec: 20.0,
            bias_adu: 200.0,
            max_adu: 65535,
            bits_per_pixel: 16,
            max_binning: 4,
            zero_point_magnitude: 20.0,
            hot_pixel_count: 20,
            cold_pixel_count: 5,
            defect_seed: 1234,
            noise_seed: 99,
            download_ms: 100.0,
            exposure_failure_probability: 0.0,
            exposure_timeout_probability: 0.0,
            timeout_ms: 5000.0,
            psf_oversampling: 0,
            max_motion_sub_samples: 8,
        }
    }
}

impl CameraSimConfig {
    /// Unbinned image scale in arcsec/px.
    #[must_use]
    pub fn pixel_scale(&self) -> f64 {
        206.265 * self.pixel_size_um / self.focal_length_mm
    }
}
