// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! `check-headers`: enforces the file header rules of ARCHITECTURE §1.1.

use std::fs;
use std::path::{Path, PathBuf};

/// Directories never scanned.
const SKIP_DIRS: &[&str] = &["target", ".git", "reference", "node_modules"];

/// Parsed header of one Rust file.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Header {
    /// Value of the SPDX expression on line 1, if line 1 is an SPDX line.
    pub spdx: Option<String>,
    /// Number of `Copyright` lines in the leading comment block.
    pub copyright_lines: usize,
    /// `Ported-From:` values in the leading comment block.
    pub ported_from: Vec<String>,
}

/// Parse the leading `//` comment block of a source text.
pub fn parse_header(text: &str) -> Header {
    let mut h = Header::default();
    for (i, line) in text.lines().enumerate() {
        let Some(body) = line.trim_start().strip_prefix("//") else {
            break;
        };
        if body.starts_with(['/', '!']) {
            break; // doc comment: header block is over
        }
        let body = body.trim();
        if i == 0 {
            h.spdx = body
                .strip_prefix("SPDX-License-Identifier:")
                .map(|s| s.trim().to_string());
            if h.spdx.is_none() {
                break;
            }
        } else if body.starts_with("Copyright") {
            h.copyright_lines += 1;
        } else if let Some(src) = body.strip_prefix("Ported-From:") {
            h.ported_from.push(src.trim().to_string());
        }
    }
    h
}

/// True when the `Ported-From` value names PHD2 lineage, written as a `(PHD2 src/...)` suffix.
///
/// A source path that merely contains `PHD2` (for example N.I.N.A.'s `MyGuider/PHD2/` client,
/// which is MPL-2.0 code talking to PHD2) is not PHD2 lineage.
pub fn is_phd2(ported_from: &str) -> bool {
    ported_from.contains("(PHD2 ")
}

/// Check one file's text; returns the problems found (empty when fine).
pub fn check_text(name: &str, text: &str, ports_md: Option<&str>) -> Vec<String> {
    let mut errs = Vec::new();
    let h = parse_header(text);
    let Some(spdx) = h.spdx.as_deref() else {
        errs.push(format!("{name}: line 1 is not an SPDX-License-Identifier"));
        return errs;
    };
    if !h.ported_from.is_empty() {
        if h.copyright_lines < 2 {
            errs.push(format!(
                "{name}: Ported-From file needs at least 2 Copyright lines (has {})",
                h.copyright_lines
            ));
        }
        if h.ported_from.iter().any(|s| is_phd2(s)) && spdx != "MPL-2.0 AND BSD-3-Clause" {
            errs.push(format!(
                "{name}: PHD2 lineage requires `MPL-2.0 AND BSD-3-Clause`, found `{spdx}`"
            ));
        }
        if let Some(md) = ports_md {
            for src in &h.ported_from {
                let key = crate::ports::source_key(src);
                if !md.contains(&key) {
                    errs.push(format!(
                        "{name}: `{key}` is missing from PORTS.md (run `cargo xtask ports`)"
                    ));
                }
            }
        }
    }
    errs
}

/// Workspace root: the first ancestor of the current directory holding `Cargo.lock` and `xtask`.
pub fn workspace_root() -> Result<PathBuf, String> {
    let mut dir = std::env::current_dir().map_err(|e| e.to_string())?;
    loop {
        if dir.join("Cargo.lock").is_file() && dir.join("xtask").is_dir() {
            return Ok(dir);
        }
        if !dir.pop() {
            return Err("workspace root not found".into());
        }
    }
}

/// Rust files, and the TypeScript of the web interface without its generated declarations.
fn is_source(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    ext == "rs" || (ext == "ts" && !name.ends_with(".d.ts"))
}

/// All Rust and TypeScript sources under `root`, sorted, skipping build and reference trees.
pub fn source_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.is_dir() {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !SKIP_DIRS.contains(&name) {
                    stack.push(path);
                }
            } else if is_source(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

/// Path relative to `root` with forward slashes.
pub fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Run the subcommand.
pub fn run() -> Result<(), String> {
    let root = workspace_root()?;
    let ports_md = fs::read_to_string(root.join("PORTS.md")).ok();
    let mut errs = Vec::new();
    if ports_md.is_none() {
        errs.push("PORTS.md is missing (run `cargo xtask ports`)".to_string());
    }
    let files = source_files(&root)?;
    for f in &files {
        let text = fs::read_to_string(f).map_err(|e| format!("{}: {e}", f.display()))?;
        errs.extend(check_text(&rel(&root, f), &text, ports_md.as_deref()));
    }
    if errs.is_empty() {
        println!("check-headers: {} files ok", files.len());
        Ok(())
    } else {
        for e in &errs {
            eprintln!("{e}");
        }
        Err(format!("{} header problem(s)", errs.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "// SPDX-License-Identifier: MPL-2.0\n// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors\n\nfn main() {}\n";
    const PORTED: &str = "// SPDX-License-Identifier: MPL-2.0\n// Copyright (c) 2025 Nico Trost\n// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors\n// Ported-From: pins@52bd641a NINA.INDI/X.cs\n";

    #[test]
    fn original_file_passes() {
        assert_eq!(check_text("a.rs", OK, None).len(), 0);
    }

    #[test]
    fn missing_spdx_fails() {
        let e = check_text("a.rs", "fn main() {}\n", None);
        assert_eq!(e.len(), 1);
        assert!(e[0].contains("SPDX"));
        let e = check_text("a.rs", "\n// SPDX-License-Identifier: MPL-2.0\n", None);
        assert_eq!(e.len(), 1);
    }

    #[test]
    fn ported_with_one_copyright_fails() {
        let t = "// SPDX-License-Identifier: MPL-2.0\n// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors\n// Ported-From: pins@52bd641a NINA.INDI/X.cs\n";
        let e = check_text("a.rs", t, None);
        assert_eq!(e.len(), 1);
        assert!(e[0].contains("2 Copyright"));
    }

    #[test]
    fn ported_with_two_copyrights_passes() {
        assert_eq!(check_text("a.rs", PORTED, None).len(), 0);
    }

    #[test]
    fn phd2_client_path_is_not_phd2_lineage() {
        assert!(!is_phd2(
            "pins@52bd641a NINA.Equipment/Equipment/MyGuider/PHD2/PHD2Guider.cs"
        ));
        assert!(is_phd2(
            "pins@52bd641a NINA.GuideEngine/H.cs (PHD2 src/h.cpp a6c02722)"
        ));
    }

    #[test]
    fn phd2_lineage_needs_bsd3() {
        let bad = "// SPDX-License-Identifier: MPL-2.0\n// Copyright (c) 2012 Bret McKee\n// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors\n// Ported-From: pins@52bd641a NINA.GuideEngine/H.cs (PHD2 src/h.cpp a6c02722)\n";
        let e = check_text("a.rs", bad, None);
        assert_eq!(e.len(), 1);
        assert!(e[0].contains("BSD-3-Clause"));
        let good = bad.replace("MPL-2.0\n", "MPL-2.0 AND BSD-3-Clause\n");
        assert_eq!(check_text("a.rs", &good, None).len(), 0);
    }

    #[test]
    fn ported_source_must_be_in_ports_md() {
        assert_eq!(check_text("a.rs", PORTED, Some("nothing")).len(), 1);
        let md = "| `pins@52bd641a:NINA.INDI/X.cs` |";
        assert_eq!(check_text("a.rs", PORTED, Some(md)).len(), 0);
    }
}
