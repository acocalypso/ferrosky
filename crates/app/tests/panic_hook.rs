// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The process-wide panic hook of the diagnostics bundle. In its own test binary: the hook is
//! global, so tests in a shared binary could panic while it is installed.

use std::fs;

use ferrosky_app::diagnostics::{crash_dir, install_panic_hook, panic::reports};

#[test]
fn hook_writes_a_report_chains_and_is_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    let crash = crash_dir(dir.path());
    install_panic_hook(crash.clone());
    let panic_in_thread = |message: &'static str| {
        std::thread::Builder::new()
            .name("diag-panic-test".into())
            .spawn(move || panic!("{message}"))
            .unwrap()
            .join()
    };
    assert!(panic_in_thread("diagnostics test panic").is_err());
    let found = reports(&crash);
    assert_eq!(found.len(), 1, "{found:?}");
    let text = fs::read_to_string(&found[0]).unwrap();
    assert!(text.contains("message: diagnostics test panic"), "{text}");
    assert!(text.contains("thread: diag-panic-test"), "{text}");
    assert!(text.contains("panic_hook.rs"), "{text}");

    // a second panic right after is passed on but writes no report
    assert!(panic_in_thread("second panic").is_err());
    assert_eq!(reports(&crash).len(), 1);
}
