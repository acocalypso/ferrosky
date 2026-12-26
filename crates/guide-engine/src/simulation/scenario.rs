// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Simulation/SimulatorScenario.cs

//! Complete simulator scenarios and the presets.
//!
//! The C# static properties (`SimulatorScenario.GoodMount`, ...) are the associated functions
//! [`SimulatorScenario::good_mount`] and so on; each call builds a fresh value.

use std::fmt;

use super::config::{
    CameraSimConfig, MountSimConfig, PeriodicErrorTerm, SeeingLayer, SkySimConfig,
    TransparencyWindow, WindGustConfig,
};

/// One turn of the RA axis in tracking seconds (a sidereal day): the mount's stages turn a whole number of times per turn.
const AXIS_TURN_SEC: f64 = 86164.0905;

/// Complete simulator configuration. Derive variants with struct update syntax.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulatorScenario {
    /// Scenario name.
    pub name: String,
    /// The mount.
    pub mount: MountSimConfig,
    /// The sky.
    pub sky: SkySimConfig,
    /// The camera.
    pub camera: CameraSimConfig,
}

impl Default for SimulatorScenario {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            mount: MountSimConfig::default(),
            sky: SkySimConfig::default(),
            camera: CameraSimConfig::default(),
        }
    }
}

impl fmt::Display for SimulatorScenario {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.name)
    }
}

impl SimulatorScenario {
    /// A well-behaved mount: small PE, slight polar misalignment, average seeing.
    #[must_use]
    pub fn good_mount() -> Self {
        Self {
            name: "GoodMount".to_owned(),
            mount: MountSimConfig {
                periodic_error: vec![
                    PeriodicErrorTerm::new(2.0, 480.0, 0.0),
                    PeriodicErrorTerm::new(0.5, 240.0, 1.0),
                ],
                dec_drift_arcsec_per_min: 0.3,
                ra_drift_arcsec_per_min: 0.1,
                random_walk_arcsec_per_sqrt_sec: 0.02,
                ..MountSimConfig::default()
            },
            sky: SkySimConfig {
                seeing_jitter_arcsec: 0.3,
                ..SkySimConfig::default()
            },
            camera: CameraSimConfig::default(),
        }
    }

    /// Large periodic error with harmonics (cheap mount, no PEC).
    #[must_use]
    pub fn poor_periodic_error() -> Self {
        let good = Self::good_mount();
        Self {
            name: "PoorPeriodicError".to_owned(),
            mount: MountSimConfig {
                periodic_error: vec![
                    PeriodicErrorTerm::new(15.0, 480.0, 0.0),
                    PeriodicErrorTerm::new(5.0, 240.0, 0.7),
                    PeriodicErrorTerm::new(2.0, 160.0, 2.1),
                ],
                ..good.mount.clone()
            },
            ..good
        }
    }

    /// Poor seeing: large image motion and bloated stars.
    #[must_use]
    pub fn high_seeing() -> Self {
        let good = Self::good_mount();
        Self {
            name: "HighSeeing".to_owned(),
            sky: SkySimConfig {
                seeing_jitter_arcsec: 1.5,
                fwhm_arcsec: 5.5,
                seeing_common_fraction: 0.3,
                ..good.sky.clone()
            },
            ..good
        }
    }

    /// Significant Dec backlash plus a Dec drift that forces reversals.
    #[must_use]
    pub fn backlash() -> Self {
        let good = Self::good_mount();
        Self {
            name: "Backlash".to_owned(),
            mount: MountSimConfig {
                dec_backlash_arcsec: 12.0,
                dec_drift_arcsec_per_min: 1.0,
                ..good.mount.clone()
            },
            ..good
        }
    }

    /// Passing clouds: dimming, then a total loss of the stars for a while.
    #[must_use]
    pub fn clouds() -> Self {
        let good = Self::good_mount();
        Self {
            name: "Clouds".to_owned(),
            sky: SkySimConfig {
                transparency: vec![
                    TransparencyWindow::new(60.0, 120.0, 0.3, 10.0),
                    TransparencyWindow::new(200.0, 240.0, 0.0, 5.0),
                    TransparencyWindow::new(300.0, 330.0, 0.6, 5.0),
                ],
                ..good.sky.clone()
            },
            ..good
        }
    }

    /// Warm, uncooled sensor with many hot and cold pixels.
    #[must_use]
    pub fn hot_pixel_heavy() -> Self {
        let good = Self::good_mount();
        Self {
            name: "HotPixelHeavy".to_owned(),
            camera: CameraSimConfig {
                hot_pixel_count: 600,
                cold_pixel_count: 150,
                dark_current_electrons_per_sec: 2.0,
                ..good.camera.clone()
            },
            ..good
        }
    }

    /// A typical strain-wave (harmonic drive) mount, AM5 or NYX-101 class: ±18″ at 430.8 s (twice per turn of a wave
    /// generator of 861.6 s) with two harmonics, a curve that changes over a few cycles, short components at 2.9 s and
    /// 62 s, guide rate 0.9×, no Dec backlash. Variant B of docs/notes/SHORT-EXPOSURES.md §4.1; the spreads of amplitude
    /// and phase are guesses, since nobody has published them.
    #[must_use]
    pub fn harmonic_drive() -> Self {
        harmonic_drive_base(
            "HarmonicDrive",
            430.8,
            0.18,
            10.0,
            10.0,
            2.0,
            &[
                PeriodicErrorTerm::new(18.0, 430.8, 0.0),
                PeriodicErrorTerm::new(2.0, 215.4, 1.3),
                PeriodicErrorTerm::new(2.0, 143.6, 2.6),
            ],
            &[
                PeriodicErrorTerm::new(0.2, 2.9, 0.4),
                PeriodicErrorTerm::new(0.3, 62.0, 1.9),
            ],
            0.0,
            None,
        )
    }

    /// A modern belt-driven strain-wave mount, AM5N, AM7 or Wave class: ±7″ at 287.2 s (the motor pulley) and ±3″ at
    /// 430.8 s, a ratio of 1.5 that only the common 861.6 s holds; amplitude ±10 % over ten cycles. Variant A of §4.1.
    #[must_use]
    pub fn harmonic_drive_modern() -> Self {
        harmonic_drive_base(
            "HarmonicDriveModern",
            287.2,
            0.10,
            10.0,
            0.0,
            0.0,
            &[
                PeriodicErrorTerm::new(7.0, 287.2, 0.0),
                PeriodicErrorTerm::new(3.0, 430.8, 1.1),
            ],
            &[PeriodicErrorTerm::new(0.2, 2.9, 0.4)],
            0.0,
            None,
        )
    }

    /// A rough strain-wave mount, RST-135 or HEM class: ±25″ at 430.8 s with strong harmonics, amplitude ±30 % and phase
    /// ±30° from one cycle to the next, ±1.5″ at 2.4 s (from a forum report only) and ±0.3″ at 9.2 s, 4″ of Dec backlash
    /// (a belt) and wind gusts (no counterweight). Variant C of §4.1.
    #[must_use]
    pub fn harmonic_drive_rough() -> Self {
        harmonic_drive_base(
            "HarmonicDriveRough",
            430.8,
            0.30,
            1.0,
            30.0,
            1.0,
            &[
                PeriodicErrorTerm::new(25.0, 430.8, 0.0),
                PeriodicErrorTerm::new(8.0, 215.4, 1.3),
                PeriodicErrorTerm::new(3.0, 143.6, 2.6),
            ],
            &[
                PeriodicErrorTerm::new(1.5, 2.4, 0.4),
                PeriodicErrorTerm::new(0.3, 9.2, 2.2),
            ],
            4.0,
            Some(WindGustConfig::new(1.0, 2.0, 3.0)),
        )
    }

    /// `ProxiSky` `UMi20S` with a light load (FSQ106), from its guide logs (docs/notes/UMI-STRAIN-WAVE.md): ±4.5″ at
    /// 430.8 s and ±1″ at 426.6 s (the strain-wave pair, 200 and 202 per axis turn, which beat over a night), ±1.5″ at
    /// 861.6 s, the stage turning 300 times per axis turn (287.2 s) with its sharp harmonics, non-integer lines at 106.4 s
    /// and 62.5 s (RA-axis arcsec); guide rate 1×, no Dec backlash; seeing correlated over 2–3 s; an IMX662 on a 128 mm
    /// guide scope (4.67″/px). Not modelled: Dec pulses whose motion reaches the star partly a frame late, and Dec pulses
    /// acting 0.86 of the calibrated amount (a calibration here would measure the same rate).
    #[must_use]
    pub fn umi20s() -> Self {
        umi_base(
            "UMi20S",
            41.3,
            0.2,
            &[
                PeriodicErrorTerm::new(1.5, AXIS_TURN_SEC / 100.0, 0.4),
                PeriodicErrorTerm::new(4.5, AXIS_TURN_SEC / 200.0, 1.1),
                PeriodicErrorTerm::new(1.0, AXIS_TURN_SEC / 202.0, 2.9),
                PeriodicErrorTerm::new(0.5, AXIS_TURN_SEC / 400.0, 0.2),
            ],
            &[1.9, 0.8, 0.15, 0.25, 0.35],
            &[
                PeriodicErrorTerm::new(1.0, 106.4, 1.7),
                PeriodicErrorTerm::new(0.4, 62.5, 0.6),
            ],
            128.0,
            18.0,
            21.0,
            "IMX662",
        )
    }

    /// `ProxiSky` `UMi20S` with a heavy load on a long lever (Ocal H-2), from its guide logs: like [`Self::umi20s`], but the
    /// 287.2 s stage as strong as the 430.8 s line (±4″ each) with stronger harmonics and more of the 202 line (more
    /// beating); an IMX662 on a 250 mm guide scope (2.39″/px).
    #[must_use]
    pub fn umi20s_heavy() -> Self {
        umi_base(
            "UMi20SHeavy",
            39.0,
            0.3,
            &[
                PeriodicErrorTerm::new(1.5, AXIS_TURN_SEC / 100.0, 0.4),
                PeriodicErrorTerm::new(4.1, AXIS_TURN_SEC / 200.0, 1.1),
                PeriodicErrorTerm::new(1.5, AXIS_TURN_SEC / 202.0, 2.9),
                PeriodicErrorTerm::new(0.5, AXIS_TURN_SEC / 400.0, 0.2),
            ],
            &[4.0, 1.0, 0.4, 0.65, 0.4],
            &[
                PeriodicErrorTerm::new(0.75, 106.4, 1.7),
                PeriodicErrorTerm::new(0.35, 62.5, 0.6),
            ],
            250.0,
            8.0,
            20.0,
            "IMX662",
        )
    }

    /// `ProxiSky` `UMi17R` (servo in RA only, another gearbox than the 17S) with an SQA85, from its guide logs
    /// (docs/notes/UMI-STRAIN-WAVE.md): ±10.7″ at 856.5 s with its harmonics (±6″ at 428.3 s, ±1″ at 214.1 s), a stage
    /// that turns 100.6 times per axis turn, no whole number, so not geared rigidly to the axis (a belt?); the 300-per-turn
    /// stage at 287.2 s; guide rate 1×, Dec drift 0.7″/min (polar alignment ~2–3′), no Dec backlash; an IMX462 on a 190 mm
    /// guide scope (3.15″/px), guided with 1 s exposures. Not modelled: Dec pulses acting 0.71 of the calibrated amount
    /// and partly a frame late.
    #[must_use]
    pub fn umi17r() -> Self {
        umi_base(
            "UMi17R",
            38.6,
            0.7,
            &[
                PeriodicErrorTerm::new(10.7, 856.5, 0.4),
                PeriodicErrorTerm::new(6.0, 856.5 / 2.0, 1.6),
                PeriodicErrorTerm::new(0.95, 856.5 / 4.0, 2.3),
            ],
            &[2.5, 0.85, 0.6, 0.5, 0.4],
            &[
                PeriodicErrorTerm::new(0.75, 106.8, 1.7),
                PeriodicErrorTerm::new(0.4, 62.5, 0.6),
                PeriodicErrorTerm::new(0.2, 80.5, 2.0),
            ],
            190.0,
            14.0,
            20.6,
            "IMX462",
        )
    }

    /// All presets, for parameterised tests.
    #[must_use]
    pub fn presets() -> Vec<Self> {
        vec![
            Self::good_mount(),
            Self::poor_periodic_error(),
            Self::high_seeing(),
            Self::backlash(),
            Self::clouds(),
            Self::hot_pixel_heavy(),
            Self::harmonic_drive(),
            Self::umi20s(),
            Self::umi20s_heavy(),
            Self::umi17r(),
        ]
    }
}

// what the UMi presets share: the curve on the RA axis angle; the main lines change ±5 % over ten of their
// cycles, the 300-per-turn stage (fundamental and harmonics 2–5, phases from its sharp, sawtooth-like profile) and the
// non-integer lines don't; guide rate 1×; a white seeing part and two parts common to all stars on cells of 3 and 8 s, fitted
// to the measured seeing under 20 s (σ ≈ 0.45″, lag-1/2/3 autocorrelation ≈ 0.48/0.27/0.14 at 0.87 s per frame); occasional wind; an IMX662 or IMX462 guide camera (HCG read noise), its brightness set
// so the guide star's SNR is about the logged one
#[allow(
    clippy::too_many_arguments,
    reason = "1:1 port of the C# helper's parameter list"
)]
fn umi_base(
    name: &str,
    declination_deg: f64,
    dec_drift_arcsec_per_min: f64,
    main_lines: &[PeriodicErrorTerm],
    stage300: &[f64],
    other_lines: &[PeriodicErrorTerm],
    focal_length_mm: f64,
    fwhm_arcsec: f64,
    zero_point_magnitude: f64,
    camera_name: &str,
) -> SimulatorScenario {
    let good = SimulatorScenario::good_mount();
    let mut periodic_error: Vec<PeriodicErrorTerm> = main_lines
        .iter()
        .map(|t| PeriodicErrorTerm {
            amplitude_change: 0.05,
            amplitude_change_sec: 10.0 * t.period_sec,
            ..*t
        })
        .collect();
    for (k, a) in stage300.iter().enumerate() {
        let k = i32::try_from(k).unwrap_or(i32::MAX);
        periodic_error.push(PeriodicErrorTerm::new(
            *a,
            AXIS_TURN_SEC / f64::from(300 * (k + 1)),
            0.5 + 0.9 * f64::from(k),
        ));
    }
    periodic_error.extend_from_slice(other_lines);
    SimulatorScenario {
        name: name.to_owned(),
        mount: MountSimConfig {
            declination_deg,
            periodic_error,
            periodic_error_follows_axis: true,
            guide_rate_ra: 1.0,
            guide_rate_dec: 1.0,
            dec_drift_arcsec_per_min,
            wind: Some(WindGustConfig::new(0.2, 1.5, 2.0)),
            ..good.mount.clone()
        },
        sky: SkySimConfig {
            fwhm_arcsec,
            seeing_jitter_arcsec: 0.18,
            seeing_layers: vec![SeeingLayer::new(3.0, 0.3), SeeingLayer::new(8.0, 0.4)],
            ..good.sky.clone()
        },
        camera: CameraSimConfig {
            name: camera_name.to_owned(),
            sensor_width: 1920,
            sensor_height: 1080,
            pixel_size_um: 2.9,
            focal_length_mm,
            read_noise_electrons: 1.0,
            zero_point_magnitude,
            ..good.camera.clone()
        },
    }
}

// what the three strain-wave variants share: GoodMount's sky, camera, drifts and random walk, the curve on the RA axis
// angle, guide rates 0.9×; the main lines change along the gear (in cycles of the dominant period), the short
// components don't
#[allow(
    clippy::too_many_arguments,
    reason = "1:1 port of the C# helper's parameter list"
)]
fn harmonic_drive_base(
    name: &str,
    dominant_period_sec: f64,
    amplitude_change: f64,
    amplitude_cycles: f64,
    phase_change_deg: f64,
    phase_cycles: f64,
    main_lines: &[PeriodicErrorTerm],
    short_components: &[PeriodicErrorTerm],
    dec_backlash_arcsec: f64,
    wind: Option<WindGustConfig>,
) -> SimulatorScenario {
    let good = SimulatorScenario::good_mount();
    let mut periodic_error: Vec<PeriodicErrorTerm> = main_lines
        .iter()
        .map(|t| PeriodicErrorTerm {
            amplitude_change,
            amplitude_change_sec: amplitude_cycles * dominant_period_sec,
            phase_change_rad: phase_change_deg * std::f64::consts::PI / 180.0,
            phase_change_sec: phase_cycles * dominant_period_sec,
            ..*t
        })
        .collect();
    periodic_error.extend_from_slice(short_components);
    SimulatorScenario {
        name: name.to_owned(),
        mount: MountSimConfig {
            periodic_error,
            periodic_error_follows_axis: true,
            guide_rate_ra: 0.9,
            guide_rate_dec: 0.9,
            dec_backlash_arcsec,
            wind,
            ..good.mount.clone()
        },
        ..good
    }
}
