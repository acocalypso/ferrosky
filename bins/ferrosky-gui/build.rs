// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Embed the Fluent catalogues in `locales/<lang>/*.ftl` and reject inconsistent ones.
//!
//! The build fails when a file does not parse, when a locale lacks a file or a message that
//! another locale has, when two files of one locale define the same message, or when the same
//! message uses different variables or attributes in two locales. English (`en`) is the source
//! locale. See `docs/LOCALIZATION.md`.

use fluent_syntax::ast::{
    CallArguments, Entry, Expression, InlineExpression, Pattern, PatternElement,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Everything a message exposes to code: its attribute names and every variable it reads.
#[derive(PartialEq, Eq)]
struct Shape {
    has_value: bool,
    attributes: BTreeSet<String>,
    variables: BTreeSet<String>,
}

/// file name -> message (or `-term`) id -> shape
type Locale = BTreeMap<String, BTreeMap<String, Shape>>;

/// The icon of the program file, which Explorer and the task bar show.
fn embed_icon() {
    const ICON: &str = "../../assets/icons/windows/ferrosky.ico";
    println!("cargo::rerun-if-changed={ICON}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(ICON);
    winresource::WindowsResource::new()
        .set_icon(path.to_str().expect("the icon path is UTF-8"))
        .set("FileDescription", "Ferrosky")
        .compile_for("ferrosky-gui")
        .expect("cannot embed the icon");
}

fn main() {
    embed_icon();
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"))
        .join("locales");
    println!("cargo:rerun-if-changed={}", root.display());
    let mut errors = Vec::new();
    let mut locales: BTreeMap<String, (Locale, Vec<(String, PathBuf)>)> = BTreeMap::new();
    for dir in sorted_entries(&root) {
        if !dir.is_dir() {
            continue;
        }
        let lang = file_name(&dir);
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut locale = Locale::new();
        let mut files = Vec::new();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for file in sorted_entries(&dir) {
            if file.extension().and_then(|e| e.to_str()) != Some("ftl") {
                continue;
            }
            println!("cargo:rerun-if-changed={}", file.display());
            let name = file_name(&file);
            let source = std::fs::read_to_string(&file)
                .unwrap_or_else(|e| panic!("cannot read {}: {e}", file.display()));
            reject_typographic_tells(&source, &format!("{lang}/{name}"), &mut errors);
            let messages = parse(&source, &format!("{lang}/{name}"), &mut errors);
            for id in messages.keys() {
                if let Some(other) = seen.insert(id.clone(), name.clone()) {
                    errors.push(format!(
                        "{lang}: `{id}` is defined in both {other} and {name}"
                    ));
                }
            }
            locale.insert(name.clone(), messages);
            files.push((name, file));
        }
        locales.insert(lang, (locale, files));
    }
    let Some((source, _)) = locales.get("en") else {
        panic!("{} has no `en` folder (the source locale)", root.display());
    };
    for (lang, (locale, _)) in &locales {
        if lang != "en" {
            compare(source, locale, lang, &mut errors);
        }
    }
    assert!(
        errors.is_empty(),
        "invalid Fluent catalogues:\n  {}",
        errors.join("\n  ")
    );
    let mut table = String::from(
        "/// Embedded catalogues: (language code, [(file name, Fluent source)]).\n\
         pub(crate) static LOCALES: &[(&str, &[(&str, &str)])] = &[\n",
    );
    for (lang, (_, files)) in &locales {
        let _ = writeln!(table, "    ({lang:?}, &[");
        for (name, path) in files {
            let _ = writeln!(
                table,
                "        ({name:?}, include_str!({:?})),",
                path.display().to_string()
            );
        }
        table.push_str("    ]),\n");
    }
    table.push_str("];\n");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("locales.rs");
    std::fs::write(&out, table).unwrap_or_else(|e| panic!("cannot write {}: {e}", out.display()));
}

/// Characters that read as generated text: middle dot, ellipsis, en dash, em dash and
/// multiplication sign. Messages use commas, colons, "..." and plain "x" or "to" instead.
const TELLS: [char; 5] = ['\u{b7}', '\u{2026}', '\u{2013}', '\u{2014}', '\u{d7}'];

fn reject_typographic_tells(source: &str, file: &str, errors: &mut Vec<String>) {
    for (number, line) in source.lines().enumerate() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if let Some(tell) = line.chars().find(|c| TELLS.contains(c)) {
            errors.push(format!(
                "{file}:{}: U+{:04X} is not allowed in messages",
                number + 1,
                u32::from(tell)
            ));
        }
    }
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();
    entries
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

fn parse(source: &str, label: &str, errors: &mut Vec<String>) -> BTreeMap<String, Shape> {
    let resource = match fluent_syntax::parser::parse(source) {
        Ok(resource) => resource,
        Err((resource, parse_errors)) => {
            for error in parse_errors {
                let line = source[..error.pos.start.min(source.len())]
                    .lines()
                    .count()
                    .max(1);
                errors.push(format!("{label}:{line}: {:?}", error.kind));
            }
            resource
        }
    };
    let mut messages = BTreeMap::new();
    for entry in resource.body {
        let (id, value, attributes) = match entry {
            Entry::Message(message) => (
                message.id.name.to_owned(),
                message.value,
                message.attributes,
            ),
            Entry::Term(term) => (
                format!("-{}", term.id.name),
                Some(term.value),
                term.attributes,
            ),
            Entry::Junk { content } => {
                errors.push(format!("{label}: unparsable entry {:?}", content.trim()));
                continue;
            }
            _ => continue,
        };
        let mut variables = BTreeSet::new();
        if let Some(value) = &value {
            pattern_variables(value, &mut variables);
        }
        for attribute in &attributes {
            pattern_variables(&attribute.value, &mut variables);
        }
        let shape = Shape {
            has_value: value.is_some(),
            attributes: attributes.iter().map(|a| a.id.name.to_owned()).collect(),
            variables,
        };
        if messages.insert(id.clone(), shape).is_some() {
            errors.push(format!("{label}: `{id}` is defined twice"));
        }
    }
    messages
}

fn pattern_variables(pattern: &Pattern<&str>, out: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            expression_variables(expression, out);
        }
    }
}

fn expression_variables(expression: &Expression<&str>, out: &mut BTreeSet<String>) {
    match expression {
        Expression::Select { selector, variants } => {
            inline_variables(selector, out);
            for variant in variants {
                pattern_variables(&variant.value, out);
            }
        }
        Expression::Inline(inline) => inline_variables(inline, out),
    }
}

fn inline_variables(inline: &InlineExpression<&str>, out: &mut BTreeSet<String>) {
    match inline {
        InlineExpression::VariableReference { id } => {
            out.insert(id.name.to_owned());
        }
        InlineExpression::FunctionReference { arguments, .. } => {
            argument_variables(arguments, out);
        }
        InlineExpression::TermReference {
            arguments: Some(arguments),
            ..
        } => argument_variables(arguments, out),
        InlineExpression::Placeable { expression } => expression_variables(expression, out),
        _ => {}
    }
}

fn argument_variables(arguments: &CallArguments<&str>, out: &mut BTreeSet<String>) {
    for positional in &arguments.positional {
        inline_variables(positional, out);
    }
    for named in &arguments.named {
        inline_variables(&named.value, out);
    }
}

fn compare(source: &Locale, other: &Locale, lang: &str, errors: &mut Vec<String>) {
    let files: BTreeSet<&String> = source.keys().chain(other.keys()).collect();
    for file in files {
        let (Some(en), Some(tr)) = (source.get(file), other.get(file)) else {
            let missing = if source.contains_key(file) {
                lang
            } else {
                "en"
            };
            errors.push(format!("{missing}/{file} is missing"));
            continue;
        };
        for (id, shape) in en {
            match tr.get(id) {
                None => errors.push(format!("{lang}/{file}: `{id}` is missing")),
                Some(translated) if translated != shape => errors.push(format!(
                    "{lang}/{file}: `{id}` differs from en (value, attributes or variables: \
                     en {:?} {:?}, {lang} {:?} {:?})",
                    shape.attributes, shape.variables, translated.attributes, translated.variables
                )),
                Some(_) => {}
            }
        }
        for id in tr.keys().filter(|id| !en.contains_key(*id)) {
            errors.push(format!("{lang}/{file}: `{id}` is not in en/{file}"));
        }
    }
}
