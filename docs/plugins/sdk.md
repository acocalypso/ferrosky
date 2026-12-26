# SDK reference

The crate `ferrosky-plugin` connects your program with Ferrosky and calls your functions. This page
explains what they get and when. The exact signatures are in the documentation of the crate:
`cargo doc --open -p ferrosky-plugin`.

It runs on [tokio](https://tokio.rs). Every function is called on its own task, several at the same time.

## `Plugin`: what you offer

```rust,no_run
use ferrosky_plugin::{Plugin, Response};
use serde_json::json;

#[tokio::main]
async fn main() -> Result<(), ferrosky_plugin::Error> {
    Plugin::new(env!("CARGO_PKG_VERSION"))
        .settings()
        .instruction("wait", |call| async move {
            call.progress(Some(0.5), "half way");
            Ok(json!({ "waited": true }))
        })
        .trigger("cloudy", |_call| async move { Ok(false) })
        .route("/state", |_request| async move { Response::json(&json!({ "ok": true })) })
        .panel("main")
        .on_start(|host| async move { println!("{} runs", host.id()) })
        .run()
        .await
}
```

| Method | Offers |
| --- | --- |
| `Plugin::new(version)` | the version must be the one in `plugin.toml`; `env!("CARGO_PKG_VERSION")` reads it from `Cargo.toml` |
| `.instruction(kind, f)` | a step for sequences |
| `.trigger(kind, f)` | a trigger for sequences |
| `.route(path, f)` | a route, `path` and everything below it, with every method. The longest matching path wins |
| `.panel(id)` | a panel of the manifest |
| `.settings()` | the plugin reads its settings section |
| `.on_start(f)` | runs once after the start, for as long as it likes. With `.settings()` it starts when the settings are there |
| `.run()` | connects and works until Ferrosky ends the plugin |

A panic in one of your functions fails that call only. The plugin goes on.

## `Host`: your side of Ferrosky

Every call has a `host`. Cloning it is cheap, so take it with you into your own tasks.

| Method | Use |
| --- | --- |
| `id()` | the id of the plugin |
| `data_dir()` | the folder for your files. It survives updates, and also the removal of the plugin |
| `settings()` | the current values of the settings section, defaults included |
| `settings_changes()` | a `watch::Receiver` that follows them, also when the user changes the profile |
| `event(name, &data)` | publishes `plugin.<id>.<name>`. Names have up to 64 letters, digits, `_`, `.`, `-`. Ferrosky passes on up to 50 events per second and drops the rest, so an event must never be the only place of a result |
| `health(ok, text)` | tells the user whether the plugin works, for example `health(false, Some("No connection to the sensor. Check the cable."))` |
| `api()` | the API of Ferrosky, see below |
| `open_frames(request)` | a camera at full speed, see [frames](frames.md) |
| `save_settings(&values)` | changes your own settings section, see below |
| `stopping()` | is cancelled when the plugin should end |

Settings contain the secrets of the user in plain text. Never print or publish the whole value.

**Saving settings.** `host.save_settings(&json!({ "level": 3 }))` changes your section of the active profile,
for example to remember what the user chose in a panel. The values are merged into what is stored: a member left
out stays, secrets included, `null` removes one and a list is replaced as a whole. The result must fit your
schema, otherwise nothing changes and the failure has the reason `invalid-request`. You need no permission, and
you cannot reach other sections. It needs Ferrosky 0.2.18; an older one answers `not-supported`. Save when
something changes: while the plugin ends, Ferrosky takes nothing.

```rust,no_run
use ferrosky_plugin::{Failure, Host};

async fn remember(host: &Host, level: u32) -> Result<(), Failure> {
    host.save_settings(&serde_json::json!({ "level": level })).await
}
```

## Steps

The function gets an `Instruction`:

| Member | Content |
| --- | --- |
| `settings` | the values of the step, checked, with defaults and results of formulas |
| `settings_as::<T>()` | the same as a type of yours (`serde`) |
| `context` | `{runId, containerId, itemId, target, filter}`. `target` is `{name, coordinates}` and `filter` is `{id, name, slot}`; both can be `null` |
| `progress(fraction, text)` | what the user sees in the sequence, at most five times per second. `fraction` is 0 to 1, or `None` if unknown |
| `cancelled()` | a token for cleaning up, see below |

Return `Ok(value)` when the step is done. `Err(Failure::new("..."))` fails it like a built-in step: the
sequence shows the text and does what the user chose for errors. A step has no time limit.

**When the user skips the step or stops the sequence**, the function is dropped at its next `await`. If you
have to clean up, take the token. Then nothing is dropped, and you have ten seconds:

```rust,no_run
use ferrosky_plugin::{Failure, Instruction};
use serde_json::{Value, json};

async fn expose(call: Instruction) -> Result<Value, Failure> {
    let stop = call.cancelled();
    let api = call.host.api();
    let job = api.post("/imaging/captures", &json!({ "exposureS": 60 })).await?;
    tokio::select! {
        done = api.finish(&job) => Ok(done?.result.unwrap_or_default()),
        () = stop.cancelled() => {
            api.cancel(&job).await?; // Otherwise the camera would go on exposing.
            Ok(Value::Null)
        }
    }
}
```

Remember: dropping a future does not stop a job that Ferrosky has started. Whoever starts something long
takes the token.

## Triggers

Ferrosky asks a trigger before every step in its scope. The function gets a `Trigger` with `host`, `settings`
and the `context` of the next step, together with `triggerId`, `itemKind` and `phase`. `Ok(true)` runs
the steps that the user put into the trigger.

The user puts these steps into one or two containers inside the trigger. The trigger runs one after the
other. Without a container it only fires and does nothing.

**There are two seconds for the answer.** Later, or with an error, the trigger does not fire and the sequence
goes on. So collect what you need in `on_start` and answer from memory.

## Routes

A route answers below `/api/v1/plugins/<id>/api`. Panels, scripts and other programs use it.

| `Request` | Content |
| --- | --- |
| `method`, `path`, `query` | `path` begins with `/`, `query` has no `?` |
| `headers` | names in lower case: `accept`, `accept-language`, `content-type`, `if-match`, `if-none-match`, `x-request-id`, and `x-ferrosky-principal` and `x-ferrosky-scope`, which say who asks |
| `body`, `json::<T>()` | at most 720 KiB |

| `Response` | Answer |
| --- | --- |
| `Response::json(&value)` | `200` with JSON |
| `Response::new("image/png", bytes)` | `200` with something else, at most 720 KiB |
| `Response::empty()` | `204` |
| `Response::problem(409, "...")` | an error with a text for the user |
| `Response::problem_with_reason(409, "my-plugin-busy", "...")` | the same with a stable reason for scripts. Begin it with your plugin's id, so that Ferrosky does not show its own text for it |

A function may also return `Result<Response, Failure>`; a failure becomes a `400`. There are 30 seconds
for an answer. For longer work answer at once and report with events.

## `Api`: using Ferrosky

`host.api()` reaches the whole [REST and WebSocket API](../API.md) with the rights the user granted. Address,
token and certificate are set. Paths begin below `/api/v1`.

| Method | Use |
| --- | --- |
| `get`, `post`, `put`, `patch`, `delete` | one request. The answer is a `serde_json::Value`, a type of `ferrosky_plugin::proto` or your own |
| `bytes(path)` | something that is not JSON, for example `/images/{id}/preview` |
| `run(path, &body)` | starts a job and waits for its end |
| `finish(&job)`, `cancel(&job)` | wait for a job, stop a job |
| `events(&["image.captured"])` | follows events. A topic may end in `*`. After a broken connection it continues where it was |

```rust,no_run
use ferrosky_plugin::{ApiError, Failure, Host};
use ferrosky_plugin::proto::{CaptureResult, ImageSummary};
use serde_json::json;

async fn focus_and_shoot(host: &Host) -> Result<ImageSummary, Failure> {
    let api = host.api();
    match api.run("/imaging/captures", &json!({ "exposureS": 5 })).await {
        Ok(job) => {
            let done: CaptureResult = serde_json::from_value(job.result.unwrap_or_default())?;
            let id = done.image_id.ok_or_else(|| Failure::new("There is no picture."))?;
            Ok(api.get(&format!("/images/{id}")).await?)
        }
        // The reason is stable, its text may change.
        Err(ApiError::Refused(problem)) if problem.reason.as_deref() == Some("resource-busy") => {
            Err(Failure::new("The camera is in use. Try again later."))
        }
        Err(error) => Err(error.into()),
    }
}
```

**Types.** `ferrosky_plugin::proto` has the types of the answers of cameras, focusers, filter wheels, mounts and
the other devices, of jobs and images, so you need not write them yourself.

**Common questions.**

| Question | Call |
| --- | --- |
| How much memory is free? | `GET /system/metrics`: `hostAvailableMemoryBytes` |
| Where are the images? | `GET /system/metrics`: `images.directory`, the folder of the active profile, with `images.availableBytes` |
| Does a sequence run? | `GET /sequencer/state`: `status` is `"running"` |

Every value of `/system/metrics` can be missing, for example right after the start.

**Finding the right call.** A running Ferrosky explains its own API: `ferrosky api list focus` searches it,
`ferrosky api show start-capture` lists the fields, and `/api/v1/docs` shows all of it in the browser.

**A plugin for a motorized polar adjuster.** Ferrosky measures the polar error and your plugin moves the axes: see
[Another program moves the axes](../API.md#another-program-moves-the-axes) in the API reference.
It needs the scope `control` and the device kinds `camera` and `mount`.

**Errors.** `ApiError::Refused` has the answer of Ferrosky with a stable `reason`. `ApiError::Job` means that the job
began and did not succeed. Printed, both are the sentence that Ferrosky would show. `?` turns every error into a
`Failure`.

**A picture is analysed after the capture.** `stats` and `starCount` of `/images/{id}` appear a moment later; read
again until `stats` is set.

**`403 plugin-permission-denied`** means that the device is missing in `permissions.devices`, or that
the call is not open to plugins: other plugins, answers to questions of Ferrosky, and administration.

## The end of the plugin

When Ferrosky stops, updates or disables the plugin, `host.stopping()` is cancelled. Close files and give
devices back: your functions get up to five seconds, then `run()` returns and the program ends. A program that
is still there after seven seconds is killed. When Ferrosky itself quits, it cannot wait that long, so do not
count on more than a second then. (Ferrosky before 0.2.18 kills after five seconds.)

```rust,no_run
use ferrosky_plugin::Host;

async fn background(host: Host) {
    let mut every = tokio::time::interval(std::time::Duration::from_secs(5));
    loop {
        tokio::select! {
            () = host.stopping().cancelled() => break,
            _ = every.tick() => { /* work */ }
        }
    }
    // Save what must not be lost.
}
```

A plugin can also be killed without a warning, by a crash or a power cut. Write important files in a way that
an unfinished one can be recognised: under another name first, and rename it at the end.
