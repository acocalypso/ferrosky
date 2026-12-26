// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Schema migrations: a registry of `schemaVersion n -> n + 1` steps.

use serde_json::Value;

use crate::settings::SCHEMA_VERSION;

/// One migration step: upgrades a settings document from `from` to `from + 1`.
pub struct Migration {
    /// Source version.
    pub from: u32,
    /// Transformation applied to the settings JSON (the version field is bumped by the runner).
    pub apply: fn(&mut Value),
}

/// Built-in migrations.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        from: 1,
        apply: v1_to_v2,
    },
    Migration {
        from: 2,
        apply: v2_to_v3,
    },
];

/// Version 2 (M5) adds the `guiding` section. Version 1 documents cannot contain it
/// (unknown fields are rejected), so the step inserts an empty section that deserializes to the
/// defaults and keeps an existing one untouched.
fn v1_to_v2(settings: &mut Value) {
    if let Some(obj) = settings.as_object_mut() {
        obj.entry("guiding")
            .or_insert_with(|| Value::Object(serde_json::Map::new()));
    }
}

/// Version 3 (M7) adds the Predictive options (correction pace, periodic error, worm), the
/// backlash and pulse models, live hints and the incident recorder; they arrive through the serde
/// defaults. The M5 placeholder algorithms (RA Hysteresis, Dec `ResistSwitch`) become Predictive,
/// the PINS default, but only while they still equal the placeholder: any other stored choice
/// stays.
fn v2_to_v3(settings: &mut Value) {
    let Some(internal) = settings
        .get_mut("guiding")
        .and_then(|g| g.get_mut("internal"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    for (axis, placeholder) in [("ra", "hysteresis"), ("dec", "resistSwitch")] {
        let Some(obj) = internal.get_mut(axis).and_then(Value::as_object_mut) else {
            continue;
        };
        if obj.get("algorithm").and_then(Value::as_str) == Some(placeholder) {
            obj.insert("algorithm".into(), Value::from("predictive"));
        }
    }
}

/// Migrate `settings` (JSON) to [`SCHEMA_VERSION`] with the built-in registry.
pub fn migrate_settings(settings: &mut Value) -> Result<(), String> {
    migrate_with(settings, MIGRATIONS, SCHEMA_VERSION)
}

/// Migrate `settings` to `target` using `migrations`. A missing version counts as 0.
pub fn migrate_with(
    settings: &mut Value,
    migrations: &[Migration],
    target: u32,
) -> Result<(), String> {
    let Some(obj) = settings.as_object() else {
        return Err("settings must be a JSON object".into());
    };
    let mut v = match obj.get("schemaVersion") {
        None => 0,
        Some(x) => x
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("schemaVersion must be an unsigned integer")?,
    };
    if v > target {
        return Err(format!(
            "settings schema version {v} is newer than supported {target}"
        ));
    }
    while v < target {
        let m = migrations
            .iter()
            .find(|m| m.from == v)
            .ok_or_else(|| format!("no migration from schema version {v}"))?;
        (m.apply)(settings);
        v += 1;
        settings["schemaVersion"] = Value::from(v);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn v0_to_v1(v: &mut Value) {
        if let Some(old) = v.as_object_mut().and_then(|o| o.remove("poll")) {
            v["app"] = json!({ "pollingIntervalS": old });
        }
    }

    #[test]
    fn fake_v0_migrates() {
        let mut s = json!({ "poll": 2.5 });
        migrate_with(
            &mut s,
            &[Migration {
                from: 0,
                apply: v0_to_v1,
            }],
            1,
        )
        .unwrap();
        assert_eq!(
            s,
            json!({ "schemaVersion": 1, "app": { "pollingIntervalS": 2.5 } })
        );
    }

    #[test]
    fn gaps_and_future_versions_fail() {
        assert!(migrate_with(&mut json!({}), &[], 1).is_err());
        assert!(migrate_with(&mut json!({"schemaVersion": 3}), &[], 1).is_err());
        migrate_settings(&mut json!({"schemaVersion": 3})).unwrap();
    }

    #[test]
    fn v1_gains_the_guiding_section() {
        let mut s = json!({"schemaVersion": 1, "app": {"logLevel": "info"}});
        migrate_settings(&mut s).unwrap();
        assert_eq!(s["schemaVersion"], SCHEMA_VERSION);
        assert_eq!(s["guiding"], json!({}));
        let typed: crate::Settings = serde_json::from_value(s).unwrap();
        assert_eq!(typed.guiding, crate::settings::GuidingSettings::default());
        assert_eq!(typed.validate(), Vec::new());

        let mut kept = json!({"schemaVersion": 1, "guiding": {"source": "phd2"}});
        migrate_settings(&mut kept).unwrap();
        assert_eq!(kept["guiding"]["source"], "phd2");
    }

    #[test]
    fn v2_placeholder_algorithms_become_predictive() {
        use crate::settings::GuideAlgorithmChoice::Predictive;
        let mut s = json!({"schemaVersion": 2, "guiding": {"internal": {
            "ra": {"algorithm": "hysteresis", "aggression": 0.6},
            "dec": {"algorithm": "resistSwitch"}
        }}});
        migrate_settings(&mut s).unwrap();
        assert_eq!(s["schemaVersion"], 3);
        let typed: crate::Settings = serde_json::from_value(s).unwrap();
        assert_eq!(typed.guiding.internal.ra.algorithm, Predictive);
        assert_eq!(typed.guiding.internal.dec.algorithm, Predictive);
        assert!((typed.guiding.internal.ra.aggression - 0.6).abs() < f64::EPSILON);
        assert!(typed.guiding.internal.pulse_model);
        assert_eq!(typed.validate(), Vec::new());
    }

    #[test]
    fn v2_other_choices_stay() {
        use crate::settings::GuideAlgorithmChoice::{Lowpass2, None as NoAlgo};
        let mut s = json!({"schemaVersion": 2, "guiding": {"internal": {
            "ra": {"algorithm": "lowpass2"},
            "dec": {"algorithm": "none"}
        }}});
        migrate_settings(&mut s).unwrap();
        let typed: crate::Settings = serde_json::from_value(s).unwrap();
        assert_eq!(typed.guiding.internal.ra.algorithm, Lowpass2);
        assert_eq!(typed.guiding.internal.dec.algorithm, NoAlgo);

        // a Dec Hysteresis and an RA ResistSwitch-free document without guiding also migrate
        let mut s = json!({"schemaVersion": 2, "guiding": {"internal": {
            "dec": {"algorithm": "hysteresis"}}}});
        migrate_settings(&mut s).unwrap();
        assert_eq!(s["guiding"]["internal"]["dec"]["algorithm"], "hysteresis");
        let mut s = json!({"schemaVersion": 2});
        migrate_settings(&mut s).unwrap();
        assert_eq!(s["schemaVersion"], 3);
    }

    #[test]
    fn v2_to_v3_keeps_a_non_placeholder_dec_and_ra_pairing() {
        use crate::settings::GuideAlgorithmChoice::{Hysteresis, Predictive};
        // Dec Hysteresis is a deliberate choice (the placeholder is ResistSwitch) and stays;
        // an RA already on Predictive stays too.
        let mut s = json!({"schemaVersion": 2, "guiding": {"internal": {
            "ra": {"algorithm": "predictive"},
            "dec": {"algorithm": "hysteresis"}
        }}});
        migrate_settings(&mut s).unwrap();
        let typed: crate::Settings = serde_json::from_value(s).unwrap();
        assert_eq!(typed.guiding.internal.ra.algorithm, Predictive);
        assert_eq!(typed.guiding.internal.dec.algorithm, Hysteresis);
    }
}
