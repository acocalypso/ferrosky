// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/Internal/CoachMapping.cs

//! Maps the Guiding Coach requests and records between the host API and the engine. Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/CoachMapping.cs`.
//!
//! In PINS the `AdvancedCoach*` DTOs are separate classes with the same property names as the
//! engine records, and `CoachMapping` copies one into the other. The Rust engine records
//! (`ferrosky_guide_engine::coach::models`) already are those DTOs (same names, same camelCase
//! JSON) and [`crate::advanced`] re-exports them, so the copies of the status, start result,
//! findings and reports are the identity. What remains is `FromDto` (an absent options object
//! means the defaults) and the C# test that the shapes agree.

use ferrosky_guide_engine::coach::models::CoachOptions;

/// C# `FromDto(AdvancedCoachOptions?)`: `None` is the default session (all steps, default
/// durations).
#[must_use]
pub fn from_dto(o: Option<CoachOptions>) -> CoachOptions {
    o.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    // Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Test/Equipment/MyGuider/Internal/CoachPluginTests.cs
    use ferrosky_guide_engine::coach::models::{CoachFinding, coach_phases, coach_step_names};
    use ferrosky_guide_engine::core::param_value::{ParamMap, ParamValue};

    use super::*;

    #[test]
    fn options_mapping_keeps_every_property() {
        let dto = CoachOptions {
            steps: vec!["Drift".into(), "Trials".into()],
            exposure_seconds: vec![1.5, 3.0],
            gains: vec![0, 120],
            frames_per_combination: 7,
            drift_seconds: 240.0,
            trial_seconds: 90.0,
            repeat_baseline: false,
            exposure_trial: true,
            allow_calibration: false,
        };
        assert_eq!(from_dto(Some(dto.clone())), dto);
        assert_eq!(from_dto(None), CoachOptions::default());
        // the wire names of PINS AdvancedCoachOptions
        let json = serde_json::to_value(&dto).unwrap();
        let keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        for k in [
            "steps",
            "exposureSeconds",
            "gains",
            "framesPerCombination",
            "driftSeconds",
            "trialSeconds",
            "repeatBaseline",
            "exposureTrial",
            "allowCalibration",
        ] {
            assert!(keys.contains(&k), "{k} in {keys:?}");
        }
    }

    #[test]
    fn parameters_keep_their_value_types() {
        let mut parameters = ParamMap::new();
        parameters.insert("arcmin".into(), 7.3.into());
        parameters.insert("decAssumed".into(), false.into());
        parameters.insert("mode".into(), "North".into());
        parameters.insert("periodSeconds".into(), ParamValue::Null);
        let finding = CoachFinding {
            id: "drift.polarAlignment".into(),
            code: "drift.polarAlignment".into(),
            step: "Drift".into(),
            severity: "warning".into(),
            parameters,
            ..CoachFinding::default()
        };
        let json = serde_json::to_value(&finding).unwrap();
        let p = &json["parameters"];
        assert_eq!(p["arcmin"], serde_json::json!(7.3));
        assert_eq!(p["decAssumed"], serde_json::json!(false));
        assert_eq!(p["mode"], serde_json::json!("North"));
        assert!(p.as_object().unwrap().contains_key("periodSeconds"));
        assert!(p["periodSeconds"].is_null());
    }

    #[test]
    fn contract_vocabularies_match_the_engine_values() {
        // C# InternalGuiderTests.Contract_vocabularies_match_the_engine_values (coach part)
        assert_eq!(
            [
                coach_phases::IDLE,
                coach_phases::RUNNING,
                coach_phases::COMPLETE,
                coach_phases::CANCELLED,
                coach_phases::FAILED
            ],
            ["Idle", "Running", "Complete", "Cancelled", "Failed"]
        );
        assert_eq!(
            coach_step_names::ALL,
            ["CameraCheck", "Drift", "MountResponse", "Trials"]
        );
    }
}
