// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The hidden mode for vendor libraries, started as the daemon does it.

use std::process::{Command, Stdio};

#[test]
fn the_helper_greets_and_ends_with_its_input() {
    let output = Command::new(env!("CARGO_BIN_EXE_ferroskyd"))
        .args(["--sdk-host", "asi"])
        // The environment of the daemon reaches its helpers.
        .env("FERROSKY_INSTANCE", "observatory")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let hello = String::from_utf8(output.stdout).unwrap();
    assert!(hello.contains(env!("CARGO_PKG_VERSION")), "{hello}");
}
