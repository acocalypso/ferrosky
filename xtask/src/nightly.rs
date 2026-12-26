// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask nightly [--threads N] [--filter SUBSTR]`: run the ignored (slow or explicit)
//! tests of the guide crates in release mode and keep a log in `target/nightly/<date>.log`.
//!
//! A scheduler of the operating system can start it. Ignored tests that need external software
//! (a real PHD2) are skipped through [`SKIP`].

use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Crates whose ignored tests are run.
const PACKAGES: &[&str] = &["ferrosky-guide-engine", "ferrosky-guiding"];

/// Name fragments of ignored tests that need external software or hardware: `phd2_live` needs
/// a real PHD2 installation (`FERROSKY_PHD2_EXE` or `FERROSKY_PHD2_HOST`).
const SKIP: &[&str] = &["live_phd2"];

const USAGE: &str = "usage: cargo xtask nightly [--threads N] [--filter SUBSTR]";

/// Summed counters of all `test result:` lines.
#[derive(Debug, Default, PartialEq, Eq)]
struct Totals {
    passed: u64,
    failed: u64,
    ignored: u64,
}

/// Add the counters of a libtest `test result: ok. 3 passed; 0 failed; 1 ignored; ...` line.
fn parse_result(line: &str, totals: &mut Totals) {
    let Some(rest) = line.trim().strip_prefix("test result:") else {
        return;
    };
    for part in rest.split([';', '.']) {
        let mut words = part.split_whitespace();
        let (Some(n), Some(kind)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(n) = n.parse::<u64>() else {
            continue;
        };
        match kind {
            "passed" => totals.passed += n,
            "failed" => totals.failed += n,
            "ignored" => totals.ignored += n,
            _ => {}
        }
    }
}

/// `YYYY-MM-DD` (UTC) for a Unix time in seconds.
fn date_string(secs: u64) -> String {
    // Civil-from-days (Howard Hinnant).
    let z = i64::try_from(secs / 86_400).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[derive(Debug)]
struct Options {
    threads: usize,
    filter: Option<String>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Options, String> {
    let mut threads = thread::available_parallelism().map_or(1, |n| (n.get() / 2).max(1));
    let mut filter = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--threads" => {
                threads = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .filter(|n| *n > 0)
                    .ok_or(USAGE)?;
            }
            "--filter" => filter = Some(args.next().ok_or(USAGE)?),
            _ => return Err(USAGE.into()),
        }
    }
    Ok(Options { threads, filter })
}

/// The `target` directory (`nightly` is a log folder next to the build directories).
fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .filter(|p| p.ends_with("target"))
        .unwrap_or_else(|| PathBuf::from("target"))
}

/// Copy lines of `reader` to the console and the log, summing the test results.
fn pump(reader: impl std::io::Read, to_stderr: bool, log: &Mutex<File>, totals: &Mutex<Totals>) {
    for line in BufReader::new(reader).lines().map_while(Result::ok) {
        if to_stderr {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
        if let Ok(mut f) = log.lock() {
            let _ = writeln!(f, "{line}");
        }
        if let Ok(mut t) = totals.lock() {
            parse_result(&line, &mut t);
        }
    }
}

/// Run the nightly suite.
pub fn run(args: impl Iterator<Item = String>) -> Result<(), String> {
    let opts = parse_args(args)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = target_dir().join("nightly");
    fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let log_path = dir.join(format!("{}.log", date_string(now)));
    let log = File::options()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("cannot open {}: {e}", log_path.display()))?;
    let log = Arc::new(Mutex::new(log));

    let mut args: Vec<String> = vec!["test".into(), "--release".into()];
    for p in PACKAGES {
        args.push("-p".into());
        args.push((*p).into());
    }
    args.push("--".into());
    if let Some(f) = &opts.filter {
        args.push(f.clone());
    }
    args.push("--ignored".into());
    for s in SKIP {
        args.push("--skip".into());
        args.push((*s).into());
    }
    args.push(format!("--test-threads={}", opts.threads));
    let header = format!("+ cargo {}", args.join(" "));
    println!("{header}");
    if let Ok(mut f) = log.lock() {
        let _ = writeln!(f, "{header}");
    }

    let start = Instant::now();
    let mut child = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn cargo: {e}"))?;
    let totals = Arc::new(Mutex::new(Totals::default()));
    let mut pumps = Vec::new();
    if let Some(out) = child.stdout.take() {
        let (l, t) = (Arc::clone(&log), Arc::clone(&totals));
        pumps.push(thread::spawn(move || pump(out, false, &l, &t)));
    }
    if let Some(err) = child.stderr.take() {
        let (l, t) = (Arc::clone(&log), Arc::clone(&totals));
        pumps.push(thread::spawn(move || pump(err, true, &l, &t)));
    }
    let status = child
        .wait()
        .map_err(|e| format!("failed to wait for cargo: {e}"))?;
    for p in pumps {
        let _ = p.join();
    }

    let t = totals.lock().map_err(|_| "totals poisoned".to_string())?;
    let secs = start.elapsed().as_secs();
    let summary = format!(
        "nightly: {} passed, {} failed, {} ignored in {}m{:02}s; log {}",
        t.passed,
        t.failed,
        t.ignored,
        secs / 60,
        secs % 60,
        log_path.display()
    );
    println!("{summary}");
    if let Ok(mut f) = log.lock() {
        let _ = writeln!(f, "{summary}");
    }
    if status.success() && t.failed == 0 {
        Ok(())
    } else {
        Err("nightly run failed".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_result_lines() {
        let mut t = Totals::default();
        parse_result(
            "test result: ok. 3 passed; 1 failed; 2 ignored; 0 measured; 5 filtered out; finished in 0.1s",
            &mut t,
        );
        parse_result("running 3 tests", &mut t);
        parse_result(
            "test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out",
            &mut t,
        );
        assert_eq!(
            t,
            Totals {
                passed: 7,
                failed: 1,
                ignored: 2
            }
        );
    }

    #[test]
    fn formats_dates() {
        assert_eq!(date_string(0), "1970-01-01");
        assert_eq!(date_string(1_796_169_600), "2026-12-02");
        assert_eq!(date_string(951_782_400), "2000-02-29");
    }

    #[test]
    fn parses_options() {
        let args = ["--threads", "3", "--filter", "x"].map(String::from);
        let o = parse_args(args.into_iter()).expect("valid");
        assert_eq!(o.threads, 3);
        assert_eq!(o.filter.as_deref(), Some("x"));
        assert!(parse_args(["--bogus".to_string()].into_iter()).is_err());
    }
}
