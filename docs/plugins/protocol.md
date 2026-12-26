# The protocol, for other languages

The SDK is a convenience. Any program that can open a socket and read JSON can be a plugin; package,
manifest, signature and catalogue are the same. All messages are defined in
[`crates/proto/src/plugin.rs`](../../crates/proto/src/plugin.rs).

## The start

Ferrosky starts the program of `[entry]` in the folder of the package, with these variables:

| Variable | Content |
| --- | --- |
| `FERROSKY_PLUGIN_ID` | id of the plugin |
| `FERROSKY_PLUGIN_CHANNEL` | Unix socket, or named pipe on Windows, to connect to |
| `FERROSKY_PLUGIN_DATA` | folder for its files |
| `FERROSKY_URL`, `FERROSKY_TOKEN` | the API and the token for it (`Authorization: Bearer ...`). The token is new at every start |
| `FERROSKY_CERTIFICATE` | certificate of the API, only when it uses HTTPS |

`[entry]` names a program, not a command line. A script needs a small starter or an interpreter that is part
of the package.

## Messages

A message is its length in bytes (`u32`, little endian) and that many bytes of JSON in UTF-8, at most 1 MiB. `type`
names it. Ignore fields and types you do not know: later versions may add some.

```json
{"type": "hello", "protocol": 1, "manifestId": "my-plugin", "version": "1.0.0"}
```

1. The plugin connects and sends `hello` within ten seconds.
2. Ferrosky answers `welcome` with `heartbeatMs` and `features`, or `refused` with `reason` and `message`.
   `features` names optional messages; Ferrosky before 0.2.18 sends none.
3. The plugin sends `register` with what it offers:

   ```json
   {"type": "register", "instructions": ["wait"], "triggers": [], "settings": true, "panels": ["main"], "routes": ["/state"]}
   ```

4. From then on it sends `{"type": "health", "ok": true}` at least every `heartbeatMs`. After three missing
   ones it is started again.

### From Ferrosky

| `type` | Fields | Expected answer |
| --- | --- | --- |
| `settingsChanged` | `values` | none. The first one follows `register` |
| `request` | `id`, `method`, `path`, `query`, `headers`, `body` (Base64) | `response` within 30 seconds |
| `runInstruction` | `id`, `kind`, `settings`, `context` | `instructionProgress`, as often as you like, and one `instructionResult` |
| `cancelInstruction` | `id` | the `instructionResult` within 10 seconds |
| `evaluateTrigger` | `id`, `kind`, `settings`, `context` | `triggerResult` within 2 seconds |
| `frameStreamOffer`, `frameStreamRefused` | answer to `openFrameStream` | none |
| `frameAvailable` | `stream`, `seq` | none. All frames up to `seq` can be read |
| `frameStreamEnded` | `stream`, `error`, `reason` | none. The camera is free again |
| `settingsSaved` | `id`, `reason`, `message`; both `null` when saved | none |
| `shutdown` | `graceMs` | end the program; it is killed after that time |

### From the plugin

| `type` | Fields |
| --- | --- |
| `health` | `ok`, `message` |
| `event` | `name`, `data` |
| `response` | `id`, `status`, `headers`, `body` (Base64, at most 720 KiB before encoding) |
| `instructionProgress` | `id`, `fraction`, `message` |
| `instructionResult` | `id`, `status` (`succeeded`, `failed`, `cancelled`), `message`, `data` |
| `triggerResult` | `id`, `fire`, `message` |
| `openFrameStream` | `id`, `camera` (`camera`, `guideCamera`), `exposureS`, `gain`, `offset`, `usbLimit`, `binning`, `roi` (`x`, `y`, `width`, `height`) |
| `closeFrameStream` | `stream` |
| `saveSettings` | `id`, `values` (merge patch of your settings section). Only when `features` has `saveSettings`; an older Ferrosky closes the channel on it |

`id` connects a question with its answer. Several can be open at the same time, so do not answer in the reading
loop itself.

## Frames

The offer names a region of shared memory (`region`, `slots`, `slotSize`). On Linux it is a POSIX shared memory object, on
Windows a named file mapping. Its layout and the way to read a slot safely are described at the
top of [`crates/framering/src/lib.rs`](../../crates/framering/src/lib.rs).
