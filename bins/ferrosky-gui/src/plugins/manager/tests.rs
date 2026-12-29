// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use super::*;
use crate::test_window::BuildCtx as _;
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};

/// A plugin as the daemon describes it, with `change` on top.
fn plugin(id: &str, name: &str, change: &Value) -> PluginDto {
    let mut plugin = json!({
        "id": id, "name": name, "version": "1.2.0", "previousVersion": null,
        "license": "MPL-2.0", "repository": "https://github.com/someone/star-counter",
        "trust": "catalog", "enabled": true,
        "state": {"state": "running", "pid": 4711, "crashes": 0, "restartInMs": null, "error": null},
        "scope": "control",
        "permissions": {"network": true, "frameStream": true,
            "devices": ["camera", "filterWheel", "flatPanel"], "routes": []},
        "granted": {"network": true, "frameStream": true, "devices": ["camera"]},
        "extensions": {"instructions": [{"kind": "count", "name": "Count stars", "description": ""}],
            "triggers": [{"kind": "clouds", "name": "Too few stars", "description": ""}],
            "settings": true, "panels": 1},
        "registered": null, "health": {"ok": true, "message": null}, "inUse": false
    });
    let target = plugin.as_object_mut().unwrap();
    for (key, value) in change.as_object().unwrap() {
        target.insert(key.clone(), value.clone());
    }
    serde_json::from_value(plugin).unwrap()
}

fn entry(id: &str, versions: &[(&str, bool)], installed: Option<&str>) -> Value {
    let releases: Vec<_> = versions
        .iter()
        .map(|(version, compatible)| {
            json!({"version": version, "ferrosky": ">=0.2", "protocol": 1,
                "targets": ["x86_64-pc-windows-msvc"], "compatible": compatible})
        })
        .collect();
    json!({"id": id, "repository": format!("https://github.com/someone/{id}"), "owner": "someone",
        "description": "Counts the stars of every frame and warns when clouds come in, with a \
            description that needs more than one line in a small window.",
        "categories": ["imaging"], "license": "MPL-2.0", "trust": "catalog",
        "releases": releases, "installed": installed})
}

fn catalogue() -> PluginCatalogDto {
    serde_json::from_value(json!({
        "cached": true, "verified": true, "generatedAt": "2026-12-20T10:00:00Z",
        "url": "https://example.org/index.json",
        "entries": [
            entry("star-counter", &[("1.2.0", true), ("1.10.0", true), ("2.0.0", false)], Some("1.2.0")),
            entry("sky-quality", &[("0.3.0", true)], None),
            entry("too-new", &[("9.0.0", false)], None),
        ]
    }))
    .unwrap()
}

fn page(plugins: Vec<PluginDto>, catalogue: PluginCatalogDto) -> Manager {
    Manager {
        plugins: Some(Ok(plugins)),
        catalogue,
        next_load: Some(Instant::now() + Duration::from_secs(3600)),
        ..Manager::default()
    }
}

fn with_file(package: Option<Package>) -> Manager {
    let path = PathBuf::from("C:/Users/someone/Downloads/star-counter-1.3.0.zip");
    Manager {
        file: path.to_string_lossy().into_owned(),
        package: Some((path, package)),
        ..page(Vec::new(), PluginCatalogDto::default())
    }
}

fn package(id: &str, signed: bool) -> Package {
    Package {
        id: id.into(),
        name: "Star counter".into(),
        version: "1.3.0".into(),
        signed,
    }
}

fn state(state: &str, error: Option<&str>) -> Value {
    json!({"state": state, "pid": null, "crashes": 3, "restartInMs": null, "error": error})
}

/// Every state of the page, with a name for each.
pub(crate) fn examples() -> Vec<(&'static str, Manager)> {
    let star = |change: &Value| plugin("star-counter", "Star counter", change);
    let running = || page(vec![star(&json!({}))], catalogue());
    let all_states = vec![
        star(&json!({"previousVersion": "1.1.0"})),
        plugin(
            "off",
            "Turned off",
            &json!({"enabled": false, "state": state("stopped", None)}),
        ),
        plugin(
            "stopped",
            "Stopped",
            &json!({"state": state("stopped", None)}),
        ),
        plugin(
            "starting",
            "Starting",
            &json!({"state": state("starting", None)}),
        ),
        plugin(
            "stopping",
            "Stopping",
            &json!({"state": state("stopping", None)}),
        ),
        plugin(
            "failed",
            "A plugin with a very long name that has to wrap in the smallest window of all",
            &json!({"trust": "unlisted",
                "state": state("failed", Some("the program ended with exit code 101"))}),
        ),
        plugin(
            "trouble",
            "Trouble",
            &json!({"trust": "official", "inUse": true,
            "health": {"ok": false, "message": "no connection to the weather service"}}),
        ),
    ];
    let update = || Change::Update("star-counter".into());
    let failed = "The signature does not match the package.".to_owned();
    let log = |lines| Some(Open::Log("star-counter".into(), lines));
    vec![
        ("plugins-loading", Manager { loading: true, ..Manager::default() }),
        ("plugins-old-daemon", Manager {
            plugins: Some(Err(Failure::Unsupported)), ..running()
        }),
        ("plugins-error", Manager {
            plugins: Some(Err(Failure::Text("No connection to Ferrosky.".into()))), ..running()
        }),
        ("plugins-empty", page(Vec::new(), PluginCatalogDto::default())),
        ("plugins-running", running()),
        ("plugins-all-states", page(all_states, catalogue())),
        ("plugins-details", Manager {
            details: Some("star-counter".into()),
            ..page(vec![star(&json!({"previousVersion": "1.1.0"}))], catalogue())
        }),
        ("plugins-updating", Manager { working: Some(update()), ..running() }),
        ("plugins-updated", Manager {
            ended: Some((update(), Ok(Outcome::Done))), ..running()
        }),
        ("plugins-refused", Manager {
            ended: Some((update(), Ok(Outcome::Cancelled))), ..running()
        }),
        ("plugins-failed", Manager { ended: Some((update(), Err(failed))), ..running() }),
        ("plugins-removed", Manager {
            ended: Some((Change::Remove("star-counter".into()), Ok(Outcome::Done))),
            ..page(Vec::new(), catalogue())
        }),
        ("plugins-refreshing", Manager { refreshing: true, ..running() }),
        ("plugins-refresh-failed", Manager {
            refresh_error: Some("The download failed.".into()), ..running()
        }),
        ("plugins-not-downloaded", page(Vec::new(), PluginCatalogDto {
            cached: false, entries: Vec::new(), ..catalogue()
        })),
        ("plugins-nothing-found", Manager { search: "darkroom".into(), ..running() }),
        ("plugins-log-loading", Manager { open: log(None), ..running() }),
        ("plugins-log-empty", Manager { open: log(Some(Ok(Vec::new()))), ..running() }),
        ("plugins-log-error", Manager {
            open: log(Some(Err("The log cannot be read.".into()))), ..running()
        }),
        ("plugins-log", Manager {
            open: log(Some(Ok((0..80)
                .map(|n| format!("2026-12-22T21:00:{n:02}Z INFO star_counter: frame {n} has 214 stars and a long tail of text"))
                .collect()))),
            ..running()
        }),
        ("plugins-remove", Manager {
            open: Some(Open::Remove("star-counter".into())), ..running()
        }),
        ("plugins-file-unlisted", with_file(Some(package("star-counter", true)))),
        ("plugins-file-unsigned", with_file(Some(package("star-counter", false)))),
        ("plugins-file-wrong", with_file(None)),
        ("plugins-file-update", Manager {
            plugins: Some(Ok(vec![star(&json!({}))])),
            ..with_file(Some(package("star-counter", true)))
        }),
    ]
}

#[test]
fn an_update_is_the_newest_release_that_runs_here() {
    let page = page(
        vec![plugin("star-counter", "Star counter", &json!({}))],
        catalogue(),
    );
    let installed = page.installed("star-counter").unwrap();
    // 1.10 is newer than 1.2, and 2.0 does not run on this Ferrosky.
    assert_eq!(page.newer(installed).unwrap().version, "1.10.0");
    let current = plugin(
        "star-counter",
        "Star counter",
        &json!({"version": "1.10.0"}),
    );
    assert!(page.newer(&current).is_none());
}

#[test]
fn a_finished_upload_clears_the_form_and_a_failed_one_keeps_it() {
    let upload = Change::Upload(Upload {
        path: "a.zip".into(),
        id: "star-counter".into(),
        key: Some("RWkey".into()),
        update: false,
    });
    let mut page = with_file(Some(package("star-counter", true)));
    page.key = "RWkey".into();
    page.apply(Update::Changed(upload.clone(), Err("no".into())));
    assert_eq!(page.key, "RWkey");
    assert_ne!(page.file, "");
    page.apply(Update::Changed(upload, Ok(Outcome::Done)));
    assert_eq!((page.key.as_str(), page.file.as_str()), ("", ""));
    assert!(page.next_load.is_none(), "the list is read again");
}

#[test]
fn a_file_that_is_no_package_is_recognised() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("photo.zip");
    std::fs::write(&path, b"no archive").unwrap();
    assert_eq!(inspect(&path), None);
    assert_eq!(signature_of(&path), dir.path().join("photo.zip.minisig"));
}

#[test]
fn the_search_wants_every_word() {
    let entry: PluginCatalogEntryDto =
        serde_json::from_value(entry("sky-quality", &[], None)).unwrap();
    assert!(matches(&entry, "stars imaging"));
    assert!(matches(&entry, ""));
    assert!(!matches(&entry, "stars focuser"));
}

#[test]
fn a_missing_key_is_said_under_the_button() {
    let mut first = true;
    let mut h = egui_kittest::Harness::builder()
        .with_size(egui::vec2(810.0, 1400.0))
        .build_ctx_state(
            move |ctx, page: &mut Manager| {
                if std::mem::take(&mut first) {
                    crate::theme::Theme::Dark.apply(ctx);
                    ctx.request_repaint();
                } else {
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        page.chosen_file(ui, Language::English, &mut Vec::new());
                    });
                }
            },
            with_file(Some(package("unlisted", true))),
        );
    h.run_steps(4);
    let missing = Language::English.t("plugins-key-missing");
    assert!(h.query_by_label(missing).is_some());
    h.state_mut().key = "RWkey".into();
    h.run_steps(4);
    assert!(h.query_by_label(missing).is_none());
}
