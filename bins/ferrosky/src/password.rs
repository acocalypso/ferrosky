// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The access password every further device signs in with: `ferrosky password`, and the step of
//! `ferrosky setup`. It is never an argument, because other programs can read those.

use std::io::{BufRead, IsTerminal as _};

use anyhow::{Context as _, bail, ensure};
use clap::Args;
use ferrosky_client::Client;
use ferrosky_proto::access::{AccessPasswordRequest, valid_password};

use crate::daemon::{Host, block_on};
use crate::i18n::{Language, say};

#[derive(Args)]
pub(super) struct Password {
    /// Read the password as one line from standard input, for scripts.
    #[arg(long)]
    stdin: bool,
    #[command(flatten)]
    host: Host,
}

/// The first line of `input` as a password.
fn read_line(language: Language, mut input: impl BufRead) -> anyhow::Result<String> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    // Windows PowerShell may put a byte order mark in front of piped text.
    let password = line
        .trim_start_matches('\u{feff}')
        .trim_end_matches(['\r', '\n']);
    ensure!(
        valid_password(password),
        say!(language, "cli-password-rules")
    );
    Ok(password.to_owned())
}

/// One line of standard input.
pub(super) fn from_stdin(language: Language) -> anyhow::Result<String> {
    read_line(language, std::io::stdin().lock())
}

/// Ask with `prompt` until a valid password was typed twice.
fn ask_twice(
    language: Language,
    mut prompt: impl FnMut(&str) -> std::io::Result<String>,
) -> anyhow::Result<String> {
    loop {
        let password = prompt(&say!(language, "cli-password-new"))?;
        if !valid_password(&password) {
            println!("{}", say!(language, "cli-password-rules"));
            continue;
        }
        if prompt(&say!(language, "cli-password-repeat"))? == password {
            return Ok(password);
        }
        println!("{}", say!(language, "cli-password-differs"));
    }
}

/// Set or replace the password. `Client::set_access_password` sends it in the query of the URL,
/// which the daemon refuses and a proxy could log, so the body is sent here.
pub(super) async fn set(client: &Client, password: &str) -> anyhow::Result<()> {
    let body = serde_json::to_vec(&AccessPasswordRequest {
        password: password.to_owned(),
    })?;
    let body = Some(("application/json", body.into()));
    client
        .raw(reqwest::Method::PUT, "/system/access/password", &[], body)
        .await?;
    Ok(())
}

/// Ask on the terminal, without showing what is typed.
pub(super) fn ask(language: Language) -> anyhow::Result<String> {
    ask_twice(language, |text| {
        rpassword::prompt_password(format!("{text} "))
    })
    .with_context(|| say!(language, "cli-password-not-set"))
}

pub(super) fn run(args: &Password) -> anyhow::Result<String> {
    let language = Language::detect();
    if !args.stdin && !std::io::stdin().is_terminal() {
        bail!(say!(language, "cli-password-no-terminal"));
    }
    // Nobody types a password for a daemon that does not answer.
    let (client, url) = block_on(args.host.connect())?;
    let password = if args.stdin {
        from_stdin(language)?
    } else {
        ask(language)?
    };
    block_on(set(&client, &password)).with_context(|| say!(language, "cli-asking", url = url))?;
    Ok(say!(language, "cli-password-saved"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_until_both_entries_are_valid_and_the_same() {
        let mut typed = ["short", "sternklar", "sternklat", "sternklar", "sternklar"]
            .into_iter()
            .map(str::to_owned);
        let password = ask_twice(Language::English, |_| {
            typed.next().ok_or_else(|| std::io::Error::other("empty"))
        });
        assert_eq!(password.unwrap(), "sternklar");
        assert_eq!(typed.next(), None);
        // The end of the input ends the questions.
        let ended = ask_twice(Language::English, |_| {
            Err(std::io::ErrorKind::UnexpectedEof.into())
        });
        assert!(ended.is_err());
    }

    #[test]
    fn reads_one_line_and_keeps_inner_and_outer_spaces() {
        for line in [
            "stern klar \n",
            "stern klar \r\nmore",
            "\u{feff}stern klar ",
        ] {
            let password = read_line(Language::English, line.as_bytes()).unwrap();
            assert_eq!(password, "stern klar ", "{line:?}");
        }
        for line in ["", "\n", "short\n"] {
            assert!(
                read_line(Language::English, line.as_bytes()).is_err(),
                "{line:?}"
            );
        }
    }
}
