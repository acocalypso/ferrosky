// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Catalogue, usage and migration checks for the localization.

use super::lint;
use super::{CATALOG, DYNAMIC_PREFIXES, LOCALES, tr};
use crate::ui_preferences::Language;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Files that still hold `Language::label` calls or literal text in UI calls. Migrate a file with
/// `cargo xtask i18n-migrate`, finish its TODO list, then delete its line here. The list only
/// shrinks: a file that is clean must leave it, and no new file may join it.
const NOT_MIGRATED: &[&str] = &[];

fn src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Every `.rs` file under `src`, as (path relative to `src` with `/`, contents).
pub(crate) fn sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(dir).expect("read src").flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                out.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    walk(&src_dir(), &mut paths);
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .strip_prefix(src_dir())
                .expect("under src")
                .to_string_lossy()
                .replace('\\', "/");
            let text = std::fs::read_to_string(&path).expect("read source");
            (name, text)
        })
        .collect()
}

/// Files declared as `#[cfg(test)] mod name;`: test fixtures, not interface code.
pub(crate) fn test_only_files(sources: &[(String, String)]) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (name, text) in sources {
        let masked = lint::mask(text);
        for region in lint::test_regions(&masked) {
            let item = masked[region]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let Some(module) = item
                .split("mod ")
                .nth(1)
                .and_then(|rest| rest.strip_suffix(';'))
            else {
                continue;
            };
            let module = module.trim();
            let parent = match name.rsplit_once('/') {
                Some((dir, file)) => {
                    let stem = file.trim_end_matches(".rs");
                    if stem == "mod" {
                        dir.to_owned()
                    } else {
                        format!("{dir}/{stem}")
                    }
                }
                None if name == "main.rs" => String::new(),
                None => name.trim_end_matches(".rs").to_owned(),
            };
            let prefix = if parent.is_empty() {
                String::new()
            } else {
                format!("{parent}/")
            };
            out.insert(format!("{prefix}{module}.rs"));
            out.insert(format!("{prefix}{module}/mod.rs"));
        }
    }
    out
}

fn english() -> &'static super::Locale {
    CATALOG
        .locale(Language::English)
        .expect("English catalogue")
}

#[test]
fn a_value_that_rounds_to_zero_has_no_sign() {
    assert_eq!(Language::German.decimal(-0.04, 1), "0,0");
    assert_eq!(Language::English.decimal(-0.04, 2), "-0.04");
}

#[test]
fn every_language_has_a_catalogue() {
    for (index, language) in Language::ALL.iter().enumerate() {
        assert_eq!(language.index(), index);
        assert!(
            LOCALES
                .iter()
                .any(|(code, files)| *code == language.code() && !files.is_empty()),
            "locales/{} is missing",
            language.code()
        );
    }
    assert_eq!(
        LOCALES.len(),
        Language::ALL.len(),
        "a locale folder without a Language"
    );
}

#[test]
fn lookups_resolve_fall_back_and_format() {
    assert_eq!(Language::English.t("common-cancel"), "Cancel");
    assert_eq!(Language::German.t("common-cancel"), "Abbrechen");
    assert_eq!(
        Language::German.t_dynamic(crate::guiding_controls::ALERT_PREFIX, "StarLost"),
        Some("Leitstern verloren")
    );
    assert_eq!(
        Language::German.t_dynamic(crate::guiding_controls::ALERT_PREFIX, "Unknown"),
        None
    );
    let text = tr!(
        Language::English,
        "guiding-settle-warning",
        lost = 2,
        total = 12
    );
    assert!(
        text.contains("2/12") && !text.contains('\u{2068}'),
        "{text}"
    );
}

#[test]
fn messages_used_in_code_exist() {
    let english = english();
    let mut missing = Vec::new();
    for (name, text) in sources() {
        for (line, id) in lint::message_ids(&text) {
            if !english.texts.contains_key(id.as_str()) {
                missing.push(format!("src/{name}:{line}: {id}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "message ids not in locales/en:\n  {}",
        missing.join("\n  ")
    );
}

#[test]
fn every_message_is_used() {
    let literals: BTreeSet<String> = sources()
        .iter()
        .flat_map(|(_, text)| lint::all_literals(text))
        .collect();
    let mut unused: Vec<&str> = english()
        .texts
        .keys()
        .map(|id| &**id)
        .filter(|id| !literals.contains(*id))
        .filter(|id| !DYNAMIC_PREFIXES.iter().any(|prefix| id.starts_with(prefix)))
        .collect();
    unused.sort_unstable();
    assert!(
        unused.is_empty(),
        "messages in locales/en that no code uses (delete them in every locale):\n  {}",
        unused.join("\n  ")
    );
}

#[test]
fn migration_ratchet() {
    let sources = sources();
    let test_only = test_only_files(&sources);
    let mut flagged = BTreeSet::new();
    let mut details = Vec::new();
    for (name, text) in &sources {
        if test_only.contains(name) || name.starts_with("i18n/") {
            continue;
        }
        let labels = lint::label_calls(text).len();
        let literals = lint::ui_literals(text);
        if labels > 0 || !literals.is_empty() {
            flagged.insert(name.as_str());
            if !NOT_MIGRATED.contains(&name.as_str()) {
                details.push(format!(
                    "src/{name}: {labels} label() calls, {} UI literals{}",
                    literals.len(),
                    literals.iter().take(5).fold(String::new(), |mut out, f| {
                        let _ = write!(
                            out,
                            "
    line {}: {:?}",
                            f.line, f.text
                        );
                        out
                    })
                ));
            }
        }
    }
    assert!(
        details.is_empty(),
        "hardcoded interface text outside NOT_MIGRATED (use t()/tr!, see docs/LOCALIZATION.md):\n  {}",
        details.join("\n  ")
    );
    let clean: Vec<&&str> = NOT_MIGRATED
        .iter()
        .filter(|name| !flagged.contains(**name))
        .collect();
    assert!(
        clean.is_empty(),
        "these files are migrated; remove them from NOT_MIGRATED in src/i18n/tests.rs: {clean:?}"
    );
}

#[test]
fn scanner_reads_label_calls_and_literals() {
    let src = r#"
fn f(language: Language, ui: &mut Ui) {
    // ui.label("in a comment");
    let a = language.label("Say \"hi\" {x}", "Sag \"hallo\"");
    let b = context.language.label(
        "Line one \
         continues",
        "Zeile",
    );
    let c = language.label(&format!("{n}"), "x");
    ui.label(format!("{} · {}", language.label("Inner", "Innen"), 3));
    ui.label("Bare text");
    ui.label("px");
    ui.add(Plot::new("chart-id"));
    let ch = '"';
    ui.label(language.t("common-cancel"));
}
#[cfg(test)]
mod tests { fn g(ui: &mut Ui) { ui.label("Test text"); } }
"#;
    let calls = lint::label_calls(src);
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[0].literals,
        Some(("Say \"hi\" {x}".into(), "Sag \"hallo\"".into()))
    );
    assert_eq!(
        calls[1].literals.as_ref().map(|(en, _)| en.as_str()),
        Some("Line one continues")
    );
    assert!(calls[2].literals.is_none());
    assert!(calls[3].in_format && !calls[0].in_format);
    let literals: Vec<String> = lint::ui_literals(src).into_iter().map(|f| f.text).collect();
    assert_eq!(literals, ["Bare text"]);
    assert_eq!(lint::message_ids(src), [(16, "common-cancel".to_owned())]);
}

/// Ids that a table holds in quotes, found by how they begin.
fn tabled(code: &str, ids: &mut BTreeSet<String>) {
    for start in [
        "=> \"update-",
        "=> \"nina-import-",
        "\"driver-install-",
        "id: \"device-",
        "\"flat-red-",
        "\"flat-green-",
        "\"flat-blue-",
    ] {
        for (at, _) in code.match_indices(start) {
            let from = at + start.find('"').unwrap_or_default() + 1;
            if let Some(end) = code[from..].find('"') {
                ids.insert(code[from..from + end].to_owned());
            }
        }
    }
}

/// Every `.with_reason("id", ...)` literal in the daemon crates. Reasons of the plugin SDK stay
/// between a plugin and the daemon.
fn daemon_reason_ids() -> BTreeSet<String> {
    fn walk(dir: &Path, ids: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if path
                    .file_name()
                    .is_some_and(|name| name != "tests" && name != "plugin")
                {
                    walk(&path, ids);
                }
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let code = text.split("#[cfg(test)]").next().unwrap_or("");
                for (at, _) in code.match_indices("with_reason(") {
                    let rest = code[at + "with_reason(".len()..].trim_start();
                    if let Some(rest) = rest.strip_prefix('"')
                        && let Some(end) = rest.find('"')
                    {
                        ids.insert(rest[..end].to_owned());
                    }
                }
                // Polar alignment names the reason next to its text.
                for (at, call) in code.match_indices("PolarServiceError::Refused(") {
                    let rest = code[at + call.len()..].trim_start();
                    if let Some(rest) = rest.strip_prefix('"')
                        && let Some(end) = rest.find('"')
                    {
                        ids.insert(rest[..end].to_owned());
                    }
                }
                // The updater, the N.I.N.A. file reader, the advice for a missing driver, the reason of
                // a stopped one and saturated flats keep their ids in tables.
                tabled(code, ids);
                // Errors without a reason of the driver get a general one here.
                if path.ends_with("equipment/src/explain.rs") || path.ends_with("core/src/error.rs")
                {
                    ids.extend(
                        code.split('"')
                            .filter(|part| {
                                part.starts_with("device-")
                                    && part.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
                            })
                            .map(str::to_owned),
                    );
                }
                // Refusals of the instances: the problem code, then the id.
                for (at, code_name) in code.match_indices("ProblemCode::") {
                    let rest = &code[at + code_name.len()..];
                    let Some((_, rest)) = rest.split_once(',') else {
                        continue;
                    };
                    if path.components().any(|part| {
                        part.as_os_str() == "instances" || part.as_os_str() == "instances.rs"
                    }) && let Some(rest) = rest.trim_start().strip_prefix('"')
                        && let Some(end) = rest.find('"')
                        && !rest[..end].contains(' ')
                    {
                        ids.insert(rest[..end].to_owned());
                    }
                }
                // Problem bodies built by hand (the MCP session limit).
                for (at, _) in code.match_indices("\"reason\": ") {
                    let rest = &code[at + "\"reason\": ".len()..];
                    if let Some(rest) = rest.strip_prefix('"')
                        && let Some(end) = rest.find('"')
                        && rest[..end].starts_with("mcp-")
                    {
                        ids.insert(rest[..end].to_owned());
                    }
                }
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
    let mut ids = BTreeSet::new();
    walk(&crates, &mut ids);
    ids.extend(
        ferrosky_proto::VALUE_REASONS
            .iter()
            .map(ToString::to_string),
    );
    ids
}

#[test]
fn every_daemon_error_reason_has_a_message_and_the_reverse() {
    let english = english();
    let ids = daemon_reason_ids();
    assert!(ids.len() > 10, "found only {} reason ids", ids.len());
    let missing: Vec<String> = ids
        .iter()
        .filter(|id| !english.texts.contains_key(format!("error-{id}").as_str()))
        .map(|id| format!("error-{id}"))
        .collect();
    assert!(
        missing.is_empty(),
        "reasons without a message in locales/en/errors.ftl:\n  {}",
        missing.join("\n  ")
    );
    let unused: Vec<&str> = english
        .texts
        .keys()
        .map(|id| &**id)
        .filter(|id| {
            id.strip_prefix("error-")
                .is_some_and(|reason| !ids.contains(reason))
        })
        .collect();
    assert!(
        unused.is_empty(),
        "messages in errors.ftl for reasons no daemon code sends:\n  {}",
        unused.join("\n  ")
    );
}

#[test]
fn client_errors_use_the_reason_text_in_the_language() {
    use ferrosky_client::ClientError;
    use ferrosky_proto::{Problem, ProblemCode};
    let problem = Problem::new(ProblemCode::InvalidState, "the mount is busy: x")
        .with_reason("mount-busy", [("job".to_owned(), "mount.slew".to_owned())]);
    let error = ClientError::Problem(problem);
    assert_eq!(
        super::client_error_text_in(&error, Language::English),
        "The mount is busy: mount.slew is running."
    );
    assert_eq!(
        super::client_error_text_in(&error, Language::German),
        "Die Montierung ist belegt: mount.slew läuft."
    );
    // An unknown reason keeps the English detail; no reason keeps the client's own text.
    let unknown = Problem::new(ProblemCode::InvalidState, "English detail")
        .with_reason("not-in-the-catalogue", []);
    assert_eq!(
        super::client_error_text_in(&ClientError::Problem(unknown), Language::German),
        "English detail"
    );
    let plain = ClientError::Problem(Problem::new(ProblemCode::NotFound, "gone"));
    assert!(super::client_error_text_in(&plain, Language::German).ends_with("gone"));
    // A missing variable falls back to the detail instead of showing a broken text.
    let missing =
        Problem::new(ProblemCode::InvalidState, "busy detail").with_reason("mount-busy", []);
    assert_eq!(
        super::client_error_text_in(&ClientError::Problem(missing), Language::German),
        "busy detail"
    );
}
