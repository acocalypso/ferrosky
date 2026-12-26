# Writing plugins

A plugin adds something to Ferrosky without changing Ferrosky: a step or trigger for sequences, a
panel beside the devices, a camera mode of its own. It is a program of its own that Ferrosky starts,
watches and stops. If it crashes, the observing session goes on.

The SDK is the Rust crate `ferrosky-plugin`. Any other language works too, as long as it can open a
socket and read JSON.

| Page | For |
| --- | --- |
| [Tutorial](plugins/tutorial.md) | your first plugin, from nothing to a step in a sequence. **Start here** |
| [`plugin.toml`](plugins/manifest.md) | every field, the permissions, settings and their schemas |
| [SDK reference](plugins/sdk.md) | what the program can do: steps, triggers, routes, events, the API of Ferrosky |
| [Panels](plugins/panels.md) | showing something in the desktop app and the web interface |
| [Frames of a camera](plugins/frames.md) | many pictures per second through shared memory |
| [Testing and finding faults](plugins/testing.md) | simulators, logs, common faults |
| [Publishing](plugins/publishing.md) | packages, signatures, releases on GitHub, the catalogue |
| [Protocol](plugins/protocol.md) | plugins in other languages |

Examples:

- [`examples/plugin-hello`](../examples/plugin-hello): a step, settings, a panel and a frame stream in one small
  program.
- [ferrosky-lucky-imaging](https://github.com/acocalypso/ferrosky-lucky-imaging): a large plugin in a repository of its
  own, made from the template. It records planets, the Moon and the Sun as video.
- [ferrosky-plugin-template](https://github.com/acocalypso/ferrosky-plugin-template): the template that
  `ferrosky plugin new` downloads. Without the internet, use a clone: `ferrosky plugin new <id> --template <folder>`.

## In one minute

```sh
ferrosky plugin new star-counter
cd star-counter
cargo build --release
ferrosky plugin keygen ../author.key
ferrosky plugin pack
ferrosky plugin sign --key ../author.key dist/star-counter-*.zip      # .tar.gz on Linux and macOS
ferrosky plugin install --archive dist/star-counter-<...>.zip --public-key ../author.key.pub
```

Ferrosky shows what the plugin may do and installs it after your consent. `ferroskyd --sim` has simulated
equipment for trying it out.

The project uses the crate [`ferrosky-plugin`](https://crates.io/crates/ferrosky-plugin). To try a version that is
not released yet, take it from git in `Cargo.toml`:

```toml
ferrosky-plugin = { git = "https://github.com/acocalypso/ferrosky" }
```

## How it works

```text
Ferrosky                                             your plugin
   |  reads plugin.toml, asks the user, starts the program  |
   |------------------------------------------------------->|
   |  steps, triggers, routes, settings (plugin channel)    |
   |<======================================================>|
   |  REST and WebSocket API, with the granted rights       |
   |<-------------------------------------------------------|
   |  frames of a camera (shared memory)                    |
   |=======================================================>|
```

- **The manifest says what may appear, the program says what is there.** Only names that are in both show up.
- **Ferrosky draws, the plugin describes.** Settings are schemas and panels are lists of items, so a plugin looks
  right on every screen without a line of interface code.
- **Everything goes through the public API.** A plugin can do what any other program with the same rights can.

## Rules of the house

- Files belong into `host.data_dir()`, or where the user chose.
- When `host.stopping()` is cancelled, finish within a few seconds; then the program is killed.
- A plugin that crashes three times in ten minutes stays off until the user starts it again.
- Ask only for the permissions you need. The user sees the list and can refuse.
- Errors are sentences for a tired person at a telescope: what happened, and what to do.

A plugin is not locked in: it runs as a program with the rights of the user who runs Ferrosky. The permissions
protect against mistakes and limit the token, they do not make a hostile program harmless. Install only what you
trust.
