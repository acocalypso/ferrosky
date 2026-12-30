// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `cargo xtask release [--target <triple>]`: build the programs for a release.
//!
//! The programs name their source files in panic messages. A plain release build therefore
//! carries the directories of the build computer, with the name of its user. This command maps
//! them to neutral names and refuses a program that still contains one.
//!
//! For 64-bit Windows it also builds the 32-bit helper `ferrosky-devhost.exe` and puts it beside
//! the programs. That needs `rustup target add i686-pc-windows-msvc`.
//!
//! `cargo xtask licences` writes the licence notices of everything that is compiled in.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const PROGRAMS: [&str; 3] = ["ferroskyd", "ferrosky", "ferrosky-gui"];

/// Runs 32-bit ASCOM drivers for the 64-bit daemon.
const HELPER: &str = "ferrosky-devhost";
const HELPER_TARGET: &str = "i686-pc-windows-msvc";

/// npm packages whose code ends up in the web interface.
const WEB_PACKAGES: [&str; 6] = [
    "@acocalypso/celestia-atlas",
    "svelte",
    "esm-env",
    "openapi-fetch",
    "openapi-typescript-helpers",
    "uplot",
];

/// The file the packages install, below the workspace.
pub const LICENCES: &str = "target/licences/THIRD_PARTY_LICENSES.txt";

const USAGE: &str = "usage: cargo xtask release [--target <triple>]";

/// Build the programs without paths of this computer.
pub fn run(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let target = match (args.next().as_deref(), args.next(), args.next()) {
        (None, None, None) => None,
        (Some("--target"), Some(target), None) => Some(target),
        _ => return Err(USAGE.into()),
    };
    let root = crate::headers::workspace_root()?;
    let private = private_paths(&root)?;
    // The separator of `CARGO_ENCODED_RUSTFLAGS` allows blanks in a path.
    let mut flags: Vec<String> = env::var("RUSTFLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    // The last matching prefix wins, so the widest comes first.
    for (path, name) in &private {
        flags.push(format!("--remap-path-prefix={path}={name}"));
    }
    let windows = target
        .as_deref()
        .map_or(cfg!(windows), |target| target.contains("windows"));
    if windows {
        // The C runtime of Visual Studio is not part of Windows, so the programs bring their own.
        flags.push("-Ctarget-feature=+crt-static".into());
    }
    build(&root, &flags, &PROGRAMS, target.as_deref())?;

    let builds = env::var_os("CARGO_TARGET_DIR")
        .map_or_else(|| root.join("target"), |dir| root.join(PathBuf::from(dir)));
    let mut dir = builds.clone();
    if let Some(target) = &target {
        // cargo-zigbuild accepts a glibc floor but writes to the unqualified target directory.
        dir.push(
            target
                .split_once(".2.")
                .map_or(target.as_str(), |(triple, _)| triple),
        );
    }
    dir.push("release");
    let mut programs = PROGRAMS.to_vec();
    if windows {
        build(&root, &flags, &[HELPER], Some(HELPER_TARGET))
            .map_err(|err| format!("{err} (needs `rustup target add {HELPER_TARGET}`)"))?;
        let name = format!("{HELPER}.exe");
        let built = builds.join(HELPER_TARGET).join("release").join(&name);
        fs::copy(&built, dir.join(&name)).map_err(|err| format!("{}: {err}", built.display()))?;
        programs.push(HELPER);
    }
    for program in programs {
        let file = dir
            .join(program)
            .with_extension(if windows { "exe" } else { "" });
        let bytes = fs::read(&file).map_err(|err| format!("{}: {err}", file.display()))?;
        if let Some((path, _)) = private.iter().find(|(path, _)| names(&bytes, path)) {
            return Err(format!("{} contains the path {path}", file.display()));
        }
        println!("{}: no path of this computer", file.display());
    }
    Ok(())
}

fn build(
    root: &Path,
    flags: &[String],
    programs: &[&str],
    target: Option<&str>,
) -> Result<(), String> {
    let mut build = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    build
        .current_dir(root)
        .args(["build", "--release", "--locked"])
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"));
    if target.map_or(cfg!(target_env = "msvc"), |target| {
        target.ends_with("-msvc")
    }) {
        // aws-lc can pass 8.3 names to MSVC (CARGO~1 instead of .cargo).
        // Trim at the common home prefix before that spelling can diverge.
        let cargo = cargo_home()?;
        let prefix = env::home_dir()
            .filter(|home| cargo.starts_with(home))
            .unwrap_or(cargo);
        let own = env::var("CFLAGS").unwrap_or_default();
        build.env(
            "CFLAGS",
            format!("{own} /d1trimfile:{}\\", prefix.display()),
        );
    }
    for program in programs {
        build.args(["-p", program]);
    }
    if let Some(target) = target {
        build.args(["--target", target]);
    }
    let status = build
        .status()
        .map_err(|err| format!("cargo build: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("the release build failed".into())
    }
}

fn cargo_home() -> Result<PathBuf, String> {
    match env::var_os("CARGO_HOME") {
        Some(dir) => Ok(dir.into()),
        None => Ok(env::home_dir()
            .ok_or("the home directory is unknown")?
            .join(".cargo")),
    }
}

/// Directories that must not appear in a program, and what stands there instead.
fn private_paths(root: &Path) -> Result<Vec<(String, &'static str)>, String> {
    let home = env::home_dir().ok_or("the home directory is unknown")?;
    let text = |path: &Path| {
        path.to_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{} is not valid Unicode", path.display()))
    };
    let cargo = cargo_home()?;
    let sysroot = Command::new(
        env::var_os("RUSTC")
            .as_deref()
            .unwrap_or(OsStr::new("rustc")),
    )
    .args(["--print", "sysroot"])
    .output()
    .map_err(|err| format!("rustc: {err}"))?;
    let sysroot = String::from_utf8_lossy(&sysroot.stdout).trim().to_owned();
    let mut paths = vec![
        (text(&home)?, "home"),
        (text(root)?, "ferrosky"),
        (text(&cargo)?, "cargo"),
    ];
    if !sysroot.is_empty() {
        paths.push((sysroot, "rust"));
    }
    Ok(paths)
}

/// Whether a program contains `path`, with either kind of slash.
fn names(program: &[u8], path: &str) -> bool {
    let plain = |byte: u8| match byte {
        b'\\' => b'/',
        byte => byte.to_ascii_lowercase(),
    };
    let wanted: Vec<u8> = path.bytes().map(plain).collect();
    // A root such as `/` or `C:/` says nothing about anybody.
    wanted.len() > 3
        && program.windows(wanted.len()).any(|part| {
            plain(part[0]) == wanted[0]
                && part
                    .iter()
                    .map(|byte| plain(*byte))
                    .eq(wanted.iter().copied())
        })
}

/// Write [`LICENCES`]: the crates by `cargo about`, then the packages of the web interface.
pub fn licences() -> Result<(), String> {
    let root = crate::headers::workspace_root()?;
    let file = root.join(LICENCES);
    let dir = file.parent().unwrap_or(&root);
    fs::create_dir_all(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    // cargo-about refuses redirected stdout on some Windows shells.
    let part = file.with_extension("txt.part");
    let made = Command::new("cargo")
        .current_dir(&root)
        .args(["about", "generate", "--workspace", "--all-features"])
        .args(["--locked", "--fail", "--output-file"])
        .arg(&part)
        .arg("about.hbs")
        .output()
        .map_err(|err| format!("cargo about: {err}"))?;
    if !made.status.success() {
        return Err(format!(
            "cargo about failed (install it with `cargo install cargo-about --locked --features cli`):\n{}",
            String::from_utf8_lossy(&made.stderr)
        ));
    }
    let mut text = fs::read_to_string(&part)
        .map_err(|err| format!("{}: {err}", part.display()))?
        .replace("\r\n", "\n");
    let modules = root.join("web/node_modules");
    for package in WEB_PACKAGES {
        let folder = modules.join(package);
        let licence = ["LICENSE", "LICENSE.md"]
            .iter()
            .find_map(|name| fs::read_to_string(folder.join(name)).ok())
            .ok_or_else(|| {
                format!("no licence of the npm package {package}: run `npm ci` in web/ first")
            })?;
        let rule = "=".repeat(80);
        let _ = write!(
            text,
            "{rule}\n{package} (npm, web interface)\n\n{}\n\n",
            licence.replace("\r\n", "\n").trim_end()
        );
    }
    fs::write(&part, text)
        .and_then(|()| fs::rename(&part, &file))
        .map_err(|err| format!("{}: {err}", file.display()))?;
    println!("Wrote {}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::names;

    #[test]
    fn a_path_is_found_with_either_slash_and_any_case() {
        let program = br"panicked at c:\users\Jane\.cargo\registry\x.rs";
        assert!(names(program, r"C:\Users\jane"));
        assert!(names(program, "C:/Users/jane"));
        assert!(!names(program, "/home/jane"));
        assert!(!names(b"a/b", "/"));
    }
}
