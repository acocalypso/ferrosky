// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask bench-record [--quick]`: run the criterion benches, append the medians to
//! `target/bench-history.jsonl` and fail on a regression above 10 % against the previous record
//! from the same machine.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// Allowed slowdown versus the previous record on the same machine.
const MAX_REGRESSION: f64 = 0.10;

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| PathBuf::from("target"), PathBuf::from)
}

fn machine() -> String {
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".into());
    let cpu = std::env::var("PROCESSOR_IDENTIFIER").unwrap_or_default();
    format!("{host} | {cpu} | {}", std::env::consts::ARCH)
}

/// Median point estimate in nanoseconds from a criterion `estimates.json`.
fn median_ns(json: &str) -> Option<f64> {
    let rest = &json[json.find("\"median\"")?..];
    let rest = &rest[rest.find("\"point_estimate\"")? + "\"point_estimate\"".len()..];
    let rest = rest.trim_start_matches([':', ' ']);
    let end = rest.find([',', '}'])?;
    rest[..end].trim().parse().ok()
}

fn collect(criterion: &Path) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let Ok(groups) = fs::read_dir(criterion) else {
        return out;
    };
    for group in groups.flatten() {
        let Ok(benches) = fs::read_dir(group.path()) else {
            continue;
        };
        for bench in benches.flatten() {
            let est = bench.path().join("new").join("estimates.json");
            if let Some(ns) = fs::read_to_string(&est).ok().as_deref().and_then(median_ns) {
                let name = format!(
                    "{}/{}",
                    group.file_name().to_string_lossy(),
                    bench.file_name().to_string_lossy()
                );
                out.insert(name, ns);
            }
        }
    }
    out
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Parse a history line we wrote ourselves: `(machine, results)`.
fn parse_line(line: &str) -> Option<(String, BTreeMap<String, f64>)> {
    let m = line.split_once("\"machine\":\"")?.1;
    let mut machine = String::new();
    let mut chars = m.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => machine.push(chars.next()?),
            c => machine.push(c),
        }
    }
    let body = line.split_once("\"medians_ns\":{")?.1.split('}').next()?;
    let mut map = BTreeMap::new();
    for kv in body.split(',').filter(|s| !s.is_empty()) {
        let (k, v) = kv.rsplit_once(':')?;
        map.insert(
            k.trim().trim_matches('"').to_string(),
            v.trim().parse().ok()?,
        );
    }
    Some((machine, map))
}

/// Arguments of the `cargo bench` run: every recorded package and bench.
const BENCH_ARGS: &[&str] = &[
    "bench",
    "-p",
    "ferrosky-image",
    "-p",
    "ferrosky-imageio",
    "-p",
    "ferrosky-api",
    "-p",
    "ferrosky-guide-engine",
    "-p",
    "ferrosky-autofocus",
    "-p",
    "ferrosky-scheduler",
    "-p",
    "ferrosky-livestack",
    "-p",
    "ferrosky-framering",
    "--bench",
    "image",
    "--bench",
    "fits",
    "--bench",
    "api",
    "--bench",
    "guide_cycle",
    "--bench",
    "autofocus",
    "--bench",
    "planner",
    "--bench",
    "livestack",
    "--bench",
    "ring",
];

/// Run the subcommand.
pub fn run() -> Result<(), String> {
    let quick = std::env::args().skip(2).any(|a| a == "--quick");
    let target = std::path::absolute(target_dir()).map_err(|err| err.to_string())?;
    let criterion = target.join("criterion");
    // Drop stale results so only this run is recorded.
    let _ = fs::remove_dir_all(&criterion);

    let mut args = BENCH_ARGS.to_vec();
    if quick {
        args.extend(["--", "--quick"]);
    }
    println!("+ cargo {}", args.join(" "));
    let status = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(&args)
        // Cargo runs each benchmark from its package directory.
        .env("CRITERION_HOME", &criterion)
        .status()
        .map_err(|e| format!("failed to spawn cargo: {e}"))?;
    if !status.success() {
        return Err("`cargo bench` failed".into());
    }

    let results = collect(&criterion);
    if results.is_empty() {
        return Err(format!(
            "no criterion results under {}",
            criterion.display()
        ));
    }
    let machine = machine();
    let history = target.join("bench-history.jsonl");
    let previous = fs::read_to_string(&history)
        .ok()
        .and_then(|h| {
            h.lines()
                .filter_map(parse_line)
                .rfind(|(m, _)| *m == machine)
        })
        .map(|(_, r)| r);

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let medians: Vec<String> = results
        .iter()
        .map(|(k, v)| format!("\"{}\":{v:.1}", json_escape(k)))
        .collect();
    let line = format!(
        "{{\"ts\":{ts},\"machine\":\"{}\",\"quick\":{quick},\"medians_ns\":{{{}}}}}\n",
        json_escape(&machine),
        medians.join(",")
    );
    fs::create_dir_all(target_dir()).map_err(|e| e.to_string())?;
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&history)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .map_err(|e| format!("cannot append {}: {e}", history.display()))?;

    println!("\nbench results (median) on {machine}:");
    let mut regressions = Vec::new();
    for (name, ns) in &results {
        let delta = previous
            .as_ref()
            .and_then(|p| p.get(name))
            .map(|old| ns / old - 1.0);
        match delta {
            Some(d) => println!("  {name:<40} {:>10.2} ms  ({:+.1} %)", ns / 1e6, d * 100.0),
            None => println!("  {name:<40} {:>10.2} ms  (new)", ns / 1e6),
        }
        if delta.is_some_and(|d| d > MAX_REGRESSION) {
            regressions.push(name.clone());
        }
    }
    println!("appended to {}", history.display());
    if regressions.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "more than {:.0} % slower than the previous run: {}",
            MAX_REGRESSION * 100.0,
            regressions.join(", ")
        ))
    }
}
