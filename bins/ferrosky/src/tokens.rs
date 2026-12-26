// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `ferrosky token`: the access tokens of a running daemon.

use std::fmt::Write as _;

use anyhow::Context as _;
use clap::{Subcommand, ValueEnum};
use ferrosky_proto::{Scope, TokenCreateRequest, TokenDto};

use crate::daemon::{Daemon, block_on};
use crate::i18n::{Language, say};

#[derive(Subcommand)]
pub(super) enum TokenCommand {
    /// Create a token and print it once (admin token).
    Create {
        /// Unique name, for example the device that will use the token.
        name: String,
        /// What the token may do.
        #[arg(long, value_enum)]
        scope: TokenScope,
        /// Days until the token expires (1 to 3650). Unlimited when left out.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=3650))]
        expires_days: Option<u32>,
        #[command(flatten)]
        daemon: Daemon,
    },
    /// List all tokens without their secrets (admin token).
    List(Daemon),
    /// Revoke a token, including the one of a signed-in phone or computer (admin token).
    Revoke {
        /// Name of the token.
        name: String,
        #[command(flatten)]
        daemon: Daemon,
    },
}

/// Scope of a new token.
#[derive(Clone, Copy, ValueEnum)]
pub(super) enum TokenScope {
    /// Read state, events, previews and files.
    Read,
    /// Also operate devices, captures, jobs and sequences.
    Control,
    /// Also change settings, profiles and tokens.
    Admin,
}

impl From<TokenScope> for Scope {
    fn from(scope: TokenScope) -> Self {
        match scope {
            TokenScope::Read => Self::Read,
            TokenScope::Control => Self::Control,
            TokenScope::Admin => Self::Admin,
        }
    }
}

pub(super) fn run(command: &TokenCommand) -> anyhow::Result<String> {
    let language = Language::detect();
    match command {
        TokenCommand::Create {
            name,
            scope,
            expires_days,
            daemon,
        } => {
            let (client, url) = daemon.client()?;
            let request = TokenCreateRequest {
                name: name.clone(),
                scope: (*scope).into(),
                expires_in_days: *expires_days,
            };
            let created = block_on(async { Ok(client.create_token(&request).await?) })
                .with_context(|| say!(language, "cli-token-creating", url = url))?;
            eprintln!(
                "{}",
                say!(
                    language,
                    "cli-token-created",
                    name = created.token_name,
                    scope = created.scope.as_str()
                )
            );
            Ok(created.token)
        }
        TokenCommand::List(daemon) => {
            let (client, url) = daemon.client()?;
            let tokens = block_on(async { Ok(client.tokens().await?) })
                .with_context(|| say!(language, "cli-token-listing", url = url))?;
            Ok(table(language, &tokens))
        }
        TokenCommand::Revoke { name, daemon } => {
            let (client, url) = daemon.client()?;
            block_on(async { Ok(client.revoke_token(name).await?) })
                .with_context(|| say!(language, "cli-token-revoking", url = url))?;
            Ok(say!(language, "cli-token-revoked", name = name))
        }
    }
}

fn table(language: Language, tokens: &[TokenDto]) -> String {
    let width = tokens
        .iter()
        .map(|token| token.name.chars().count())
        .max()
        .unwrap_or_default()
        .max(4);
    let mut out = format!(
        "{:<width$}  {:<7}  {:<11}  {:<10}  {}",
        say!(language, "cli-token-head-name"),
        say!(language, "cli-token-head-scope"),
        say!(language, "cli-token-head-prefix"),
        say!(language, "cli-token-head-created"),
        say!(language, "cli-token-head-expires"),
    );
    for token in tokens {
        let day = |time: &ferrosky_proto::Timestamp| time.0.strftime("%Y-%m-%d").to_string();
        let _ = write!(
            out,
            "\n{:<width$}  {:<7}  {:<11}  {}  {}",
            token.name,
            token.scope.as_str(),
            token.prefix,
            day(&token.created_at),
            token
                .expires_at
                .as_ref()
                .map_or_else(|| say!(language, "cli-token-never"), day),
        );
    }
    out
}
