// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Ratchet: every `DeviceError` built in `ferrosky-app`, `ferrosky-api`, `ferrosky-coord`,
//! `ferrosky-dev-peer` or `ferrosky-scheduler` must carry a stable
//! reason (`with_reason`) so the GUI can show it in the interface language, unless the site is in
//! [`ALLOWED`]. The same holds for `ApiProblem::new(` in `ferrosky-api`, except `Internal`
//! problems (generic by design, the original error is only logged) and the sites in
//! [`PROBLEM_ALLOWED`]. A new user-facing error therefore needs a reason id; see `docs/API.md`
//! (problem details) and `docs/LOCALIZATION.md` (error reasons).

use std::path::{Path, PathBuf};

/// Constructors that create a `DeviceError` with an English message.
const CONSTRUCTORS: &[&str] = &[
    "DeviceError::new(",
    "DeviceError::invalid(",
    "DeviceError::busy(",
    "DeviceError::not_supported(",
];

/// Sites without a reason: (file under `crates/`, start of the call with whitespace removed, why).
/// Keep this list short; give new errors a reason instead.
const ALLOWED: &[(&str, &str, &str)] = &[
    (
        "app/src/core.rs",
        "DeviceError::new(ErrorKind::Internal,\"jogcontrollerstopped\")",
        "internal error: the problem detail is generic by design",
    ),
    (
        "app/src/core.rs",
        "DeviceError::new(guider_error_kind(&error),error.to_string())",
        "guider engine or PHD2 message passed through",
    ),
    (
        "app/src/core.rs",
        "DeviceError::new(ErrorKind::Timeout,report.error",
        "settle error text comes from the guider",
    ),
    (
        "app/src/equipment_profile.rs",
        "DeviceError::new(guider_error_kind(&error),error.to_string())",
        "guider engine or PHD2 message passed through",
    ),
    (
        "app/src/polar_adapters.rs",
        "DeviceError::new(guider_error_kind(&error),error.to_string())",
        "guider engine or PHD2 message passed through",
    ),
    (
        "app/src/indi/catalogue.rs",
        "DeviceError::new(ErrorKind::Io,",
        "Io maps to a generic internal problem",
    ),
    (
        "app/src/indi/catalogue.rs",
        "DeviceError::new(ErrorKind::Internal,",
        "internal error: the problem detail is generic by design",
    ),
    (
        "app/src/dome_follow.rs",
        "DeviceError::new(ErrorKind::Conflict,",
        "dome planner explanation passed through (two sites)",
    ),
    (
        "app/src/manual_devices.rs",
        "DeviceError::not_supported(\"manualdevice\")",
        "unreachable: the provider lists only the filter wheel and the rotator",
    ),
];

/// `ApiProblem::new(` sites without a reason: (file under `crates/`, start of the call with
/// whitespace removed, why). `ProblemCode::Internal` problems are exempt as a class.
const PROBLEM_ALLOWED: &[(&str, &str, &str)] = &[(
    "api/src/problem.rs",
    "ApiProblem::new(code,detail",
    "`from_kind` and the HTTP status fallback: the reason (if any) comes from the caller",
)];

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && path.file_name().is_some_and(|name| name != "tests.rs")
        {
            out.push(path);
        }
    }
}

/// The text of the constructor call starting at `start` plus the method chain that follows it.
fn statement(text: &str, start: usize) -> &str {
    let bytes = text.as_bytes();
    let mut index = start;
    // `index` is at the first `(` of the call; skip balanced groups and `.method(...)` chains.
    loop {
        let Some(open) = text[index..].find('(').map(|at| at + index) else {
            return &text[start..];
        };
        let mut depth = 0usize;
        let mut end = open;
        for (offset, byte) in bytes[open..].iter().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + offset + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        let rest = text[end..].trim_start();
        let skipped = text.len() - end - rest.len();
        if rest.starts_with('.') {
            // Next link of the chain: `.with_reason(...)`, `.with_source(...)`, `.into()`.
            index = end + skipped;
            continue;
        }
        return &text[start..end];
    }
}

fn squash(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

#[test]
fn every_device_error_in_app_and_api_has_a_reason() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    walk(&crates.join("app/src"), &mut files);
    walk(&crates.join("api/src"), &mut files);
    // M11: the coordination crate and the peer devices (wave 4) build user-facing errors too.
    walk(&crates.join("coord/src"), &mut files);
    walk(&crates.join("dev-peer/src"), &mut files);
    // S1: the scheduler crate must not raise user-facing errors without a reason either (its
    // rejection and wait reasons are `Rejection`/`WaitReason` values with catalogue messages).
    walk(&crates.join("scheduler/src"), &mut files);
    let mut offenders = Vec::new();
    let mut used = vec![false; ALLOWED.len()];
    for file in files {
        let Ok(source) = std::fs::read_to_string(&file) else {
            continue;
        };
        // Test modules sit at the end of a file.
        let code = source.split("#[cfg(test)]").next().unwrap_or("");
        let relative = file
            .strip_prefix(&crates)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        for constructor in CONSTRUCTORS {
            for (at, _) in code.match_indices(constructor) {
                let call = statement(code, at + constructor.len() - 1);
                let call = &code[at..at + constructor.len() - 1 + call.len()];
                if call.contains("with_reason") {
                    continue;
                }
                let squashed = squash(call);
                let allowed = ALLOWED.iter().enumerate().find(|(_, (path, start, _))| {
                    relative == *path && squashed.starts_with(*start)
                });
                if let Some((index, _)) = allowed {
                    used[index] = true;
                } else {
                    let line = code[..at].matches('\n').count() + 1;
                    offenders.push(format!("{relative}:{line}: {squashed}"));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "DeviceError without `.with_reason(\"id\")` (add a reason and an `error-<id>` message in \
         bins/ferrosky-gui/locales, or allow-list the site with a reason):\n  {}",
        offenders.join("\n  ")
    );
    let stale: Vec<_> = ALLOWED
        .iter()
        .zip(&used)
        .filter(|(_, used)| !**used)
        .map(|((path, start, _), _)| format!("{path}: {start}"))
        .collect();
    assert!(
        stale.is_empty(),
        "stale ALLOWED entries:\n  {}",
        stale.join("\n  ")
    );
}

#[test]
fn every_api_problem_in_api_has_a_reason() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    walk(&crates.join("api/src"), &mut files);
    let mut offenders = Vec::new();
    let mut used = vec![0usize; PROBLEM_ALLOWED.len()];
    let constructor = "ApiProblem::new(";
    for file in files {
        let Ok(source) = std::fs::read_to_string(&file) else {
            continue;
        };
        let code = source.split("#[cfg(test)]").next().unwrap_or("");
        let relative = file
            .strip_prefix(&crates)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        for (at, _) in code.match_indices(constructor) {
            let call = statement(code, at + constructor.len() - 1);
            let call = &code[at..at + constructor.len() - 1 + call.len()];
            let squashed = squash(call);
            if call.contains("with_reason")
                || squashed.starts_with("ApiProblem::new(ProblemCode::Internal,")
            {
                continue;
            }
            let allowed = PROBLEM_ALLOWED
                .iter()
                .enumerate()
                .find(|(_, (path, start, _))| relative == *path && squashed.starts_with(*start));
            if let Some((index, _)) = allowed {
                used[index] += 1;
            } else {
                let line = code[..at].matches('\n').count() + 1;
                offenders.push(format!("{relative}:{line}: {squashed}"));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "ApiProblem::new without `.with_reason(\"id\", &[...])` (add a reason and an `error-<id>` \
         message in bins/ferrosky-gui/locales, use `ProblemCode::Internal` for a programmer \
         error, or allow-list the site with a reason):\n  {}",
        offenders.join("\n  ")
    );
    let stale: Vec<_> = PROBLEM_ALLOWED
        .iter()
        .zip(&used)
        .filter(|(_, used)| **used == 0)
        .map(|((path, start, _), _)| format!("{path}: {start}"))
        .collect();
    assert!(
        stale.is_empty(),
        "stale PROBLEM_ALLOWED entries:\n  {}",
        stale.join("\n  ")
    );
}
