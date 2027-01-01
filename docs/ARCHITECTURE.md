# Ferrosky Architecture

**Ferrosky** is the product name. Crate prefix `ferrosky-`; binaries `ferroskyd` (daemon), `ferrosky` (CLI) and `ferrosky-gui`.

Status: kept current with the code, which is right where the two differ. Language: Rust (edition 2024, toolchain pinned in `rust-toolchain.toml`).

**Inputs**:
- Port sources: PINS `NINA.GuideEngine`, `NINA.INDI`, and the NINA Three Point Polar Alignment plugin (`reference/nina.plugin.polaralignment`).
- The API design guide is `docs/API.md`.

Every section gives a decision with a one-line reason. Anything not stated here is open.

---

## 0. Goals and non-goals

| Goal | Consequence |
|---|---|
| Functional parity with N.I.N.A. 3.3 + PI.N.S. 1.2, plus a built-in guider and polar alignment | Same device classes and the same imaging, sequencer, autofocus, solving, flats and guiding features |
| Headless-first, fast on a Raspberry Pi 4/5 | One daemon, `ferroskyd`. Every UI is an API client. Bounded memory, no temp files, the API path never polls drivers |
| **One documented API of our own** (`/api/v1`, REST + WebSocket, OpenAPI 3.1 + AsyncAPI 3.0) | The egui GUI, the user's mobile/desktop apps, the CLI and the MCP server all use it |
| Windows, macOS and Linux on x86_64 and aarch64 | Backends sit behind `cfg` and cargo features; the core is platform-neutral |
| Non-goal: ninaAPI / Touch-N-Stars wire compatibility | Not now and not later. No NINA-shaped DTOs, no NINA serializer quirks. NINA sequence **import** is an offline converter |
| Non-goal: .NET plugin compatibility | Ferrosky has its own out-of-process plugins (§16) |

## 1. Licensing (decided)

- **Ferrosky is MPL-2.0 for the whole workspace.** `LICENSE` holds the MPL-2.0 text and every crate sets `license = "MPL-2.0"`.
  - Reason: file-level copyleft, the same as NINA, PINS and TPPA, so ported files need no relicensing.
  - It also permits linking proprietary vendor SDKs.
- **Ported code.** A file that translates logic from a specific MPL-2.0 source file is a derivative. That applies to PINS GuideEngine, INDI and MCP, to TPPA, and to NINA files where we choose to port.
  - Such a file keeps MPL-2.0 and the original copyright lines.
  - Logic written from our own functional descriptions is original Ferrosky code.
- **PHD2-derived code** (inside the GuideEngine port) is also BSD-3-Clause.
  - It keeps the PHD2 copyright lines and names the PHD2 source file.
  - The BSD-3 text goes into `THIRD_PARTY_NOTICES.md`.
- **Reference-only, never ported, no code copied:**
  - KStars (GPL-2+).
  - **Exception, ported: Celestia Atlas** (`reference/celestia_atlas`, MIT, (c) Christian Wöhrle, the author of Ferrosky). Its code is ported into MPL-2.0 files with a `Ported-From` header, and its MIT notice goes into `THIRD_PARTY_NOTICES.md`. Astronomy Engine 2.1.19 (MIT, Donald Cross) is ported the same way. Catalogue data: §1.3.
  - **Touch-N-Stars app (GPL-3.0)** and the **Touch-N-Stars NINA plugin (GPL-3.0)**: used only to learn which features apps use.
  - ninaAPI is MPL, but we do not port it either: its behaviour is what we are explicitly not reproducing.

### 1.1 File header rules (enforced by `cargo xtask check-headers` in CI)

Original Ferrosky file:
```rust
// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
```
Ported file (one `Ported-From` line per source file, with the source commit pinned):
```rust
// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors        <- copied verbatim from the source header
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641a NINA.INDI/INDIClient.cs
```
PHD2-derived file (via the PINS port):
```rust
// SPDX-License-Identifier: MPL-2.0 AND BSD-3-Clause
// Copyright (c) 2012 Bret McKee                                           <- PHD2 lines as listed in the PINS file
// Copyright (c) 2006-2010 Craig Stark
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641a NINA.GuideEngine/Algorithms/HysteresisAlgorithm.cs (PHD2 src/guide_algorithm_hysteresis.cpp a6c02722)
```
Some source files have only an SPDX line, as do most TPPA files and some PINS GuideEngine files. For those we write the copyright line from the source repository's LICENSE/AUTHORS, for example "Copyright (c) the N.I.N.A. Three Point Polar Alignment contributors" or "Copyright (c) André Duffeck and the PI.N.S. contributors".

`check-headers` enforces three things:
- Line 1 of every `*.rs` is an SPDX line.
- A `Ported-From:` file has at least two `Copyright` lines, and PHD2 lineage implies `MPL-2.0 AND BSD-3-Clause`.
- Every `Ported-From` source appears in the generated `PORTS.md`, a table of target file, `repo@commit:path` and license.

Copied test data (GuideEngine golden JSON and CSV guide logs, TPPA oracle data) is also listed in `PORTS.md` through `ports-data.toml`.

### 1.2 Which crates are ports

| Crate | Source | Header |
|---|---|---|
| `ferrosky-guide-engine` | PINS `NINA.GuideEngine` (incl. Coach, Incidents, Simulation) + `NINA.GuideEngine.Test` | MPL-2.0; PHD2-derived files `MPL-2.0 AND BSD-3-Clause` |
| `ferrosky-guiding::internal` | PINS `NINA.Equipment/Equipment/MyGuider/{Internal,Advanced}`, `Interfaces/IAdvancedGuider.cs` | MPL-2.0 (ported) |
| `ferrosky-polar` | TPPA `PolarAlignment/` (math, workflow, continuous estimator, bridge, adjusters) + NUnit tests | MPL-2.0 (ported) |
| `ferrosky-indi` | PINS `NINA.INDI` | MPL-2.0 (ported) |
| `ferrosky-mcp` | Native design (PINS `NINA.Mcp` is a feature and safety reference only, not ported) | MPL-2.0 |
| `ferrosky-atlas`, `ferrosky-hips`, parts of `ferrosky-catalog` | Celestia Atlas `src/core/*`, `src/public-api.js` (MIT, same author) + its JS tests (§14) | MPL-2.0 (ported); MIT notice kept |
| `ferrosky-astrometry::ephem` | Astronomy Engine 2.1.19 (MIT) parts used by Celestia Atlas + atlas `comets.js` | MPL-2.0 (ported); MIT notice kept |
| everything else | own specifications | MPL-2.0 (original) |

A port counts as **faithful** when three things hold:
- The module and file structure mirrors the source 1:1 in snake_case.
- Constants and algorithms are unchanged.
- The source tests are ported as the acceptance suite. The port is done when every non-UI test passes or its exclusion is justified in `PORTS.md`.

Idiomatic Rust is allowed for ownership, errors and async. It is not allowed for behaviour.

### 1.3 Catalogue data packs (licences never change)

Catalogue, landscape and survey **data** keep their own licences. Rules:
1. **Separate packs.**
   - Each data pack is shipped as `*.fskpack` together with `LICENSE`, `NOTICE` and a `manifest.json` (SPDX id, source, pinned hash, modification statement).
   - Packs are never compiled into binaries.
2. **No relicensing.**
   - Derived packs keep the upstream licence.
   - CC-BY-SA-4.0 packs (HYG, OpenNGC and other CC-BY-SA layers) carry ShareAlike and attribution.
   - The **ODbL-1.0 pack** (SIMBAD cross-ids / A66) and the **GPL-2.0-or-later pack** (Stellarium DSO supplement) are **optional, separately installable packs**. They are never in the default install, and Ferrosky works without them.
3. **Attribution.** `GET /api/v1/catalog/packs` reports the loaded packs and their attributions. The GUI and apps must display them (About and atlas credits).
4. **Unclear redistribution terms mean local build only, not distributed until cleared.** This currently covers the VizieR tables. Cleared by the project owner on 2026-11-19 for distribution: the GCVS 5.1 pack and the `touchnstars` landscape. `touchnstars` is the only landscape Ferrosky ships; `guereins` is not used (not ported, not packaged).
5. **Default bundle.** It contains only MIT/CC0/CC-BY(-SA) packs:
   - the curated stars;
   - Western constellation lines (licence to be confirmed per pack);
   - HYG and OpenNGC;
   - the MPC comet elements;
   - the procedural Milky Way;
   - the SAO/WR cross-ids, if cleared.

---

## 2. Process model

```
   egui GUI   user's mobile/desktop app   ferrosky CLI   scripts   MCP clients
        \              |                     |             |          |
         +---- HTTP/WS  :7420  /api/v1/... (OpenAPI 3.1, AsyncAPI 3.0) ----+---- /mcp
                                     |
                       ferroskyd (one process)
                       ferrosky-api (axum) -> ferrosky-app service layer (CoreHandle)
                         tokio runtime | device actors / device threads | rayon pool | guide-loop thread
                         children: indiserver (Linux, optional), ASTAP / solve-field, PHD2 (optional), ferrosky-devhost (Windows, one per 32-bit ASCOM driver)
```

- **`ferroskyd`** is the only owner of hardware. It runs as a service, a daemon or in the foreground.
  - It serves the API (`/api/v1`), the docs (`/api/v1/docs`), MCP (`/mcp`) and the optional web client on **one listener**, default port **7420**.
  - Reason for 7420: it collides with no astro tool (INDI 7624, PHD2 4400, Alpaca 11111/32227, ninaAPI 1888, PINS 4782).
- **`ferrosky`** (CLI) is a client of the same API, built on `ferrosky-client`.
  - Commands: `api list|show|call` (every operation of the daemon's own OpenAPI document), `events`, `token create|list|revoke`, `password`, `diagnostics`, `solvers`, `service install|uninstall`, `setup`, `mcp`, `plugin`, `sdk fetch`. See [CLI](CLI.md).
- **`ferrosky-gui`** (egui) uses **only the public HTTP/WS API** through `ferrosky-client`, for both remote and embedded use.
  - On a desktop it attaches to the local daemon or starts the bundled `ferroskyd` as a separate process for the current user (desktop mode), so closing the GUI never stops a running night.
  - Reason: one code path, and the GUI dogfoods the API so it stays complete. A 52 MB raw frame over loopback costs about 50 ms; previews are small.
- **Child processes** are supervised by `ferrosky-app::proc`. Each gets a kill-on-drop handle, stdout/stderr into tracing, and a restart budget (INDI: 3 per 10 min, as PINS).

### 2.1 GUI choice: egui (eframe)

Decision: **egui**.
- Immediate mode fits live telemetry, GPU image textures and plots (`egui_plot`) with almost no state-sync code.
- It is MIT/Apache.
- It runs on the Raspberry Pi through `glow` (GLES 3) and on desktops through `wgpu`.

Slint was rejected:
- Its royalty-free license excludes embedded use, so a Pi kiosk build would need GPL or a commercial license.
- A declarative UI plus a model-sync layer duplicates the state that the event stream already delivers.

---

## 3. Concurrency model

| Work | Runs on | Rule |
|---|---|---|
| Control plane: API handlers, jobs, sequencer, services, async device actors (Alpaca, INDI, sim) | tokio multi-thread, `worker_threads = min(4, cores)` | never block. Any call that can take over 1 ms goes to a device thread or `spawn_blocking` |
| Blocking backends (ASCOM COM, vendor SDK FFI, serial) | one dedicated OS thread per device (`DeviceThread`) | owns the driver object; closures arrive over a channel; replies via `oneshot` |
| Image math (stats, stretch, debayer, stars, encoding) | global rayon pool, `cores - 1` threads (min 1) | entered via `spawn_blocking` + `rayon::scope` |
| Image save | one save-worker thread | bounded queue (§9) |
| Internal guide loop | dedicated OS thread with a current-thread tokio runtime, raised priority | cadence and pulse timing are isolated from rayon load |

### 3.1 Device actors

Every connected device is an **actor**, and it is the only code that touches its driver.

```
CameraHandle (Clone) --mpsc<CameraCmd>--> CameraActor<D: CameraDriver> --owns--> D
                     <--watch<CameraState>--            | poll timer (settings app.pollingIntervalS)
                     <--oneshot replies----             +--> EventBus (connected, disconnected, state, ...)
```

- **Driver traits use RPITIT**: `fn op(&mut self, ..) -> impl Future<Output = DeviceResult<T>> + Send`.
  - Actors are generic over the concrete driver, so there is no `dyn` async on the hot path.
  - Handles are type-erased through the channel.
- **Snapshots**: actors publish a `watch` snapshot after each poll or command.
  - API `GET` handlers and the event stream read snapshots and **never call drivers**. Reason: N clients cost O(1) driver load.
- **Long operations are split** so the actor stays responsive between steps.
  - Exposure: `start_exposure`, then periodic `image_ready`, then `download`.
  - Slew: start, then poll `slewing`.
- **Blocking backends** implement the same traits through the `DeviceThread` helper. Per-SDK global locks (QHY, ToupTek family) live in the SDK crate.
- **ASCOM COM** (`ferrosky-ascom`, `cfg(windows)`):
  - Threading: the `DeviceThread` initialises COM as `COINIT_APARTMENTTHREADED`, uses `IDispatch` late binding by ProgID (`windows` crate), and runs a message pump (`MsgWaitForMultipleObjectsEx` on the command event plus window messages). Reason: STA drivers and their setup dialogs need a pumping STA thread.
  - Discovery: the registry keys `HKLM\SOFTWARE\ASCOM\<Type> Drivers`, both 64-bit and `WOW6432Node`.
  - 32-bit drivers: local-server (exe) drivers work across bitness through COM. Drivers registered only as a 32-bit in-proc DLL run in `ferrosky-devhost.exe`, an i686 build of the same dispatch code that lies next to the daemon.
    - One process per driver object. It replaces only the `IDispatch` calls below `ComDevice`; the driver logic above it and the error mapping do not know about it.
    - Protocol (`crates/ascom/src/remote/wire.rs`): length-prefixed frames over stdin and stdout, a hello with a version, one request at a time, limits of 16 MiB per request and 1 GiB per reply. `ImageArray` is converted to 16-bit pixels in the helper and read straight into the frame pool.
    - The helper ends when its input closes. Every call has a time limit (property 60 s, other calls 5 min, setup dialog 1 h; 5 s once the device was dropped); a helper that exceeds it is killed. The device then reports `Timeout` or `Disconnected`, and the next connect starts a new process.
    - Without the helper such drivers stay listed, and connecting names the missing file.
- **Panic isolation**: `panic = "unwind"` in every profile.
  - Actor futures and device threads run under `catch_unwind`. A panic marks the device `faulted` and emits `device.faulted`; the daemon survives.
  - A native crash inside a vendor library can only be isolated out of process: `ferrosky-devhost` does this for 32-bit ASCOM drivers, `ferrosky-sdk-host` for the vendor SDKs.
- **Vendor libraries in helper processes** (`ferrosky-sdk-host`, `[drivers] isolate`, on by default):
  - One process per library: the daemon starts itself as `ferroskyd --sdk-host <vendor>`, so there is no second program to package. Two devices of a vendor share the process, because the SDKs expect one owner per computer.
  - No code per vendor. `IsolatedProvider` wraps the vendor's `DeviceProvider`. In the helper the real provider opens the device with `ActorCtx::keep_driver`, which leaves the driver in a slot instead of giving it to an actor. The daemon's actor owns a driver that sends each trait method as a `DriverCall` (`ferrosky_equipment::remote`). Cameras, filter wheels and focusers are supported; a new trait method needs a `DriverCall`.
  - Cut at the driver, not at the handle: the actor, its state, claims, frame pool and reconnect stay in the daemon and are the same as without a helper.
  - Messages: length-prefixed CBOR over stdin and stdout, after a hello with the version of the program; another version is refused. CBOR instead of JSON because a driver may report NaN. The helper moves both pipes away from the standard handles, so output of a library cannot disturb them.
  - Calls: one at a time per device, devices do not wait for each other. A new call means that the actor gave up the one before, so the helper drops its future, exactly as in the daemon.
  - Frames: one slot of shared memory per camera (`ferrosky-framering`, `Layout::single`), as large as its largest frame so far, freed when the camera disconnects. The helper copies in, the daemon copies once into its frame pool. Letting the SDK write into shared memory directly would save the first copy, but needs foreign memory in `FramePool`; not worth it at the rate of USB 3.
  - Limits: 1 minute for reading and setting values, 3 minutes for connecting, searching, moving and downloading, plus twice the exposure time where the library may wait for the sensor. A search that hangs does not end a helper whose devices are in use.
  - A crash or an exceeded limit ends the process. The devices report `Disconnected` with the reason `vendor-library-crashed` or `vendor-library-hung` and are lost, so the reconnect of the sequencer applies. The next search or connect starts a new helper; after the second crash in a row it waits 5, 10, 20, then 40 s, less than the minute that the reconnect tries.
  - Life: started when the library exists and a search or connect needs it, stopped after a minute without an open device. It ends when its input closes (5 s to disconnect the devices), ignores SIGTERM because the daemon still needs its devices while it stops, and is in a job object (Windows) or a process group (Unix) of its own.
  - Its log arrives over stderr with the field `vendor`; the level is the daemon's at the start of the helper.
  - Not in a helper: `MG3lib` (part of the guider, not a device provider) and libgphoto2.

### 3.2 Cancellation

- `tokio_util::sync::CancellationToken`, hierarchical: daemon → job or sequence → container → item → device op.
- Every API job has its own token, so `DELETE /api/v1/jobs/{id}` cancels it (§7).
- A cancelled device op triggers the driver's abort (`abort_exposure`, `abort_slew`, `halt`) and returns `ErrorKind::Cancelled`. The actor finishes its bookkeeping before it replies.

### 3.3 Error model

- Libraries use `thiserror` enums. `anyhow` is used only at the top of binaries.
- Every error exposes `kind() -> ErrorKind`, one of: `NotConnected | Busy | InvalidArgument | NotSupported | NotFound | Timeout | Cancelled | Conflict | Disconnected | Driver | Io | Internal`.
- `DeviceError { kind, message, source }` keeps the driver code: ASCOM error number or HRESULT, SDK return code, or INDI alert.
- The API maps `ErrorKind` to an HTTP status plus an RFC 9457 problem with a stable `code` (API.md §5). Internal errors return a generic detail and are logged with a correlation id that also appears in the problem's `instance`.

### 3.4 Event bus, journal, prompts

- `ferrosky_core::bus::EventBus<E>` is a typed `tokio::sync::broadcast` of `Stamped<E> { seq: u64, at: Timestamp, event: E }`, capacity 4096.
- Each domain crate defines its own event enum and emits through an `Emitter<E>`. `ferrosky-app` aggregates them into `enum Event`. Reason: lower crates stay independent.
- **Journal**: the app keeps the last 10,000 events (`seq`-indexed ring). It backs API resume (`resumeAfter`) and `GET /api/v1/events`.
  - State events are coalesced per topic in the journal, keeping only the latest per device, so the ring holds history, not poll spam.
- Lagging subscribers never block producers. A WebSocket session that falls behind gets `stream.gap` and resyncs from snapshots (API.md §7).
- **Prompts** (`PromptService`): **the core never blocks on a UI.**
  - Operator interaction becomes `Prompt { id, kind, title, message, options, default, timeout }`. Examples: manual filter change, manual rotator move, flat panel cover confirmation.
  - The requesting task awaits a `oneshot` raced against the timeout and its cancel token.
  - Any client can answer through `POST /api/v1/prompts/{id}/answer`.
  - Every prompt kind defines a safe default (fail or continue). Reason: an unattended Pi must never hang.

---

## 4. Workspace and layering

```
crates/ (names without the prefix ferrosky-)
  L0  core  proto  sequencer  expr  catalog  guide-engine (port)  notify  plugin-meta  usb  win-service
      framering
  L1  astrometry  image  imageio  raw  ascom-model  nina-import  mcp  plugin (the plugin SDK)
  L2  equipment  autofocus  platesolve  scheduler  livestack  planetarium  hips (port)  files
  L3  client  profile  atlas (port)
      backends: dev-sim  dev-alpaca  ascom  indi (port)  dev-serial  dev-weather  dev-hub  sdk-zwo
      sdk-host (helper processes for the sdk-* backends)
  L4  imaging  guiding  gnss  coord    backends: sdk-asi  sdk-player-one  sdk-qhy  sdk-svbony  sdk-touptek
  L5  polar (port)    backend: dev-peer
  L6  app (composition root and service layer)
  L7  api (axum server, sequence host)
bins: ferroskyd  ferrosky (CLI)  ferrosky-gui    web/ (Svelte client)    xtask    testkit  tests/e2e
```

Dependency direction is strictly downward:
- `core` knows no wire format and no UI.
- `ferrosky-proto` depends only on `serde`, `utoipa`, `uuid` and `jiff`. It does not depend on `core`. Reason: an external Rust app can use `proto` + `client` without pulling in the engine.
- `ferrosky-api` is the only crate that maps domain types to proto DTOs.
- `ferrosky-gui` depends only on `ferrosky-client` and `ferrosky-proto`. It also uses `ferrosky-app` for instance discovery and to start the bundled desktop daemon as a separate process.

```
gui, cli ─> client ─> proto <─ api ─> app      api ─> mcp ─> proto
api ─> {app, sequencer, expr, autofocus, scheduler, nina-import}
app ─> {polar, coord, imaging, guiding, platesolve, livestack, gnss, planetarium, notify, plugin-meta, backends}
imaging ─> {equipment, image, imageio, profile, astrometry}      guiding ─> {equipment, guide-engine, imageio, profile}
equipment ─> core      backends ─> equipment      proto, sequencer ─> no other Ferrosky crate
```

### 4.1 Crate responsibilities

- **ferrosky-core** holds the shared primitives:
  - Units: `Angle`, stored in radians with explicit `from_deg/from_hours/deg/hours` accessors, so the RA unit cannot be confused.
  - Coordinates and `Site`, and the `DeviceKind` slots: Camera, **GuideCamera**, Mount, Focuser, FilterWheel, Rotator, Dome, FlatDevice, Guider, SafetyMonitor, Switch, Weather. `api_path()` gives `camera`, `guide-camera`, `filter-wheel`, ...
  - Pooled pixel buffers (`Pixels`, `FramePool`, `RawFrame`), `ImageMetadata`, `Clock`, `ErrorKind`, `EventBus`, `Emitter`, and the `CancellationToken` re-export.
  - `fsx::atomic_write`.
- **ferrosky-expr**: expression language for sequences, NCalc-compatible (needed so imported NINA expressions evaluate identically).
  - A Pratt parser produces an AST, evaluated against a `SymbolSource` trait.
  - It provides the 54 NINA functions and extracts dependency sets for change notification.
- **ferrosky-astrometry** is pure Rust. A **hand-port of the needed ERFA routines (BSD-3, attributed) replaces SOFA/NOVAS**:
  - precession-nutation IAU 2006/2000A (2000B fast path), ERA/GMST/GAST, aberration, frame bias;
  - topocentric alt/az with the ERFA refraction model;
  - UTC/TAI/TT via an embedded leap-second table, UT1 via an optional IERS cache, and a Delta-T fallback;
  - **`ephem`, the single ephemeris implementation in Ferrosky**:
    - It ports the Astronomy Engine 2.1.19 parts that Celestia Atlas uses: `Body` positions for the Sun, Moon, planets and Pluto, `GeoVector`/`ObserverVector`, `Equator`, `Illumination`, `JupiterMoons` and visual magnitudes.
    - It also ports the atlas comet propagator: two-body universal variables, light time, parallax, magnitudes.
    - Bodies are returned as J2000/ICRS vectors. Conversion to date or topocentric frames always goes through the ERFA path, so the atlas, planning, the sequencer and TPPA agree.
    - Parity with the atlas JS: within 1″ for planets, 5″ for the Moon and comets;
  - twilight and rise/set via a crossing predictor, meridian and pier-side math, airmass.
  - Reason: the TPPA tests compare against astropy oracles, which needs measured ERFA lineage. Golden vectors are generated with astropy into `tools/`.
- **ferrosky-image**: frame processing.
  - Histogram statistics (65,536 bins, parallel), MTF auto-stretch (linked or unlinked), debayer (8 patterns, offsets, plus a 2x2 superpixel fused with downsampling).
  - Star detection with HFR, FWHM and eccentricity.
  - A downsample-before-stretch preview renderer, PNG/JPEG encoders, and contrast metrics.
  - SIMD via autovectorised chunked loops plus `multiversion` (AVX2 dispatch on x86-64; NEON is the baseline on aarch64), with rayon over row bands.
- **ferrosky-imageio**: image file formats.
  - Our own streaming FITS writer and reader (uncompressed 16-bit; RICE/GZIP tiles and `.fz`).
  - XISF writer (`lz4_flex`, `zstd`, shuffling, `sha1/sha2/sha3` checksums), TIFF via the `tiff` crate, RAW via dlopen'd libraw.
  - Writes stream 1 MiB chunks from `Pixels` (no full-frame copy) to `<name>.part`, then `sync_data`, then rename.
- **ferrosky-profile**: profiles holding a clean typed settings schema (§6.1).
  - Multiple profiles, a `watch` channel holding the active profile as `Arc<Profile>` (readers borrow it, subscribers see changes), JSON Merge Patch apply with validation, schema version plus migrations, and atomic persistence.
- **ferrosky-equipment**:
  - Driver traits per class, generic actors and type-erased handles, `DeviceProvider` (the discovery and open plug point), and `DeviceManager` (one slot per kind: select, list, rescan, connect, cancel, disconnect).
  - `DeviceProperties`, a typed property bag for driver-specific settings (gain presets, fan speed, ASCOM `Action`s).
  - Decorators for focuser backlash and filter focus offsets.
  - `ascom_model`, the ASCOM enums and capabilities shared by Alpaca and COM.
- **Backends**:
  - `ferrosky-dev-sim`: every device class. The camera renders a synthetic star field or a FITS source; the mount models sidereal motion, slews, pier side, pulse guiding and a configurable polar misalignment; the focuser has an HFR model.
  - `ferrosky-dev-alpaca`: `reqwest` with rustls; UDP discovery plus static endpoints; `ImageBytes`.
  - `ferrosky-ascom`: COM STA threads (§3.1).
  - `ferrosky-indi`: **port of PINS NINA.INDI**. Streaming XML with a large-BLOB fast path, a BLOB connection per camera, a global property store, and quirk trackers. Remote host:port works on every OS; a managed `indiserver` with FIFO control is Linux only.
  - `ferrosky-dev-serial`: flat panels, the Wanderer cover and rotator, and the Nitecrawler, whose rotator and focuser share one port.
  - `ferrosky-dev-onstep`: OnStepX mounts over serial and TCP. A stop overtakes a command that waits for its reply.
  - `ferrosky-dev-gphoto`: DSLR and mirrorless cameras through the installed `libgphoto2` (Linux, macOS), RAW through LibRaw.
  - `ferrosky-polar-adjust`: motorized polar alignment adjusters (Avalon UPA, OAPA).
  - `ferrosky-dev-weather`: web weather services. `ferrosky-dev-hub`: one safety monitor, switch or weather device from several. `ferrosky-dev-peer`: the leader's mount and guider for a follower.
  - `ferrosky-sdk-*`: `libloading` with hand-written `extern "C"` tables (no build-time bindgen, so aarch64 cross-builds need no clang).
    - Library search order: `FERROSKY_SDK_PATH`, then `<exe>/sdk/<os>-<arch>/`, then system paths.
    - A missing library means the provider reports itself unavailable.
- **ferrosky-imaging**: `ImagingService`.
  - One camera semaphore and optional filter change; expose → `CapturedImage` → prepare off the hot path → bounded save queue → image catalog.
  - File-name templates, metadata assembly from snapshots, live view.
- **ferrosky-platesolve**: the `Solver` trait.
  - Providers: ASTAP CLI (primary), astrometry.net web, local `solve-field`, PlateSolve 2/3 and ASPS (Windows), TheSkyX ImageLink.
  - Blind failover and capture-and-solve.
  - Solver input goes to a RAM directory (`$XDG_RUNTIME_DIR`, `/dev/shm`, or the OS temp dir) and is deleted on drop. Reason: no SD-card write per solve.
- **ferrosky-guide-engine**: **port** of the PINS GuideEngine (§10).
- **ferrosky-guiding**: the `Guider` trait plus implementations.
  - `InternalGuider`: port of the PINS host adapter.
  - `Phd2Guider`: JSON-RPC client, a first-class alternative.
  - `DirectGuider` (mount dither) and `DummyGuider`; `MgenGuider` later.
  - Also the RMS recorder for image metadata.
- **ferrosky-autofocus**: HFR and contrast methods, five fittings plus Gaussian, reports, and point events.
- **ferrosky-polar**: **port** of TPPA (§11).
- **Observatory workflows** have no crate of their own: centering, the meridian flip and recovery live in `ferrosky-api::routes::sequence`, the hubs in `ferrosky-dev-hub`, and opening, stopping and securing the observatory and the dome follower in `ferrosky-app` (`open_job`, `safety_jobs`, `dome_follow`).
- **ferrosky-catalog**: the catalogue engine used by the daemon API and, in-process, by the atlas.
  - Packs: data packs (§1.3) built by `cargo xtask catalog-packs` from Celestia Atlas's normalized JSON (`data/*.json`). The atlas's Python/Node builders stay in the atlas repo and are not ported.
  - Format: little-endian and mmap'd (`memmap2`), with a fixed header, string table, record arrays (stars, DSOs with shape, comets, constellation lines), a sorted normalized-alias index and a 3D-grid spatial index. The format is versioned. Reason: fast cold start and low RSS on a Pi.
  - Search: a port of `catalog-identifiers.js` (normalisation and ranking, including M/NGC/IC/HD/HIP/SAO/GCVS/WR/A66 aliases).
  - Data handling: ports of `catalog-filters.js`, `catalog-layers.js`, `star-catalog-layers.js` and `variable-stars.js`.
  - Queries: object details, cone and box queries for renderers, and visibility (altitude curve, rise/transit/set, moon separation; horizon-aware; through `ferrosky-astrometry`).
  - Favourites storage, and reporting of loaded packs with their attributions.
- **ferrosky-hips** (port of the non-GPU parts of `sky-survey.js`):
  - HEALPix NESTED math, HiPS `properties` parsing, order selection, visible-tile discovery and the Allsky mosaic.
  - The CPU reprojection fallback, used for headless previews.
  - An allow-listed source registry and a byte-bounded LRU disk tile cache.
  - Used by the daemon (tile proxy, survey downloads, landscapes) and by the atlas.
- **ferrosky-sequencer**: engine, containers, instructions, conditions and triggers (§8), and the native sequence JSON format.
- **ferrosky-nina-import**: converts NINA `.json` sequences, targets and templates, and NINA simple-sequence XML, into native sequences, with a conversion report. It is offline/upload only and never a runtime format.
- **ferrosky-app**: composition root and **service layer**.
  - `Core::start(config) -> CoreHandle`, the aggregate `Event`, the job manager, `PromptService`, child supervision, phased shutdown, daemon config, paths and logging.
  - API handlers and MCP tools call only `CoreHandle` methods.
- **ferrosky-proto**: every API request, response and event DTO (`serde` camelCase plus `utoipa::ToSchema`).
  - The single source of the OpenAPI and AsyncAPI schemas, shared by server and client.
- **ferrosky-api**: axum router, auth/CORS middleware, RFC 9457 problems, the job endpoints, the WS hub, image delivery, and the OpenAPI/AsyncAPI documents plus the docs UI (API.md).
- **ferrosky-client**: typed async Rust client (`reqwest` + `tokio-tungstenite`) over `proto`. It handles resume-after reconnects and job waiting.
- **ferrosky-mcp**: native MCP server, not a port.
  - Streamable HTTP at `/mcp` on the daemon and stdio via `ferrosky mcp`, with the same tokens and scopes as `/api/v1`.
  - Tools, resources, notifications, prompts and image content are built on the service layer, the API job model and the event bus. Tool schemas come from the shared Rust types, and sequencer tools come from the registry.
  - PINS `NINA.Mcp` serves as a coverage and safety checklist: its tool list, the read-only-without-token rule, the sequence guard, `secure_observatory` and the Origin check.
- **More crates**:
  - `ferrosky-livestack` (registration, calibration, stacking), `ferrosky-gnss` (NMEA, gpsd), `ferrosky-planetarium` (five programs), `ferrosky-notify` (ntfy, Pushover, Discord, webhook).
  - `ferrosky-plugin-meta`: plugin manifest, catalogue formats, verification and unpacking of archives (§16).
  - `ferrosky-framering`: the shared-memory frame ring, the only crate with
    unsafe code. `ferrosky-plugin`: the SDK for plugin authors (§16).
- **ferrosky-scheduler**: the night scheduler (§17). **ferrosky-coord**: the dual-rig engine (§15.3).
- **ferrosky-atlas**: a **port of the Celestia Atlas renderer** as an egui widget on wgpu (`egui_wgpu` paint callbacks).
  - An offscreen render target supports headless golden tests and optional server-side previews (feature `atlas-render`).
  - The module map is in §14.
  - It depends on `catalog`, `hips`, `astrometry` and `proto`, but **not** on `app`. Data comes through an `AtlasDataSource` trait with two implementations: in-process (catalog) and API (client).
- **ferrosky-devhost** (Windows): runs one 32-bit ASCOM driver for the daemon (§3.1). Release builds are i686 with a static C runtime; other platforms get a stub.
- **ferrosky-gui**: egui panels for the sky atlas (embeds `ferrosky-atlas`), equipment, imaging (16-bit textures with a GPU stretch shader when the raw `pixels` endpoint is used), sequencer, guiding, polar alignment, autofocus, framing and settings.
- **ferrosky-testkit**: golden helpers, `ManualClock`, sim fixtures, a spawned-daemon harness and a typed test client.

### 4.2 Features and platforms

- Cargo features of `ferroskyd`: `skyshot` (the built-in blind solver) and `mcp` (the MCP server), both default.
  - ASCOM COM is compiled on Windows via `cfg`. The vendor SDK crates, RAW and TLS are always built in and are
    harmless without the vendor libraries. Simulator devices are a run-time switch (`--sim`).
  - `ferrosky-atlas` has `gpu` and `atlas-render`.
- Release profile: `lto = "thin"`, `codegen-units = 1`, `opt-level = 3`, `panic = "unwind"`. Dev profile: `[profile.dev.package."*"] opt-level = 2`.
- Targets:
  - Linux: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` (generic aarch64 for Pi 4/5).
  - Windows: `x86_64-pc-windows-msvc`, plus i686 for the devhost only.
  - macOS: `aarch64-apple-darwin`, `x86_64-apple-darwin`.
- `cargo-deny`:
  - Allowed: MIT, Apache-2.0, BSD-2/3, ISC, Zlib, MPL-2.0, Unicode-3.0, CC0.
  - No statically linked GPL or LGPL; LGPL native libraries (libraw, libgphoto2) are only dlopen'd.
  - Advisories enforced.

### 4.3 MCP SDK audit

Decision: the MCP server uses `rmcp` (the official Rust SDK), pinned `=3.17.0` with
`default-features = false` and the features `server` and `transport-streamable-http-server`.
Only `crates/mcp` (`ferrosky-mcp`) imports it; the rest of the workspace sees the `Backend`
trait. Dev-only features (`client`, `transport-streamable-http-client-reqwest`,
`reqwest-tls-no-provider`) serve the acceptance tests and never reach the daemon. rmcp 3
speaks 2025-03-26 to 2025-11-25 with sessions and 2026-07-28 without.

- `cargo deny check`: advisories, bans, licences and sources clean, no new exception.
- New crates in the daemon tree (feature `mcp`): rmcp, schemars 1.x (+derive), rand 0.10 and rand_core 0.10, chacha20,
  cpufeatures 0.3, sse-stream, tokio-stream, async-trait, dyn-clone, pastey, ref-cast,
  serde_derive_internals, unicode-general-category. `cargo tree -d -p ferrosky-mcp` shows the
  duplicates cpufeatures 0.2/0.3 and syn 2/3.
- Cargo feature `mcp` on `ferrosky-api` and `ferroskyd` (default on); without it the tree has
  no rmcp and `mcpEnabled` is false.
- Memory: the catalogue is built on the first MCP request, not at start-up. `core` keeps only
  operation metadata (no schemas); schemas are generated per call for `list_operations`
  `operationId`, and held only when the `operations` toolset is enabled. The OpenAPI document is
  stored as text and parsed on demand.
- Release size of `ferroskyd` (Windows, thin LTO): 83,732,992 B without `mcp`, 87,737,856 B with it,
  +3.82 MiB, within the +5 MiB budget (raised from +2 MiB on 2026-12-21, keeping
  rmcp). Most of it is rmcp with schemars and the generated tool code.
- Idle working set, same machine, simulator, no client: 62 to 73 MB without `mcp` (noisy),
  64 to 78 MB with it; after four sessions that each ran `tools/list` 67 to 80 MB. The spread
  between runs is larger than the difference, so the +8 MiB budget is met on typical runs but
  not proven; re-measure on the Pi 5.

---

## 5. Device model details

- **Identity**: `DeviceDescriptor { id, name, displayName, description, driverInfo, driverVersion, backend, kind, hasSetupDialog, supportedActions }`.
  - The ID format is `<backend>:<backend-specific>`, URL-safe after percent-encoding.
  - Examples: `sim:camera`, `alpaca:192.168.1.5:11111:camera:0`, `ascom:ASCOM.Simulator.Camera`, `indi:ZWO CCD ASI294MC`, `zwo:<serial>`.
- **Polling**: backends that push changes (INDI) don't poll. Others poll at `app.pollingIntervalS` (default 1.0 s). Static capabilities are read once at connect.
- **Second camera slot**: `guide-camera` uses the same driver trait and actor.
  - A device may be open in only one slot.
  - The internal guider holds a capture lease on that slot while connected (PINS semantics).
- **ST4 over camera**: optional `CameraDriver::pulse_guide`. INDI implements it with `TELESCOPE_TIMED_GUIDE_*`, and the ASI, QHY and ToupTek SDKs with their ST4 calls.
- **Manual devices**: the manual filter wheel and manual rotator are drivers that raise prompts.
- **USB hotplug**: libudev monitor on Linux, `RegisterDeviceNotification` on Windows. Hotplug emits `device.availableChanged` and never auto-connects.

---

## 6. Settings, paths, logging

### 6.1 Settings schema (crate `ferrosky-profile`)

- A **profile** is `{ id: Uuid, name, description, createdAt, lastUsedAt, schemaVersion, settings: Settings }`.
- `Settings` is a typed tree. JSON uses camelCase, every physical quantity carries a unit suffix (API.md §3), and each section is a struct with `#[serde(default)]`, a `Default`, `validate() -> Vec<Violation>` and `utoipa::ToSchema`:

| Section | Fields (later versions add sections, never rename) |
|---|---|
| `app` | `pollingIntervalS`, `logLevel` |
| `site` | `latitudeDeg`, `longitudeDeg`, `elevationM`, `name`, `horizon` (list of `{azimuthDeg, altitudeDeg}`) |
| `devices` | per kind: `{ deviceId: Option<String>, autoConnect: bool }` |
| `telescope` | `name`, `focalLengthMm`, `apertureMm`, `focalRatio` (derived if absent) |
| `camera` | defaults: `gain`, `offset`, `binning`, `readoutMode`, `coolingTargetC`, `coolingDurationS`, `warmingDurationS`, `downloadTimeoutS`, `bayerOverride` |
| `guideCamera` | same shape as `camera` |
| `filters` | ordered list of `{ id: Uuid, name, slot, focusOffsetSteps, autofocus: {exposureS, binning, gain, offset}?, flat: {...}? }` |
| `imaging` | `directory`, `fileFormat` (fits/xisf/tiff), `fits: {compression}`, `nameTemplates: {light, dark, flat, bias, snapshot}`, `saveQueueLength` |
| `preview` | `stretch: {targetMedian, shadowClipMad, linked}`, `debayer` |
| later | `platesolve`, `guiding` (incl. `internal` engine settings, PHD2 host/port), `autofocus`, `meridianFlip`, `polarAlignment`, `flats`, `dome`, `sequencer`, `notifications`, ... |

- Profile-independent daemon config (bind address, port, tokens, CORS, backends, INDI server, SDK paths) lives in `ferroskyd.toml`. Reason: profiles are switchable user data, while the daemon config is deployment data.
- **Persistence**:
  - Each profile is one file, `<data>/profiles/<uuid>.json`, written with `fsx::atomic_write` (temp file + fsync + rename + directory fsync), plus `.bak` as the last good copy.
  - Load falls back to `.bak` when the main file is unreadable.
  - Writes are debounced to 1 s.
  - Migrations are keyed by `schemaVersion`.
- **API**:
  - `GET /profiles/{id}` returns the full typed settings.
  - `PATCH /profiles/{id}/settings` takes `application/merge-patch+json` (RFC 7396). It is validated before swap and returns 422 with JSON Pointers on violation.
  - `GET /settings/schema` serves the JSON Schema for clients' form generation.

### 6.2 Paths

| Item | Linux system service | Linux/macOS user | Windows |
|---|---|---|---|
| `ferroskyd.toml`, `tokens.toml` | `/etc/ferrosky/` | `ProjectDirs::from("org","Ferrosky","Ferrosky")` config dir | `%ProgramData%\Ferrosky\` (service) or the `ProjectDirs` config dir |
| profiles, guider stores, AF reports, catalog cache, sequences | `/var/lib/ferrosky/` | `ProjectDirs` data dir | `ProjectDirs` data dir (`%APPDATA%\Ferrosky\Ferrosky\data`) |
| images (default `imaging.directory`) | `/var/lib/ferrosky/images` | `UserDirs` pictures dir + `/Ferrosky` | `%USERPROFILE%\Documents\Ferrosky`, as a service `%PUBLIC%\Documents\Ferrosky` |
| logs | journald + `/var/log/ferrosky/` | `ProjectDirs` data dir + `/logs` | same |

- **Per instance** (§15): every per-instance item above lives in an `<instance>/` subdirectory, including `default`:
  - config, tokens, profiles, guider stores, sequences, logs and the runtime directory;
  - images under `<images>/<instance>/`.
- Shared read-mostly across instances: catalogue packs, the HiPS tile cache (writes under a file lock) and SDK libraries.
- `--data-dir`, `FERROSKY_DATA_DIR` and `FERROSKY_CONFIG` override these.
- Power-cut safety: atomic writes for settings and stores; images go through `.part` + rename; `*.part` files older than 1 h are removed at start.

### 6.3 Logging

- `tracing` with these layers:
  - console (pretty in the foreground, compact under a service);
  - `tracing-appender` daily files, 7 kept;
  - `tracing-journald` on Linux under systemd;
  - an in-memory structured ring of 5,000 entries for `GET /api/v1/system/logs` and the WS `log` topic.
- Level from `app.logLevel` and `ferroskyd.toml`, changeable live via `reload`.
- Every API request gets a `requestId` span; it is echoed as the `X-Request-Id` header and used as the problem `instance`.

---

## 7. API (summary; full guide in `docs/API.md`)

Decisions:

| Topic | Decision | Reason |
|---|---|---|
| Transport | HTTP/1.1 + WebSocket on one port, **7420**, base path **`/api/v1`**, WS at `/api/v1/ws` | one port to open; versioned path |
| Spec | **OpenAPI 3.1** generated from code with `utoipa` (DTOs in `ferrosky-proto`, handlers annotated) at `/api/v1/openapi.json`; **AsyncAPI 3.0** for the WS stream generated by `xtask`/build from the same `ToSchema` components at `/api/v1/asyncapi.json`; docs UI (Scalar, bundled assets, no CDN) at `/api/v1/docs` | code and documentation cannot drift |
| JSON | **camelCase** fields; enum values lowerCamel strings; URL path segments kebab-case | idiomatic for TS/Swift/Kotlin clients |
| Units | **SI + degrees, with the unit in the field name**: angles in degrees (`raDeg` 0..360, `decDeg`), durations in seconds (`exposureS`), temperatures `C`, lengths `Mm`/`Um`; coordinates carry `epoch` (default `j2000`); timestamps RFC 3339 **UTC** `Z`, millisecond precision; non-finite numbers → `null` | self-describing fields remove the RA hours/degrees ambiguity |
| Errors | real HTTP status codes + **RFC 9457** `application/problem+json` with stable `code` | standard and machine-readable |
| Long operations | **jobs**: `POST` returns `202` + `Location: /api/v1/jobs/{id}` + Job; `GET /jobs/{id}`; `DELETE /jobs/{id}` cancels; `Prefer: wait=N` (≤ 60 s) for synchronous convenience; `job.*` WS events; device resource claims give `409 resource-busy` | one uniform async model for all slow operations; MCP maps 1:1 |
| Events | WS JSON frames `{seq, time, topic, data}`; topic subscription with wildcards; `resumeAfter` cursor from a 10k-event journal; `stream.gap` when the cursor is too old; state topics coalesced latest-wins; `GET /api/v1/events?after=&wait=` long-poll for HTTP-only clients | reliable reconnect on mobile networks |
| Images | `/images/{id}` metadata; `/file` (stored FITS/XISF, `Range`), `/preview` (JPEG/PNG with stretch params), `/thumbnail`, `/pixels` (raw u16 LE + header JSON for GPU stretch), `/stats` | covers apps (previews) and the GUI (raw) |
| Auth | listen `0.0.0.0:7420`; **bearer token required for non-loopback**, loopback trusted by default (`trustLoopback`); admin token generated at first start (stored hashed, printed once, `ferrosky token create <name> --scope read|control|admin`); WS token via header or `?access_token=` | safe default on a LAN; scoped tokens for apps |
| CORS | off by default except for the mobile app; `cors.allowedOrigins` list in config | browser apps opt in explicitly |
| TLS | optional rustls listener (`[api.tls] cert/key`), otherwise Tailscale or a reverse proxy | iOS ATS needs TLS for non-local hosts |
| Versioning | additive changes within v1; breaking changes → `/api/v2`; `oasdiff` breaking-change gate in CI against the last release snapshot | app authors can rely on v1 |
| GUI | uses the public API only (§2) | dogfooding |

**Contract tests**:
- `openapi.json` and `asyncapi.json` are `insta`-snapshotted.
- CI generates TypeScript types with `openapi-typescript` and type-checks `examples/ts-client`. `ferrosky-client` compiles against `proto` by construction.
- `oasdiff` runs against the last tagged snapshot.
- The docs (OpenAPI, AsyncAPI, rendered HTML via `xtask docs`) are a CI build artifact.

---

## 8. Sequencer

- **Model**: `SequenceDoc` is a tree of `Node { id, kind, enabled, errorBehavior, attempts, params, items, conditions, triggers }`.
  - An explicit `Registry` maps a kind string (`imaging.takeExposure`, `container.sequential`, `trigger.ditherAfterExposures`, ...) to a params schema (`ToSchema`) and a factory. No `inventory`/`typetag`.
  - Runtime traits are `Instruction`, `Condition` and `Trigger`, with boxed futures.
- **Run state is separate from the definition**:
  - `RunState` maps `NodeId → status (created/running/finished/failed/skipped/disabled)` plus counters.
  - Node params are snapshotted when the node starts, so edits during a run apply to nodes that have not started.
- **Strategies**: sequential (inherited triggers before and after items, conditions and
  per-iteration reset), bounded parallel, and conditional. The rapid-loop guard paces each
  repeat to 250 ms after ten consecutive iterations each faster than 100 ms. Condition
  watchdogs cancel active children when their block ends. `skipToEnd` propagates through
  nested blocks and runs the root end area after acquisition jobs have released their
  resources. The run retains the original failure.
- **Expressions**: any numeric param may be an `expr` string. Symbols cover device snapshots, image stats, guider RMS, astro values and user variables.
- **Native format** `*.ferroseq.json`:
  - Shape: `{ "format": "ferrosky.sequence", "version": 1, "root": {...} }`.
  - The schema is published in the OpenAPI components. Upgraders are keyed by `(kind, version)`.
- **API**:
  - `/sequences` is a CRUD store of documents.
  - `/sequencer` controls the active run: load, start, stop, reset, skip, state and node patch.
  - `sequence.*` events report node status and progress.
  - The engine records what a run has completed (`runtime::Checkpoint`). The daemon stores it in one file and
    offers an interrupted run after a restart (`/sequencer/resume`, API.md section 9.5). It never continues by itself.
- **Extension seam**: the engine does not match on kind strings for behaviour.
  - `ItemType.traits` (`ItemTraits`) declares what the engine needs: `container`,
    `triggerRank` (order before an item), `stages` (`around`: before stage, own action,
    after stage only when the action reports it happened; `custom`: one stage for a source
    trigger or an expression), `customSource`, `meridianFlip`, `critical`, and target
    inheritance. `Sequencer::with_registry` uses a catalogue that includes extension kinds.
  - The daemon host dispatches through a `Handlers` table (kind → execute, validate,
    condition, trigger, source-due, staged action). A plugin registers its `ItemType` and one
    `Handler`; the `every_available_kind_has_the_handler_its_category_needs` test keeps the
    catalogue and the table in step.
- **Failures**: an ordinary trigger failure is recorded on the trigger and the item
  continues, as in N.I.N.A. A `critical` trigger (unsafe wait, meridian flips) and any
  `abort` or `skipToEnd` failure end acquisition and run the root end area; `skipToEnd`
  inside the end area continues with the rest of the end area. Stop cancels without it.
  Live edits during a validated run are checked like the start-time validation.
- **NINA import**: `POST /api/v1/sequences/import/nina` takes a NINA file and returns a native document plus a conversion report (mapped / unknown / lossy).
  - It handles the `$type` registry, `$id`/`$ref` and `$values`, and maps the TPPA plugin instruction to `polar.alignment`.
  - Unknown types become `unsupported` nodes holding the raw JSON, so the user sees what was dropped.

---

## 9. Imaging pipeline and performance budget

```
expose (camera actor) -> RawFrame{Pixels from FramePool}
  -> ImagingService: attach ImageMetadata (snapshots, guider RMS window, mid-exposure time)      [O(1)]
  -> event image.captured {imageId}  (job result; sequencer moves on)
  -> prepare (rayon): histogram stats; star detection on 2x-binned copy for >16 MP; no full-res stretch
  -> SaveQueue (bounded, default 2, backpressure on next capture) -> save worker: stream FITS/XISF/TIFF -> .part -> rename
  -> image.saved -> ImageCatalog record (stats, HFR, path)
  previews/thumbnails rendered lazily per request: downsample (fused superpixel debayer) -> LUT stretch -> encode; LRU cache
```

| Budget (IMX571 6248x4176, 26 MP u16) | Target |
|---|---|
| raw frame / pool | 52 MB; `FramePool` 3 frames = 156 MB worst case; trims after 60 s idle |
| preview cache | LRU 32 MB keyed by (imageId, render params) |
| frames kept in memory | last 2 captures (incl. unsaved); older images are streamed from disk |
| download → file on disk (Pi 5, USB3 SSD) | < 0.6 s, never on the capture path |
| stats 26 MP | Pi 5 < 120 ms, Pi 4 < 250 ms |
| stars + HFR 26 MP | Pi 5 < 500 ms, Pi 4 < 1.2 s |
| 1280-px JPEG preview from 26 MP | Pi 5 < 120 ms |
| idle daemon (4 devices, 3 WS clients) | RSS < 60 MB, CPU < 2 % of one Pi 4 core |
| internal guide cycle processing (2 MP, 9 stars) | Pi 4 median < 60 ms |
| API: `GET /devices/camera` p99 under 100 req/s | < 2 ms (snapshot read) |

Techniques:
- Pooled buffers and `Arc` sharing, so there are no copies between capture, save, API and guider.
- Fused single-pass loops; median and MAD via the histogram.
- Raw pixel transfer: INDI base64 decoded straight into a pool buffer (port); Alpaca `ImageBytes`.
- No temp files.
- `/pixels` and `/file` stream from `Pixels` or disk without full buffering.
- Allocator: system by default. A `mimalloc` feature is enabled only if the benches show a gain on a Pi.

**Benchmark plan**:
- `criterion` benches: image (stats, stretch, debayer, stars, downsample), imageio (FITS to a RAM directory), api (DTO serialisation, 100-client WS fan-out), guide-engine (port of `PerformanceSmokeTests`), polar (estimator).
- `ferrosky-bench`, an end-to-end binary: sim camera at 26 MP, 0 s exposures in a loop, reporting frames/s, p50/p99 capture-to-saved latency, peak RSS and CPU.
- Results append to `target/bench-history.jsonl`. CI runs on x86_64 with a ±10 % gate. A nightly self-hosted Pi 4/5 runner is the authority for the table above.

---

## 10. Native guider (port of PINS NINA.GuideEngine)

Source: `reference/pins/NINA.GuideEngine` (about 44k lines of source, 16k lines of tests) at pins@52bd641a, plus the host code in `NINA.Equipment/Equipment/MyGuider/{Internal,Advanced}` and `Interfaces/IAdvancedGuider.cs`.

### 10.1 Crate layout

`ferrosky-guide-engine` is a single crate. The partial-class `Guider` couples Coach and Incidents, so splitting would fight the port. Its modules mirror the C# folders:
```
core/        guide_frame, guide_point, directions, pulse_command, optics, sidereal, int_rect, hardware (traits), clock
imaging/     dark_library, defect_map, frame_preprocessor, image_math, fits_writer (incident frames)
stars/       star, star_finder, star_auto_finder, mass_checker, star_finder_options
multi_star/  multi_star_tracker, distance_checker, measurement_uncertainty, running_stats, types
calibration/ calibration_process, step_calculator, sanity_checker, adjuster, store, dec_flip_verifier, dec_play_probe, mount_transform
algorithms/  hysteresis, lowpass, lowpass2, resist_switch, identity, predictive, periodic_error(+store), pulse_model(+store),
             play_model_backlash(+store), backlash_compensation(+store), dec_drift_estimator, dec_direction_policy, dec_guide_mode_filter,
             axis_corrector, min_move, pulse_limiter, reversal_gate, factory
guiding/     guider (+ backlash, coach, dec_direction, faults, incidents, play_model, pulse_model, rotator), cycle_timing,
             dither_planner, settle_monitor, safety, guide_errors, events, settings, state, engine_faults
stats/       axis_stats, descriptive_stats, filters, guiding_statistics
logging/     guiding_log (PHD2 format), guide_log_bridge, guide_log_records
incidents/   incident_recorder, incident_store, incident_diagnoser, model, settings
coach/       guiding_coach, camera_check, drift_analyzer, mount_response, live_hint_analyser, report_builder, models, findings, hooks, host, settings_map, measurements
simulation/  simulator, simulated_{camera,mount,sky}, scenario, config, virtual_clock, sim_random
tests/       1:1 port of NINA.GuideEngine.Test + Golden/phd2-golden.json and Data/*.csv (listed in PORTS.md)
```
Dependencies: `tokio` (rt, sync, time), `tokio-util` (CancellationToken), `futures`, `serde`/`serde_json`, `thiserror`, `jiff`, `zip` (incident archives; `default-features = false`, `deflate` only, also used by the tests to read archives back; dev-dependency `flate2` reads the gzipped UMi guide logs). No `rand`: the simulator's xoshiro256** `SimRng` and the seeded .NET `System.Random` (as `DotnetRandom`) are ported bit-exact because tests depend on their sequences. There is **no** dependency on `ferrosky-core`; it mirrors the source's zero-dependency rule.

### 10.2 Host traits (equivalents of `Core/Hardware.cs` and `Core/IClock.cs`)

```rust
pub trait CameraSource: Send + Sync {                    // ICameraSource (+ IGainRange as Option)
    fn name(&self) -> String; fn is_connected(&self) -> bool;
    fn sensor_size(&self) -> (u32, u32); fn pixel_size_um(&self) -> f64; fn max_binning(&self) -> u8;
    fn max_adu(&self) -> u16; fn bits_per_pixel(&self) -> u8;
    fn gain_range(&self) -> Option<GainRange> { None }
    fn capture<'a>(&'a self, req: CaptureRequest, ct: &'a CancellationToken) -> BoxFuture<'a, Result<GuideFrame, GuideCameraError>>;
    fn abort(&self) -> BoxFuture<'_, ()>;
    fn reconnect<'a>(&'a self, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), GuideCameraError>>;
}
pub trait PulseOutput: Send + Sync {                     // IPulseOutput
    fn name(&self) -> String; fn is_connected(&self) -> bool; fn supports_simultaneous_pulses(&self) -> bool;
    fn pulse<'a>(&'a self, dir: GuideDirection, duration_ms: u32, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), PulseError>>; // Rejected | Failed
}
pub trait MountState: Send + Sync { fn snapshot(&self) -> MountSnapshot; }   // fields 1:1 incl. rotator angle/moving/turning
pub trait Clock: Send + Sync {                           // IClock
    fn utc_now(&self) -> std::time::SystemTime; fn elapsed_ms(&self) -> i64;
    fn delay<'a>(&'a self, d: Duration, ct: &'a CancellationToken) -> BoxFuture<'a, Result<(), Cancelled>>;
}
```
The traits use boxed futures because the guide source switches at runtime (real or simulator) and the cadence is at most about 10 Hz. `VirtualClock::delay` advances virtual time immediately (as in PINS, no scheduler), so the closed-loop tests are deterministic.

### 10.3 Host adapter (`ferrosky-guiding::internal`, port of `MyGuider/Internal`)

| Port | Implements | Notes |
|---|---|---|
| `GuideCameraSource` | `CameraSource` over the `guide-camera` slot | holds the slot capture lease; never disconnects the camera |
| `MountPulseOutput` | `PulseOutput` via `MountHandle::pulse_guide` + wait for `!is_pulse_guiding` | direct state read |
| `CameraSt4PulseOutput` | `PulseOutput` via `CameraHandle::pulse_guide` | works without a mount |
| `FerroskyMountState` | `MountState` from mount + rotator snapshots | rotator turning detection per the PINS rules |
| stores (`StoreFile`, `DarkLibraryFiles`, `GuideLogFiles`, `IncidentArchive`) | engine stores | `<data>/guider/`; PHD2 `~/.phd2/darks_defects` as a read-only fallback |
| `InternalGuiderOptions` | settings | typed `settings.guiding.internal` section; engine defaults as in PINS: Predictive on RA and Dec since schema v3 (the v2 to v3 migration switches a stored RA Hysteresis or Dec ResistSwitch to Predictive and keeps every other choice) |
| `AdvancedGuider` | `IAdvancedGuider` | API: `/guider/frame`, `/guider/steps`, `/guider/calibration`, `/guider/coach/*`, `/guider/incidents/*`, `/guider/dark-library`, `guider.*` events |

### 10.4 Guider part 2

What lives where:

| Feature | Location | Notes |
|---|---|---|
| Predictive (Kalman bank) | `algorithms/predictive`, `guiding/guider/predictive` | default RA and Dec algorithm; correction pace setting; the loop re-runs the model on each step |
| Periodic error | `algorithms/periodic_error` (+ store) | learned RA worm model (worm by teeth or period), persisted per mount; cleared by `DELETE /guider/periodic-error` |
| Pulse model | `algorithms/pulse_model` (+ store), `guiding/guider/pulse_model` | learns the pulse size per axis from the dithers |
| Play-model backlash | `algorithms/play_model_backlash` (+ store), `calibration/dec_play_probe`, `guiding/guider/play_model` | tracks the Dec gear play instead of PHD2's fixed pulse; needs Predictive on Dec; re-measured after a large slew |
| Dec drift, direction policy, reversal gate | `algorithms/dec_drift_estimator`, `dec_direction_policy`, `reversal_gate`, `guiding/guider/dec_direction` | Dec guide mode `drift` |
| Incident recorder | `incidents/` (recorder, store, diagnoser), `guiding/guider/incidents` | flight recorder: ring of frames and steps, diagnosis on a fault, zip archive (`zip`, deflate only), disk budget `incidentBudgetMb` |
| Guiding coach | `coach/` (camera check, drift analyser, mount response, guided trials, report builder and store, live hint analyser), `guiding/guider/coach` | report card and live hints; `settings_map` turns findings into setting suggestions |
| Guide log viewer | `logging/guide_log_parser`, `ferrosky-api` routes `/guider/logs*`, egui view Guiding / Guide log | parses PHD2-format logs of the native guider and PHD2; see API §7.3 |

`ferrosky-guiding` (host layer) owns the `Guider` trait, `InternalGuider`, `AdvancedGuider`, the stores
under `<data>/guider/`, and the host side of coach and incidents (hosting and persistence). The typed
settings live in `ferrosky-profile` (`settings.guiding`). Coach and incidents have their own routes and
events (API.md).

PHD2 remains a first-class alternative: `Phd2Guider` is selectable in the guider slot. `guiding.source = simulator` uses the engine's simulator.

---

## 11. Polar alignment (port of NINA Three Point Polar Alignment plugin)

Source: `reference/nina.plugin.polaralignment` at e5afbf54, about 10.6k lines of C#. About 1.4k lines of UI converters and XAML code-behind are not ported. Tests: `NINA.Plugins.PolarAlignment.Test`.

### 11.1 Crate layout `ferrosky-polar`

```
math/        vector3 (Rodrigues), refraction_parameters, position, polar_error_determination (from TPAPAVM.cs),
             continuous_polar_error_estimator, pole (axis from two solves near the pole), error_detail (legacy correction parallelogram for overlays)
workflow/    polar_alignment (port of Instructions/PolarAlignment.cs Execute: stop guiding -> optional slew -> 3 capture/solve
             points with RA axis moves -> dec spread -> determination -> continuous capture/solve/update loop -> auto-finish),
             reference_star_tracking, auto_finish_gate, steps
adjust/      automated_adjustment_controller, backlash_compensation_planner, axis_engagement_state, universal_polar_alignment_base,
             avalon (UPA), oapa (serial + tcp link, calibration geometry, sampler)                  [feature "adjusters"]
events.rs    PolarEvent::{StepChanged, Progress, Measurement, ReferenceStar, Frame, Ended}
tests/       port of the NUnit suite (math, estimator incl. oracle sweeps, determination, cancellation, reference-star tracking,
             auto-finish gate; adjuster tests when adjusters land; XAML tests never)
```

### 11.2 Seams (traits implemented by adapters in `ferrosky-app`; the math uses `ferrosky-astrometry` and `ferrosky-image` directly)

```rust
pub trait PaCamera  { fn capture(&self, p: PaCaptureParams, ct: &CancellationToken) -> BoxFuture<'_, Result<Arc<CapturedImage>, PaError>>; }
pub trait PaMount   { fn snapshot(&self) -> PaMountSnapshot;
                      fn rotate_ra_axis(&self, delta_deg: f64, rate_deg_s: f64, ct: &CancellationToken) -> BoxFuture<'_, Result<(), PaError>>;
                      fn slew_to_alt_az(&self, alt: Angle, az: Angle, ct: &CancellationToken) -> BoxFuture<'_, Result<(), PaError>>;
                      fn stop(&self) -> BoxFuture<'_, ()>; }
pub trait PaSolver  { fn solve(&self, img: &CapturedImage, hint: SolveHint, ct: &CancellationToken) -> BoxFuture<'_, Result<SolveResult, PaError>>; }
pub trait PaGuider  { fn stop_guiding(&self, ct: &CancellationToken) -> BoxFuture<'_, Result<(), PaError>>; }
pub trait PaWeather { fn refraction(&self) -> Option<RefractionParameters>; }
pub trait PaStars   { fn closest_star(&self, img: &CapturedImage, near: (f64, f64)) -> Option<(f64, f64)>; }
```

- It works **without a guide camera**: it needs only the imaging camera, a solver, and either the mount or manual RA rotation (`manualMode`).
- **Another program as adjuster** (`ferrosky-app`, `polar_adjuster/external.rs`): `ExternalMotors` implements the same `PaAdjuster` trait as the motorized adjusters. It hands each sample to the announced controller, and the session does not know the difference.
- **Pole method** (`math/pole.rs`, `session/pole.rs`): a solve and its time tell how the camera stands over the ground. The axis is the direction that two solves see at the same place in the camera; it stays there while the base is adjusted, so every later solve tells where it points. A turn about the RA axis at any rate drops out. The error of the picture's angle counts in proportion to the distance between the field and the axis, hence the limit of 10° from the pole.
- **Live error while the user adjusts** (three points): each new solve runs through `ContinuousPolarErrorEstimator` and is published immediately. The update rate is exposure + solve time, about 1 to 2 s with ASTAP on a downsampled frame on a Pi 5.

### 11.3 Ferrosky polar-alignment protocol (replaces TPPA's `/v2/tppa`)

- REST:
  - `POST /api/v1/polar-alignment/sessions` with options starts a session (`201` + session resource; one at a time, `409` otherwise).
  - `GET /sessions/{id}` returns its state.
  - `POST /sessions/{id}/pause`, `POST /sessions/{id}/resume` and `POST /sessions/{id}/reference-star` (pixel coordinates).
  - `DELETE /sessions/{id}` stops it.
- WS topic `polar.*`. Every payload includes `sessionId`:
  - `polar.step`: `{sessionId, step: "measuring1|measuring2|measuring3|adjusting|verifying|finished", index}`.
  - `polar.progress`: `{status, fraction}`.
  - `polar.measurement`: `{sampleIndex, azimuthErrorArcmin, altitudeErrorArcmin, totalErrorArcmin, initialErrorLarge, initialErrorHuge, declinationSpreadLarge, declinationSpreadArcsec, nearEastWest, distanceToEastWestDeg, toleranceArcmin, consecutiveBelowTolerance, autoFinishMet, northern, estimation: "continuous|threePoint|pole", turnMismatchDeg, status: "valid|unstable|captureFailed"}`.
  - `polar.frame`: `{imageId, overlay: {referenceStarPx, correction: {origin, altitude, azimuth, total}}}`. Clients fetch `/images/{imageId}/preview` for the picture.
  - `polar.ended`: `{reason, achieved, final, error, errorReason, errorReasonArgs}`.
  - `polar.controllerRequest`: `{request, stop, selected, heartbeatS, silenceS, stopS}` for a program that moves the axes.
- `method` of the start request is `threePoint` (default) or `pole`: two solves with one turn of about 90°, without `measuring3`.
- Motorized adjusters (Avalon UPA, OAPA, MLAstro RPA, AAPA) and other programs (`external`) are exposed as `/polar-alignment/adjuster` + `polar.adjuster*` events. The routes for another program are in [API.md section 9.3](API.md#another-program-moves-the-axes). A silent controller ends only the use of its motors, not the session, unlike in TPPA: the measured error stays useful for a correction by hand.
- The sequencer instruction is `polar.alignment`, the NINA TPPA type mapped on import.

---

## 12. Security

- **Default posture**:
  - `ferroskyd` listens on `0.0.0.0:7420`.
  - Requests from loopback are trusted (`trustLoopback = true`). **Every non-loopback request needs a bearer token.**
  - At first start the daemon creates an admin token. It is stored hashed (argon2) in `tokens.toml` and printed once to the console/journal.
  - `ferrosky token create phone --scope control` makes more tokens.
  - Reason: a LAN-reachable daemon by default (users build mobile apps) without being an open door.
- **Scopes**:
  - `read`: GET, the WS event stream, previews.
  - `control`: device, imaging, sequence and job operations.
  - `admin`: settings, tokens, shutdown, profile deletion.
  - Enforcement is declared per route in the router table and is visible in OpenAPI (`security` + `x-scope`).
- **Token transport**: `Authorization: Bearer <token>`. WebSockets may also pass `?access_token=` (browser limitation); query tokens are redacted from logs.
- **Options** in `ferroskyd.toml [security]`: `bind`, `trustLoopback`, `allowFrom` (CIDRs; default any), `readOnly`.
- **CORS** is off by default, except for the two origins of the mobile app; they need a token like every client. `[api.cors] allowedOrigins = [...]` enables it. Bearer tokens carry no cookies, so CSRF does not apply to them.
- **Web pages on the daemon's computer** also arrive from loopback. A request without a token is trusted only when it is addressed to this machine (a loopback address, `localhost` or its own host name; this stops DNS rebinding) and its `Origin`, if any, is the daemon's own page or in `allowedOrigins`. This holds for REST and the WebSocket; with a valid token the origin does not matter.
- **TLS**: optional rustls listener (`[api.tls] cert, key`); `ferrosky tls self-signed` generates a pair. The docs recommend Tailscale for remote access.
- **Filesystem** (`files/`): access only within configured roots (`[files] roots`). Canonicalised paths, symlinks out of a root and `..` are rejected. Writes need the `admin` scope.
- **No open proxy**, and no state-changing `GET`.
- **Host power** (`system/host/*`): needs the `admin` scope. On by default, except with simulated devices; `[security] allow_host_power = false` forbids it. Linux asks logind, and a polkit rule in the packages allows the service exactly these actions.
- **mDNS** advertisement (`_ferrosky._tcp`) can be disabled; it reveals the API version and the TLS flag, never tokens.
- **MCP** uses the same tokens, and is read-only without a `control` scope (a PINS rule).
- **Privileges**: the daemon runs unprivileged. On Linux the user is `ferrosky`, which the packages add to the groups for serial ports and cameras that the distribution has (`dialout`, `plugdev`, `video`; `uucp` on Arch). Never root.

## 13. Packaging and services

| OS | Artifact | Service |
|---|---|---|
| Linux (Debian/RPi OS, Ubuntu, arm64, amd64) | `.deb` (`packaging/debian`), release tarball, Arch packages (`packaging/arch`), AppImage | systemd **template** `ferroskyd@.service` (`--instance %i`; enabled by `ferrosky setup` or by hand): `Type=notify` (`sd-notify`), `WatchdogSec=30`, `User=ferrosky`, `Restart=on-failure`, `TimeoutStopSec=120`, `KillMode=mixed`; optional user unit |
| macOS | `Ferrosky.app` in a DMG (ad hoc seal, no code signing or notarization) | launchd LaunchDaemon (system) or LaunchAgent (`--user`, user session for USB and camera permissions) |
| Windows | MSI built with the WiX Toolset (`packaging/windows`) | (a) **per-user autostart** (Task Scheduler at logon, hidden window), required for ASCOM COM drivers with dialogs; (b) **Windows Service** (`windows-service`), a setup type of the MSI |

- Vendor SDKs are not bundled because of their licenses. `ferrosky sdk fetch` downloads them where redistribution is allowed.
- **Phased shutdown**, with a 100 s watchdog that stays under systemd's 120 s:
  1. stop the sequence;
  2. cancel jobs and polar sessions;
  3. stop guiding;
  4. flush the save queue;
  5. disconnect devices in parallel (30 s);
  6. stop child processes;
  7. flush settings and stores;
  8. exit.
- Clock jumps (a Pi without an RTC): timers use monotonic `Instant`, and log files are renamed after a large jump.

---

## 14. Sky atlas (port of Celestia Atlas)

The source is `reference/celestia_atlas` (MIT, about 7.9k lines in `src/`, plus the standalone shell). The render pipeline order is kept exactly:
1. background/atmosphere
2. Milky Way
3. survey
4. grids and reference lines
5. stars
6. DSO
7. solar system and comets
8. labels
9. horizon/landscape (opaque occluder)
10. cardinals, mount marker and imaging overlays

| JS module | Rust target | Notes |
|---|---|---|
| `src/core/coordinates.js` | `ferrosky-astrometry` (frames, LST, horizontal; no refraction in the atlas path) + `ferrosky-atlas::coords` adapters | JS tests ported against astrometry |
| `src/core/projection.js` | `ferrosky-atlas::projection` | camera projection and orientation |
| `src/core/optics.js` | `ferrosky-astrometry::optics` | FOV from the profile's telescope and camera; shared with the framing API |
| `src/core/solar-system.js` + `vendor/astronomy-engine` | `ferrosky-astrometry::ephem::{ae, solar_system}` | one ephemeris implementation |
| `src/core/comets.js` | `ferrosky-astrometry::ephem::comets` (data in the comets pack) | MPC elements |
| `src/core/catalog-identifiers.js` | `ferrosky-catalog::search` | ranked normalised search |
| `catalog-layers.js`, `catalog-filters.js`, `star-catalog-layers.js`, `variable-stars.js` | `ferrosky-catalog::{layers, filters, stars, variable_stars}` | |
| `src/core/constellations.js` | `ferrosky-catalog::constellations` (data) + `ferrosky-atlas::layers::constellations` (clipping) | |
| `src/core/reference-lines.js` | `ferrosky-atlas::layers::reference_lines` | galactic and ecliptic |
| `src/core/landscape.js` | `ferrosky-atlas::{layers::milky_way, landscape}` + `ferrosky-hips` | landscape as foreground occluder |
| `src/core/sky-survey.js` | `ferrosky-hips` | tile maths, discovery, CPU raster |
| `src/core/sky-survey-webgl.js` | `ferrosky-atlas::survey_gpu` | wgpu curved-mesh compositor, decoded-tile LRU 64/128 MiB |
| `src/public-api.js` | `ferrosky-atlas::{viewer, render, labels, overlays, input}` | `AtlasViewer` state + egui `Widget`; the atlas's public JS API maps to `AtlasViewer` methods |
| `milky-way-renderer.js` | `ferrosky-atlas::layers::milky_way` | |
| `standalone-app.js`, `standalone-*`, `app*.js`, `index.html`, `service-worker.js` | not ported | replaced by the GUI atlas panel and the `ferrosky-hips` disk cache |
| `tools/*.py`, `tools/*.mjs` builders | not ported | stay in the atlas repo; `xtask catalog-packs` consumes their JSON |

**Tests**:
- `tests/*.test.js` are ported to Rust with their fixtures. Excluded: the `viewer`, `standalone-*`, `service-worker` and `stellar-release` tests (UI and packaging).
- The Python builder tests stay upstream.
- **Numeric parity**: projected positions of labelled objects in 50 fixed scenes, compared against a reference captured from the JS atlas.
- **Golden renders**: headless wgpu output must reach SSIM ≥ 0.98.

**App embedding**: an app may embed the original JS Celestia Atlas and use Ferrosky as its backend:
- data and search via `catalog/export/{layer}` (atlas viewer JSON schema), `catalog/search` and `solar-system/*`;
- the HiPS base URL pointed at the Ferrosky tile proxy;
- the horizon from `site`;
- the mount marker and FOV driven by Ferrosky WS events.

---

## 15. Multiple instances and dual-rig coordination

### 15.1 Named instances

- **Identity**:
  - `ferroskyd --instance <name>` (or env `FERROSKY_INSTANCE`). The name matches `[a-z0-9-]{1,32}` and defaults to `default`.
  - Each instance persists an `instanceId` (UUIDv7) in its data dir.
  - Name and id appear in `GET /system/info`, in the WS `hello` frame, in log lines, and in image metadata (FITS `FSKINST`).
- **Directories**: per-instance config, tokens, profiles, logs, sequences, runtime and images (§6.2). Two instances never share writable state except the locked shared caches.
- **Port**: `[api] port` is used when set explicitly. Otherwise the port is `7420 + slot`.
  - The slot is assigned on first start and persisted in the host-wide registry `<config-root>/instances.toml` (name → slot, guarded by a file lock).
  - `default` always gets slot 0.
  - The CLI resolves `--instance` to the port through the same registry.
- **Single-instance lock**: an exclusive advisory lock (`fs4`) on `<runtime>/<instance>/instance.lock` is held for the process lifetime.
  - A second start of the same name exits with code 75 and the message "instance '<name>' already running (pid N)".
  - The OS releases the lock on a crash, so there are no stale locks.
- **Discovery**: mDNS service instance name `<hostname>-<instance>` on `_ferrosky._tcp`, with TXT `instance=<name>`, `id=<uuid>`, `api=1`, `tls=0|1`, `role=standalone|leader|follower`.
- **Services**: each instance is its own service.
  - Linux: systemd template `ferroskyd@.service`.
  - macOS: launchd `org.ferrosky.daemon.<instance>.plist`.
  - Windows: Task Scheduler task or service `Ferrosky (<instance>)`.
  - `ferrosky service install --instance <name>` generates the right one.

### 15.2 Cross-process device claims

- Before a driver connects, `DeviceManager` takes an exclusive advisory lock on `<shared-runtime>/device-locks/<sha256(claim-key)>.lock`.
  - The shared runtime is `/run/ferrosky` for system services, else a per-user runtime dir.
  - Daemons under different users or service modes can share a claim directory by setting the same absolute `[paths] claim_runtime_dir` with access for each daemon account.
  - The device lock stays held until the actor and driver have stopped. A stable `.owner` file records `{instance, pid, kind, deviceId, since}` and briefly serializes claim changes and reads. Ownership is reported only while the device lock is held.
- **Claim key**: the hardware identity, not the display id.
  - USB serial or SDK camera serial, serial port path (canonical `/dev/serial/by-id`), Alpaca `host:port/type/n`, INDI `host:port/device`, ASCOM ProgID.
  - The same camera seen through two backends (SDK and INDI) collides when both report the same serial.
- **Conflict**: `409 device-claimed` problem with `claimedBy: {instance, pid}`. `available` lists show `claimedBy` so UIs grey the device out.
- **Scope**: only Ferrosky instances on the same host. Other programs, such as NINA or PHD2, are excluded only by the driver's own exclusivity.

### 15.3 Dual-rig coordination

**Today with NINA**: users run two NINA instances, share the mount through an ASCOM hub (Device Hub/POTH/ASCOM Remote), and coordinate dithers with the community Synchronization plugin, a Windows-only leader/follower handshake. Ferrosky builds this in, over its own API, and it works across hosts.

**Roles**: a **group** has one **leader** and 1..n **followers**.
- The leader owns the mount and the guider.
- Followers never move the mount.
- Config in `ferroskyd.toml [peers]`: `group`, `role`, `leader = "http://host:7421"`, `token` (a leader-issued token with `control` scope).
- Setup through the API: `PUT /system/group` writes `<data>/group.json` of each instance on the computer and issues the peer tokens. This file wins over `[peers]`; `DELETE /system/group` leaves an empty one, so a dissolved group does not come back from the TOML file. An instance on another computer joins with a code from `POST /system/group/invitations`. A follower gets `peer:mount`, and its own mount is remembered and restored when it leaves.
- `[peers] name` sets the name of an instance in the group when it differs from the instance name, because two computers may both run `default`.
- Followers connect to the leader (star topology). The leader is the single authority and fans out to everyone.

**Instances on one computer** (`ferrosky_app::instances`): the main daemon starts the others as child processes (`ferroskyd --instance <name> --port <n> --child`) and exchanges JSON lines with them over stdin and stdout.
- Closing stdin ends a child in order. A child that wants to restart exits with code 76. After a crash the main instance starts it again after 1, 3, 10 and 30 s and then reports `failed`.
- A child passes requests about instances on to the main one, so every instance answers the same list.
- The access password and the switch of the web interface apply to all of them.

**Mount and guider sharing**:
- Default: the `peer` backend (`ferrosky-dev-peer`, built on `ferrosky-client`) gives followers virtual `peer:mount` and `peer:guider` devices.
  - State is mirrored from the leader's `device.state` and `guider.*` events, for image metadata and the follower UI.
  - Write operations are rejected with `409 peer-read-only`. Mount-affecting actions go through coordination requests instead.
  - No ASCOM hub is needed, and it works across machines.
- Alternative: the follower connects to the same Alpaca or INDI mount in **read-only connect mode** (the actor blocks every write). For low-latency reads when the mount driver allows multiple clients, the follower is exempted from the device claim for that mode only.

**Coordination channel** (crate `ferrosky-coord`, API `coordination/*`, WS topic `coord.*`): a generic request/phase protocol, with dithering as just one request kind.

| Kind | Class | May initiate | Executed by | Follower reaction (policy, configurable) |
|---|---|---|---|---|
| `dither` | barrier | any instance (follower's dither trigger forwards); requests within `coalesceS` (default 5 s) merge into one | leader (guider dither, or mount dither if no guider) | finish exposure if remaining ≤ `maxWaitS` (default 60 s) else abort it; pause at the next instruction boundary; resume after `released` |
| `meridianFlip` | barrier | leader | leader | as dither; afterwards re-solve/rotate per own sequence |
| `centering` / `targetChange` | barrier | leader; followers only if `followerMayMoveMount = true` | leader (slew/center), new target broadcast | as dither; adopt the shared target if `followTarget = true` |
| `park` / `safetyUnsafe` | barrier, priority (preempts other barriers, shortened waits) | leader; any instance may raise `safetyUnsafe` from its own safety monitor | leader parks/closes | abort exposures immediately, stop sequence per own safety policy |
| `hold` | lease | any instance (e.g. its own autofocus, plate solve, flats with the cover) | – | leader defers barrier kinds until the hold is released or its `ttlS` expires (max 600 s) |
| `guidingStarted` / `guidingStopped` / `guidingLost` / `guidingRecovered` | notification | leader | – | `pauseOnGuidingLost` (default true): pause after the current exposure, discard frames shot while lost (`FSKGUIDE=F`) |
| `sequenceStart` / `sequenceStop` / `sequenceAbort` | notification + optional group scope | any instance (`scope: "group"`) | each instance for itself | start/stop/abort own sequence when `followGroupSequence = true` |
| `custom` | notification | any | – | delivered to sequences (`peer.waitForSignal` instruction) |

**Barrier phases**: `requested → preparing → ready → executing → settling → released`, or `→ failed` / `cancelled`.
- `preparing`: the leader asks every connected peer to reach a safe point. Each peer acks with `POST coordination/requests/{id}/ack` as `ready` or `declined` (with reason).
- `executing` starts when all peers are ready, or after `prepareTimeoutS`, default `maxWaitS + 30`.
- A peer that did not ack is marked `late`, and every frame it exposed across the barrier gets `FSKDIST=T` (disturbed) in its metadata.
- `settling` ends on guider settle-done or `settleTimeoutS`.
- `released` is always sent, including after a failure, so no peer stays paused.
- Requests are idempotent by id. A late duplicate gets the existing request.

**Failure behaviour**: peers send WS heartbeats every 5 s; a link is declared lost after 15 s.
- Follower losing the leader: `onLeaderLost = "continue" | "pause" | "abort"`, default `continue`, meaning keep imaging without dithers and mark frames `FSKDITH=F`.
- Leader losing a follower: it drops that follower from pending barriers and continues.
- Reconnect: the follower re-reads `GET coordination` and resolves in-flight requests from the leader's state. Events replay through `resumeAfter`.
- The leader restarting ends all requests as `cancelled`. Followers resume.

**Sequencer integration**:
- The dither trigger and the meridian-flip, centering and AF instructions call `ferrosky-coord` when a group is configured.
- New instructions: `peer.waitForGroup` and `peer.signal`/`peer.waitForSignal`.
- Image metadata carries `FSKGRP` (group) and `FSKBARR` (last barrier id).


## 16. Plugins (ADR, decided 2026-11-29, extended 2026-12-22)

**Context.** Extensions must work without forking the daemon; the first one is the port of
`pins.LuckyCapture`, which records planetary video (SER, lossless AVI)
at the camera's full frame rate. Processing (ranking, stacking) stays outside Ferrosky.

**Decision: out-of-process plugins only.** WASM was dropped on 2026-12-24.

| Option | Verdict |
|---|---|
| Rust dynamic libraries (`cdylib` + `libloading`) | Rejected: no stable Rust ABI, a crash or UB takes the daemon down, and `unsafe_code = "deny"` is a workspace rule. |
| WASM components (wasmtime) in process | Rejected: good isolation, but a large dependency, a second SDK, and a poor fit for high-rate frame data and vendor SDK calls. |
| Out-of-process executables over the public API | **Chosen.** Crash isolation, any language, reuses the documented API, scopes and events. |

**Shape.**
- **Package:** a directory with `plugin.toml` (id, version, licence, minimum Ferrosky version,
  entry executable per OS/arch, requested scopes, extension points, UI contributions) plus the
  executable. Installed under `<data>/plugins/<id>/<version>/`; enable/disable per profile.
- **Lifecycle:** the daemon starts enabled plugins as child processes (own process group / job
  object), passes `FERROSKY_URL`, a per-plugin token limited to the manifest's scopes and a
  plugin-channel socket path, restarts them with a bounded budget, and stops them on shutdown.
  A plugin crash raises an alert, never a daemon failure; jobs owned by the plugin fail cleanly.
- **Plugin channel:** a local socket (Unix domain socket / Windows named pipe) for registration
  of extension points, health and the frame-stream handshake; everything else goes through
  REST/WS with the plugin token.
- **Frame stream:** a shared-memory ring (named shared memory on Windows, `memfd`/shm on Linux,
  `shm_open` on macOS) holding `ferrosky_core::frame` buffers with a header per slot (sequence,
  timestamp, geometry, Bayer phase, bit depth). The daemon fills it from a camera **video
  stream** capability in the driver layer (vendor SDK crates and INDI streams; LiveView or
  capture/download as fallback). Single producer, bounded, slow consumers drop frames and see a
  drop counter. Recording writers run in the plugin; the daemon never blocks on a consumer.
- **Resource ownership:** a plugin takes the camera through the normal resource claim (the same
  claim jobs use), so captures, guiding and sequences cannot compete with an active recording.
- **Extension points:** capture modes, sequencer instructions and triggers, settings
  sections in `settings/schema`, routes under `/api/v1/plugins/{id}/…` proxied by the daemon,
  events `plugin.{id}.*`, and declarative UI panels (forms, charts, image/preview views) that
  the egui GUI, the mobile app and the web client render.
- **SDK:** `ferrosky-plugin` crate (builder for what a plugin offers, channel client, frame-stream
  reader, small API client) plus an example plugin (`examples/plugin-hello`). It depends on
  `ferrosky-proto` and `ferrosky-framering` only, so that three crates have to stay stable for
  plugin authors.
- **Security:** plugins are installed by an admin, and every package must be signed (see below).

**Consequences.** The camera video-stream capability and the shared-memory ring are core work
(driver layer and `ferrosky-framering`) independent of any plugin. The LuckyCapture port maps
its PINS reflection access onto that capability instead of porting it.

**Extension (2026-12-22).** Distribution:

- **Hosting:** plugins live in their authors' own repositories, so no fork is needed.
- **SDK:** `ferrosky-plugin` is published on crates.io.
- **Template:** a template repository with a release workflow.
- **Catalogue:** the central catalogue repository `ferrosky-plugins` is separate. The maintainer
  approves every merge there.

The parts:

- **Crate split:**
  - `ferrosky-plugin-meta` holds the manifest, catalogue and index types and the package
    verification;
  - `ferrosky-framering` holds the shared-memory ring and is the only crate with unsafe code;
  - `ferrosky-plugin` is the SDK.
- **Host code:** the store, supervisor and channel live in `ferrosky-app::plugins`, and the
  routes under `/plugins` in `ferrosky-api`.
- **Integrity:** archives are checked against the sha256 in the catalogue and a minisign
  (ed25519) signature by the author. The catalogue index is signed with the maintainer's key, which
  the daemon embeds.
- **Trust levels:** `official`, `catalog` and `unlisted`. The catalogue vouches for origin and
  integrity, not for the code.
- **Tokens:** plugin tokens are ephemeral and live only in memory. Their scope is no higher than
  the manifest's scope, and they are cut down to the permissions the user granted. Only official
  plugins may hold `admin`.
- **Plugin channel:** length-prefixed JSON over a Unix domain socket or a Windows named pipe,
  with protocol version 1, exposed as `pluginProtocol` in the capabilities.
- **Supervision:** a crashed plugin restarts after 1 s, 5 s and 30 s. After three crashes in
  10 minutes it stays in the state `failed`.

**Dependency audit (2026-12-22).** Licences were checked with `cargo info`, and all are
allowed by `deny.toml`.

| Need | Choice | Notes |
|---|---|---|
| Signature verification in the daemon | `minisign-verify` 0.3.2 (MIT) | No dependencies; Ed25519. |
| Signing and key generation (CLI only) | `minisign` 0.11 (MIT) | Not linked into `ferroskyd`. |
| Version ranges | `semver` 1.0.28 | Already in the lock file through other crates. |
| Archives | `tar` 0.4.46 with the existing `flate2` and `zip` | `tar` is already in the lock file. Entries are checked before writing (no absolute paths, no `..`, no links). |
| Shared memory | `memmap2` 0.9 plus `libc` (`shm_open`, `ftruncate`, `shm_unlink`) on Unix and `windows-sys` 0.61 (`CreateFileMappingW`, `MapViewOfFile`) on Windows, in `ferrosky-framering` | All three are already in the lock file. `shared_memory` 0.12.4 is rejected: it was last released in 2022 and pulls an old `nix`. |
| Child processes | `process-wrap` 11.1 (features `tokio1`, `job-object`, `process-group`, `kill-on-drop`) | The maintained successor of `command-group`. It puts plugins in a Windows job object or a Unix process group, so they die with the daemon. It uses the `windows` crate, which is already in the tree; its MSRV of 1.88 is fine. |

The Pi binary-size budget of +1.5 MiB is measured when the host lands and again at the
close.

**Frame ring.** A stream's region is named `ferrosky-<instance>-<plugin>-<stream>`:
`/dev/shm` through `shm_open` on Unix, and the `Local\` namespace on Windows. Its layout:

- a 4 KiB header: magic, layout version, slot count, slot size, the producer's `seq` and the
  producer's heartbeat;
- N slots, each with a 64-byte slot header and the pixel data, 64-byte aligned.

The producer:

1. writes the slot's `seq` as odd (in progress);
2. copies the frame data from the driver buffer;
3. writes `seq` as even and publishes it in the region header.

A reader copies or processes the slot and rechecks the slot's `seq`. If the `seq` changed, the
reader counts a drop. The producer never waits for readers. On Unix the daemon unlinks the
region when the stream ends and removes stale regions of its instance at start, so a crash
leaves nothing behind after the next start.

## 17. Night scheduler

`ferrosky-scheduler` owns the project model, revisioned store, frame ledger, grading,
planner and virtual-time preview. It has no device handles. The application supplies the
active site's horizon, filters, safety state and booked frames. The API exposes those
decisions and the desktop client uses the same altitude limit for the visibility plot.

For each night the planner intersects time intervals for altitude, horizon, transit,
hour angle, dates, flip pauses, twilight and Moon constraints. It caches the windows,
rejects unavailable goals and ranks eligible candidates. A future interval gives the
next possible time. Preview advances a private clock and ledger through those same
decisions and serializes project progress in UUID order independently of priority.

The sequencer registry recognizes a scheduler container. Its host asks for work at
exposure boundaries and executes visits through ordinary sequence instructions. The
host waits for the saved frame to reach the ledger before asking again. This keeps
safety, guiding and end actions in the sequence runner. A future plugin can use
this boundary. The implementation runs in process. See [API section 13](API.md#13-night-scheduler).
