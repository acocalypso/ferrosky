// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Integration tests for the profile store.

#![allow(
    clippy::assert_is_empty,
    clippy::semicolon_if_nothing_returned,
    clippy::float_cmp
)]

use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::clock::{Clock, ManualClock};
use ferrosky_profile::{FitsCompression, ProfileError, ProfileStore, Settings, SiteSettings};
use serde_json::json;
use uuid::Uuid;

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new("2026-01-01T00:00:00Z".parse().unwrap()))
}

fn open(dir: &std::path::Path, c: &Arc<ManualClock>) -> ProfileStore {
    let c: Arc<dyn Clock> = c.clone();
    ProfileStore::open(dir, c).unwrap()
}

#[test]
fn defaults_equal_golden() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/golden/default_settings.json"
    );
    let actual = serde_json::to_value(Settings::default()).unwrap();
    if std::env::var_os("FERROSKY_UPDATE_GOLDEN").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&actual).unwrap() + "\n").unwrap();
    }
    let golden: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(actual, golden);
    assert!(Settings::default().validate().is_empty());
}

#[test]
fn open_creates_default_and_reopens() {
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    let list = s.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].name, "Default");
    assert!(list[0].active);
    let id = s.active().id;
    drop(s);
    let s2 = open(d.path(), &c);
    assert_eq!(s2.active().id, id);
}

#[test]
fn newest_last_used_becomes_active() {
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    let b = s.create("B", None).unwrap();
    c.advance(Duration::from_secs(10));
    s.activate(b.id).unwrap();
    let s2 = open(d.path(), &c);
    assert_eq!(s2.active().id, b.id);
}

#[test]
fn merge_patch_null_resets_option_and_reports_pointers() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    let (p, changed) = s
        .patch_settings(id, &json!({"camera": {"gain": 120, "binning": 2}}), None)
        .unwrap();
    assert_eq!(p.settings.camera.gain, Some(120));
    assert_eq!(changed, ["/camera/binning", "/camera/gain"]);
    let (p, changed) = s
        .patch_settings(id, &json!({"camera": {"gain": null}}), None)
        .unwrap();
    assert_eq!(p.settings.camera.gain, None);
    assert_eq!(changed, ["/camera/gain"]);
    let (_, changed) = s
        .patch_settings(id, &json!({"camera": {"gain": null}}), None)
        .unwrap();
    assert!(changed.is_empty());
}

#[test]
fn scheduler_weight_patch_changes_one_value() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    let (p, changed) = s
        .patch_settings(
            id,
            &json!({"scheduler": {"weights": {"stickiness": 10}}}),
            None,
        )
        .unwrap();
    assert_eq!(p.settings.scheduler.weights.stickiness, 10);
    assert_eq!(p.settings.scheduler.weights.priority, 50);
    assert_eq!(changed, ["/scheduler/weights/stickiness"]);
    let err = s
        .patch_settings(id, &json!({"scheduler": {"idleWaitMaxS": 5}}), None)
        .unwrap_err();
    assert!(
        format!("{err:?}").contains("/scheduler/idleWaitMaxS"),
        "{err:?}"
    );
}

#[test]
fn site_precondition_tracks_only_active_profile_identity_and_site() {
    let d = tempfile::tempdir().unwrap();
    let store = open(d.path(), &clock());
    let first = store.active();
    let original_tag = first.site_etag();
    let unrelated = store
        .update_settings(first.id, |settings| settings.app.polling_interval_s = 5.0)
        .unwrap();
    assert_eq!(unrelated.site_etag(), original_tag);
    assert_ne!(unrelated.settings_etag(), first.settings_etag());

    let site = SiteSettings {
        longitude_deg: 7.25,
        ..first.settings.site.clone()
    };
    let (updated, pointers) = store
        .replace_active_site(site.clone(), Some(&original_tag))
        .unwrap();
    assert_eq!(pointers, ["/site/longitudeDeg"]);
    assert_ne!(updated.site_etag(), original_tag);
    assert_eq!(updated.settings.app.polling_interval_s, 5.0);
    assert!(matches!(
        store.replace_active_site(first.settings.site.clone(), Some(&original_tag)),
        Err(ProfileError::PreconditionFailed)
    ));

    let watch = store.subscribe();
    let (unchanged, pointers) = store
        .replace_active_site(site, Some(&updated.site_etag()))
        .unwrap();
    assert_eq!(unchanged.site_etag(), updated.site_etag());
    assert!(pointers.is_empty());
    assert!(!watch.has_changed().unwrap());
}

#[test]
fn validation_failure_returns_pointers_and_leaves_store_unchanged() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    let before = s.get(id).unwrap();
    let etag = s.etag(id).unwrap();
    let err = s
        .patch_settings(
            id,
            &json!({"site": {"latitudeDeg": 123.0}, "imaging": {"nameTemplates": {"light": "{bogus}"}}}),
            None,
        )
        .unwrap_err();
    let ProfileError::Validation(v) = err else {
        panic!("expected validation error");
    };
    let ptrs: Vec<_> = v.iter().map(|x| x.pointer.as_str()).collect();
    assert!(ptrs.contains(&"/site/latitudeDeg"));
    assert!(ptrs.contains(&"/imaging/nameTemplates/light"));
    assert_eq!(s.etag(id).unwrap(), etag);
    assert_eq!(*s.get(id).unwrap(), *before);

    // Type error and unknown field are pinpointed too.
    let ProfileError::Validation(v) = s
        .patch_settings(
            id,
            &json!({"camera": {"binning": "two"}, "app": {"nope": 1}}),
            None,
        )
        .unwrap_err()
    else {
        panic!()
    };
    let ptrs: Vec<_> = v.iter().map(|x| x.pointer.as_str()).collect();
    assert_eq!(ptrs.len(), 2);
    assert!(ptrs.contains(&"/camera/binning") && ptrs.contains(&"/app/nope"));
    assert_eq!(s.etag(id).unwrap(), etag);
}

#[test]
fn if_match_mismatch_is_precondition_failed() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    let etag = s.etag(id).unwrap();
    let patch = json!({"app": {"pollingIntervalS": 2.0}});
    assert!(matches!(
        s.patch_settings(id, &patch, Some("\"deadbeef\"")),
        Err(ProfileError::PreconditionFailed)
    ));
    s.patch_settings(id, &patch, Some(&etag)).unwrap();
    // The old ETag is now stale.
    assert!(matches!(
        s.patch_settings(id, &patch, Some(&etag)),
        Err(ProfileError::PreconditionFailed)
    ));
    s.patch_settings(id, &json!({"app": {"logLevel": "debug"}}), Some("*"))
        .unwrap();
}

#[test]
fn delete_rules() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let active = s.active().id;
    assert!(matches!(s.delete(active), Err(ProfileError::Active)));
    assert!(matches!(
        s.delete(Uuid::new_v4()),
        Err(ProfileError::NotFound)
    ));
    let b = s.create("B", Some(active)).unwrap();
    assert!(d.path().join(format!("{}.json", b.id)).exists());
    s.delete(b.id).unwrap();
    assert!(!d.path().join(format!("{}.json", b.id)).exists());
    assert_eq!(s.list().len(), 1);
}

#[test]
fn bak_fallback_on_corrupt_main() {
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    let id = s.active().id;
    s.patch_settings(id, &json!({"app": {"pollingIntervalS": 3.0}}), None)
        .unwrap(); // main = v2, bak = v1
    s.patch_settings(id, &json!({"app": {"pollingIntervalS": 4.0}}), None)
        .unwrap(); // main = v3, bak = v2
    drop(s);
    std::fs::write(d.path().join(format!("{id}.json")), b"{ truncated").unwrap();
    let s2 = open(d.path(), &c);
    assert_eq!(s2.active().id, id);
    assert_eq!(s2.active().settings.app.polling_interval_s, 3.0);
}

#[test]
fn power_cut_leftover_part_file_is_harmless() {
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    let id = s.active().id;
    drop(s);
    std::fs::write(d.path().join(format!("{id}.json.part")), b"garbage").unwrap();
    let s2 = open(d.path(), &c);
    assert_eq!(s2.list().len(), 1);
    s2.update_settings(id, |s| s.app.polling_interval_s = 5.0)
        .unwrap();
}

#[test]
fn update_settings_validates() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    assert!(matches!(
        s.update_settings(id, |s| s.site.latitude_deg = 200.0),
        Err(ProfileError::Validation(_))
    ));
    s.update_settings(id, |s| s.site.name = "Roof".into())
        .unwrap();
    assert_eq!(s.active().settings.site.name, "Roof");
}

#[test]
fn subscribe_sees_active_edits_and_activation() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let mut rx = s.subscribe();
    let id = s.active().id;
    s.patch_settings(id, &json!({"app": {"logLevel": "warn"}}), None)
        .unwrap();
    assert!(rx.has_changed().unwrap());
    assert_eq!(rx.borrow_and_update().settings.app.log_level, "warn");
    let b = s.create("B", None).unwrap();
    s.patch_settings(b.id, &json!({"app": {"logLevel": "warn"}}), None)
        .unwrap();
    assert!(!rx.has_changed().unwrap());
    s.activate(b.id).unwrap();
    assert!(rx.has_changed().unwrap());
    assert_eq!(rx.borrow().id, b.id);
}

#[test]
fn json_schema_is_exported() {
    let s = ProfileStore::json_schema();
    assert_eq!(s["$schema"], "https://json-schema.org/draft/2020-12/schema");
    assert!(s["properties"]["imaging"].is_object());
    assert!(s["$defs"]["ImagingSettings"].is_object());
    assert_eq!(
        s["$defs"]["FitsCompression"]["enum"],
        json!(["none", "rice", "gzip"])
    );
    assert!(!s.to_string().contains("#/components"));
}

#[test]
fn fits_compression_defaults_and_patches() {
    for imaging in [json!({"fileFormat": "fits"}), json!({"fits": {}})] {
        let settings = serde_json::from_value::<Settings>(json!({"imaging": imaging})).unwrap();
        assert_eq!(settings.imaging.fits.compression, FitsCompression::None);
    }

    let dir = tempfile::tempdir().unwrap();
    let store = open(dir.path(), &clock());
    let id = store.active().id;
    store
        .patch_settings(
            id,
            &json!({"imaging": {"fits": {"compression": "gzip"}}}),
            None,
        )
        .unwrap();
    assert_eq!(
        store.active().settings.imaging.fits.compression,
        FitsCompression::Gzip
    );
    assert!(matches!(
        store.patch_settings(
            id,
            &json!({"imaging": {"fits": {"compression": "unsupported"}}}),
            None
        ),
        Err(ProfileError::Validation(_))
    ));
    assert_eq!(
        store.active().settings.imaging.fits.compression,
        FitsCompression::Gzip
    );
}

#[tokio::test]
async fn hundred_updates_in_debounce_window_give_one_write() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    let base = s.write_count();
    for i in 0..100 {
        s.update_settings(id, |s| {
            s.app.polling_interval_s = 1.0 + f64::from(i) / 100.0
        })
        .unwrap();
    }
    assert_eq!(
        s.write_count(),
        base,
        "nothing written inside the debounce window"
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(s.write_count(), base + 1);
    s.flush().await.unwrap();
    assert_eq!(
        s.write_count(),
        base + 1,
        "flush with nothing dirty writes nothing"
    );
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.path().join(format!("{id}.json"))).unwrap())
            .unwrap();
    assert_eq!(on_disk["settings"]["app"]["pollingIntervalS"], 1.99);
}

#[tokio::test]
async fn flush_writes_immediately() {
    let d = tempfile::tempdir().unwrap();
    let s = open(d.path(), &clock());
    let id = s.active().id;
    s.update_settings(id, |s| s.site.name = "X".into()).unwrap();
    s.flush().await.unwrap();
    let on_disk: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.path().join(format!("{id}.json"))).unwrap())
            .unwrap();
    assert_eq!(on_disk["settings"]["site"]["name"], "X");
}

#[test]
fn secret_patches_keep_clear_and_set() {
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    let id = s.active().id;
    let key = |s: &ProfileStore| {
        s.get(id)
            .unwrap()
            .settings
            .web_weather
            .clone()
            .unwrap_or_default()
    };
    s.patch_settings(
        id,
        &json!({"webWeather": {"openWeatherMapApiKey": "abc123", "weatherCompanyApiKey": "wc1"}}),
        None,
    )
    .unwrap();
    assert_eq!(key(&s).open_weather_map_api_key, "abc123");

    // Absent and placeholder keep the stored value; other members still change.
    let (_, changed) = s
        .patch_settings(
            id,
            &json!({"webWeather": {"openWeatherMapApiKey": {"set": true}, "pollIntervalS": 900.0}}),
            None,
        )
        .unwrap();
    assert_eq!(changed, ["/webWeather/pollIntervalS"]);
    assert_eq!(key(&s).open_weather_map_api_key, "abc123");
    assert_eq!(key(&s).weather_company_api_key, "wc1");

    // A full redacted document sent back unchanged changes nothing.
    let mut doc = serde_json::to_value(&s.get(id).unwrap().settings).unwrap();
    ferrosky_profile::secret::redact(&mut doc);
    assert!(!doc.to_string().contains("abc123"));
    let (_, changed) = s.patch_settings(id, &doc, None).unwrap();
    assert!(changed.is_empty());

    // Null and "" clear, a string replaces.
    s.patch_settings(
        id,
        &json!({"webWeather": {"openWeatherMapApiKey": null, "weatherCompanyApiKey": "", "weatherUndergroundApiKey": "wu-2"}}),
        None,
    )
    .unwrap();
    let w = key(&s);
    assert_eq!(w.open_weather_map_api_key, "");
    assert_eq!(w.weather_company_api_key, "");
    assert_eq!(w.weather_underground_api_key, "wu-2");

    // A placeholder for a key that was never stored stays empty.
    s.patch_settings(id, &json!({"webWeather": null}), None)
        .unwrap();
    s.patch_settings(
        id,
        &json!({"webWeather": {"openWeatherMapApiKey": {"set": true}}}),
        None,
    )
    .unwrap();
    assert_eq!(key(&s).open_weather_map_api_key, "");
}

#[cfg(unix)]
#[tokio::test]
async fn profile_files_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    s.flush().await.unwrap();
    let path = d.path().join(format!("{}.json", s.active().id));
    let mode = std::fs::metadata(path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn plugin_settings_are_stored_apart_from_the_settings_and_never_debugged() {
    let d = tempfile::tempdir().unwrap();
    let c = clock();
    let s = open(d.path(), &c);
    let id = s.active().id;
    let before = s.active().settings_etag();
    let patch = json!({"plugins": {"demo": {"key": "s3cret"}}, "site": {"latitudeDeg": 12.0}});
    // Only a caller that knows the plugin's schema can write its section.
    assert!(matches!(
        s.patch_settings(id, &patch, None),
        Err(ProfileError::Validation(_))
    ));
    assert_eq!(s.active().settings_etag(), before);
    let (p, changed) = s
        .patch_settings_with(id, &patch, Some(&before), |patch, all| {
            let values = patch["demo"].as_object().unwrap().clone();
            all.entry("demo".into()).or_default().values = values;
            Ok(())
        })
        .unwrap();
    assert!(changed.contains(&"/plugins/demo".to_owned()), "{changed:?}");
    assert!(changed.contains(&"/site/latitudeDeg".to_owned()));
    assert_ne!(p.settings_etag(), before);
    assert!(!format!("{p:?}").contains("s3cret"));
    let copy = s.create("Copy", Some(id)).unwrap();
    assert_eq!(copy.plugin_settings, p.plugin_settings);
    // A refused section changes nothing, the built-in part included.
    let refused = s.patch_settings_with(
        id,
        &json!({"plugins": {}, "site": {"latitudeDeg": 13.0}}),
        None,
        |_, all| {
            all.clear();
            Err(Vec::new())
        },
    );
    assert!(refused.is_err());
    drop(s);
    let s = open(d.path(), &c);
    let p = s.get(id).unwrap();
    assert_eq!(p.plugin_settings["demo"].values["key"], "s3cret");
    assert_eq!(p.settings.site.latitude_deg, 12.0);
}

#[test]
fn the_active_profile_is_read_without_opening_the_store() {
    let d = tempfile::tempdir().unwrap();
    assert!(ferrosky_profile::read_active(d.path()).is_none());
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    let c = clock();
    let s = open(d.path(), &c);
    let active = s.active();
    drop(s);
    let read = ferrosky_profile::read_active(d.path()).unwrap();
    assert_eq!((read.id, &read.name), (active.id, &active.name));
}
