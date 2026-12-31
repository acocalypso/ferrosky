// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The web interface shows the same settings under the same names. It reads them from files this
//! test writes: `FERROSKY_UPDATE_WEB=1 cargo test -p ferrosky-gui web_settings` renews them.

use super::Context;
use super::editor::{BLOCKS, definition, has, options};
use super::sheet::{self, Need, Section, Sheet};
use crate::ui_preferences::Language;
use ferrosky_proto::DeviceKindDto as Kind;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The pages of Settings: id, name and content.
const PAGES: [(&str, &str, &Sheet); 8] = [
    ("site", "settings-page-site", &sheet::SITE),
    ("telescope", "settings-page-telescope", &sheet::TELESCOPE),
    ("images", "settings-page-images", &sheet::IMAGES),
    ("guiding", "settings-page-guiding", &sheet::GUIDING),
    ("planning", "settings-page-planning", &sheet::PLANNING),
    (
        "planetarium",
        "settings-page-planetarium",
        &sheet::PLANETARIUM,
    ),
    ("combined", "rig-add-network", &sheet::COMBINED),
    ("logging", "shell-help", &sheet::LOGGING),
];

/// Texts the web needs besides those of the settings: the camera page.
const TEXTS: [&str; 14] = [
    "capture-camera-default",
    "devices-camera-sensor",
    "devices-camera-resolution",
    "devices-camera-pixel-size",
    "devices-camera-colour",
    "devices-camera-mono",
    "devices-camera-one-shot",
    "devices-camera-depth",
    "devices-camera-exposure",
    "devices-camera-exposure-range",
    "devices-camera-now",
    "devices-usb-limit",
    "rig-driver-properties",
    "rig-properties-refresh",
];

/// The name of a message in the web interface.
fn key(id: &str) -> String {
    format!("profile.{}", id.strip_prefix("profile-").unwrap_or(id))
}

fn sections(sections: &[Section]) -> Value {
    sections
        .iter()
        .map(|section| {
            let mut out = json!({ "rows": section.rows });
            if let Some(title) = section.title {
                out["title"] = key(title).into();
            }
            out
        })
        .collect()
}

fn page(name: &str, sheet: &Sheet) -> Value {
    json!({
        "name": key(name),
        "main": sections(sheet.main),
        "more": sections(sheet.more),
    })
}

fn editor(pointer: &str, definition: &Value) -> &'static str {
    match pointer {
        "/filters" => "filters",
        "/autofocus/backlash" => "backlash",
        "/imaging/directory" => "directory",
        "/site/horizon" => "horizon",
        "/hubs" => "hubs",
        _ if pointer.starts_with("/imaging/nameTemplates/") => "fileName",
        _ if definition["x-ferrosky-secret"] == true => "secret",
        _ if definition["type"] == "boolean" => "boolean",
        _ if has(definition, "integer") => "integer",
        _ if has(definition, "number") => "number",
        _ => "text",
    }
}

fn row(schema: &Value, pointer: &str) -> Value {
    let row = sheet::row(pointer).expect("every setting has a name");
    let (definition, nullable) = definition(schema, pointer).expect("a setting of the profile");
    let mut out = Map::new();
    let mut put = |name: &str, value: Value| out.insert(name.to_owned(), value);
    put("name", key(row.name).into());
    put("editor", editor(pointer, definition).into());
    if let Some(help) = row.help {
        put("help", key(help).into());
    }
    match row.unit {
        Some(unit) if unit.starts_with("profile-") => put("unitText", key(unit).into()),
        Some(unit) => put("unit", unit.into()),
        None => None,
    };
    if nullable || pointer == "/dome/radiusMm" {
        put("nullable", true.into());
    }
    for (name, limit) in [
        ("min", "minimum"),
        ("above", "exclusiveMinimum"),
        ("max", "maximum"),
        ("below", "exclusiveMaximum"),
        ("default", "default"),
    ] {
        if !definition[limit].is_null() && !definition[limit].is_object() {
            put(name, definition[limit].clone());
        }
    }
    let context = Context {
        connected: true,
        local: false,
        language: Language::English,
        camera: None,
    };
    let named = sheet::choices(pointer);
    let choices: Vec<Value> = options(pointer, definition, nullable, &Value::Null, context)
        .into_iter()
        .map(|(value, label)| {
            let id = match named.iter().find(|choice| value == choice.value) {
                Some(choice) => Some(choice.name),
                None if pointer.ends_with("/readoutMode") => Some("capture-camera-default"),
                None if pointer == "/gnss/baud" && value == 0 => Some("profile-automatic"),
                None if !value.is_null() => None,
                None if pointer.ends_with("/bayerOverride") => Some("profile-automatic"),
                None => Some("profile-none"),
            };
            match id {
                Some(id) => json!({ "value": value, "name": key(id) }),
                None => json!({ "value": value, "label": label }),
            }
        })
        .collect();
    if !choices.is_empty() {
        put("choices", choices.into());
    }
    let when: Vec<Value> = sheet::conditions(pointer)
        .into_iter()
        .map(|condition| {
            json!({
                "pointer": condition.pointer,
                "values": condition.values,
                "not": condition.not,
            })
        })
        .collect();
    if !when.is_empty() {
        put("when", when.into());
    }
    if let Some(need) = sheet::need(pointer) {
        put(
            "need",
            match need {
                Need::Gain => "gain",
                Need::Offset => "offset",
                Need::Cooler => "cooler",
                Need::ReadoutModes => "readoutModes",
            }
            .into(),
        );
    }
    out.into()
}

fn sheets() -> Value {
    let schema = ferrosky_profile::ProfileStore::json_schema();
    let devices: Map<String, Value> = Kind::ALL
        .into_iter()
        .map(|kind| {
            let id = serde_json::to_value(kind).unwrap();
            let page = page(sheet::heading(kind), sheet::device(kind));
            (id.as_str().unwrap().to_owned(), page)
        })
        .collect();
    let pages: Map<String, Value> = PAGES
        .into_iter()
        .map(|(id, name, sheet)| (id.to_owned(), page(name, sheet)))
        .collect();
    let rows: BTreeMap<&str, Value> = sheet::tests::shown()
        .into_iter()
        .map(|pointer| (pointer, row(&schema, pointer)))
        .collect();
    let blocks: Vec<Value> = BLOCKS
        .iter()
        .map(|(text, name, example)| json!({"text": text, "name": key(name), "example": example}))
        .collect();
    json!({ "devices": devices, "pages": pages, "rows": rows, "blocks": blocks })
}

/// The texts of one language: everything of `profile.ftl`, the plate solvers and the names used
/// from elsewhere.
fn texts(language: Language) -> Value {
    let (profile, solver, devices) = match language {
        Language::English => (
            include_str!("../../locales/en/profile.ftl"),
            include_str!("../../locales/en/solver.ftl"),
            include_str!("../../locales/en/devices.ftl"),
        ),
        Language::German => (
            include_str!("../../locales/de/profile.ftl"),
            include_str!("../../locales/de/solver.ftl"),
            include_str!("../../locales/de/devices.ftl"),
        ),
    };
    let messages = |ftl: &'static str| ftl.lines().filter_map(|line| line.split_once(" = "));
    let mut ids: BTreeSet<&'static str> = messages(profile).map(|(id, _)| id).collect();
    ids.extend(messages(solver).map(|(id, _)| id).filter(|id| {
        ["solver-skyshot-", "solver-role-", "solver-state-"]
            .iter()
            .any(|prefix| id.starts_with(prefix))
    }));
    ids.extend(TEXTS);
    ids.extend(PAGES.map(|(_, name, _)| name));
    ids.extend(Kind::ALL.map(sheet::heading));
    // `{ $min }` is `{min}` in the web interface.
    let variables: BTreeMap<&str, String> = [profile, solver, devices]
        .into_iter()
        .flat_map(messages)
        .filter(|(_, text)| text.contains('$'))
        .map(|(id, text)| (id, text.replace("{ $", "{").replace(" }", "}")))
        .collect();
    ids.into_iter()
        .map(|id| {
            let text = variables
                .get(id)
                .cloned()
                .unwrap_or_else(|| language.t(id).to_owned());
            (key(id), Value::from(text))
        })
        .collect::<Map<_, _>>()
        .into()
}

#[test]
fn web_settings_are_those_of_the_desktop_app() {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/src");
    let files: [(PathBuf, Value); 3] = [
        (web.join("lib/profile/sheets.json"), sheets()),
        (
            web.join("locales/en/profile.json"),
            texts(Language::English),
        ),
        (web.join("locales/de/profile.json"), texts(Language::German)),
    ];
    for (path, value) in files {
        let text = serde_json::to_string_pretty(&value).unwrap() + "\n";
        if std::env::var_os("FERROSKY_UPDATE_WEB").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &text).unwrap();
        }
        let stored = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            stored.replace("\r\n", "\n") == text,
            "{} is old: run this test with FERROSKY_UPDATE_WEB=1",
            path.display()
        );
    }
}
