// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Redaction and masking rules of the diagnostics bundle.
//!
//! - Secrets: every config or JSON field whose name contains `token`, `password`, `passwd`,
//!   `secret`, `key`, `credential` or `passphrase` (case and `_`/`-` ignored) is replaced by
//!   [`REDACTED`] when it holds a string, an array or a table. Numbers and booleans stay. In a
//!   `{name|label, value}` record (device properties) a secret `name` or `label` redacts the
//!   sibling `value`.
//! - Sequence commands: the `args` of every `sequence_commands` entry are replaced; the
//!   executable stays.
//! - URLs: the user-info part of `scheme://user:pass@host` is replaced.
//! - Free text (logs): `Bearer <x>`, `Authorization:` values and `token=`, `password=`,
//!   `secret=`, `apikey=`, `api_key=` values (also with `:`, whitespace and quoted keys) are
//!   replaced, as is the argument after `--token`, `--password`, `--pass`, `--key`, `--secret`,
//!   `--api-key` and `-p`.
//! - Paths: the home directory is replaced by `~` (plain, JSON-escaped and `/` spelling;
//!   case-insensitive for Windows paths), and the user name in any `C:\Users\<name>`,
//!   `/Users/<name>` or `/home/<name>` path by `<user>`.
//! - Site location: latitude and longitude rounded to 1 decimal in JSON (by key, in
//!   `{name|label, value}` records such as INDI `GEOGRAPHIC_COORD`, and any decimal number
//!   within 0.05° of the site), elevations rounded to 100 m, and coordinates masked in text.
//! - Site names: `observer` and `observatory` masked unless kept.

use ferrosky_guiding::internal::incident_archive::LocationMask;
use serde_json::Value;

/// Replacement of a secret value.
pub const REDACTED: &str = "<redacted>";
/// Replacement of the user name in a home path.
pub const USER: &str = "<user>";
/// Numbers this close to the site latitude or longitude (degrees) are rounded.
pub const NEAR_SITE_DEG: f64 = 0.05;

/// Name fragments that mark a secret field.
const SECRET_FRAGMENTS: [&str; 7] = [
    "token",
    "password",
    "passwd",
    "secret",
    "key",
    "credential",
    "passphrase",
];

/// Key fragments whose `=`/`:` value is masked in free text.
const TEXT_SECRET_KEYS: [&str; 7] = [
    "token", "password", "passwd", "secret", "apikey", "api_key", "api-key",
];

/// Command-line options whose next argument is a secret.
const SECRET_FLAGS: [&str; 7] = [
    "--token",
    "--password",
    "--pass",
    "--key",
    "--secret",
    "--api-key",
    "-p",
];

/// Path segments followed by a user name.
const USER_DIRS: [&str; 2] = ["users", "home"];
/// User directories that name no person.
const SHARED_USERS: [&str; 5] = ["public", "default", "shared", "all users", "default user"];

/// Return the end of a quoted value, honoring backslash escapes.
fn quoted_end(value: &str, quote: char) -> usize {
    let mut escaped = false;
    for (offset, ch) in value.char_indices() {
        if ch == '\n' || ch == '\r' || (!escaped && ch == quote) {
            return offset;
        }
        escaped = !escaped && ch == '\\';
    }
    value.len()
}

/// The human-readable redaction rules (README and preview).
#[must_use]
pub fn rules(include_location: bool, include_site_names: bool) -> Vec<String> {
    let mut rules = vec![
        "tokens.toml (API tokens) is never included".to_owned(),
        format!(
            "config and profile fields named *token*, *password*, *secret*, *key*, *credential* \
             or *passphrase*, and the value of device properties with such a name or label, are \
             replaced by {REDACTED}"
        ),
        "the arguments of configured sequence commands are replaced (the executable stays)"
            .to_owned(),
        "user names and passwords in URLs (scheme://user:pass@host) are replaced".to_owned(),
        "Bearer tokens, Authorization values, token=/password=/secret=/apikey= values and the \
         argument after --token/--password/--pass/--key/--secret/--api-key/-p in logs are \
         replaced"
            .to_owned(),
        format!(
            "the home directory is replaced by ~ and the user name in C:\\Users\\<name>, \
             /Users/<name> and /home/<name> paths by {USER}"
        ),
    ];
    if include_location {
        rules.push("the site location is included unmasked (includeLocation=true)".to_owned());
    } else {
        rules.push(
            "the site latitude and longitude are rounded to 1 decimal in structured data \
             (profile fields, device properties such as GEOGRAPHIC_COORD and any number within \
             0.05 degrees of the site), elevations to 100 m, and masked as \
             <latitude>/<longitude> in text"
                .to_owned(),
        );
    }
    if include_site_names {
        rules.push(
            "the observer and observatory names are included (includeSiteNames=true)".to_owned(),
        );
    } else {
        rules.push(
            "the observer and observatory names are masked as <observer>/<observatory>".to_owned(),
        );
    }
    rules
}

/// True when a field name names a secret.
#[must_use]
pub fn is_secret_name(name: &str) -> bool {
    let folded: String = name
        .chars()
        .filter(|c| !matches!(c, '_' | '-' | ' ' | '.'))
        .flat_map(char::to_lowercase)
        .collect();
    SECRET_FRAGMENTS.iter().any(|f| folded.contains(f))
}

/// True when a command-line argument announces a secret as the next argument.
fn is_secret_flag(arg: &str) -> bool {
    SECRET_FLAGS.iter().any(|f| arg.eq_ignore_ascii_case(f))
}

/// Replace secret fields of a TOML value in place (recursively).
pub fn redact_toml(value: &mut toml::Value) {
    match value {
        toml::Value::Table(table) => {
            for (name, item) in table.iter_mut() {
                if is_secret_name(name)
                    && matches!(
                        item,
                        toml::Value::String(_) | toml::Value::Array(_) | toml::Value::Table(_)
                    )
                {
                    *item = toml::Value::String(REDACTED.to_owned());
                } else if name == "sequence_commands"
                    && let toml::Value::Table(commands) = item
                {
                    for (_, command) in commands.iter_mut() {
                        if let toml::Value::Table(fields) = command
                            && let Some(args) = fields.get_mut("args")
                            && args.as_array().is_none_or(|a| !a.is_empty())
                        {
                            *args = toml::Value::String(REDACTED.to_owned());
                        }
                        redact_toml(command);
                    }
                } else {
                    redact_toml(item);
                }
            }
        }
        toml::Value::Array(items) => {
            redact_flag_arguments(items, toml::Value::as_str, |v| {
                *v = toml::Value::String(REDACTED.to_owned());
            });
            items.iter_mut().for_each(redact_toml);
        }
        toml::Value::String(s) => {
            *s = mask_credentials(s);
        }
        _ => {}
    }
}

/// In an argument list, replace the element after a secret flag (`["--token", "x"]`).
fn redact_flag_arguments<T>(
    items: &mut [T],
    as_str: impl Fn(&T) -> Option<&str>,
    redact: impl Fn(&mut T),
) {
    for index in 1..items.len() {
        if as_str(&items[index - 1]).is_some_and(is_secret_flag)
            && as_str(&items[index]).is_some_and(|s| s != REDACTED)
        {
            redact(&mut items[index]);
        }
    }
}

/// Replace secret fields of a JSON value in place (recursively).
pub fn redact_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            // a `{name|label, value}` record (device property) with a secret name
            let secret_record = ["name", "label"].iter().any(|key| {
                map.get(*key)
                    .and_then(Value::as_str)
                    .is_some_and(is_secret_name)
            });
            for (name, item) in map.iter_mut() {
                let secret_shape = match item {
                    Value::String(s) => !s.is_empty(),
                    Value::Array(_) | Value::Object(_) => true,
                    _ => false,
                };
                let record_value = secret_record && name == "value" && !item.is_null();
                if record_value || (secret_shape && is_secret_name(name)) {
                    *item = Value::String(REDACTED.to_owned());
                } else {
                    redact_json(item);
                }
            }
        }
        Value::Array(items) => {
            redact_flag_arguments(items, Value::as_str, |v| {
                *v = Value::String(REDACTED.to_owned());
            });
            items.iter_mut().for_each(redact_json);
        }
        Value::String(s) => {
            *s = mask_credentials(s);
        }
        _ => {}
    }
}

/// Which site value a field or property name names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SiteField {
    Coordinate,
    Elevation,
}

/// The site value named by a field or property name (`latitudeDeg`, `GEOGRAPHIC_COORD/LAT`,
/// `Site Long`, `elevationM`), split into alphanumeric words.
fn site_field(name: &str) -> Option<SiteField> {
    let mut site = None;
    for word in name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let word = word.to_ascii_lowercase();
        if word.contains("elevation") || word == "elev" {
            return Some(SiteField::Elevation);
        }
        if word.contains("latitude")
            || word.contains("longitude")
            || word.contains("geographic")
            || word.starts_with("site")
            || matches!(word.as_str(), "lat" | "lon" | "long" | "lng")
        {
            site = Some(SiteField::Coordinate);
        }
    }
    site
}

/// Round a site value (coordinates to 0.1°, elevations to 100 m).
fn round_site_value(field: SiteField, value: &mut Value) {
    let Some(v) = value.as_f64() else {
        return;
    };
    let rounded = match field {
        SiteField::Coordinate => (v * 10.0).round() / 10.0,
        SiteField::Elevation => (v / 100.0).round() * 100.0,
    };
    if let Some(n) = serde_json::Number::from_f64(rounded) {
        *value = Value::Number(n);
    }
}

/// Round the site location in a JSON value (recursively): numbers in fields named like a
/// latitude, longitude or elevation, and the `value` of `{name|label, value}` records (device
/// properties) whose name or label names one.
pub fn round_location_json(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let record = ["name", "label"]
                .iter()
                .filter_map(|key| map.get(*key).and_then(Value::as_str))
                .find_map(site_field);
            for (name, item) in map.iter_mut() {
                let field = if name == "value" {
                    record
                } else {
                    site_field(name).filter(|_| name != "name" && name != "label")
                };
                match field {
                    Some(field) if item.is_number() => round_site_value(field, item),
                    _ => round_location_json(item),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(round_location_json),
        _ => {}
    }
}

/// `scheme://user:pass@host/...` with the user info replaced; `None` when there is none.
#[must_use]
pub fn mask_url_credentials(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut changed = false;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let authority_end = tail
            .find(|c: char| matches!(c, '/' | '?' | '#') || c.is_whitespace())
            .unwrap_or(tail.len());
        let authority = &tail[..authority_end];
        if let Some(at) = authority.rfind('@')
            && at > 0
        {
            out.push_str(REDACTED);
            out.push_str(&authority[at..]);
            changed = true;
        } else {
            out.push_str(authority);
        }
        rest = &tail[authority_end..];
    }
    out.push_str(rest);
    changed.then_some(out)
}

/// Replace every ASCII-case-insensitive occurrence of `needle` by `with`.
fn replace_ignore_case(text: &str, needle: &str, with: &str) -> String {
    if needle.is_empty() {
        return text.to_owned();
    }
    // ASCII lower-casing keeps the byte offsets
    let lower = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(i) = lower[at..].find(&needle) {
        out.push_str(&text[at..at + i]);
        out.push_str(with);
        at += i + needle.len();
    }
    out.push_str(&text[at..]);
    out
}

/// A Windows path (`C:\…`, `\\server\…` or any `\`): compared case-insensitively.
fn is_windows_path(path: &str) -> bool {
    path.contains('\\') || path.as_bytes().get(1) == Some(&b':')
}

/// Replace the home directory by `~`, in its plain, its JSON-escaped and its `/` spelling.
/// Windows paths are matched case-insensitively.
#[must_use]
pub fn mask_home(text: &str, home: Option<&str>) -> String {
    let Some(home) = home
        .map(|h| h.trim_end_matches(['/', '\\']))
        .filter(|h| h.len() > 1)
    else {
        return text.to_owned();
    };
    let windows = is_windows_path(home);
    let replace = |text: &str, needle: &str| {
        if windows {
            replace_ignore_case(text, needle, "~")
        } else {
            text.replace(needle, "~")
        }
    };
    let mut text = replace(text, home);
    if home.contains('\\') {
        text = replace(&text, &home.replace('\\', "\\\\"));
        text = replace(&text, &home.replace('\\', "/"));
    }
    text
}

/// Replace the user name in `C:\Users\<name>`, `/Users/<name>` and `/home/<name>` paths (also
/// JSON-escaped) by [`USER`].
#[must_use]
pub fn mask_user_dirs(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let is_sep = |b: u8| b == b'/' || b == b'\\';
    let mut ranges = Vec::new();
    for dir in USER_DIRS {
        let mut search = 0;
        while let Some(i) = lower[search..].find(dir) {
            let start = search + i;
            search = start + dir.len();
            if start == 0 || !is_sep(bytes[start - 1]) {
                continue;
            }
            let mut p = search;
            while p < bytes.len() && is_sep(bytes[p]) {
                p += 1;
            }
            if p == search {
                continue;
            }
            let end = text[p..]
                .find(|c: char| {
                    matches!(
                        c,
                        '/' | '\\' | '"' | '\'' | ':' | ';' | ',' | ')' | ']' | '}' | '>' | '<'
                    ) || c.is_whitespace()
                })
                .map_or(text.len(), |n| p + n);
            let name = &lower[p..end];
            if end > p && !SHARED_USERS.contains(&name) {
                ranges.push((p, end));
            }
        }
    }
    if ranges.is_empty() {
        return text.to_owned();
    }
    ranges.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in ranges {
        if start >= at {
            out.push_str(&text[at..start]);
            out.push_str(USER);
            at = end;
        }
    }
    out.push_str(&text[at..]);
    out
}

/// End of a free-text value starting at `from`.
fn value_end(text: &str, from: usize) -> usize {
    text[from..]
        .find(|c: char| {
            c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ';' | '}' | ')' | ']')
        })
        .map_or(text.len(), |n| from + n)
}

/// Where an unquoted free-text value ends.
#[derive(Clone, Copy)]
enum ValueEnd {
    /// At the end of a token (blank or punctuation).
    Token,
    /// At the end of the line.
    Line,
    /// At this unescaped closing quote (the value sits inside a quoted string).
    Quote(char),
}

/// The value range after a separator at `p` (skipping blanks), honoring quotes.
fn value_range(text: &str, mut p: usize, mode: ValueEnd) -> (usize, usize) {
    let bytes = text.as_bytes();
    while bytes.get(p).is_some_and(|b| matches!(b, b' ' | b'\t')) {
        p += 1;
    }
    let end = match (bytes.get(p), mode) {
        (Some(quote @ (b'"' | b'\'')), _) => {
            p += 1;
            p + quoted_end(&text[p..], char::from(*quote))
        }
        // inside a quoted string: up to its closing quote
        (_, ValueEnd::Quote(quote)) => p + quoted_end(&text[p..], quote),
        // the rest of the line (Digest parameters contain quotes and commas)
        (_, ValueEnd::Line) => text[p..].find(['\n', '\r']).map_or(text.len(), |n| p + n),
        (_, ValueEnd::Token) => value_end(text, p),
    };
    (p, end)
}

/// After a key ending at `p`: an optional closing quote, blanks and `=` or `:`; the position
/// after the separator.
fn after_separator(bytes: &[u8], mut p: usize) -> Option<usize> {
    if matches!(bytes.get(p), Some(b'"' | b'\'')) {
        p += 1;
    }
    while bytes.get(p).is_some_and(|b| matches!(b, b' ' | b'\t')) {
        p += 1;
    }
    match bytes.get(p) {
        Some(b'=' | b':') => Some(p + 1),
        _ => None,
    }
}

/// Replace bearer tokens, `Authorization` values, `token=`/`password=`/`secret=`/`apikey=`
/// values and the argument after a secret command-line flag in free text.
#[must_use]
pub fn mask_text_secrets(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    // byte ranges of secret values; ASCII lower-casing keeps the byte offsets
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut search = 0;
    while let Some(i) = lower[search..].find("bearer ") {
        let start = search + i + "bearer ".len();
        let end = value_end(text, start);
        if end > start {
            ranges.push((start, end));
        }
        search = start;
    }
    // `Authorization: <scheme> <credentials>`: keep the scheme, replace the rest of the value
    let mut search = 0;
    while let Some(i) = lower[search..].find("authorization") {
        let key_start = search + i;
        search = key_start + "authorization".len();
        // a quoted key (`"Authorization": …` inside JSON) ends its value at the closing quote
        let key_quote = key_start
            .checked_sub(1)
            .map(|k| bytes[k])
            .filter(|b| matches!(b, b'"' | b'\''));
        let Some(mut p) = after_separator(bytes, search) else {
            continue;
        };
        while bytes.get(p).is_some_and(|b| matches!(b, b' ' | b'\t')) {
            p += 1;
        }
        let scheme_end = lower[p..]
            .find(|c: char| !c.is_ascii_alphabetic())
            .map_or(lower.len(), |n| p + n);
        let mut single_token = false;
        if scheme_end > p && bytes.get(scheme_end) == Some(&b' ') {
            single_token = matches!(&lower[p..scheme_end], "bearer" | "basic");
            p = scheme_end + 1;
        }
        // Bearer and Basic carry one token; other schemes (Digest) take the rest of the value
        let mode = match key_quote {
            _ if single_token => ValueEnd::Token,
            Some(quote) => ValueEnd::Quote(char::from(quote)),
            None => ValueEnd::Line,
        };
        let (start, end) = value_range(text, p, mode);
        if end > start {
            ranges.push((start, end));
        }
    }
    for key in TEXT_SECRET_KEYS {
        let mut search = 0;
        while let Some(i) = lower[search..].find(key) {
            let p = search + i + key.len();
            search = p;
            // skip the rest of an identifier (`token_id` is not a token)
            if bytes
                .get(p)
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                continue;
            }
            let Some(p) = after_separator(bytes, p) else {
                continue;
            };
            let (start, end) = value_range(text, p, ValueEnd::Token);
            if end > start {
                ranges.push((start, end));
            }
        }
    }
    for flag in SECRET_FLAGS {
        let mut search = 0;
        while let Some(i) = lower[search..].find(flag) {
            let start = search + i;
            let p = start + flag.len();
            search = p;
            let at_word = start == 0
                || bytes[start - 1].is_ascii_whitespace()
                || matches!(bytes[start - 1], b'"' | b'\'' | b'[' | b'(');
            if !at_word || !bytes.get(p).is_some_and(|b| matches!(b, b' ' | b'\t')) {
                // `--token=x` is handled as a key
                continue;
            }
            let (start, end) = value_range(text, p, ValueEnd::Token);
            if end > start && !text[start..].starts_with('-') {
                ranges.push((start, end));
            }
        }
    }
    if ranges.is_empty() {
        return text.to_owned();
    }
    ranges.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in ranges {
        if start < at {
            at = at.max(end);
        } else {
            out.push_str(&text[at..start]);
            out.push_str(REDACTED);
            at = end;
        }
    }
    out.push_str(&text[at..]);
    out
}

fn mask_credentials(text: &str) -> String {
    let text = mask_text_secrets(text);
    mask_url_credentials(&text).unwrap_or(text)
}

/// True when `v` is a decimal number within [`NEAR_SITE_DEG`] of a site coordinate (also
/// sign-flipped and as an east longitude in 0..360°).
fn near_site(v: f64, latitude: Option<f64>, longitude: Option<f64>) -> bool {
    let near = |a: f64, b: f64| (a - b).abs() <= NEAR_SITE_DEG;
    let check = |site: Option<f64>| {
        site.filter(|s| s.abs() >= 1.0)
            .is_some_and(|s| near(v.abs(), s.abs()) || near(v, s.rem_euclid(360.0)))
    };
    v.is_finite() && (check(latitude) || check(longitude))
}

/// Replaces masked site names in text, whole words only.
fn replace_word_ignore_case(text: &str, needle: &str, with: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let needle = needle.to_ascii_lowercase();
    let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut search = 0;
    while let Some(i) = lower[search..].find(&needle) {
        let start = search + i;
        let end = start + needle.len();
        search = end;
        if word(lower[..start].chars().next_back()) || word(lower[end..].chars().next()) {
            continue;
        }
        out.push_str(&text[at..start]);
        out.push_str(with);
        at = end;
    }
    out.push_str(&text[at..]);
    out
}

/// What is masked in the text files of a bundle. The location patterns are compiled once.
#[derive(Clone, Debug, Default)]
pub struct Masker {
    home: Option<String>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    location: LocationMask,
    /// Mask `observer` and `observatory` fields.
    site_names: bool,
    /// Non-trivial observer and observatory names with their replacement.
    names: Vec<(String, &'static str)>,
}

impl Masker {
    /// A masker for secrets, credentials and paths; `home` is replaced by `~`.
    #[must_use]
    pub fn new(home: Option<String>) -> Self {
        Self {
            home,
            ..Self::default()
        }
    }

    /// Also mask the site location (rounded in JSON, masked in text).
    #[must_use]
    pub fn with_location(mut self, latitude: f64, longitude: f64) -> Self {
        self.latitude = Some(latitude);
        self.longitude = Some(longitude);
        self.location = LocationMask::new(self.latitude, self.longitude);
        self
    }

    /// Also mask the observer and observatory names (fields, and the names in text when they
    /// have at least 4 characters).
    #[must_use]
    pub fn with_site_names(mut self, observer: &str, observatory: &str) -> Self {
        self.site_names = true;
        for (name, token) in [(observer, "<observer>"), (observatory, "<observatory>")] {
            let name = name.trim();
            if name.chars().count() >= 4 {
                self.names.push((name.to_owned(), token));
            }
        }
        self
    }

    /// True when the site location is masked.
    #[must_use]
    pub fn masks_location(&self) -> bool {
        self.latitude.is_some() || self.longitude.is_some()
    }

    /// Mask a text file: secrets, URL credentials, paths, site names and the site location.
    #[must_use]
    pub fn text(&self, text: &str) -> String {
        let text = mask_credentials(text);
        let text = self.mask_paths(&text);
        let text = self.mask_names(&text);
        self.mask_location(&text)
    }

    /// The home directory and the user name in home paths.
    pub(crate) fn mask_paths(&self, text: &str) -> String {
        mask_user_dirs(&mask_home(text, self.home.as_deref()))
    }

    fn mask_names(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for (name, token) in &self.names {
            text = replace_word_ignore_case(&text, name, token);
        }
        text
    }

    fn mask_location(&self, text: &str) -> String {
        if self.location.is_empty() {
            return text.to_owned();
        }
        self.location.apply(text)
    }

    fn mask_location_in_strings(&self, value: &mut Value) {
        match value {
            Value::String(s) => *s = self.mask_location(s),
            Value::Array(values) => values
                .iter_mut()
                .for_each(|v| self.mask_location_in_strings(v)),
            Value::Object(map) => map
                .values_mut()
                .for_each(|v| self.mask_location_in_strings(v)),
            _ => {}
        }
    }

    /// Round every decimal number within [`NEAR_SITE_DEG`] of the site, whatever its key.
    fn round_near_site(&self, value: &mut Value) {
        match value {
            Value::Number(n) if n.is_f64() => {
                if n.as_f64()
                    .is_some_and(|v| near_site(v, self.latitude, self.longitude))
                {
                    round_site_value(SiteField::Coordinate, value);
                }
            }
            Value::Array(values) => values.iter_mut().for_each(|v| self.round_near_site(v)),
            Value::Object(map) => map.values_mut().for_each(|v| self.round_near_site(v)),
            _ => {}
        }
    }

    fn mask_site_fields(value: &mut Value) {
        match value {
            Value::Object(map) => {
                for (name, item) in map.iter_mut() {
                    let token = match name.to_ascii_lowercase().as_str() {
                        "observer" => Some("<observer>"),
                        "observatory" => Some("<observatory>"),
                        _ => None,
                    };
                    match (token, &item) {
                        (Some(token), Value::String(s)) if !s.is_empty() => {
                            *item = Value::String(token.to_owned());
                        }
                        _ => Self::mask_site_fields(item),
                    }
                }
            }
            Value::Array(values) => values.iter_mut().for_each(Self::mask_site_fields),
            _ => {}
        }
    }

    /// Mask a JSON document: secrets and URL credentials in the value, then paths and site
    /// names in the serialized text; the location is rounded and masked unless
    /// `keep_location` or the masker keeps it.
    #[must_use]
    pub fn json(&self, mut value: Value, keep_location: bool) -> String {
        redact_json(&mut value);
        if self.site_names {
            Self::mask_site_fields(&mut value);
        }
        if !keep_location && self.masks_location() {
            round_location_json(&mut value);
            self.round_near_site(&mut value);
            self.mask_location_in_strings(&mut value);
        }
        let text = serde_json::to_string_pretty(&value).unwrap_or_default();
        self.mask_names(&self.mask_paths(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn munich() -> Masker {
        Masker::new(Some("/home/jane".into())).with_location(48.137_154, 11.575_382)
    }

    #[test]
    fn secret_names() {
        for name in [
            "token",
            "api_key_env",
            "apiKey",
            "key",
            "Password",
            "client-secret",
            "credentials",
            "accessToken",
        ] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["port", "latitude", "name", "bind", "enabled"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn toml_secrets_are_redacted_and_plain_values_kept() {
        let mut v: toml::Value = toml::from_str(
            r#"
            [api]
            port = 7420
            [api.tls]
            cert = "c.pem"
            key = "k.pem"
            [platesolve.astrometry_net]
            base_url = "https://user:hunter2@nova.example/api"
            api_key_env = "MY_ENV"
            [x]
            token_count = 3
            [sequence_commands.prepare]
            executable = "/observatory/prepare"
            args = ["--quiet", "--host", "dome.local", "s3cr3t-positional"]
            [sequence_commands.empty]
            executable = "/observatory/empty"
            args = []
            [tools]
            run = ["--token", "flag-secret", "--verbose"]
            "#,
        )
        .unwrap();
        redact_toml(&mut v);
        let text = toml::to_string(&v).unwrap();
        assert!(!text.contains("k.pem"));
        assert!(!text.contains("MY_ENV"));
        assert!(!text.contains("hunter2"));
        assert!(text.contains("c.pem"));
        assert!(text.contains("7420"));
        assert!(text.contains("token_count = 3"), "numbers stay: {text}");
        assert!(text.contains("@nova.example/api"));
        assert!(!text.contains("s3cr3t-positional"), "{text}");
        assert!(!text.contains("dome.local"), "{text}");
        assert!(text.contains("/observatory/prepare"), "{text}");
        assert_eq!(
            v["sequence_commands"]["prepare"]["args"].as_str(),
            Some(REDACTED)
        );
        assert!(v["sequence_commands"]["empty"]["args"].is_array());
        assert!(!text.contains("flag-secret"), "{text}");
        assert!(text.contains("--verbose"), "{text}");
    }

    #[test]
    fn json_secrets_and_location() {
        let mut v = json!({
            "site": {"latitudeDeg": 48.137_154, "longitudeDeg": 11.575_382, "elevationM": 520.0},
            "web": {"apiKey": "abc", "keyEnabled": true, "url": "http://a:b@h:1/x"},
            "list": [{"password": "p"}],
            "argv": ["ferrosky", "--password", "argv-secret"]
        });
        redact_json(&mut v);
        round_location_json(&mut v);
        assert_eq!(v["site"]["latitudeDeg"], json!(48.1));
        assert_eq!(v["site"]["longitudeDeg"], json!(11.6));
        assert_eq!(v["site"]["elevationM"], json!(500.0));
        assert_eq!(v["web"]["apiKey"], REDACTED);
        assert_eq!(v["web"]["keyEnabled"], true);
        assert_eq!(v["web"]["url"], format!("http://{REDACTED}@h:1/x"));
        assert_eq!(v["list"][0]["password"], REDACTED);
        assert_eq!(v["argv"], json!(["ferrosky", "--password", REDACTED]));
    }

    #[test]
    fn secret_property_records_redact_their_value() {
        let mut v = json!([
            {"name": "AUTH/PASSWORD", "label": "Password", "type": "string", "value": "hunter2"},
            {"name": "CONNECTION/TOKEN", "label": "Session", "value": 12345},
            {"name": "SERVER/HOST", "label": "API key", "value": ["a", "b"]},
            {"name": "IMAGE/GAIN", "label": "Gain", "value": 25},
            {"name": "SECRET/X", "value": null}
        ]);
        redact_json(&mut v);
        assert_eq!(v[0]["value"], REDACTED);
        assert_eq!(v[0]["name"], "AUTH/PASSWORD", "the name itself stays");
        assert_eq!(v[1]["value"], REDACTED, "numbers of a secret record too");
        assert_eq!(v[2]["value"], REDACTED);
        assert_eq!(v[3]["value"], 25);
        assert!(v[4]["value"].is_null());
    }

    #[test]
    fn indi_location_properties_are_rounded() {
        // INDI properties as exported by `ferrosky-indi` (`vector/member` paths and labels)
        let m = munich();
        let text = m.json(
            json!({"slots": [{"properties": [
                {"name": "GEOGRAPHIC_COORD/LAT", "label": "Lat (dd:mm:ss)", "type": "number", "value": 48.137_154},
                {"name": "GEOGRAPHIC_COORD/LONG", "label": "Lon (dd:mm:ss)", "type": "number", "value": 11.575_382},
                {"name": "GEOGRAPHIC_COORD/ELEV", "label": "Elevation (m)", "type": "number", "value": 523.4},
                {"name": "GEOGRAPHIC_COORD.LAT", "value": 48.137_154},
                {"name": "TELESCOPE_INFO/X", "label": "Site Latitude", "value": 48.13},
                {"name": "SCOPE_CONFIG/LOCATION", "label": "Location", "value": 11.5701},
                {"name": "TIME_UTC/OFFSET", "label": "UTC offset", "value": 1.0},
                {"name": "PLATE_SCALE/X", "label": "Plate scale", "value": 1.234_567},
                {"name": "MOUNT_INFO/TEXT", "value": "lat 48:08:13.7 long 011:34:31"}
            ]}]}),
            false,
        );
        let v: Value = serde_json::from_str(&text).unwrap();
        let p = &v["slots"][0]["properties"];
        assert_eq!(p[0]["value"], json!(48.1));
        assert_eq!(p[1]["value"], json!(11.6));
        assert_eq!(p[2]["value"], json!(500.0));
        assert_eq!(p[3]["value"], json!(48.1));
        assert_eq!(p[4]["value"], json!(48.1));
        // any key: a number within 0.05 degrees of the site
        assert_eq!(p[5]["value"], json!(11.6));
        assert_eq!(p[6]["value"], json!(1.0));
        assert_eq!(p[7]["value"], json!(1.234_567), "unrelated values stay");
        assert!(!text.contains("48.137"), "{text}");
        assert!(!text.contains("11.575"), "{text}");
        assert!(!text.contains("48:08"), "{text}");
        // kept with includeLocation
        let kept = m.json(
            json!([{"name": "GEOGRAPHIC_COORD/LAT", "value": 48.137_154}]),
            true,
        );
        assert!(kept.contains("48.137154"), "{kept}");
    }

    #[test]
    fn near_site_numbers_in_other_conventions() {
        let m = Masker::new(None).with_location(-33.865, -70.6483);
        let v: Value = serde_json::from_str(&m.json(
            json!({"a": 33.86, "east": 289.351_7, "west": 70.65, "temp": -12.5, "count": 34}),
            false,
        ))
        .unwrap();
        assert_eq!(v["a"], json!(33.9));
        assert_eq!(v["east"], json!(289.4));
        assert_eq!(v["west"], json!(70.7));
        assert_eq!(v["temp"], json!(-12.5));
        assert_eq!(v["count"], json!(34), "integers stay");
    }

    #[test]
    fn url_credentials() {
        assert_eq!(mask_url_credentials("http://host:1/a@b"), None);
        assert_eq!(
            mask_url_credentials("see https://me:pw@x.org/p and ftp://u@y z").unwrap(),
            format!("see https://{REDACTED}@x.org/p and ftp://{REDACTED}@y z")
        );
    }

    #[test]
    fn home_is_masked_in_all_spellings() {
        let home = r"C:\Users\Jane";
        let text = r#"C:\Users\Jane\logs and "C:\\Users\\Jane\\x" and C:/Users/Jane/y"#;
        assert_eq!(mask_home(text, Some(home)), r#"~\logs and "~\\x" and ~/y"#);
        assert_eq!(mask_home("/home/jane/a", Some("/home/jane/")), "~/a");
        assert_eq!(mask_home("/a", Some("/")), "/a");
        // Windows paths are case-insensitive
        assert_eq!(
            mask_home(
                r#"c:\users\jane\a "C:\\USERS\\JANE\\b" c:/users/JANE/c"#,
                Some(home)
            ),
            r#"~\a "~\\b" ~/c"#
        );
        // POSIX paths are not
        assert_eq!(
            mask_home("/home/Jane/a", Some("/home/jane")),
            "/home/Jane/a"
        );
    }

    #[test]
    fn user_directories_are_masked() {
        assert_eq!(
            mask_user_dirs(
                r#"D:\Users\bob\data "C:\\Users\\alice\\x" /home/pi/.local /Users/mac/y"#
            ),
            format!(
                r#"D:\Users\{USER}\data "C:\\Users\\{USER}\\x" /home/{USER}/.local /Users/{USER}/y"#
            )
        );
        assert_eq!(mask_user_dirs(r"C:\Users\Public\x"), r"C:\Users\Public\x");
        assert_eq!(mask_user_dirs("/home/"), "/home/");
        assert_eq!(mask_user_dirs("myhome/x users"), "myhome/x users");
        let m = Masker::new(Some("/root".into()));
        assert_eq!(
            m.text("data /home/pi/ferrosky"),
            format!("data /home/{USER}/ferrosky")
        );
    }

    #[test]
    fn text_secrets() {
        let masked = mask_text_secrets(
            "GET /x?token=abc123&b=1 Authorization: Bearer eyJ.x.y password=\"pw\" token_id=7 \
             {\"apiKey\":\"k1\"} secret: s3",
        );
        assert!(!masked.contains("abc123"), "{masked}");
        assert!(!masked.contains("eyJ"), "{masked}");
        assert!(!masked.contains("\"pw\""), "{masked}");
        assert!(!masked.contains("k1"), "{masked}");
        assert!(!masked.contains("s3"), "{masked}");
        assert!(masked.contains("token_id=7"), "{masked}");
        assert!(masked.contains("&b=1"), "{masked}");
        assert_eq!(mask_text_secrets("plain line"), "plain line");
        assert_eq!(
            mask_text_secrets(r#"password="one \"two\" three" secret='four five' next=true"#),
            r#"password="<redacted>" secret='<redacted>' next=true"#
        );
    }

    #[test]
    fn text_secrets_with_spacing_quotes_basic_auth_and_flags() {
        for (input, expected) in [
            (r#"{"password" : "x y"}"#, r#"{"password" : "<redacted>"}"#),
            ("token = abc def", "token = <redacted> def"),
            ("'secret':'q'", "'secret':'<redacted>'"),
            (
                "Authorization: Basic dXNlcjpwYXNz",
                "Authorization: Basic <redacted>",
            ),
            (
                "authorization=Digest username=\"a\", response=\"b\"",
                "authorization=Digest <redacted>",
            ),
            (
                "run tool --token abc --password 'p w' --pass x --verbose",
                "run tool --token <redacted> --password '<redacted>' --pass <redacted> --verbose",
            ),
            (
                "cmd --key k1 --api-key k2 -p hunter2",
                "cmd --key <redacted> --api-key <redacted> -p <redacted>",
            ),
            ("cmd --secret=abc", "cmd --secret=<redacted>"),
            ("cmd --token --verbose", "cmd --token --verbose"),
            ("rsync -pr src", "rsync -pr src"),
        ] {
            assert_eq!(mask_text_secrets(input), expected, "{input}");
        }
        // the Digest case keeps nothing of the credentials
        assert!(!mask_text_secrets("Authorization: Digest username=\"jane\"").contains("jane"));
        // inside a JSON string the value ends at the closing quote
        assert_eq!(
            mask_text_secrets(r#"{"h":"Authorization: Basic abc","n":1}"#),
            r#"{"h":"Authorization: Basic <redacted>","n":1}"#
        );
    }

    #[test]
    fn masker_masks_location_in_text() {
        let m = munich();
        let t = m.text("site 48.13715 11.5754 at /home/jane/x");
        assert!(!t.contains("48.137"), "{t}");
        assert!(!t.contains("11.57"), "{t}");
        assert!(t.contains("~/x"), "{t}");
        let j = m.json(
            json!({
                "latitude": 48.137_154,
                "p": "/home/jane/a",
                "event": "site 48.13715 request /x?token=embedded-secret"
            }),
            false,
        );
        assert!(j.contains("48.1"), "{j}");
        assert!(!j.contains("48.137"), "{j}");
        assert!(j.contains("~/a"), "{j}");
        assert!(!j.contains("embedded-secret"), "{j}");
        let kept = m.json(json!({"latitude": 48.137_154}), true);
        assert!(kept.contains("48.137154"), "{kept}");
    }

    #[test]
    fn site_names_are_masked_by_default_option() {
        let m = Masker::new(None).with_site_names("Jane Doe", "Sternwarte Hinterhof");
        let j = m.json(
            json!({"site": {"observer": "Jane Doe", "observatory": "Sternwarte Hinterhof", "x": ""},
                   "note": "imaged by jane doe at Sternwarte Hinterhof"}),
            true,
        );
        assert!(!j.contains("Jane"), "{j}");
        assert!(!j.contains("Hinterhof"), "{j}");
        assert!(
            j.contains("<observer>") && j.contains("<observatory>"),
            "{j}"
        );
        assert_eq!(
            m.text("observer Jane Doe; Jane Doering"),
            "observer <observer>; Jane Doering"
        );
        // short names are masked in fields only
        let short = Masker::new(None).with_site_names("Al", "");
        assert_eq!(short.text("Al and Alma"), "Al and Alma");
        let j = short.json(json!({"observer": "Al", "observatory": ""}), true);
        assert!(
            j.contains("<observer>") && !j.contains("<observatory>"),
            "{j}"
        );
        // kept without the option
        let kept = Masker::new(None).json(json!({"observer": "Jane"}), true);
        assert!(kept.contains("Jane"), "{kept}");
    }
}
