# AGENTS.md: rules for coding agents in this repository

Ferrosky is an astrophotography suite in Rust. The daemon `ferroskyd` runs headless on Windows,
macOS and Linux (including the Raspberry Pi) and offers its own REST and WebSocket API. The
desktop app (`ferrosky-gui`, egui), the command line (`ferrosky`) and the optional web interface
are clients of that API. Licence: MPL-2.0 for the whole workspace.

Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and [docs/API.md](docs/API.md) first, and
[CONTRIBUTING.md](CONTRIBUTING.md) for the checks before a pull request. Where a document and the
code differ, the code is right: read the crate before you write code against it.

## Hard rules

1. **Licence headers.** Every `.rs` and `.ts` file starts with:
   ```rust
   // SPDX-License-Identifier: MPL-2.0
   // Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
   ```
   A ported file also names its source (`Ported-From: <repo>@<commit> <path>`) and keeps the
   copyright lines of the original authors. Run `cargo xtask ports` after adding a port.
2. **Ports only from allowed sources.** CONTRIBUTING.md lists them. Never copy or translate GPL
   code (KStars, INDI drivers, Touch-N-Stars) or the ninaAPI plugin. Ask in an issue before you
   port from a source that is not on the list.
3. **Data with its own terms.** Catalogue data stays in separate packs with its own licence. The
   Skyshot index is for non-commercial use only: never bundle it, never commit it and never
   download it without a request from the user.
4. **The API is Ferrosky's own.** `/api/v1` is frozen: additions only. No compatibility with
   ninaAPI or Touch-N-Stars.
5. **Code.**
   - No `unwrap()` outside tests. No blocking calls on tokio worker threads (use `DeviceThread`,
     `spawn_blocking` or `block_in_place`).
   - `unsafe_code = "deny"` for the workspace; only FFI crates override it.
   - Public items have doc comments. Clippy pedantic with `-D warnings`; an `allow` needs a reason.
   - Declare a workspace dependency only when a crate uses it.
6. **Performance.** The Raspberry Pi is a target: use the pooled frames of `ferrosky_core::frame`,
   write no temporary files except the atomic `.part` rename, keep the save queue bounded and
   previews off the hot path. `cargo xtask bench-record` compares with the last run on the same
   machine.
7. **Versions.** A commit that changes a crate raises `[workspace.package] version` and commits
   `Cargo.lock` with it: patch for fixes and additions, minor for breaking changes. A new number
   is not a release. Record what users notice in `CHANGELOG.md` under **Unreleased**.
8. **Plugins are separate processes.** They use only the public SDK (`crates/plugin`) and never
   the internal crates.

## Build and verify

```sh
cargo xtask ci        # format, clippy, all tests, cargo-deny, ports and headers
cargo test -p <crate> # tests of one crate
cargo run -p ferroskyd -- --sim --data-dir target/ferrosky-demo   # daemon with simulated devices
cd web && npm ci && npm run check && npx vitest run               # web interface
```

- `rust-toolchain.toml` pins the toolchain. `cargo xtask ci` needs `cargo-deny`.
- The tests need no hardware. Tests that need an external program or a long time are `#[ignore]`d.
- Changing the API: update the snapshot of `crates/api/tests/foundation.rs`, run
  `npm run generate` in `web/`, and describe the change in `docs/API.md`.
- A new error reason or job kind needs its text in every language of the desktop app
  (`bins/ferrosky-gui/locales`) and the web interface (`web/src/locales`). See
  [docs/LOCALIZATION.md](docs/LOCALIZATION.md).
- Line endings are LF. Run `cargo fmt` after editing a `lib.rs`.

## User interface

The apps are used at night next to a telescope. Every change is checked in the day, dark and red
night themes, at 810x550 and in a wide window, with the keyboard, and with long German texts.
A blocked button says why in a visible line. Devices that are not connected do not appear on
working screens. The desktop app and the web interface stay alike.

Code, comments and documentation are in English.
