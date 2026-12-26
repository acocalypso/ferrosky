// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Both catalogues must say the same things with the same variables.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::*;

/// Message id and the variables it reads.
fn messages(source: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut all: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut id = String::new();
    for line in source.lines().filter(|line| !line.starts_with('#')) {
        if let Some((name, _)) = line.split_once(" =")
            && name.starts_with("cli-")
        {
            name.clone_into(&mut id);
            assert!(
                all.insert(id.clone(), BTreeSet::new()).is_none(),
                "{id} twice"
            );
        }
        for part in line.split('$').skip(1) {
            let variable: String = part
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            all.entry(id.clone()).or_default().insert(variable);
        }
    }
    all
}

/// Every `"cli-..."` literal in the sources.
fn used(dir: &Path, ids: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            used(&path, ids);
        } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("tests.rs") {
            let source = std::fs::read_to_string(path).unwrap();
            for part in source.split("\"cli-").skip(1) {
                let rest = part.split('"').next().unwrap_or_default();
                if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase() || c == '-') {
                    ids.insert(format!("cli-{rest}"));
                }
            }
        }
    }
}

#[test]
fn the_languages_have_the_same_texts_and_variables() {
    let english = messages(ENGLISH[0]);
    assert_eq!(english, messages(GERMAN[0]));
    let mut used_ids = BTreeSet::new();
    used(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut used_ids,
    );
    assert_eq!(used_ids, english.keys().cloned().collect());
    // Every text parses and formats once all of its variables are given.
    for (id, variables) in english {
        let args: Vec<(&str, &str)> = variables.iter().map(|v| (v.as_str(), "x")).collect();
        for language in [Language::English, Language::German] {
            assert!(language.format(&id, &args).is_some(), "{language:?} {id}");
        }
    }
}

fn problem(reason: &str) -> Problem {
    serde_json::from_value(serde_json::json!({
        "type": "about:blank",
        "title": "Invalid state",
        "status": 409,
        "code": "invalid-state",
        "detail": "the mount is busy",
        "reason": reason,
        "reasonArgs": {"job": "slew"}
    }))
    .unwrap()
}

#[test]
fn daemon_errors_are_translated_by_reason() {
    let error = anyhow::Error::new(ClientError::Problem(problem("mount-busy"))).context("x");
    assert_eq!(
        Language::German.error(&error),
        format!(
            "x: {}",
            Language::German
                .reason("mount-busy", &[("job", "slew")])
                .unwrap()
        )
    );
    assert_eq!(Language::English.error(&error), format!("{error:#}"));
    // Without a text for the reason, the daemon's English stays.
    let unknown = anyhow::Error::new(ClientError::Problem(problem("not-a-reason")));
    assert_eq!(Language::German.error(&unknown), unknown.to_string());
    assert_eq!(
        Language::German.problem(&problem("not-a-reason")),
        "the mount is busy"
    );
}

#[test]
fn not_running_is_translated() {
    let error = anyhow::anyhow!("http://127.0.0.1:1/: refused").context(NotRunning);
    let text = Language::German.error(&error);
    assert!(text.starts_with("Kein Dienst"), "{text}");
}

#[test]
fn reads_the_language_tag() {
    assert_eq!(Language::from_tag("de-AT"), Language::German);
    assert_eq!(Language::from_tag("de_DE.UTF-8"), Language::German);
    assert_eq!(Language::from_tag("C"), Language::English);
    assert_eq!(Language::German.decimal(1.25, 1), "1,2");
}

#[test]
fn answers_in_both_languages() {
    for yes in ["y", "J", " ja ", "YES"] {
        assert_eq!(Language::answer(yes, false), Some(true), "{yes}");
    }
    for no in ["n", "Nein", "no"] {
        assert_eq!(Language::answer(no, true), Some(false), "{no}");
    }
    assert_eq!(Language::answer("\r\n", true), Some(true));
    assert_eq!(Language::answer("\n", false), Some(false));
    assert_eq!(Language::answer("vielleicht", true), None);
}
