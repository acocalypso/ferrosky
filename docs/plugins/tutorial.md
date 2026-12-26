# Tutorial: a dew warning

You build a plugin that compares the air temperature with the dew point. It gets a page with the
readings, a setting, a step that waits for dry air and a trigger that reacts to dew. You need
[Rust](https://rustup.rs), an installed Ferrosky and about half an hour. No equipment: Ferrosky
simulates it.

## 1. Start Ferrosky with simulated equipment

```sh
ferroskyd --sim --instance plugintest --port 7430 --data-dir plugintest
```

`--instance`, `--port` and `--data-dir` keep the test apart from a real installation. Leave the
program running and use a second terminal for the rest. Tell the command line which daemon you mean:

```sh
export FERROSKY_URL=http://127.0.0.1:7430          # Windows PowerShell: $env:FERROSKY_URL = "http://127.0.0.1:7430"
```

**Watch which daemon you reach.** `FERROSKY_URL` works from `ferrosky` 0.2.18 on, and only in the terminal where
you set it. A command without it reaches your default daemon, your real installation.

Open the desktop app, choose this daemon, and connect the "Simulator Weather" as weather station.

## 2. Create the project

```sh
ferrosky plugin new dew-warning
cd dew-warning
git init
```

The first command downloads the [plugin template](https://github.com/acocalypso/ferrosky-plugin-template). To work
without the internet, add `--template <folder>` with a clone of it.

You get a working plugin: `plugin.toml` says what it is, `src/main.rs` is the program, and
`.github/workflows/release.yml` builds releases on GitHub. The crate
[`ferrosky-plugin`](https://crates.io/crates/ferrosky-plugin) in `Cargo.toml` connects it to Ferrosky.

## 3. Describe the plugin

Ferrosky reads `plugin.toml` before it starts anything, so it can show the user what the plugin
adds and what it may do. Replace the file with this and put your own name and repository in:

```toml
id = "dew-warning"
name = "Dew warning"
version = "0.1.0"
license = "MPL-2.0"
authors = ["Your name"]
repository = "https://github.com/your-name/dew-warning"
ferrosky = ">=0.2.5"
protocol = 1
scope = "read"

[entry]
x86_64-pc-windows-msvc = "dew-warning.exe"
x86_64-unknown-linux-gnu = "dew-warning"
aarch64-unknown-linux-gnu = "dew-warning"
x86_64-apple-darwin = "dew-warning"
aarch64-apple-darwin = "dew-warning"

[permissions]
devices = ["weather"]

[extensions.settings.schema]
type = "object"

[extensions.settings.schema.properties.marginC]
type = "number"
title = "Dew margin"
description = "Dew is likely when the air is less than this many degrees above the dew point"
minimum = 0
maximum = 20
default = 2.0

[[extensions.instructions]]
kind = "wait-for-dry-air"
name = "Wait for dry air"
description = "Waits until dew is no longer likely"

[extensions.instructions.settings]
type = "object"

[extensions.instructions.settings.properties.timeoutMin]
type = "number"
title = "Give up after (minutes)"
minimum = 0.1
maximum = 600
default = 30

[[extensions.triggers]]
kind = "dew"
name = "Dew is likely"
description = "Runs its steps when the air comes close to the dew point"

[[extensions.panels]]
id = "main"
title = "Dew warning"
placement = "toolsPage"
items = [
  { type = "value", label = "Above the dew point", unit = "°C", decimals = 1, source = { route = "/state", pointer = "/marginC" } },
  { type = "chart", title = "Above the dew point", unit = "°C", series = [{ label = "Margin", source = { event = "margin", pointer = "/marginC" } }] },
]
```

The plugin only reads, so `scope` is `read`, and it asks for one kind of device. See the
[manifest reference](manifest.md) for every field.

## 4. Write the program

Replace `src/main.rs`:

```rust,no_run
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferrosky_plugin::{Failure, Host, Instruction, Plugin, Response};
use serde_json::{Value, json};

/// How often the weather is read.
const EVERY: Duration = Duration::from_secs(10);

/// The newest margin in °C; `None` until the first reading or without a weather station.
type Margin = Arc<Mutex<Option<f64>>>;

fn newest(margin: &Margin) -> Option<f64> {
    *margin.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The limit from the settings of the user.
fn limit(host: &Host) -> f64 {
    host.settings()["marginC"].as_f64().unwrap_or(2.0)
}

/// Air temperature minus dew point.
async fn read(host: &Host) -> Result<f64, Failure> {
    let state: Value = host.api().get("/devices/weather/state").await?;
    let reading = |name: &str| {
        state["status"]["readings"]
            .as_array()?
            .iter()
            .find(|reading| reading["sensor"] == name)?["value"]
            .as_f64()
    };
    match (reading("temperature"), reading("dewPoint")) {
        (Some(air), Some(dew)) => Ok(air - dew),
        _ => Err(Failure::new("The weather station reports no temperature or dew point.")),
    }
}

/// Runs beside everything else as long as the plugin lives.
async fn watch(host: Host, margin: Margin) {
    let mut every = tokio::time::interval(EVERY);
    while !host.stopping().is_cancelled() {
        every.tick().await;
        let new = match read(&host).await {
            Ok(value) => {
                host.health(true, None);
                host.event("margin", &json!({ "marginC": value }));
                Some(value)
            }
            Err(error) => {
                host.health(false, Some(&error.to_string()));
                None
            }
        };
        *margin.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = new;
    }
}

async fn wait_for_dry_air(call: Instruction, margin: Margin) -> Result<Value, Failure> {
    let minutes = call.settings["timeoutMin"].as_f64().unwrap_or(30.0);
    let end = tokio::time::Instant::now() + Duration::from_secs_f64(minutes * 60.0);
    loop {
        let limit = limit(&call.host);
        match newest(&margin) {
            Some(value) if value >= limit => return Ok(json!({ "marginC": value })),
            Some(value) => call.progress(None, format!("{value:.1} of {limit:.1} °C")),
            None => call.progress(None, "Waiting for the weather station"),
        }
        if tokio::time::Instant::now() >= end {
            return Err(Failure::new("The air did not get dry in time."));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[tokio::main]
async fn main() -> Result<(), ferrosky_plugin::Error> {
    let margin = Margin::default();
    let (for_watch, for_step, for_trigger, for_route) =
        (margin.clone(), margin.clone(), margin.clone(), margin);
    Plugin::new(env!("CARGO_PKG_VERSION"))
        .settings()
        .on_start(move |host| watch(host, for_watch.clone()))
        .instruction("wait-for-dry-air", move |call| {
            wait_for_dry_air(call, for_step.clone())
        })
        .trigger("dew", move |call| {
            let fires = newest(&for_trigger).is_some_and(|value| value < limit(&call.host));
            async move { Ok(fires) }
        })
        .route("/state", move |_| {
            let state = json!({ "marginC": newest(&for_route) });
            async move { Response::json(&state) }
        })
        .panel("main")
        .run()
        .await
}
```

Four things to notice:

- Every name in the program (`wait-for-dry-air`, `dew`, `main`) is also in `plugin.toml`. Only what is
  in **both** appears in Ferrosky.
- The trigger has two seconds to answer. It does not read the weather itself, it answers from
  memory. `on_start` keeps that memory fresh.
- The step reads the setting in every round, so a change by the user counts at once.
- A `Failure` is a sentence for the user. It appears in the sequence and in the health of the plugin.

## 5. Pack, sign, install

Ferrosky only installs signed packages, your own included. Make a key once and keep it outside of
the project:

```sh
ferrosky plugin keygen ../author.key
```

The private key is in `author.key`, the public one in `author.key.pub`. Then:

```sh
cargo build --release
ferrosky plugin pack
ferrosky plugin sign --key ../author.key dist/dew-warning-0.1.0-*.zip       # .tar.gz on Linux and macOS
ferrosky plugin install --archive dist/dew-warning-0.1.0-<system>.zip --public-key ../author.key.pub
```

The desktop app lists what the plugin wants to do and asks for your consent. After that the page
"Dew warning" shows 3.5 °C: the simulated air has 8.5 °C and its dew point is 5 °C.

## 6. Use it in a sequence

Open the sequencer. The steps of plugins are in a group with the name of the plugin. Add "Wait for
dry air" and start: it ends at once, because 3.5 is more than the limit of 2. Set the limit to 4 in
the settings of the plugin and start again: now the step waits and shows "3.5 of 4.0 °C". Skip it.

Add the trigger "Dew is likely" to the triggers of a container, put a "Sequential" container into the
trigger and an annotation into that container. The steps of a trigger always belong into a container. With the limit at 4 the
annotation runs between the steps of the sequence, with 2 it does not. In a real observatory the
container could switch on the dew heaters.

## 7. Change something

Raise the version in `Cargo.toml` **and** `plugin.toml`, then build, pack and sign again:

```sh
ferrosky plugin update dew-warning --archive dist/dew-warning-0.1.1-<system>.zip
ferrosky plugin logs dew-warning
ferrosky plugin rollback dew-warning
```

The key is not needed again: Ferrosky remembers it and takes updates from the same author only.
Every update asks for your consent, also when the permissions are the same. The command waits for
the answer in the app; `--accept-permissions` answers it at once, which is handy while you develop.
Until it is answered, no sequence that uses the plugin can start.
`rollback` returns to the version before.

## Where to go from here

- [Testing and finding faults](testing.md), when something does not work.
- [SDK reference](sdk.md), for everything the program can do.
- [Publishing](publishing.md), to give the plugin to others.
