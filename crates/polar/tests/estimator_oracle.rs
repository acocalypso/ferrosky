// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/ContinuousPolarErrorEstimatorOracleTest.cs
// Ported-From: nina.plugin.polaralignment@e5afbf54d2701f2c0d5cea597d330c911ef92c2a NINA.Plugins.PolarAlignment.Test/ContinuousPolarErrorEstimatorOracleSweepTest.cs

//! Independently generated Astropy oracles for the complete observed-coordinate fit.

use ferrosky_core::{
    coords::{Epoch, Equatorial, Horizontal, Site},
    units::Angle,
};
use ferrosky_polar::math::{
    determination::{PolarError, PolarErrorDetermination},
    estimator::{ObservationContext, equatorial_for_residual, estimate},
    position::{Position, ReferenceFrame},
    refraction::RefractionParameters,
    vector3::Vector3,
};
use jiff::Timestamp;
use serde::Deserialize;

const MANIFEST: &str = include_str!("data/continuous_polar_error_estimator_oracle_sweep.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    scenario_count: usize,
    scenarios: Vec<Scenario>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Scenario {
    name: String,
    reference_time_utc: Timestamp,
    observation_time_utc: Timestamp,
    latitude_degrees: f64,
    longitude_degrees: f64,
    elevation_meters: f64,
    initial_azimuth_error_degrees: f64,
    initial_altitude_error_degrees: f64,
    residual_azimuth_error_degrees: f64,
    residual_altitude_error_degrees: f64,
    current_azimuth_degrees: f64,
    current_altitude_degrees: f64,
    minimum_scenario_altitude_degrees: f64,
    first_point: Coordinate,
    second_point: Coordinate,
    third_point: Coordinate,
    current_point: Coordinate,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Coordinate {
    right_ascension_degrees: f64,
    declination_degrees: f64,
}

impl Coordinate {
    fn at(self, at: Timestamp) -> ReferenceFrame {
        ReferenceFrame {
            coordinates: Equatorial {
                ra: Angle::from_deg(self.right_ascension_degrees),
                dec: Angle::from_deg(self.declination_degrees),
                epoch: Epoch::J2000,
            },
            at,
            dut1_s: fixture_dut1(at),
        }
    }
}

fn fixture_dut1(at: Timestamp) -> f64 {
    // The source fixture's Astropy generator used its offline IERS table. These values are
    // the corresponding lookups for the six fixed timestamps, in seconds.
    match at.to_string().as_str() {
        "2024-10-01T21:00:00Z" => 0.058_978_737_5,
        "2024-10-01T21:09:00Z" => 0.058_978_380_625,
        "2024-11-01T10:30:00Z" => 0.053_572_531_25,
        "2024-11-01T10:44:00Z" => 0.053_571_460_833_333_334,
        "2024-07-04T03:00:00Z" => -0.000_293_337_5,
        "2024-07-04T03:07:00Z" => -0.000_285_557_291_666_666_65,
        time => panic!("unexpected oracle observation time {time}"),
    }
}

const REFRACTION: RefractionParameters = RefractionParameters {
    pressure_hpa: 1005.0,
    temperature_c: 7.0,
    relative_humidity: 0.8,
    wavelength_um: 0.574,
};

fn separation(left: Horizontal, right: Horizontal) -> f64 {
    let left = Vector3::from_horizontal(left);
    let right = Vector3::from_horizontal(right);
    let cross = left.cross(right);
    Angle::from_rad(cross.x.hypot(cross.y).hypot(cross.z).atan2(left.dot(right))).arcsec()
}

fn component_delta(error: PolarError, azimuth: f64, altitude: f64) -> f64 {
    let azimuth = (error.azimuth - Angle::from_deg(azimuth))
        .wrap_pm180()
        .arcsec()
        .abs();
    let altitude = (error.altitude - Angle::from_deg(altitude)).arcsec().abs();
    azimuth.max(altitude)
}

#[derive(Debug)]
struct Diagnostic {
    initial: f64,
    forward: f64,
    inverse: f64,
    residual: f64,
    success: bool,
}

impl Scenario {
    fn diagnose(&self) -> Diagnostic {
        let site = Site {
            latitude: Angle::from_deg(self.latitude_degrees),
            longitude: Angle::from_deg(self.longitude_degrees),
            elevation_m: self.elevation_meters,
        };
        let atmosphere = REFRACTION.atmosphere();
        let reference = self.third_point.at(self.reference_time_utc);
        let frames = [self.first_point, self.second_point, self.third_point]
            .map(|point| point.at(self.reference_time_utc));
        let positions =
            frames.map(|frame| Position::from_horizontal(frame.to_horizontal(&site, atmosphere)));
        let determination =
            PolarErrorDetermination::new(reference, positions, site, REFRACTION, true, 0.0)
                .unwrap_or_else(|err| panic!("{}: {err}", self.name));
        let observed = self.current_point.at(self.observation_time_utc);
        let predicted = ReferenceFrame {
            coordinates: equatorial_for_residual(
                reference.coordinates,
                determination.initial,
                PolarError {
                    azimuth: Angle::from_deg(self.residual_azimuth_error_degrees),
                    altitude: Angle::from_deg(self.residual_altitude_error_degrees),
                },
                ObservationContext {
                    site,
                    at: observed.at,
                    dut1_s: observed.dut1_s,
                    atmosphere,
                },
            ),
            ..observed
        };
        let estimate = estimate(
            &determination,
            observed,
            atmosphere,
            PolarError {
                azimuth: Angle::from_deg(self.initial_azimuth_error_degrees * -0.5),
                altitude: Angle::from_deg(self.initial_altitude_error_degrees * 0.5),
            },
        );
        Diagnostic {
            initial: component_delta(
                determination.initial,
                self.initial_azimuth_error_degrees,
                self.initial_altitude_error_degrees,
            ),
            forward: separation(
                predicted.to_horizontal(&site, atmosphere),
                observed.to_horizontal(&site, atmosphere),
            ),
            inverse: component_delta(
                estimate.error,
                self.residual_azimuth_error_degrees,
                self.residual_altitude_error_degrees,
            ),
            residual: estimate.residual_arcsec,
            success: estimate.success,
        }
    }
}

#[test]
fn oracle_sweep_matches_the_favorable_and_high_altitude_envelopes() {
    let manifest: Manifest = serde_json::from_str(MANIFEST).unwrap();
    assert_eq!(manifest.scenario_count, 264);
    assert_eq!(manifest.scenario_count, manifest.scenarios.len());
    let mut favorable = 0;
    let mut east_west = 0;
    let mut low_altitude = 0;
    let mut near_zenith = 0;
    let mut failures = Vec::new();
    for scenario in &manifest.scenarios {
        let d = scenario.diagnose();
        let east_west_distance = [90.0, 270.0]
            .map(|azimuth| {
                Angle::from_deg(scenario.current_azimuth_degrees - azimuth)
                    .wrap_pm180()
                    .deg()
                    .abs()
            })
            .into_iter()
            .fold(f64::INFINITY, f64::min);
        let mut in_bounds = d.success;
        if scenario.minimum_scenario_altitude_degrees < 5.0 {
            low_altitude += 1;
        } else if east_west_distance <= 5.0 {
            east_west += 1;
        } else {
            favorable += 1;
            in_bounds &= d.initial < 1.0 && d.forward < 1.0 && d.inverse < 1.0 && d.residual < 0.01;
        }
        if scenario.current_altitude_degrees >= 75.0 {
            near_zenith += 1;
            in_bounds &= d.initial < 1.0 && d.forward < 0.5 && d.inverse < 1.0;
        }
        if !in_bounds {
            failures.push(format!("{}: {d:?}", scenario.name));
        }
    }
    assert!(favorable > 0 && east_west > 0 && low_altitude > 0 && near_zenith > 0);
    assert_eq!(
        failures.len(),
        0,
        "first threshold violations: {}",
        failures.into_iter().take(12).collect::<Vec<_>>().join("\n")
    );
}

struct HandPicked {
    name: &'static str,
    times: [&'static str; 2],
    site: [f64; 3],
    initial: [f64; 2],
    residual: [f64; 2],
    limits: [f64; 2],
    coordinates: [[f64; 2]; 4],
}

impl HandPicked {
    fn check(self) {
        let [first, second, third, current] = self.coordinates.map(|[ra, dec]| Coordinate {
            right_ascension_degrees: ra,
            declination_degrees: dec,
        });
        let case = Scenario {
            name: self.name.into(),
            reference_time_utc: self.times[0].parse().unwrap(),
            observation_time_utc: self.times[1].parse().unwrap(),
            latitude_degrees: self.site[0],
            longitude_degrees: self.site[1],
            elevation_meters: self.site[2],
            initial_azimuth_error_degrees: self.initial[0],
            initial_altitude_error_degrees: self.initial[1],
            residual_azimuth_error_degrees: self.residual[0],
            residual_altitude_error_degrees: self.residual[1],
            current_azimuth_degrees: 0.0,
            current_altitude_degrees: 0.0,
            minimum_scenario_altitude_degrees: 0.0,
            first_point: first,
            second_point: second,
            third_point: third,
            current_point: current,
        };
        let d = case.diagnose();
        assert!(
            d.success
                && d.initial <= 1.0
                && d.forward < self.limits[0]
                && d.inverse <= self.limits[1]
                && d.residual < self.limits[1],
            "{}: {d:?}",
            case.name,
        );
    }
}

#[test]
fn oracle_northern_mid_altitude() {
    HandPicked {
        name: "NorthMidAltitude",
        times: ["2024-10-01T21:00:00Z", "2024-10-01T21:09:00Z"],
        site: [48.0, 7.0, 250.0],
        initial: [1.2, -0.7],
        residual: [0.18, -0.11],
        limits: [0.5, 0.75],
        coordinates: [
            [89.457_144_988_533_39, 66.650_096_061_936_05],
            [60.633_822_389_068_91, 66.852_326_717_619_35],
            [31.451_557_865_645_004, 67.272_185_435_652_53],
            [30.118_925_557_317_04, 67.502_182_842_849_56],
        ],
    }
    .check();
}

#[test]
fn oracle_southern_mid_altitude() {
    HandPicked {
        name: "SouthMidAltitude",
        times: ["2024-11-01T10:30:00Z", "2024-11-01T10:44:00Z"],
        site: [-33.0, 151.0, 40.0],
        initial: [-0.9, 0.6],
        residual: [0.25, -0.15],
        limits: [0.5, 0.5],
        coordinates: [
            [243.977_815_266_799_35, -61.687_489_651_701_185],
            [274.704_745_426_559_3, -62.082_067_041_610_46],
            [305.699_347_440_086_97, -62.219_609_141_188_236],
            [306.138_713_309_595_6, -61.006_888_404_301_61],
        ],
    }
    .check();
}

#[test]
fn oracle_azimuth_wraparound() {
    HandPicked {
        name: "WrapAround",
        times: ["2024-07-04T03:00:00Z", "2024-07-04T03:07:00Z"],
        site: [30.0, -17.0, 2300.0],
        initial: [0.8, -0.4],
        residual: [-0.12, 0.09],
        limits: [0.75, 0.75],
        coordinates: [
            [8.619_258_501_145_968, 77.071_914_441_203_3],
            [339.316_276_113_886_7, 77.488_832_076_771_64],
            [308.997_296_551_635_03, 77.929_960_180_328_48],
            [306.013_494_872_912_13, 77.376_990_012_317_34],
        ],
    }
    .check();
}
