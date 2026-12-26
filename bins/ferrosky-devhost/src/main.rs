// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Runs one 32-bit ASCOM driver for the 64-bit Ferrosky daemon.
//!
//! The daemon starts this program and talks to it over its standard input and output. The
//! program ends when the daemon closes them.

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    use std::io::{IsTerminal, stdin};

    if std::env::args_os().len() > 1 || stdin().is_terminal() {
        eprintln!(
            "ferroskyd starts this program itself, for ASCOM drivers that are 32-bit libraries."
        );
        return std::process::ExitCode::FAILURE;
    }
    ferrosky_ascom::serve();
    std::process::ExitCode::SUCCESS
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("ferrosky-devhost runs 32-bit ASCOM drivers and works on Windows only.");
    std::process::ExitCode::FAILURE
}
