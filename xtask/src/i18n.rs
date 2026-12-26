// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask i18n-migrate`: move `Language::label("English", "German")` calls of the GUI into
//! the Fluent catalogues in `bins/ferrosky-gui/locales`.
//!
//! Every call whose two arguments are plain string literals becomes `.t("<area>-<slug>")`, and
//! the texts are appended to `locales/en/<area>.ftl` and `locales/de/<area>.ftl`. A pair that
//! already exists in any catalogue reuses its id. Everything else is printed as a TODO list for
//! manual migration: calls with computed arguments, calls inside `format!` (which should become
//! one `tr!` message with variables) and string literals with words in UI calls. Running the
//! tool again changes nothing. See `docs/LOCALIZATION.md`.

#[path = "../../bins/ferrosky-gui/src/i18n/lint.rs"]
#[allow(
    dead_code,
    reason = "shared with the GUI tests; the migration uses a subset"
)]
mod lint;

use fluent_bundle::{FluentBundle, FluentResource};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: cargo xtask i18n-migrate <file.rs>... --area <area> [--dry-run]";

/// Ids dropped from generated slugs unless nothing else is left.
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "to", "of", "and", "or", "is", "are", "for",
];

/// Longest generated slug (without the area prefix), in bytes.
const MAX_SLUG: usize = 40;

/// Static text of every message per language, read from the existing catalogues.
struct Catalogue {
    /// lang -> id -> text (`None` when the message needs variables)
    texts: BTreeMap<String, HashMap<String, Option<String>>>,
    /// (en, de) -> id
    pairs: HashMap<(String, String), String>,
    ids: HashSet<String>,
}

impl Catalogue {
    fn load(locales: &Path) -> Result<Self, String> {
        let mut texts = BTreeMap::new();
        for dir in entries(locales)? {
            if !dir.is_dir() {
                continue;
            }
            let lang = dir
                .file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            let mut bundle = FluentBundle::new(vec![lang.parse().unwrap_or_default()]);
            bundle.set_use_isolating(false);
            let mut ids = Vec::new();
            for file in entries(&dir)? {
                if file.extension().and_then(|e| e.to_str()) != Some("ftl") {
                    continue;
                }
                let source = std::fs::read_to_string(&file)
                    .map_err(|e| format!("cannot read {}: {e}", file.display()))?;
                let resource = FluentResource::try_new(source)
                    .map_err(|(_, errors)| format!("{}: {errors:?}", file.display()))?;
                ids.extend(resource.entries().filter_map(|entry| match entry {
                    fluent_syntax::ast::Entry::Message(m) => Some(m.id.name.to_owned()),
                    _ => None,
                }));
                let _ = bundle.add_resource(resource);
            }
            let map: HashMap<String, Option<String>> = ids
                .into_iter()
                .map(|id| {
                    let text = static_text(&bundle, &id);
                    (id, text)
                })
                .collect();
            texts.insert(lang, map);
        }
        let mut pairs = HashMap::new();
        if let (Some(en), Some(de)) = (texts.get("en"), texts.get("de")) {
            for (id, text) in en {
                if let (Some(en_text), Some(Some(de_text))) = (text, de.get(id)) {
                    pairs
                        .entry((en_text.clone(), de_text.clone()))
                        .or_insert_with(|| id.clone());
                }
            }
        }
        let ids = texts.values().flat_map(|m| m.keys().cloned()).collect();
        Ok(Self { texts, pairs, ids })
    }

    fn languages(&self) -> Vec<String> {
        self.texts.keys().cloned().collect()
    }
}

fn static_text(bundle: &FluentBundle<FluentResource>, id: &str) -> Option<String> {
    let pattern = bundle.get_message(id)?.value()?;
    let mut errors = Vec::new();
    let text = bundle.format_pattern(pattern, None, &mut errors);
    errors.is_empty().then(|| text.into_owned())
}

fn entries(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut list: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    list.sort();
    Ok(list)
}

/// Run the command with its arguments (after `i18n-migrate`).
pub fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut files = Vec::new();
    let mut area = None;
    let mut dry_run = false;
    let mut args = args;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--area" => area = args.next(),
            "--dry-run" => dry_run = true,
            other if other.starts_with('-') => return Err(USAGE.into()),
            other => files.push(PathBuf::from(other)),
        }
    }
    let area = area.ok_or(USAGE)?;
    if files.is_empty() {
        return Err(USAGE.into());
    }
    if !area.starts_with(|c: char| c.is_ascii_lowercase())
        || !area
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(format!("area `{area}` must be kebab-case, e.g. `capture`"));
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("no workspace root")?
        .to_path_buf();
    let gui = workspace.join("bins/ferrosky-gui");
    let locales = gui.join("locales");
    let mut catalogue = Catalogue::load(&locales)?;
    let languages = catalogue.languages();
    if languages != ["de", "en"] {
        return Err(format!(
            "the tool writes English and German; found locales {languages:?}. Add the new \
             language's entries by hand."
        ));
    }
    let mut new_entries: Vec<(String, String, String)> = Vec::new();
    let mut todo = Vec::new();
    for file in &files {
        let path = [PathBuf::new(), workspace.clone(), gui.clone()]
            .iter()
            .map(|base| base.join(file))
            .find(|p| p.is_file())
            .ok_or_else(|| format!("{} not found", file.display()))?;
        let shown = path
            .strip_prefix(&gui)
            .or_else(|_| path.strip_prefix(&workspace))
            .unwrap_or(&path)
            .display()
            .to_string()
            .replace('\\', "/");
        let report = migrate_file(&path, &shown, &area, &mut catalogue, dry_run)?;
        println!(
            "{shown}: {} label() calls rewritten ({} new messages, {} reused)",
            report.rewritten,
            report.new_entries.len(),
            report.rewritten - report.new_entries.len()
        );
        new_entries.extend(report.new_entries);
        todo.extend(report.todo);
    }
    if !new_entries.is_empty() && !dry_run {
        append(
            &locales.join("en").join(format!("{area}.ftl")),
            &area,
            &new_entries,
            |e| &e.1,
        )?;
        append(
            &locales.join("de").join(format!("{area}.ftl")),
            &area,
            &new_entries,
            |e| &e.2,
        )?;
        println!(
            "appended {} messages to locales/{{en,de}}/{area}.ftl",
            new_entries.len()
        );
    }
    if dry_run {
        println!("dry run: nothing written");
    }
    if todo.is_empty() {
        println!("nothing left to migrate by hand");
    } else {
        println!("\nTODO, migrate by hand ({}):", todo.len());
        for line in &todo {
            println!("  {line}");
        }
    }
    Ok(())
}

struct FileReport {
    rewritten: usize,
    /// (id, encoded en, encoded de)
    new_entries: Vec<(String, String, String)>,
    todo: Vec<String>,
}

fn migrate_file(
    path: &Path,
    shown: &str,
    area: &str,
    catalogue: &mut Catalogue,
    dry_run: bool,
) -> Result<FileReport, String> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut report = FileReport {
        rewritten: 0,
        new_entries: Vec::new(),
        todo: Vec::new(),
    };
    let mut replacements = Vec::new();
    for call in lint::label_calls(&source) {
        let Some((en, de)) = call.literals else {
            let snippet: String = source[call.span.clone()]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(90)
                .collect();
            report.todo.push(format!(
                "{shown}:{}: label() with computed arguments: {snippet}",
                call.line
            ));
            continue;
        };
        let key = (en.clone(), de.clone());
        let id = if let Some(id) = catalogue.pairs.get(&key) {
            id.clone()
        } else {
            let (Some(en_ftl), Some(de_ftl)) = (encode(&en), encode(&de)) else {
                report.todo.push(format!(
                    "{shown}:{}: text cannot be written to Fluent unchanged: {en:?}",
                    call.line
                ));
                continue;
            };
            let id = new_id(area, &en, &catalogue.ids);
            catalogue.ids.insert(id.clone());
            catalogue.pairs.insert(key, id.clone());
            report.new_entries.push((id.clone(), en_ftl, de_ftl));
            id
        };
        if call.in_format {
            report.todo.push(format!(
                "{shown}:{}: `{id}` is used inside format!; turn the whole format! into one \
                 tr! message with variables",
                call.line
            ));
        }
        replacements.push((call.span, format!(".t(\"{id}\")")));
        report.rewritten += 1;
    }
    let mut migrated = source.clone();
    for (span, text) in replacements.iter().rev() {
        migrated.replace_range(span.clone(), text);
    }
    for finding in lint::ui_literals(&migrated) {
        report.todo.push(format!(
            "{shown}:{}: literal text in a UI call: {:?}",
            finding.line, finding.text
        ));
    }
    if !replacements.is_empty() && !dry_run {
        std::fs::write(path, migrated)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    Ok(report)
}

/// `<area>-<slug of the English text>`, made unique against `taken`.
fn new_id(area: &str, english: &str, taken: &HashSet<String>) -> String {
    let words: Vec<String> = english
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let content: Vec<&String> = words
        .iter()
        .filter(|w| !STOP_WORDS.contains(&w.as_str()))
        .collect();
    let chosen = if content.is_empty() {
        words.iter().collect()
    } else {
        content
    };
    let mut slug = String::new();
    for word in chosen {
        if !slug.is_empty() && slug.len() + 1 + word.len() > MAX_SLUG {
            break;
        }
        if !slug.is_empty() {
            slug.push('-');
        }
        slug.push_str(word);
    }
    if slug.is_empty() {
        slug.push_str("text");
    }
    let base = format!("{area}-{slug}");
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

/// The Fluent pattern (everything after `id =`) for `text`, checked by formatting it back.
fn encode(text: &str) -> Option<String> {
    if text.chars().any(|c| c.is_control() && c != '\n') {
        return None;
    }
    let lines: Vec<String> = text.split('\n').map(encode_line).collect();
    let pattern = if lines.len() == 1 {
        format!(" {}", lines[0])
    } else {
        lines.iter().fold(String::new(), |mut out, line| {
            let _ = write!(out, "\n    {line}");
            out
        })
    };
    let resource = FluentResource::try_new(format!("check ={pattern}\n")).ok()?;
    let mut bundle = FluentBundle::new(vec!["en".parse().unwrap_or_default()]);
    bundle.set_use_isolating(false);
    bundle.add_resource(resource).ok()?;
    (static_text(&bundle, "check").as_deref() == Some(text)).then_some(pattern)
}

fn encode_line(line: &str) -> String {
    if line.is_empty() {
        return "{\"\"}".into();
    }
    let body = line.trim_start_matches(' ');
    let lead = line.len() - body.len();
    let trimmed = body.trim_end_matches(' ');
    let trail = body.len() - trimmed.len();
    let mut out = String::new();
    if lead > 0 {
        let _ = write!(out, "{{\"{}\"}}", " ".repeat(lead));
    }
    for (index, c) in trimmed.chars().enumerate() {
        match c {
            '{' | '}' => {
                let _ = write!(out, "{{\"{c}\"}}");
            }
            '[' | '*' | '.' if index == 0 && lead == 0 => {
                let _ = write!(out, "{{\"{c}\"}}");
            }
            _ => out.push(c),
        }
    }
    if trail > 0 {
        let _ = write!(out, "{{\"{}\"}}", " ".repeat(trail));
    }
    out
}

/// Append `id = text` lines to a catalogue file, creating it with a header when needed.
fn append(
    path: &Path,
    area: &str,
    entries: &[(String, String, String)],
    text: impl Fn(&(String, String, String)) -> &String,
) -> Result<(), String> {
    let mut content = std::fs::read_to_string(path).unwrap_or_default();
    if content.is_empty() {
        let _ = writeln!(content, "## {area}\n");
    } else if !content.ends_with('\n') {
        content.push('\n');
    }
    for entry in entries {
        let _ = writeln!(content, "{} ={}", entry.0, text(entry));
    }
    std::fs::write(path, content).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_text_that_fluent_would_change() {
        for text in [
            "Plain text.",
            "Braces {x} and }",
            "  leading and trailing  ",
            "[not a variant]",
            "*star",
            ".dot",
            "two\nlines",
            "gap\n\n  indented",
            "",
            "Quote \" and backslash \\",
        ] {
            assert!(encode(text).is_some(), "{text:?}");
        }
        assert!(encode("tab\there").is_none());
    }

    #[test]
    fn ids_are_short_readable_and_unique() {
        let mut taken = HashSet::new();
        let id = new_id("guiding", "Connect to the daemon to start guiding.", &taken);
        assert_eq!(id, "guiding-connect-daemon-start-guiding");
        taken.insert(id);
        assert_eq!(
            new_id("guiding", "Connect the daemon, start guiding", &taken),
            "guiding-connect-daemon-start-guiding-2"
        );
        assert_eq!(new_id("common", "…", &taken), "common-text");
    }
}
