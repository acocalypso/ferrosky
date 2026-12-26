// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Panic reports: a process-wide panic hook that writes `<logs>/crash/panic-<time>.txt` (message,
//! location, thread, backtrace, version) and then calls the previous hook. Best effort: every
//! failure is ignored, the hook itself never panics.
//!
//! A panic loop must not fill the disk: the hook writes at most one report per
//! [`MIN_REPORT_INTERVAL`] (later panics are still passed to the previous hook), and the crash
//! directory keeps the newest [`KEEP_REPORTS`] reports within [`MAX_CRASH_DIR_BYTES`].

use std::backtrace::Backtrace;
use std::fs;
use std::io::Write as _;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Reports kept in the crash directory.
pub const KEEP_REPORTS: usize = 20;
/// Most bytes of reports kept in the crash directory.
pub const MAX_CRASH_DIR_BYTES: u64 = 50 * 1024 * 1024;
/// Largest report written (a huge payload or backtrace is cut).
pub const MAX_REPORT_BYTES: usize = 1024 * 1024;
/// Shortest time between two reports written by the hook.
pub const MIN_REPORT_INTERVAL: Duration = Duration::from_secs(10);

/// When the hook last wrote a report (milliseconds since the Unix epoch; 0 = never).
static LAST_REPORT_MS: AtomicU64 = AtomicU64::new(0);

/// True when a report may be written at `now_ms`; then `now_ms` becomes the last report time.
fn report_allowed(last: &AtomicU64, now_ms: u64) -> bool {
    let interval = u64::try_from(MIN_REPORT_INTERVAL.as_millis()).unwrap_or(u64::MAX);
    let mut previous = last.load(Ordering::Relaxed);
    loop {
        if previous != 0 && now_ms.saturating_sub(previous) < interval {
            return false;
        }
        match last.compare_exchange_weak(previous, now_ms, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return true,
            Err(actual) => previous = actual,
        }
    }
}
/// File name prefix of a panic report.
pub const REPORT_PREFIX: &str = "panic-";

/// The crash directory below a log directory.
#[must_use]
pub fn crash_dir(logs: &Path) -> PathBuf {
    logs.join("crash")
}

/// Install the panic hook (chained to the current one) writing reports into `dir`.
pub fn install_panic_hook(dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        if !report_allowed(&LAST_REPORT_MS, now_ms) {
            previous(info);
            return;
        }
        let backtrace = Backtrace::force_capture();
        let text = report_text(
            &payload_message(info),
            info.location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .as_deref(),
            std::thread::current().name(),
            &backtrace.to_string(),
        );
        let _ = write_report(&dir, &text, jiff::Timestamp::now());
        previous(info);
    }));
}

fn payload_message(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "(non-string panic payload)".to_owned()
    }
}

/// The text of a panic report.
#[must_use]
pub fn report_text(
    message: &str,
    location: Option<&str>,
    thread: Option<&str>,
    backtrace: &str,
) -> String {
    format!(
        "Ferrosky panic report\n\
         version: {}\n\
         commit: {}\n\
         profile: {}\n\
         os: {} {}\n\
         time (UTC): {}\n\
         thread: {}\n\
         location: {}\n\
         message: {message}\n\
         \n\
         backtrace:\n{backtrace}\n",
        env!("CARGO_PKG_VERSION"),
        option_env!("FERROSKY_BUILD_COMMIT").unwrap_or("unknown"),
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        std::env::consts::OS,
        std::env::consts::ARCH,
        jiff::Timestamp::now(),
        thread.unwrap_or("<unnamed>"),
        location.unwrap_or("<unknown>"),
    )
}

/// Write a report (cut to [`MAX_REPORT_BYTES`]) into `dir` (created when missing) and prune it
/// to [`KEEP_REPORTS`] and [`MAX_CRASH_DIR_BYTES`].
///
/// # Errors
/// The directory or the file cannot be written.
pub fn write_report(dir: &Path, text: &str, at: jiff::Timestamp) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let stamp = at
        .strftime("%Y%m%d-%H%M%S%.3f")
        .to_string()
        .replace('.', "-");
    let mut path = dir.join(format!("{REPORT_PREFIX}{stamp}-{}.txt", std::process::id()));
    let mut n = 1;
    while path.exists() {
        path = dir.join(format!(
            "{REPORT_PREFIX}{stamp}-{}-{n}.txt",
            std::process::id()
        ));
        n += 1;
    }
    let mut end = text.len().min(MAX_REPORT_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut file = fs::File::create(&path)?;
    file.write_all(&text.as_bytes()[..end])?;
    if end < text.len() {
        file.write_all(b"\n[... report cut ...]\n")?;
    }
    file.sync_all()?;
    prune(dir, KEEP_REPORTS, MAX_CRASH_DIR_BYTES);
    Ok(path)
}

/// The panic reports in `dir`, newest first.
#[must_use]
pub fn reports(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n.starts_with(REPORT_PREFIX) && n.ends_with(".txt")
                })
        })
        .collect();
    // the names start with a sortable UTC time
    files.sort();
    files.reverse();
    files
}

/// Remove all but the newest `keep` reports, and the older reports beyond `max_bytes` in total
/// (the newest report always stays).
pub fn prune(dir: &Path, keep: usize, max_bytes: u64) {
    let mut used = 0_u64;
    for (index, report) in reports(dir).into_iter().enumerate() {
        let len = fs::metadata(&report).map_or(0, |m| m.len());
        used = used.saturating_add(len);
        if index >= keep || (index > 0 && used > max_bytes) {
            let _ = fs::remove_file(report);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_has_the_fields() {
        let t = report_text("boom", Some("src/x.rs:1:2"), Some("worker"), "frame 0");
        for part in [
            "message: boom",
            "location: src/x.rs:1:2",
            "thread: worker",
            "backtrace:\nframe 0",
            env!("CARGO_PKG_VERSION"),
        ] {
            assert!(t.contains(part), "{part} in {t}");
        }
        assert!(report_text("m", None, None, "").contains("thread: <unnamed>"));
    }

    #[test]
    fn reports_are_written_and_pruned_to_the_newest() {
        let dir = tempfile::tempdir().unwrap();
        let crash = crash_dir(dir.path());
        let start: jiff::Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        for i in 0_i64..25 {
            let at = start + jiff::SignedDuration::from_secs(i);
            write_report(&crash, &format!("report {i}"), at).unwrap();
        }
        let left = reports(&crash);
        assert_eq!(left.len(), KEEP_REPORTS);
        let newest = fs::read_to_string(&left[0]).unwrap();
        assert_eq!(newest, "report 24");
        // a second report in the same millisecond does not overwrite the first
        let a = write_report(&crash, "a", start + jiff::SignedDuration::from_hours(1)).unwrap();
        let b = write_report(&crash, "b", start + jiff::SignedDuration::from_hours(1)).unwrap();
        assert_ne!(a, b);
    }

    #[test]
    fn the_crash_directory_is_capped_by_size() {
        let dir = tempfile::tempdir().unwrap();
        let start: jiff::Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
        for i in 0_i64..5 {
            let at = start + jiff::SignedDuration::from_secs(i);
            write_report(dir.path(), &"x".repeat(100), at).unwrap();
        }
        prune(dir.path(), KEEP_REPORTS, 250);
        assert_eq!(reports(dir.path()).len(), 2);
        // the newest report stays even when it alone is larger
        prune(dir.path(), KEEP_REPORTS, 10);
        assert_eq!(reports(dir.path()).len(), 1);
        // a huge report is cut
        let path = write_report(dir.path(), &"y".repeat(MAX_REPORT_BYTES + 10), start).unwrap();
        let len = fs::metadata(path).unwrap().len();
        assert!(len < MAX_REPORT_BYTES as u64 + 100, "{len}");
    }

    #[test]
    fn reports_are_rate_limited() {
        let last = AtomicU64::new(0);
        assert!(report_allowed(&last, 1_000_000));
        assert!(!report_allowed(&last, 1_000_001));
        assert!(!report_allowed(&last, 1_009_999));
        assert!(report_allowed(&last, 1_010_000));
        assert_eq!(last.load(Ordering::Relaxed), 1_010_000);
    }
}
