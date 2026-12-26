// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Motorized polar alignment adjuster (M15): which one, where it is connected and its settings.

use ferrosky_proto::{PolarAdjusterKind, PolarAdjusterSettings};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::validate::{Violation, check_range, push};

/// The motorized adjuster of a profile; none by default.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct PolarAdjusterProfile {
    /// Adjuster on the azimuth and altitude axes of the mount base.
    pub kind: PolarAdjusterKind,
    /// Serial port, or `host` or `host:port`.
    pub address: String,
    /// Alignment sessions use the motors while the adjuster is connected.
    pub automatic: bool,
    /// Settings of the axes; the factory settings of the adjuster when absent.
    pub settings: Option<PolarAdjusterSettings>,
}

impl Default for PolarAdjusterProfile {
    fn default() -> Self {
        Self {
            kind: PolarAdjusterKind::None,
            address: String::new(),
            automatic: true,
            settings: None,
        }
    }
}

impl PolarAdjusterProfile {
    pub(crate) fn validate(&self, p: &str, out: &mut Vec<Violation>) {
        if self.address.len() > 256 || self.address.chars().any(char::is_control) {
            push(
                out,
                &format!("{p}/address"),
                "is not a port name or network address".into(),
            );
        }
        let Some(settings) = &self.settings else {
            return;
        };
        let p = format!("{p}/settings");
        check_range(out, &p, "settleS", settings.settle_s, 0.0, 60.0);
        let aapa = &settings.aapa;
        for (name, axis, oapa, aapa) in [
            (
                "azimuth",
                &settings.azimuth,
                &settings.oapa.azimuth,
                &aapa.azimuth,
            ),
            (
                "altitude",
                &settings.altitude,
                &settings.oapa.altitude,
                &aapa.altitude,
            ),
        ] {
            let at = format!("{p}/{name}");
            // On AAPA the value only follows from the gear, and starts far below one.
            if self.kind != PolarAdjusterKind::Aapa {
                check_range(
                    out,
                    &at,
                    "stepsPerUnit",
                    axis.steps_per_unit,
                    1.0,
                    100_000.0,
                );
            }
            check_range(out, &at, "backlash", axis.backlash, 0.0, 90.0);
            if let Some(play) = axis.backlash_negative {
                check_range(out, &at, "backlashNegative", play, 0.0, 90.0);
            }
            for (family, microsteps, gear) in [
                ("oapa", oapa.microsteps, oapa.gear),
                ("aapa", aapa.microsteps, Some(aapa.gear)),
            ] {
                let at = format!("{p}/{family}/{name}");
                if !(microsteps.is_power_of_two() && microsteps <= 256) {
                    push(
                        out,
                        &format!("{at}/microsteps"),
                        "must be a power of two up to 256".into(),
                    );
                }
                if gear.is_some_and(|gear| gear.ratio <= 0.0) {
                    push(
                        out,
                        &format!("{at}/gear/ratio"),
                        "must be above zero".into(),
                    );
                }
            }
            let at = format!("{p}/oapa/{name}");
            if oapa.hold_percent > 100 {
                push(out, &format!("{at}/holdPercent"), "must be 0 to 100".into());
            }
        }
        check_range(
            out,
            &format!("{p}/oapa"),
            "moveCapArcmin",
            settings.oapa.move_cap_arcmin,
            1.0,
            300.0,
        );
        let at = format!("{p}/aapa");
        let limit = aapa.max_correction_arcmin;
        check_range(out, &at, "maxCorrectionArcmin", limit, 0.1, 120.0);
        let mlastro = &settings.mlastro;
        let at = format!("{p}/mlastro");
        for (name, value, low, high) in [
            ("fraction", mlastro.fraction, 0.05, 1.0),
            ("maxStepArcmin", mlastro.max_step_arcmin, 1.0, 600.0),
            ("overshootUpArcmin", mlastro.overshoot_up_arcmin, 0.0, 120.0),
            (
                "overshootDownArcmin",
                mlastro.overshoot_down_arcmin,
                0.0,
                120.0,
            ),
        ] {
            check_range(out, &at, name, value, low, high);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_profile_round_trips_and_fills_in_what_an_older_one_lacks() {
        let document = json!({
            "kind": "oapa",
            "address": "oapa.local:2323",
            "settings": {
                "azimuth": {"stepsPerUnit": 15.0, "speed": 1000, "backlash": 4.0},
                "altitude": {"stepsPerUnit": 14.8, "speed": 900, "reversed": true},
                "settleS": 2.0,
                "oapa": {"azimuth": {"microsteps": 32, "gear": {"ratio": 100.0, "motorSteps": 200}}},
            },
        });
        let profile: PolarAdjusterProfile = serde_json::from_value(document).unwrap();
        assert!(profile.automatic);
        let settings = profile.settings.unwrap();
        assert_eq!(settings.oapa.altitude.microsteps, 16);
        assert!((settings.oapa.move_cap_arcmin - 30.0).abs() < f64::EPSILON);
        let again = serde_json::from_value(serde_json::to_value(&profile).unwrap()).unwrap();
        assert_eq!(profile, again);
        let mut out = Vec::new();
        profile.validate("/polarAdjuster", &mut out);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn values_out_of_range_are_named() {
        let mut profile: PolarAdjusterProfile = serde_json::from_value(json!({
            "settings": {
                "azimuth": {"stepsPerUnit": 0.0, "speed": 1000},
                "altitude": {"stepsPerUnit": 1.0, "speed": 1000, "backlash": 91.0},
                "settleS": 61.0,
                "oapa": {"altitude": {"microsteps": 3}, "moveCapArcmin": 301.0},
            },
        }))
        .unwrap();
        profile.address = "COM5\n".into();
        let mut out = Vec::new();
        profile.validate("/polarAdjuster", &mut out);
        let pointers: Vec<_> = out.iter().map(|found| found.pointer.as_str()).collect();
        assert_eq!(
            pointers,
            [
                "/polarAdjuster/address",
                "/polarAdjuster/settings/settleS",
                "/polarAdjuster/settings/azimuth/stepsPerUnit",
                "/polarAdjuster/settings/altitude/backlash",
                "/polarAdjuster/settings/oapa/altitude/microsteps",
                "/polarAdjuster/settings/oapa/moveCapArcmin",
            ]
        );
    }
}
