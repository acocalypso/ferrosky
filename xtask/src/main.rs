// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Workspace automation. Run `cargo xtask` for its available commands.

mod asyncapi;
mod bench;
mod catalog;
mod clean;
mod docs;
mod feed;
mod headers;
mod i18n;
mod i18n_status;
mod nightly;
mod ports;
mod release;

use std::process::{Command, ExitCode};

fn cargo(args: &[&str]) -> Result<(), String> {
    println!("+ cargo {}", args.join(" "));
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(args)
        .status()
        .map_err(|e| format!("failed to spawn cargo: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`cargo {}` failed", args.join(" ")))
    }
}

fn deny_installed() -> bool {
    Command::new("cargo")
        .args(["deny", "--version"])
        .output()
        .is_ok_and(|o| o.status.success())
}

fn ci() -> Result<(), String> {
    clean::ensure_space()?;
    cargo(&["fmt", "--check"])?;
    cargo(&[
        "clippy",
        "--workspace",
        "--all-targets",
        "--",
        "-D",
        "warnings",
    ])?;
    cargo(&["test", "--workspace"])?;
    asyncapi::run(true)?;
    if deny_installed() {
        if std::env::var("CARGO_NET_OFFLINE").is_ok_and(|offline| offline == "true") {
            cargo(&["deny", "--offline", "check"])?;
        } else {
            cargo(&["deny", "check"])?;
        }
    } else {
        eprintln!("warning: cargo-deny is not installed; skipping `cargo deny check`");
    }
    ports::run()?;
    headers::run()?;
    Ok(())
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_default();
    let result = match cmd.as_str() {
        "ci" => ci(),
        "check-headers" => headers::run(),
        "ports" => ports::run(),
        "bench-record" => bench::run(),
        "docs" => docs::run(),
        "nightly" => nightly::run(args),
        "catalog-packs" => catalog::run(args),
        "i18n-migrate" => i18n::run(args),
        "i18n-status" => i18n_status::run(),
        "release" => release::run(args),
        "licences" => release::licences(),
        "release-feed" => feed::run(args),
        "clean" => match args.next().as_deref() {
            None => clean::run(false),
            Some("--all") => clean::run(true),
            _ => Err("usage: cargo xtask clean [--all]".into()),
        },
        "asyncapi" => match (args.next().as_deref(), args.next()) {
            (None, None) => asyncapi::run(false),
            (Some("--check"), None) => asyncapi::run(true),
            _ => Err("usage: cargo xtask asyncapi [--check]".into()),
        },
        _ => Err(
            "usage: cargo xtask <ci|check-headers|ports|bench-record|docs|asyncapi|catalog-packs|nightly|release|licences|release-feed|clean|i18n-migrate|i18n-status>"
                .into(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
