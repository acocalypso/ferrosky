# Testing and finding faults

## A Ferrosky for testing

```sh
ferroskyd --sim --instance plugintest --port 7430 --data-dir plugintest
```

`--sim` adds a simulated device of every kind. The three other options keep the test apart from your real
installation. Set `FERROSKY_URL=http://127.0.0.1:7430` so that the command `ferrosky` talks to it. Delete the
folder `plugintest` to begin again.

**Watch which daemon you reach.** `FERROSKY_URL` works from the command line of Ferrosky 0.2.18 on. A command
without it (and without `--url` or `--instance`), or an older `ferrosky`, reaches your default daemon, so an
install or update then changes your real installation.

## The quick round

```sh
cargo build --release && ferrosky plugin pack
ferrosky plugin sign --key ../author.key dist/my-plugin-0.1.1-<system>.zip
ferrosky plugin update my-plugin --archive dist/my-plugin-0.1.1-<system>.zip
```

An update needs a higher version. While you try things out, versions such as `0.1.1-dev.1`, `0.1.1-dev.2`
do not use up real numbers. Remember that the number is in `Cargo.toml` and in `plugin.toml`.

## Looking inside

| Question | Command |
| --- | --- |
| Does it run? What did it register? | `ferrosky plugin info my-plugin` |
| What did it print? | `ferrosky plugin logs my-plugin` |
| What does it publish? | `ferrosky events "plugin.*"` |
| What does a route answer? | `curl http://127.0.0.1:7430/api/v1/plugins/my-plugin/api/state` |
| Which panels does Ferrosky see? | `curl http://127.0.0.1:7430/api/v1/plugins/my-plugin/ui` |

Everything the program writes to standard output and error is its log: 4 MiB, with two older files. `println!`
is enough. The program cannot be started by hand, because it needs the connection of Ferrosky; it then ends
with `FERROSKY_PLUGIN_ID is not set: Ferrosky has to start this program`.

## Tests without Ferrosky

Keep calculations in functions of their own and test them with `cargo test`. One more test is worth having: it
notices when the manifest is wrong before the installation does.

```toml
[dev-dependencies]
ferrosky-plugin-meta = { git = "https://github.com/acocalypso/ferrosky" }
```

```rust,ignore
#[test]
fn the_manifest_is_valid() {
    let manifest = ferrosky_plugin_meta::PluginManifest::parse(include_str!("../plugin.toml")).unwrap();
    manifest.validate().unwrap();
    assert_eq!(manifest.version, env!("CARGO_PKG_VERSION"));
}
```

`ferrosky plugin pack` checks the manifest too, and names the field that is wrong.

## What the states mean

| State | Meaning |
| --- | --- |
| `starting` | being started, or waiting after a crash. The next tries come after 1, 5 and 30 seconds |
| `running` | connected |
| `failed` | three crashes in ten minutes, or refused. `ferrosky plugin start my-plugin` tries again |
| `stopped` | not running |

## Common faults

| You see | Cause |
| --- | --- |
| `plugin-incompatible` | `ferrosky` in the manifest excludes this version, or there is no program for this system in `[entry]` |
| `plugin-signature-invalid` | signed with another key than the installed version, or the `.minisig` file is missing beside the package |
| `plugin-invalid` | a field of the manifest is wrong; the text names it |
| The plugin fails at once and the log says "refused" | id or version in the program and in `plugin.toml` differ |
| A step, trigger or panel does not appear | it is only in the manifest or only in the program. The names must match |
| `plugin-permission-denied` | the device is missing in `permissions.devices`, or `frameStream` is not set |
| `plugin-in-use` on an update | a running sequence contains a step of the plugin. Stop the sequence |
| The trigger never fires and its state is `failed` | the answer took longer than two seconds |
| A panel stays empty | the `pointer` does not fit the answer, or the event has not come yet. Compare with `curl` and `ferrosky events` |
| The plugin is restarted again and again without a crash | something blocks its tasks. Move long calculations and file work to `tokio::task::spawn_blocking` or a thread |

## Before you publish

- Pull the plug of the device, stop the sequence in the middle of the step, stop the plugin while it works.
  Does it end cleanly, and does the text tell the user what to do?
- Try it with a second profile and with every setting at its limits.
- Try it on each system you name in `[entry]`, or do not name it.
