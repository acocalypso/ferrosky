// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Incidents/IncidentStoreTests.cs

//! Port of `Incidents/IncidentStoreTests.cs`.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use ferrosky_guide_engine::Time;
use ferrosky_guide_engine::core::directions::{GuideDirection, PierSide};
use ferrosky_guide_engine::core::guide_point::GuidePoint;
use ferrosky_guide_engine::core::hardware::MountSnapshot;
use ferrosky_guide_engine::core::param_value::{ParamMap, ParamValue};
use ferrosky_guide_engine::guiding::events::StarInfo;
use ferrosky_guide_engine::guiding::guide_errors::GuideErrorCode;
use ferrosky_guide_engine::guiding::state::GuiderState;
use ferrosky_guide_engine::incidents::{
    Incident, IncidentCause, IncidentContext, IncidentDiagnosis, IncidentEndReason,
    IncidentEvidence, IncidentFrameRecord, IncidentFramesOmitted, IncidentImage, IncidentImageKind,
    IncidentKind, IncidentMarker, IncidentMarkerType, IncidentStore, IncidentStoreOptions,
    IncidentStoreUsage, IncidentTags, IncidentTrigger,
};

const MB: i64 = IncidentStoreOptions::MB;

fn t0() -> Time {
    "2026-09-26T02:13:00Z".parse().unwrap()
}

fn add_secs(t: Time, s: i64) -> Time {
    t + jiff::SignedDuration::from_secs(s)
}

fn add_min(t: Time, m: i64) -> Time {
    add_secs(t, 60 * m)
}

/// A fresh temporary folder (not created), removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self(
            std::env::temp_dir().join(format!("pins-incidents-{}-{nanos}-{n}", std::process::id())),
        )
    }

    fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn store(dir: &TempDir, o: IncidentStoreOptions) -> IncidentStore {
    IncidentStore::new(dir.path(), o, None)
}

fn opts() -> IncidentStoreOptions {
    IncidentStoreOptions::default()
}

fn deleted_log(store: &IncidentStore) -> Arc<Mutex<Vec<String>>> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let l = Arc::clone(&log);
    store.on_deleted(Arc::new(move |id: &str| {
        l.lock().unwrap().push(id.to_owned());
    }));
    log
}

fn dir_size(p: &Path) -> i64 {
    std::fs::read_dir(p)
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_file())
        .map(|e| i64::try_from(e.metadata().unwrap().len()).unwrap())
        .sum()
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one upstream round-trip checks the same incident and its image index"
)]
fn round_trip_keeps_the_record_the_images_and_their_flags() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    let saved = Arc::new(Mutex::new(Vec::<Incident>::new()));
    let s2 = Arc::clone(&saved);
    store.on_saved(Arc::new(move |s: &Incident| {
        s2.lock().unwrap().push(s.clone());
    }));
    let id = store.reserve_id(t0(), IncidentKind::StarLost);
    assert_eq!(id, "20260926-021300-StarLost");

    let mut incident = sample(&id, t0(), 3);
    incident.diagnosis = Some(IncidentDiagnosis {
        cause: IncidentCause::Clouds,
        message: "Likely clouds".into(),
        parameters: params(&[("dropPercent", 80.0.into()), ("axis", "ra".into())]),
        evidence: vec![IncidentEvidence {
            code: "starsFaded".into(),
            message: "Stars faded".into(),
            parameters: params(&[("stars", 5.0.into()), ("ok", true.into())]),
            frame: Some(2),
        }],
    });
    let images = vec![
        image(1, IncidentImageKind::Context, 16, 8, 4, 0, 0, 0),
        image(2, IncidentImageKind::Context, 16, 8, 4, 0, 0, 0),
        image(2, IncidentImageKind::Crop, 31, 31, 1, 0, 40, 12),
        image(2, IncidentImageKind::Crop, 31, 31, 1, 3, 7, 9),
        image(2, IncidentImageKind::Key, 64, 32, 1, 0, 0, 0),
    ];

    let summary = store.save(incident.clone(), &images).unwrap();

    assert_eq!(summary.frames, []);
    assert_eq!(summary.frame_count, 3);
    let on_disk = dir_size(&dir.path().join(&id));
    assert!(
        (summary.size_bytes - on_disk).abs() <= 64,
        "all files are counted: {} vs {on_disk}",
        summary.size_bytes
    );
    {
        let saved = saved.lock().unwrap();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].id, id);
    }
    let list = store.list();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].kind, IncidentKind::StarLost);
    assert_eq!(
        store.usage(),
        IncidentStoreUsage {
            bytes: summary.size_bytes,
            count: 1,
            simulator_bytes: 0,
            simulator_count: 0
        }
    );

    let back = store.get(&id).unwrap();
    assert_eq!(back.frames.len(), 3);
    assert_eq!(
        back.frames[0],
        IncidentFrameRecord {
            has_context: true,
            ..incident.frames[0].clone()
        }
    );
    let flags: Vec<_> = back
        .frames
        .iter()
        .map(|f| (f.has_context, f.has_key, f.crops))
        .collect();
    assert_eq!(
        flags,
        vec![(true, false, 0), (true, true, 2), (false, false, 0)]
    );
    assert_eq!(back.triggers, incident.triggers);
    assert_eq!(back.markers, incident.markers);
    assert_eq!(back.tags, incident.tags);
    assert_eq!(back.context.earlier_spikes, incident.context.earlier_spikes);
    let d = back.diagnosis.as_ref().unwrap();
    assert_eq!(d.cause, IncidentCause::Clouds);
    assert_eq!(d.parameters["dropPercent"], ParamValue::Double(80.0));
    assert_eq!(d.parameters["axis"], ParamValue::String("ra".into()));
    assert_eq!(d.evidence[0].parameters["ok"], ParamValue::Bool(true));

    let json = std::fs::read_to_string(dir.path().join(&id).join("incident.json")).unwrap();
    assert!(
        json.contains("\"StarLost\"")
            && json.contains("\"Recovered\"")
            && json.contains("\"Clouds\""),
        "enums are stored as strings"
    );

    let context = store
        .read_image(&id, IncidentImageKind::Context, 2)
        .unwrap();
    assert_eq!(context.pixels, images[1].pixels);
    assert_eq!(context.binning, 4);
    assert_eq!(
        store
            .read_image(&id, IncidentImageKind::Key, 2)
            .unwrap()
            .pixels,
        images[4].pixels
    );
    assert!(store.read_image(&id, IncidentImageKind::Key, 1).is_none());
    let crops = store.read_crops(&id, 2);
    let pos: Vec<_> = crops.iter().map(|c| (c.star, c.x0, c.y0)).collect();
    assert_eq!(pos, vec![(0, 40, 12), (3, 7, 9)]);
    assert_eq!(crops[1].pixels, images[3].pixels);
    assert_eq!(store.read_crops(&id, 1), []);

    // the FITS files stand alone: HDUs with the documented keywords
    let hdus = read_fits(&std::fs::read(dir.path().join(&id).join("crops.fits")).unwrap());
    assert_eq!(hdus.len(), 2);
    let h = &hdus[1].0;
    assert_eq!(h["FRAME"], "2");
    assert_eq!(h["KIND"], "crop");
    assert_eq!(h["STAR"], "3");
    assert_eq!(h["X0"], "7");
    assert_eq!(h["EXPTIME"], "2");
    assert_eq!(h["NOISERED"], "None");
    assert!(h.contains_key("DATE-OBS"));
    assert_eq!(hdus[1].1, images[3].pixels);
}

#[test]
fn zip_holds_the_files_the_extras_and_a_readme() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    let id = store.reserve_id(t0(), IncidentKind::Spike);
    store
        .save(
            sample(&id, t0(), 2),
            &[
                image(1, IncidentImageKind::Context, 8, 8, 1, 0, 0, 0),
                image(1, IncidentImageKind::Key, 12, 10, 1, 0, 0, 0),
            ],
        )
        .unwrap();

    // a write-only sink without seeking, like an HTTP response body
    let mut written: Vec<u8> = Vec::new();
    let extras = [
        ("settings.json".to_owned(), "{}".to_owned()),
        ("guide-log.txt".to_owned(), "line".to_owned()),
        ("../evil.txt".to_owned(), "x".to_owned()),
    ];
    assert!(store.write_zip(&id, &mut written, &extras));

    let mut zip = zip::ZipArchive::new(Cursor::new(written)).unwrap();
    let mut names: Vec<String> = zip.file_names().map(|n| n.unwrap().into_owned()).collect();
    names.sort();
    let mut expected = vec![
        "incident.json",
        "context.fits",
        "key.fits",
        "settings.json",
        "guide-log.txt",
        "evil.txt",
        "README.txt",
    ];
    expected.sort_unstable();
    assert_eq!(names, expected);
    {
        let mut copy = Vec::new();
        zip.by_name("key.fits")
            .unwrap()
            .read_to_end(&mut copy)
            .unwrap();
        assert_eq!(
            copy,
            std::fs::read(dir.path().join(&id).join("key.fits")).unwrap()
        );
    }

    let mut readme = String::new();
    zip.by_name("README.txt")
        .unwrap()
        .read_to_string(&mut readme)
        .unwrap();
    assert!(readme.contains(&id) && readme.contains("context.fits") && readme.contains("DATE-OBS"));
    let mut sink = Vec::new();
    assert!(!store.write_zip("20000101-000000-Nope", &mut sink, &[]));
}

#[test]
fn rotation_deletes_the_oldest_incidents_that_are_not_kept() {
    let dir = TempDir::new();
    let store = store(
        &dir,
        IncidentStoreOptions {
            budget_bytes: 3 * MB,
            ..opts()
        },
    );
    let deleted = deleted_log(&store);
    let mut ids = Vec::new();
    for i in 0..3 {
        let id = store.reserve_id(add_min(t0(), i), IncidentKind::StarLost);
        store
            .save(
                sample(&id, add_min(t0(), i), 2),
                &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
            )
            .unwrap();
        ids.push(id);
    }

    assert_eq!(store.list().len(), 2, "each is ~1 MB and the budget 3 MB");
    assert_eq!(*deleted.lock().unwrap(), vec![ids[0].clone()]);
    assert!(store.set_kept(&ids[1], true).unwrap().kept);

    let next = store.reserve_id(add_min(t0(), 10), IncidentKind::Runaway);
    store
        .save(
            sample(&next, add_min(t0(), 10), 2),
            &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
        )
        .unwrap();
    assert_eq!(
        *deleted.lock().unwrap(),
        vec![ids[0].clone(), ids[2].clone()]
    );
    let list: Vec<_> = store.list().into_iter().map(|s| s.id).collect();
    assert_eq!(list, vec![next, ids[1].clone()]);
    assert!(
        store.get(&ids[1]).unwrap().kept,
        "the flag survives in the summary"
    );
}

#[test]
fn only_kept_incidents_left_saves_without_images() {
    let dir = TempDir::new();
    let store = store(
        &dir,
        IncidentStoreOptions {
            budget_bytes: 3 * MB,
            ..opts()
        },
    );
    for i in 0..2 {
        let id = store.reserve_id(add_min(t0(), i), IncidentKind::StarLost);
        store
            .save(
                sample(&id, add_min(t0(), i), 2),
                &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
            )
            .unwrap();
        let _ = store.set_kept(&id, true);
    }

    let full = store.reserve_id(add_min(t0(), 5), IncidentKind::StarLost);
    let summary = store
        .save(
            sample(&full, add_min(t0(), 5), 2),
            &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
        )
        .unwrap();

    assert_eq!(summary.frames_omitted, IncidentFramesOmitted::Budget);
    assert_eq!(store.list().len(), 3);
    assert!(store.read_image(&full, IncidentImageKind::Key, 1).is_none());
    assert!(
        store
            .get(&full)
            .unwrap()
            .frames
            .iter()
            .all(|f| !f.has_key && !f.has_context),
        "the telemetry says there are no images"
    );
    assert_eq!(store.delete_all_not_kept(), 1);
    let list = store.list();
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|s| s.kept));
}

#[test]
fn disk_space_guard_leaves_the_images_out_after_rotating() {
    let dir = TempDir::new();
    let free = Arc::new(Mutex::new(2100 * MB));
    let f2 = Arc::clone(&free);
    let store = IncidentStore::new(
        dir.path(),
        opts(),
        Some(Box::new(move |_: &Path| {
            u64::try_from(*f2.lock().unwrap()).unwrap()
        })),
    );
    let a = store.reserve_id(t0(), IncidentKind::StarLost);
    assert_eq!(
        store
            .save(
                sample(&a, t0(), 2),
                &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)]
            )
            .unwrap()
            .frames_omitted,
        IncidentFramesOmitted::None
    );

    *free.lock().unwrap() = 2048 * MB + 100;
    let b = store.reserve_id(add_min(t0(), 1), IncidentKind::StarLost);
    let summary = store
        .save(
            sample(&b, add_min(t0(), 1), 2),
            &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
        )
        .unwrap();
    assert_eq!(summary.frames_omitted, IncidentFramesOmitted::DiskSpace);
    assert!(store.read_image(&b, IncidentImageKind::Key, 1).is_none());
    assert!(store.read_image(&a, IncidentImageKind::Key, 1).is_some());
}

#[test]
fn simulator_incidents_have_their_own_budget() {
    let dir = TempDir::new();
    let store = store(
        &dir,
        IncidentStoreOptions {
            budget_bytes: 100 * MB,
            simulator_budget_bytes: 2 * MB,
            simulator_max_incidents: 5,
            ..opts()
        },
    );
    let real = store.reserve_id(t0(), IncidentKind::StarLost);
    store
        .save(
            sample(&real, t0(), 2),
            &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
        )
        .unwrap();
    let mut sims = Vec::new();
    for i in 1..=3 {
        let id = store.reserve_id(add_min(t0(), i), IncidentKind::Spike);
        let mut s = sample(&id, add_min(t0(), i), 2);
        s.tags = IncidentTags {
            simulator: true,
            ..IncidentTags::default()
        };
        store
            .save(
                s,
                &[image(1, IncidentImageKind::Key, 512, 1024, 1, 0, 0, 0)],
            )
            .unwrap();
        sims.push(id);
    }

    let mut list: Vec<_> = store.list().into_iter().map(|s| s.id).collect();
    list.sort();
    let mut expected = vec![real, sims[2].clone()];
    expected.sort();
    assert_eq!(list, expected);
    let usage = store.usage();
    assert_eq!(usage.count, 1);
    assert_eq!(usage.simulator_count, 1);
    assert!(usage.simulator_bytes < 2 * MB);
}

#[test]
fn incident_count_limit_rotates_too() {
    let dir = TempDir::new();
    let store = store(
        &dir,
        IncidentStoreOptions {
            max_incidents: 2,
            ..opts()
        },
    );
    for i in 0..4 {
        let id = store.reserve_id(add_min(t0(), i), IncidentKind::StarLost);
        store.save(sample(&id, add_min(t0(), i), 1), &[]).unwrap();
    }

    let starts: Vec<_> = store.list().into_iter().map(|s| s.start).collect();
    assert_eq!(starts, vec![add_min(t0(), 3), add_min(t0(), 2)]);
}

#[test]
fn saving_again_appends_images_and_keeps_the_kept_flag() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    let id = store.reserve_id(t0(), IncidentKind::StarLost);
    store
        .save(
            sample(&id, t0(), 2),
            &[
                image(1, IncidentImageKind::Context, 8, 8, 1, 0, 0, 0),
                image(2, IncidentImageKind::Key, 8, 8, 1, 0, 0, 0),
            ],
        )
        .unwrap();
    let _ = store.set_kept(&id, true);

    let reopened = Incident {
        occurrences: 2,
        ..sample(&id, t0(), 5)
    };
    let summary = store
        .save(
            reopened,
            &[
                image(5, IncidentImageKind::Context, 8, 8, 1, 0, 0, 0),
                image(5, IncidentImageKind::Key, 8, 8, 1, 0, 0, 0),
            ],
        )
        .unwrap();

    assert!(summary.kept);
    assert_eq!(summary.occurrences, 2);
    let back = store.get(&id).unwrap();
    let ctx: Vec<_> = back.frames.iter().map(|f| f.has_context).collect();
    assert_eq!(ctx, vec![true, false, false, false, true]);
    let key: Vec<_> = back.frames.iter().map(|f| f.has_key).collect();
    assert_eq!(key, vec![false, true, false, false, true]);
    assert_eq!(
        store
            .read_image(&id, IncidentImageKind::Key, 2)
            .unwrap()
            .pixels,
        image(2, IncidentImageKind::Key, 8, 8, 1, 0, 0, 0).pixels
    );
    assert!(
        store
            .read_image(&id, IncidentImageKind::Context, 5)
            .is_some()
    );
    let frames: Vec<_> = read_fits(&std::fs::read(dir.path().join(&id).join("key.fits")).unwrap())
        .into_iter()
        .map(|h| h.0["FRAME"].clone())
        .collect();
    assert_eq!(frames, vec!["2", "5"]);
}

#[test]
fn ids_get_a_suffix_when_taken_and_unsafe_ids_are_refused() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    assert_eq!(
        store.reserve_id(t0(), IncidentKind::Manual),
        "20260926-021300-Manual"
    );
    assert_eq!(
        store.reserve_id(t0(), IncidentKind::Manual),
        "20260926-021300-Manual-2"
    );
    assert_eq!(
        store.reserve_id(t0(), IncidentKind::Manual),
        "20260926-021300-Manual-3"
    );

    assert!(store.get("../etc").is_none());
    assert!(!store.delete(".."));
    assert_eq!(store.read_crops("a/b", 1), []);
    assert!(store.set_kept("x y", true).is_none());
    assert!(IncidentStore::is_valid_id(Some(
        "20260926-021300-StarLost-2"
    )));
    assert!(!IncidentStore::is_valid_id(Some("a_b")));
    let err = store.save(sample("../x", t0(), 1), &[]).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn unreadable_folders_are_skipped() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    let id = store.reserve_id(t0(), IncidentKind::StarLost);
    store.save(sample(&id, t0(), 1), &[]).unwrap();
    let bad = dir.path().join("20250101-000000-StarLost");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(bad.join("summary.json"), "{ not json").unwrap();
    std::fs::create_dir_all(dir.path().join("junk.partial-1")).unwrap();

    let fresh = IncidentStore::new(dir.path(), opts(), None);
    let ids: Vec<_> = fresh.list().into_iter().map(|s| s.id).collect();
    assert_eq!(ids, vec![id]);
    assert!(fresh.get("20250101-000000-StarLost").is_none());
    assert_eq!(fresh.usage().simulator_count, 0);
    assert_eq!(fresh.usage().count, 1);
}

#[test]
fn an_abandoned_partial_folder_is_deleted_but_not_a_recent_one() {
    let dir = TempDir::new();
    std::fs::create_dir_all(dir.path()).unwrap();
    let abandoned = dir.path().join("20250101-000000-StarLost.partial-1");
    let recent = dir.path().join("20250101-000100-StarLost.partial-2");
    std::fs::create_dir_all(&abandoned).unwrap();
    std::fs::write(abandoned.join("context.fits"), "x").unwrap();
    set_dir_modified(&abandoned, SystemTime::now() - Duration::from_hours(2));
    std::fs::create_dir_all(&recent).unwrap();

    assert_eq!(IncidentStore::new(dir.path(), opts(), None).list(), []);

    assert!(
        !abandoned.exists(),
        "a save cut short by a power loss only takes space"
    );
    assert!(
        recent.exists(),
        "another store on this folder may still be writing it"
    );
}

#[test]
fn an_index_entry_outside_the_incident_folder_is_not_read() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    let id = store.reserve_id(t0(), IncidentKind::StarLost);
    store
        .save(
            sample(&id, t0(), 2),
            &[image(1, IncidentImageKind::Context, 16, 8, 4, 0, 0, 0)],
        )
        .unwrap();
    let index = dir.path().join(&id).join(IncidentStore::INDEX_FILE);
    let text = std::fs::read_to_string(&index)
        .unwrap()
        .replace("context.fits", "../../outside.fits");
    std::fs::write(&index, text).unwrap();

    assert!(
        IncidentStore::new(dir.path(), opts(), None)
            .read_image(&id, IncidentImageKind::Context, 1)
            .is_none()
    );
}

#[test]
fn delete_raises_the_event_and_forgets_the_incident() {
    let dir = TempDir::new();
    let store = store(&dir, opts());
    let deleted = deleted_log(&store);
    let id = store.reserve_id(t0(), IncidentKind::StarLost);
    store
        .save(
            sample(&id, t0(), 1),
            &[image(1, IncidentImageKind::Context, 8, 8, 1, 0, 0, 0)],
        )
        .unwrap();

    assert!(store.delete(&id));
    assert!(!store.delete(&id));
    assert_eq!(*deleted.lock().unwrap(), vec![id.clone()]);
    assert_eq!(store.list(), []);
    assert!(!dir.path().join(&id).exists());
    assert!(
        store
            .read_image(&id, IncidentImageKind::Context, 1)
            .is_none()
    );
}

// ---- helpers ----

fn params(p: &[(&str, ParamValue)]) -> ParamMap {
    p.iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn sample(id: &str, start: Time, frames: i64) -> Incident {
    Incident {
        id: id.to_owned(),
        start,
        end: add_secs(start, 2 * frames),
        kind: IncidentKind::StarLost,
        triggers: vec![IncidentTrigger {
            time: add_secs(start, 1),
            kind: IncidentKind::StarLost,
            code: Some(GuideErrorCode::StarLost),
            message: "Guide star lost".into(),
            detail: Some("LowSnr".into()),
            frame: Some(1),
        }],
        markers: vec![
            IncidentMarker {
                time: add_secs(start, 1),
                frame: Some(1),
                marker_type: IncidentMarkerType::Trigger,
                text: Some("Guide star lost".into()),
            },
            IncidentMarker {
                time: add_secs(start, 2 * frames),
                frame: Some(frames),
                marker_type: IncidentMarkerType::End,
                text: Some("Recovered".into()),
            },
        ],
        end_reason: IncidentEndReason::Recovered,
        tags: IncidentTags {
            profile_id: Some("p1".into()),
            profile_name: Some("Test".into()),
            guide_camera: Some("Cam".into()),
            mount: Some("Mount".into()),
            pixel_scale: 1.5,
            imaging_scale: Some(0.9),
            ..IncidentTags::default()
        },
        context: IncidentContext {
            search_region_px: 15,
            ra_rate_px_per_ms: Some(0.004),
            earlier_spikes: vec![add_min(start, -8)],
            ..IncidentContext::default()
        },
        sensor_width: 64,
        sensor_height: 32,
        context_binning: 4,
        settings_json: Some("{\"exposureMs\":2000}".into()),
        frames: (1..=frames)
            .map(|i| IncidentFrameRecord {
                frame: i,
                time: add_secs(start, 2 * i),
                exposure_ms: 2000.0,
                state: GuiderState::Guiding,
                star_found: i != 1,
                lost_status: (i == 1).then(|| "LowSnr".to_owned()),
                lock: Some(GuidePoint::new(30.0, 16.0)),
                star: (i != 1).then(|| GuidePoint::new(30.5, 16.25)),
                dx: Some(0.5),
                dy: Some(0.25),
                ra_distance_raw: Some(0.4),
                dec_distance_raw: Some(-0.3),
                ra_duration_ms: 120,
                ra_direction: Some(GuideDirection::West),
                snr: Some(25.0),
                star_mass: Some(12000.0),
                hfd: Some(2.5),
                stars: vec![
                    star_info(30.5, 16.25, 25.0, 12000.0, 2.5, true, true, 1.0, None),
                    star_info(
                        10.0,
                        5.0,
                        12.0,
                        4000.0,
                        2.4,
                        false,
                        false,
                        0.0,
                        Some("Miss"),
                    ),
                ],
                mount: Some(MountSnapshot {
                    is_connected: true,
                    declination_deg: Some(20.0),
                    pier_side: PierSide::East,
                    right_ascension_hours: Some(6.0),
                    ..MountSnapshot::default()
                }),
                ..IncidentFrameRecord::default()
            })
            .collect(),
        ..Incident::default()
    }
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn star_info(
    x: f64,
    y: f64,
    snr: f64,
    mass: f64,
    hfd: f64,
    is_primary: bool,
    used: bool,
    weight: f64,
    reject_reason: Option<&str>,
) -> StarInfo {
    StarInfo {
        x,
        y,
        snr,
        mass,
        hfd,
        is_primary,
        used,
        weight,
        reject_reason: reject_reason.map(str::to_owned),
    }
}

#[allow(clippy::too_many_arguments)]
fn image(
    frame: i64,
    kind: IncidentImageKind,
    width: i32,
    height: i32,
    binning: i32,
    star: i32,
    x0: i32,
    y0: i32,
) -> IncidentImage {
    let kind_index: i64 = match kind {
        IncidentImageKind::Context => 0,
        IncidentImageKind::Key => 1,
        IncidentImageKind::Crop => 2,
    };
    let n = usize::try_from(width * height).unwrap();
    let pixels = (0..n)
        .map(|i| {
            let i = i64::try_from(i).unwrap();
            u16::try_from((i * 37 + frame * 1000 + kind_index * 7 + i64::from(star)) % 65536)
                .unwrap()
        })
        .collect();
    let mut keywords = BTreeMap::new();
    keywords.insert("NOISERED".to_owned(), "'None    '".to_owned());
    IncidentImage {
        frame,
        kind,
        star,
        x0,
        y0,
        width,
        height,
        binning,
        time: add_secs(t0(), frame * 2),
        exposure_ms: 2000.0,
        pixels,
        keywords: Some(keywords),
    }
}

/// Minimal independent reader of 16-bit multi-HDU FITS files (headers and pixels).
fn read_fits(data: &[u8]) -> Vec<(HashMap<String, String>, Vec<u16>)> {
    let mut list = Vec::new();
    let mut offset = 0usize;
    while offset + 2880 <= data.len() {
        let mut header = HashMap::new();
        let mut end = false;
        while !end {
            for c in 0..36 {
                let card =
                    std::str::from_utf8(&data[offset + c * 80..offset + c * 80 + 80]).unwrap();
                if card.starts_with("END") && card.trim() == "END" {
                    end = true;
                    break;
                }

                if card.len() > 9 && card.as_bytes()[8] == b'=' {
                    header.insert(
                        card[..8].trim().to_owned(),
                        card[10..].trim().trim_matches('\'').trim().to_owned(),
                    );
                }
            }

            offset += 2880;
        }

        let w: usize = header["NAXIS1"].parse().unwrap();
        let h: usize = header["NAXIS2"].parse().unwrap();
        assert_eq!(header["BITPIX"], "16");
        let pixels = (0..w * h)
            .map(|i| {
                i16::from_be_bytes([data[offset + 2 * i], data[offset + 2 * i + 1]])
                    .cast_unsigned()
                    .wrapping_add(0x8000)
            })
            .collect();
        offset += (w * h * 2).div_ceil(2880) * 2880;
        list.push((header, pixels));
    }

    list
}

/// `Directory.SetLastWriteTimeUtc`.
fn set_dir_modified(dir: &Path, t: SystemTime) {
    #[cfg(windows)]
    let f = {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_WRITE_ATTRIBUTES; FILE_FLAG_BACKUP_SEMANTICS opens a directory
        std::fs::OpenOptions::new()
            .access_mode(0x100)
            .custom_flags(0x0200_0000)
            .open(dir)
            .unwrap()
    };
    #[cfg(not(windows))]
    let f = std::fs::File::open(dir).unwrap();
    f.set_modified(t).unwrap();
}
