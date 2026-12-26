# Contributing to Ferrosky

Ferrosky is licensed MPL-2.0 for the whole workspace (see `LICENSE`). By contributing you agree your work is released under the same licence.

The binding design is in `docs/ARCHITECTURE.md`. API conventions live in `docs/API.md`; wire shapes, problem codes and topics follow it exactly.

## Checks before a pull request

```
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask ci          # also runs `ports` and `check-headers`
```

GitHub Actions CI runs only when started by hand (Actions tab, workflow "CI", "Run workflow"); pushes and pull requests do not trigger it. Run the checks above locally first.

Add user-visible changes to `CHANGELOG.md` under **Unreleased**. Every change to a crate needs a
new version number: raise `[workspace.package] version` in the root `Cargo.toml` (see `AGENTS.md`).

Public items need doc comments. No `unwrap()` outside tests. No blocking calls on tokio threads.

## File headers (ARCHITECTURE section 1.1)

Every `*.rs` file starts with an SPDX line on line 1.

Original file:
```rust
// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
```

Ported file (one `Ported-From` line per source file, commit pinned; copyright lines copied verbatim from the source header):
```rust
// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641a NINA.INDI/INDIClient.cs
```

A PHD2-derived file (inside the PINS GuideEngine port) uses `MPL-2.0 AND BSD-3-Clause`, keeps the PHD2 copyright lines and names the PHD2 source file in parentheses on the `Ported-From` line.

If the source file has only an SPDX line, write the copyright line from the source repository's LICENSE/AUTHORS.

`cargo xtask check-headers` fails when a file has no SPDX first line, when a `Ported-From` file has fewer than 2 `Copyright` lines, when PHD2 lineage lacks `MPL-2.0 AND BSD-3-Clause`, or when a `Ported-From` source is missing from `PORTS.md`.

`cargo xtask ports` regenerates `PORTS.md` from the `Ported-From` headers and `ports-data.toml` (copied data such as golden JSON, CSV logs, oracle data). Never edit `PORTS.md` by hand.

## Faithful ports

A port is faithful when:
- the module and file structure mirrors the source 1:1 in snake_case;
- constants and algorithms are unchanged;
- the source tests are ported as the acceptance suite. The port is done when every non-UI test passes or its exclusion is justified in `PORTS.md`.

Idiomatic Rust is allowed for ownership, errors and async. It is not allowed for behaviour.

## Allowed sources

| Source | Licence | Policy |
|---|---|---|
| PINS (GuideEngine, INDI, MCP), NINA, nina.plugin.polaralignment (TPPA) | MPL-2.0 | Port allowed, with `Ported-From` headers. PHD2-derived parts are also BSD-3-Clause |
| Celestia Atlas (`acocalypso/celestia_atlas`, code) | MIT | Port allowed, keep the MIT notice in `THIRD_PARTY_NOTICES.md` |
| astronomy-engine | MIT | Port allowed, keep the MIT notice |

## Reference-only sources (never ported, no code copied or translated)

- KStars (GPL-2.0-or-later)
- Touch-N-Stars app (GPL-3.0)
- Touch-N-Stars NINA plugin (GPL-3.0)
- ninaAPI: MPL, but its behaviour is what Ferrosky explicitly does not reproduce

These may be studied for which features apps use. Do not copy, translate or closely paraphrase their code, and do not match their wire formats.

## Catalogue data

Catalogue data (for example the Celestia Atlas data sets under CC-BY-SA-4.0, ODbL-1.0 and the GPL-2.0-or-later Stellarium supplement) is not covered by the MPL-2.0 of the code. It ships only as separate data packs with their own licence and notice files, and is never relicensed or merged into the code tree. See `THIRD_PARTY_NOTICES.md`.
