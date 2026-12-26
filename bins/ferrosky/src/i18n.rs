// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! German and English texts of the command line, for people only: `--help`, JSON, everything a
//! script reads and `ferrosky mcp` stay English.
//!
//! The texts live in `locales/<lang>/cli.ftl`; the daemon's error reasons are the ones of the
//! desktop app, so there is one source for them.

use std::io::Write as _;

use anyhow::bail;
use ferrosky_app::updates::UpdateError;
use ferrosky_client::ClientError;
use ferrosky_proto::Problem;
use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};

use crate::daemon::NotRunning;

/// Catalogue files per language: the command line's own texts and the daemon's error reasons.
const ENGLISH: [&str; 2] = [
    include_str!("../locales/en/cli.ftl"),
    include_str!("../../ferrosky-gui/locales/en/errors.ftl"),
];
const GERMAN: [&str; 2] = [
    include_str!("../locales/de/cli.ftl"),
    include_str!("../../ferrosky-gui/locales/de/errors.ftl"),
];

/// A message of `locales/*/cli.ftl` with its variables: `say!(language, "cli-asking", url = url)`.
macro_rules! say {
    ($language:expr, $id:literal $(, $name:ident = $value:expr)* $(,)?) => {
        $language.text($id, &[$((stringify!($name), $value.to_string())),*])
    };
}
pub(crate) use say;

/// The language of the terminal session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Language {
    English,
    German,
}

impl Language {
    /// `FERROSKY_LANG` wins, then the usual locale variables, then the language of the system
    /// (Windows and macOS have no such variables).
    pub(crate) fn detect() -> Self {
        // Unit tests compare English texts on any computer.
        if cfg!(test) {
            return Self::English;
        }
        let tag = ["FERROSKY_LANG", "LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|value| !value.is_empty())
            .or_else(sys_locale::get_locale);
        Self::from_tag(tag.as_deref().unwrap_or_default())
    }

    fn from_tag(tag: &str) -> Self {
        if tag.to_ascii_lowercase().starts_with("de") {
            Self::German
        } else {
            Self::English
        }
    }

    /// The message `id` of `resources` with `args`, or `None` if it or a variable is missing.
    fn format(self, id: &str, args: &[(&str, &str)]) -> Option<String> {
        let (tag, sources) = match self {
            Self::English => ("en", ENGLISH),
            Self::German => ("de", GERMAN),
        };
        let mut bundle = FluentBundle::new(vec![tag.parse().unwrap_or_default()]);
        // Terminals draw the Unicode isolation marks as boxes.
        bundle.set_use_isolating(false);
        for source in sources {
            let resource = FluentResource::try_new(source.to_owned()).ok()?;
            bundle.add_resource(resource).ok()?;
        }
        let pattern = bundle.get_message(id)?.value()?;
        let mut fluent = FluentArgs::new();
        for &(name, value) in args {
            fluent.set(name, value);
        }
        let mut errors = Vec::new();
        let text = bundle.format_pattern(pattern, Some(&fluent), &mut errors);
        errors.is_empty().then(|| text.into_owned())
    }

    /// A text of the command line. Prefer the [`say!`] macro.
    pub(crate) fn text(self, id: &str, args: &[(&str, String)]) -> String {
        let args: Vec<(&str, &str)> = args.iter().map(|(n, v)| (*n, v.as_str())).collect();
        self.format(id, &args)
            .or_else(|| Self::English.format(id, &args))
            .unwrap_or_else(|| id.to_owned())
    }

    /// `value` with `digits` decimals and the decimal separator of the language.
    pub(crate) fn decimal(self, value: f64, digits: usize) -> String {
        let text = format!("{value:.digits$}");
        match self {
            Self::English => text,
            Self::German => text.replace('.', ","),
        }
    }

    /// The text of the daemon's error reason, if the catalogue has one for it.
    fn reason(self, reason: &str, args: &[(&str, &str)]) -> Option<String> {
        self.format(&format!("error-{reason}"), args)
    }

    /// What went wrong, for a failed job: the reason in this language, else the daemon's
    /// English detail.
    pub(crate) fn problem(self, problem: &Problem) -> String {
        self.known_problem(problem).unwrap_or_else(|| {
            problem
                .detail
                .clone()
                .unwrap_or_else(|| problem.title.clone())
        })
    }

    fn known_problem(self, problem: &Problem) -> Option<String> {
        if self == Self::English {
            return None;
        }
        let args: Vec<(&str, &str)> = problem
            .reason_args
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        self.reason(problem.reason.as_deref()?, &args)
    }

    /// The whole chain of an error, as printed after `ferrosky: `. English is what the error
    /// says itself; German replaces the parts that have a text of their own.
    pub(crate) fn error(self, error: &anyhow::Error) -> String {
        if self == Self::English {
            return format!("{error:#}");
        }
        if let Some(update) = error.downcast_ref::<UpdateError>()
            && let Some(text) = self.reason(update.reason(), &[])
        {
            return text;
        }
        let not_running = error.downcast_ref::<NotRunning>().map(ToString::to_string);
        let mut parts = Vec::new();
        for cause in error.chain() {
            match cause.downcast_ref::<ClientError>() {
                Some(ClientError::Problem(problem)) => {
                    parts.push(
                        self.known_problem(problem)
                            .unwrap_or_else(|| cause.to_string()),
                    );
                    break;
                }
                Some(ClientError::Http(http)) if http.is_connect() => {
                    parts.push(say!(self, "cli-unreachable", detail = http));
                    break;
                }
                _ => {}
            }
            let text = cause.to_string();
            parts.push(if not_running.as_ref() == Some(&text) {
                say!(self, "cli-not-running")
            } else {
                text
            });
        }
        parts.join(": ")
    }

    /// The meaning of an answer; `None` for one that is not understood.
    fn answer(text: &str, default: bool) -> Option<bool> {
        match text.trim().to_lowercase().as_str() {
            "" => Some(default),
            "y" | "yes" | "j" | "ja" => Some(true),
            "n" | "no" | "nein" => Some(false),
            _ => None,
        }
    }

    /// Ask a question until it is answered.
    pub(crate) fn ask(self, question: &str, default: bool) -> anyhow::Result<bool> {
        let choice = match (self, default) {
            (Self::German, true) => "[J/n]",
            (Self::German, false) => "[j/N]",
            (Self::English, true) => "[Y/n]",
            (Self::English, false) => "[y/N]",
        };
        loop {
            print!("{question} {choice} ");
            std::io::stdout().flush()?;
            let mut line = String::new();
            if std::io::stdin().read_line(&mut line)? == 0 {
                bail!(say!(self, "cli-question-unanswered"));
            }
            if let Some(answer) = Self::answer(&line, default) {
                println!();
                return Ok(answer);
            }
            println!("{}", say!(self, "cli-answer-yes-or-no"));
        }
    }
}

#[cfg(test)]
mod tests;
