// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Localized interface text from the Fluent catalogues in `locales/<lang>/*.ftl`.
//!
//! `build.rs` embeds every catalogue and rejects inconsistent ones. At first use a process-wide
//! catalogue resolves every message without variables once, so [`Language::t`] is a hash lookup
//! that returns a `&'static str` and never allocates: egui redraws every frame, also on a
//! Raspberry Pi. Messages with variables go through a Fluent bundle with [`Language::tf`] or the
//! [`tr!`] macro. Lookups fall back from the requested language to English and then to the id
//! itself; a missing id fails a debug assertion and is logged once.
//!
//! See `docs/LOCALIZATION.md` for the file layout, the checks and the migration tool.

use crate::ui_preferences::Language;
use fluent_bundle::{FluentArgs, FluentResource};
use fluent_syntax::ast;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};

pub(crate) use fluent_bundle::FluentValue;

include!(concat!(env!("OUT_DIR"), "/locales.rs"));

#[cfg(test)]
#[allow(
    dead_code,
    reason = "shared with xtask; not every helper is used by the tests"
)]
pub(crate) mod lint;
#[cfg(test)]
pub(crate) mod tests;

/// Message ids built at runtime from a stable code, used with [`Language::t_dynamic`]. The
/// unused-message check accepts every message under these prefixes.
#[cfg_attr(not(test), allow(dead_code, reason = "read by the localization tests"))]
pub(crate) const DYNAMIC_PREFIXES: &[&str] = &[
    crate::guiding_controls::ALERT_PREFIX,
    crate::targets::KIND_PREFIX,
    crate::sequence::ITEM_PREFIX,
    crate::sequence::GROUP_PREFIX,
    "platform-live-reason-",
    ERROR_PREFIX,
    crate::nina_import::FIELD_PREFIX,
    crate::nina_import::REASON_PREFIX,
    crate::nina_import::DEVICE_PREFIX,
    SCHEDULER_REJECT_PREFIX,
    SCHEDULER_WAIT_PREFIX,
];

/// Id prefix of the scheduler rejection reasons: `Rejection::reason_id` `not-visible` is message
/// `scheduler-reject-not-visible` in `locales/<lang>/scheduler.ftl`. The night plan view (T112)
/// looks them up with [`Language::t_dynamic`].
pub(crate) const SCHEDULER_REJECT_PREFIX: &str = "scheduler-reject-";

/// Id prefix of the scheduler wait reasons (`WaitReason::reason_id`), `scheduler-wait-<id>`.
pub(crate) const SCHEDULER_WAIT_PREFIX: &str = "scheduler-wait-";

/// Id prefix of the daemon error reasons: reason `mount-parked` is message `error-mount-parked`
/// in `locales/<lang>/errors.ftl`. See `docs/LOCALIZATION.md`.
pub(crate) const ERROR_PREFIX: &str = "error-";

/// Language of [`client_error_text`], which runs on background tasks that have no `Language`.
/// The app stores it every frame ([`set_error_language`]).
static ERROR_LANGUAGE: AtomicU8 = AtomicU8::new(0);

/// Set the language used by [`client_error_text`].
pub(crate) fn set_error_language(language: Language) {
    ERROR_LANGUAGE.store(
        u8::try_from(language.index()).unwrap_or(0),
        Ordering::Relaxed,
    );
}

/// Show the numbers of input fields and sliders of this window with the decimal sign of `language`.
pub(crate) fn format_numbers(ctx: &eframe::egui::Context, language: Language) {
    use eframe::egui;
    let id = egui::Id::unique("ferrosky.number-language");
    if ctx.data(|data| data.get_temp::<usize>(id)) == Some(language.index()) {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(id, language.index()));
    ctx.all_styles_mut(|style| {
        style.number_formatter = egui::style::NumberFormatter::new(move |value, decimals| {
            let text = egui::emath::format_with_decimals_in_range(value, decimals);
            match language {
                Language::English => text,
                Language::German => text.replace('.', ","),
            }
        });
    });
}

/// The language last passed to [`set_error_language`].
pub(crate) fn error_language() -> Language {
    let index = usize::from(ERROR_LANGUAGE.load(Ordering::Relaxed));
    Language::ALL.get(index).copied().unwrap_or_default()
}

/// Display text of a client error in the interface language.
///
/// A daemon problem with a `reason` that has a message `error-<reason>` in the current language
/// is shown from the catalogue (the problem arguments become Fluent variables). Otherwise the
/// daemon's English `detail` stays; errors without a reason keep the client's own text.
pub(crate) fn client_error_text(error: &ferrosky_client::ClientError) -> String {
    client_error_text_in(error, error_language())
}

/// [`client_error_text`] for an explicit language.
pub(crate) fn client_error_text_in(
    error: &ferrosky_client::ClientError,
    language: Language,
) -> String {
    match error.problem() {
        Some(problem) if problem.reason.is_some() => problem_text_in(problem, language),
        _ => error.to_string(),
    }
}

/// The message `error-<reason>` in the interface language, for background tasks.
pub(crate) fn reason_text(reason: &str) -> String {
    error_language()
        .t_dynamic(ERROR_PREFIX, reason)
        .unwrap_or(reason)
        .to_owned()
}

/// Display text of a problem document (for example the failure of a job) in the interface
/// language: the localized reason, else the English `detail`, else the `title`.
pub(crate) fn problem_text(problem: &ferrosky_proto::Problem) -> String {
    problem_text_in(problem, error_language())
}

/// [`problem_text`] for an explicit language.
pub(crate) fn problem_text_in(problem: &ferrosky_proto::Problem, language: Language) -> String {
    // A refused value names its field, since one form has several.
    if problem
        .reason
        .as_deref()
        .is_some_and(|reason| reason.starts_with("value-") || reason == "request-body-invalid")
        && let Some(item) = refused_values(problem).first()
        && let Some(field) = item.pointer.rsplit('/').next().filter(|f| !f.is_empty())
    {
        return format!("{field}: {}", refused_value_text(item, language));
    }
    problem
        .reason
        .as_deref()
        .and_then(|reason| language.error_text(reason, &problem.reason_args))
        .or_else(|| problem.detail.clone())
        .unwrap_or_else(|| problem.title.clone())
}

/// The refused values of a `validation-failed` problem.
pub(crate) fn refused_values(
    problem: &ferrosky_proto::Problem,
) -> Vec<ferrosky_proto::ValidationErrorItem> {
    problem
        .extensions
        .get("errors")
        .and_then(|errors| serde_json::from_value(errors.clone()).ok())
        .unwrap_or_default()
}

/// Why a form with a single value was refused, without the name of the field.
pub(crate) fn refusal_text(problem: &ferrosky_proto::Problem) -> String {
    refused_values(problem).first().map_or_else(
        || problem_text(problem),
        |item| refused_value_text(item, error_language()),
    )
}

/// Why one value was refused: the localized reason, else the message of the daemon.
pub(crate) fn refused_value_text(
    item: &ferrosky_proto::ValidationErrorItem,
    language: Language,
) -> String {
    item.reason
        .as_deref()
        .and_then(|reason| language.error_text(reason, &item.reason_args))
        .unwrap_or_else(|| item.message.clone())
}

/// Format a message with variables: `tr!(language, "id", name = value, count = 3)`.
///
/// Each `name = value` becomes the Fluent variable `$name`; the value goes through
/// [`FluentValue::from`], so pass numbers as numbers (plural selectors need them) and
/// pre-formatted strings for fixed decimals. Without variables it is [`Language::t`].
macro_rules! tr {
    ($language:expr, $id:literal $(,)?) => {
        $language.t($id)
    };
    ($language:expr, $id:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $language.tf(
            $id,
            [$((stringify!($name), $crate::i18n::FluentValue::from($value))),+],
        )
    };
}
pub(crate) use tr;

type Bundle = fluent_bundle::concurrent::FluentBundle<FluentResource>;

/// The pre-resolved value and attributes of one message without variables.
#[derive(Default)]
struct Text {
    value: Option<Box<str>>,
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "read by t_attr, which the migration starts to use"
        )
    )]
    attributes: Vec<(Box<str>, Box<str>)>,
}

struct Locale {
    bundle: Bundle,
    texts: HashMap<Box<str>, Text>,
}

/// One [`Locale`] per [`Language`], indexed by [`Language::index`].
struct Catalog {
    locales: Vec<Locale>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(Catalog::load);

/// Ids already reported as missing, so each is logged once.
static MISSING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

impl Catalog {
    fn load() -> Self {
        let locales = Language::ALL
            .iter()
            .map(|language| {
                let files = LOCALES
                    .iter()
                    .find(|(code, _)| *code == language.code())
                    .map_or(&[][..], |(_, files)| files);
                Locale::load(language.code(), files)
            })
            .collect();
        Self { locales }
    }

    fn locale(&self, language: Language) -> Option<&Locale> {
        self.locales.get(language.index())
    }

    /// The requested locale, then English.
    fn chain(&self, language: Language) -> impl Iterator<Item = &Locale> {
        let english = (language != Language::English)
            .then(|| self.locale(Language::English))
            .flatten();
        self.locale(language).into_iter().chain(english)
    }
}

impl Locale {
    fn load(code: &str, files: &[(&str, &str)]) -> Self {
        let langid = code.parse().unwrap_or_default();
        let mut bundle = Bundle::new_concurrent(vec![langid]);
        // Our fonts draw the Unicode isolation marks U+2068 and U+2069 as boxes.
        bundle.set_use_isolating(false);
        let mut ids = Vec::new();
        for (name, source) in files {
            let resource = FluentResource::try_new((*source).to_owned()).unwrap_or_else(
                |(resource, errors)| {
                    report(&format!("{code}/{name} has syntax errors: {errors:?}"));
                    resource
                },
            );
            ids.extend(resource.entries().filter_map(|entry| match entry {
                ast::Entry::Message(message) => Some(message.id.name.to_owned()),
                _ => None,
            }));
            if let Err(errors) = bundle.add_resource(resource) {
                report(&format!("{code}/{name}: {errors:?}"));
            }
        }
        let mut texts = HashMap::with_capacity(ids.len());
        for id in ids {
            let Some(message) = bundle.get_message(&id) else {
                continue;
            };
            let text = Text {
                value: message
                    .value()
                    .and_then(|pattern| format_static(&bundle, pattern)),
                attributes: message
                    .attributes()
                    .filter_map(|attribute| {
                        format_static(&bundle, attribute.value())
                            .map(|value| (attribute.id().into(), value))
                    })
                    .collect(),
            };
            texts.insert(id.into_boxed_str(), text);
        }
        Self { bundle, texts }
    }
}

/// The text of a pattern that needs no variables, or `None`.
fn format_static(bundle: &Bundle, pattern: &ast::Pattern<&str>) -> Option<Box<str>> {
    let mut errors = Vec::new();
    let text = bundle.format_pattern(pattern, None, &mut errors);
    errors.is_empty().then(|| text.into())
}

/// Log a catalogue problem once; debug builds and tests stop on it.
fn report(problem: &str) {
    let first = MISSING
        .lock()
        .is_ok_and(|mut seen| seen.insert(problem.to_owned()));
    if first {
        eprintln!("ferrosky-gui localization: {problem}");
    }
    debug_assert!(false, "localization: {problem}");
}

impl Language {
    /// Every supported language; each has a folder `locales/<code>`.
    pub(crate) const ALL: [Self; 2] = [Self::English, Self::German];

    /// The locale folder name and language tag.
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::German => "de",
        }
    }

    /// `value` with `digits` decimals and the decimal separator of the language.
    pub(crate) fn decimal(self, value: impl Into<f64>, digits: usize) -> String {
        let value: f64 = value.into();
        let text = format!("{value:.digits$}");
        // A tiny negative value rounds to zero, which has no sign.
        let text = match text.strip_prefix('-') {
            Some(rest) if !rest.contains(|c: char| matches!(c, '1'..='9')) => rest.to_owned(),
            _ => text,
        };
        match self {
            Self::English => text,
            Self::German => text.replace('.', ","),
        }
    }

    /// The value at a mark of a chart axis, with as many decimals as the marks need.
    pub(crate) fn axis(self, mark: egui_plot::GridMark) -> String {
        let digits = (0..6)
            .find(|digits| mark.step_size * 10_f64.powi(*digits) >= 1.0 - 1e-9)
            .unwrap_or(6);
        self.decimal(mark.value, digits.unsigned_abs() as usize)
    }

    /// Like [`Language::decimal`], with `+` in front of positive values.
    pub(crate) fn signed(self, value: f64, digits: usize) -> String {
        let sign = if value >= 0.0 { "+" } else { "" };
        format!("{sign}{}", self.decimal(value, digits))
    }

    /// A number of bytes as people read it: `850 MB`, `66,4 GB`, `412 GB`.
    #[allow(clippy::cast_precision_loss, reason = "one decimal is shown")]
    pub(crate) fn size(self, bytes: u64) -> String {
        let bytes = bytes as f64;
        if bytes >= 1e9 {
            let gigabytes = bytes / 1e9;
            let digits = usize::from(gigabytes < 99.95);
            format!("{} GB", self.decimal(gigabytes, digits))
        } else if bytes > 0.0 && bytes < 1e6 {
            format!("{} KB", self.decimal((bytes / 1e3).max(1.0), 0))
        } else {
            let megabytes = bytes / 1e6;
            let digits = usize::from(megabytes > 0.0 && megabytes < 10.0);
            format!("{} MB", self.decimal(megabytes, digits))
        }
    }

    /// Position in [`Language::ALL`].
    fn index(self) -> usize {
        match self {
            Self::English => 0,
            Self::German => 1,
        }
    }

    /// The text of the daemon error reason `reason` (message `error-<reason>`), or `None` when
    /// the catalogue has no such message or its variables are not all given.
    pub(crate) fn error_text(
        self,
        reason: &str,
        args: &BTreeMap<String, String>,
    ) -> Option<String> {
        let id = format!("{ERROR_PREFIX}{reason}");
        let mut fluent_args = FluentArgs::new();
        for (name, value) in args {
            fluent_args.set(name.as_str(), value.as_str());
        }
        CATALOG.chain(self).find_map(|locale| {
            let pattern = locale.bundle.get_message(&id)?.value()?;
            let mut errors = Vec::new();
            let text = locale
                .bundle
                .format_pattern(pattern, Some(&fluent_args), &mut errors)
                .into_owned();
            errors.is_empty().then_some(text)
        })
    }

    /// The text of a message without variables. Allocation-free; use it every frame.
    pub(crate) fn t(self, id: &'static str) -> &'static str {
        CATALOG
            .chain(self)
            .find_map(|locale| locale.texts.get(id)?.value.as_deref())
            .unwrap_or_else(|| {
                report(&missing(self, id, "a value without variables"));
                id
            })
    }

    /// The text of an attribute (`id.attribute` in Fluent), e.g. `.tooltip` or `.accessible`.
    #[allow(
        dead_code,
        reason = "API for attributes; the first callers come with the migration"
    )]
    pub(crate) fn t_attr(self, id: &'static str, attribute: &str) -> &'static str {
        CATALOG
            .chain(self)
            .find_map(|locale| {
                locale
                    .texts
                    .get(id)?
                    .attributes
                    .iter()
                    .find(|(name, _)| &**name == attribute)
                    .map(|(_, value)| &**value)
            })
            .unwrap_or_else(|| {
                report(&missing(self, id, attribute));
                id
            })
    }

    /// The text of `prefix` + `key` (an id built at runtime from a stable code), or `None`
    /// without logging. Register the prefix in [`DYNAMIC_PREFIXES`].
    pub(crate) fn t_dynamic(self, prefix: &str, key: &str) -> Option<&'static str> {
        // Build the id on the stack: this runs every frame.
        let mut buffer = [0u8; 128];
        let length = prefix.len() + key.len();
        buffer
            .get_mut(..prefix.len())?
            .copy_from_slice(prefix.as_bytes());
        buffer
            .get_mut(prefix.len()..length)?
            .copy_from_slice(key.as_bytes());
        let id = std::str::from_utf8(&buffer[..length]).ok()?;
        CATALOG
            .chain(self)
            .find_map(|locale| locale.texts.get(id)?.value.as_deref())
    }

    /// Format a message with variables. Prefer the [`tr!`] macro.
    pub(crate) fn tf<'a>(
        self,
        id: &'static str,
        args: impl IntoIterator<Item = (&'a str, FluentValue<'a>)>,
    ) -> String {
        let mut fluent_args = FluentArgs::new();
        for (name, value) in args {
            fluent_args.set(name, value);
        }
        for locale in CATALOG.chain(self) {
            let Some(pattern) = locale
                .bundle
                .get_message(id)
                .and_then(|message| message.value())
            else {
                continue;
            };
            let mut errors = Vec::new();
            let text = locale
                .bundle
                .format_pattern(pattern, Some(&fluent_args), &mut errors)
                .into_owned();
            if !errors.is_empty() {
                report(&format!("`{id}` in {}: {errors:?}", self.code()));
            }
            return text;
        }
        report(&missing(self, id, "a value"));
        id.to_owned()
    }
}

fn missing(language: Language, id: &str, what: &str) -> String {
    format!("no message `{id}` with {what} for {}", language.code())
}
