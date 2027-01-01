# Ferrosky API Design Guide (v1)

**Status**: binding for all API work. The machine-readable contracts are generated from code: `/api/v1/openapi.json` (OpenAPI 3.1) and `/api/v1/asyncapi.json` (AsyncAPI 3.0). This guide states the conventions behind them. Section 10 specifies the core resources in full.

Audience: Ferrosky contributors, the egui GUI, and third-party app authors (mobile/desktop).

---

## 1. Principles

1. **One API for everything.** The GUI, the CLI, user apps and the MCP server use exactly this API. There are no private endpoints. Debug endpoints, if any, sit under `/api/v1/system/debug` and need the `admin` scope.
2. **Snapshots plus events.**
   - Every resource has a `GET` snapshot.
   - The WebSocket delivers changes as events with sequence numbers.
   - A client that reconnects either resumes from its cursor or re-reads the snapshots.
   - Clients never poll faster than they render.
3. **Every slow operation is a job.** A single model covers progress, cancellation, results and conflicts.
4. **Units in names.** Field names carry the unit (`exposureS`, `raDeg`, `temperatureC`). No unit has to be guessed.
5. **Generated, versioned contracts.**
   - The OpenAPI and AsyncAPI documents are generated from the Rust DTOs in `ferrosky-proto`.
   - A breaking change requires `/api/v2`, and CI enforces this. See
     [the stability policy](#111-stability-of-v1).

## 2. Transport

| Item | Value |
|---|---|
| Default listen | `0.0.0.0:7420` (config `[api] port`, `[security] bind`) |
| Base path | `/api/v1` |
| WebSocket | `ws(s)://host:7420/api/v1/ws` |
| Docs | `/api/v1/docs` (Scalar UI, assets bundled), `/api/v1/openapi.json`, `/api/v1/asyncapi.json` |
| Content types | `application/json` (UTF-8); `application/merge-patch+json` for PATCH; `application/problem+json` for errors; image types per endpoint |
| Compression | `gzip`/`br` for JSON when the client sends `Accept-Encoding` (tower-http). Never compress images or FITS |
| Request IDs | the server sets `X-Request-Id` (client value echoed if supplied, else a UUIDv7) |
| Health | `GET /api/v1/system/health` needs no auth and returns `{"status":"ok","instanceId":"<uuid>"}` (the id is also advertised over mDNS) |

### 2.1 Optional web client

`GET /system/web` (read) and `PUT /system/web` (admin) switch the client at run
time. The choice is stored in `<data>/web.json`. The default is off.

```json
PUT /system/web        { "enabled": true, "network": true }
WebInterfaceDto        { "available": true, "enabled": true, "network": true, "networkAlways": false,
                         "localUrl": "http://127.0.0.1:7420/", "networkUrls": ["http://192.168.1.20:7420/"] }
```

- `network` matters only for a daemon that listens on loopback alone. Such a daemon opens its
  port on the IPv4 addresses of the computer while `enabled` and `network` are both true. It
  follows address changes and closes these listeners, with every connection that came in through
  them, when either is switched off. Omit the field to keep the current choice.
- `networkAlways` says that `[security] bind` already includes network addresses.
- `error` says why an address could not be opened.
- `409` has reason `web-not-installed` without client files, and `web-network-unavailable` for a
  loopback-only daemon with TLS.

The client files come from `staticDir`, else from `web` beside the executable,
`../share/ferrosky/web` or `../Resources/web`. Set `staticDir` in the daemon configuration and
restart to serve another trusted web build. A relative directory resolves next to the
configuration file. With `staticDir` the client is on until someone switches it off.

```toml
[api]
staticDir = "www"
```

Open `/` to load `www/index.html`. Use a dedicated directory containing
only public assets. All clients admitted by the address policy can read
the bundle without a token. The code runs in the daemon origin, including
on trusted loopback. Keep tokens, configuration files and images outside
the bundle. API requests retain their normal authentication and scopes.

GET and HEAD serve regular files. An HTML navigation to a missing extensionless
path falls back to the root index for client-side routing. Missing assets,
hidden files, API paths and `/mcp` never fall back to the web client.
Responses use the existing TLS and compression configuration.

## 3. Conventions

### 3.1 Naming

| What | Rule | Example |
|---|---|---|
| JSON fields | camelCase | `coolerPowerPct` |
| Enum values | lowerCamel strings | `"exposing"`, `"guideCamera"`, `"germanPolar"` |
| URL path segments | kebab-case nouns; actions are `POST` to a verb sub-resource | `/devices/filter-wheel/select` |
| Event topics | `<area>.<event>` in lowerCamel | `device.state`, `image.saved`, `job.finished` |
| IDs | opaque strings: UUIDv7 for server-created objects (jobs, images, profiles), backend IDs for devices | `"sim:camera"` (percent-encode in paths) |

Device kinds use these path names (and their camelCase JSON values):
- `camera` (`camera`), `guide-camera` (`guideCamera`), `mount`, `focuser`;
- `filter-wheel` (`filterWheel`), `rotator`, `dome`, `flat-device` (`flatDevice`);
- `guider`, `safety-monitor` (`safetyMonitor`), `switch`, `weather`.

### 3.2 Units and value conventions

| Quantity | Unit / format | Field suffix |
|---|---|---|
| Angles (RA, Dec, alt, az, PA, rotator) | degrees, RA in [0, 360), others as natural ranges | `Deg` (`raDeg`, `decDeg`, `altDeg`, `azDeg`) |
| Small angles (errors, offsets) | arcminutes or arcseconds where natural | `Arcmin`, `Arcsec` |
| Durations | seconds, float | `S` (`exposureS`, `timeoutS`) |
| Temperature | °C | `C` |
| Lengths | mm, µm | `Mm`, `Um` |
| Percent | 0..100 | `Pct` |
| Rates | degrees/second; guide rates as a multiple of sidereal | `DegS`, `xSidereal` |
| Pixels | pixel units | `Px` |
| Timestamps | RFC 3339 UTC, `Z`, millisecond precision: `2026-11-19T20:31:07.412Z` | `At` (`startedAt`) |

- Coordinates are objects: `{ "raDeg": 83.82, "decDeg": -5.39, "epoch": "j2000" }`, where `epoch` is one of `j2000 | jnow`. Requests default to `j2000`. Device state reports what the device uses and also gives a `j2000` copy.
- Sexagesimal strings are **never** returned. Formatting is the client's job; the TS and Rust example clients include helpers.
- Non-finite and unknown numbers are `null`. Fields are never omitted because they are unknown: every DTO field is always present, with `null` for unknown. Reason: stable shapes for generated clients.
- Integers that can exceed 2^53 (event `seq`, image byte sizes) stay JSON numbers. They are documented as `int64`, and in practice they stay below 2^53.

### 3.3 Collections and pagination

- List endpoints return `{ "items": [...], "nextCursor": "opaque" | null }`.
- Query parameters: `?limit=` (default 50, max 500) and `?cursor=`. Filters are query parameters (`?type=light&target=M42`).
- Ordering is newest first unless documented otherwise.

### 3.4 Partial updates

- `PATCH` uses JSON Merge Patch (RFC 7396) on `config`/`settings` resources.
- The server validates the merged result before applying it, so the change is all or nothing.
- Validation errors return 422 with JSON Pointers (§5).

### 3.5 Concurrency control

- Settings and sequence documents return an `ETag` header.
- `PATCH`/`PUT` with `If-Match` gets 412 on a mismatch. `If-Match` is optional, and without it the last writer wins.

## 4. Authentication and authorization

| Item | Value |
|---|---|
| Scheme | `Authorization: Bearer <token>`; WebSocket: same header, or `?access_token=<token>` for browsers (redacted in logs) |
| Loopback | trusted without a token by default (`[security] trustLoopback = true`), if the request is addressed to a loopback address, `localhost` or the computer's own name and does not come from a web page of another origin (`Origin`; exceptions in `[api.cors] allowedOrigins`). Everything else needs a token, also through a reverse proxy on the same computer |
| First start | the daemon creates an admin token, stores it argon2-hashed in `tokens.toml` and prints it once; `ferrosky token create <name> --scope read|control|admin [--expires-days 30]`, `ferrosky token list`, `ferrosky token revoke <name>`; the same through `GET`/`POST /system/tokens` and `DELETE /system/tokens/{name}` (admin). The only admin token cannot be revoked |
| Scopes | `read` (all GET, WS events, previews/files; secret settings are write-only for every scope, see [secret settings](#secret-settings)), `control` (device actions, captures, jobs, sequencer, prompts, polar), `admin` (settings writes, profiles create/delete, tokens, shutdown) |
| Errors | 401 `unauthenticated` (`WWW-Authenticate: Bearer`), 403 `forbidden` (scope missing; the problem names the `requiredScope`) |
| CORS | off, except for the pages of the Ferrosky mobile app (`http://ferrosky-app.localhost`, `capacitor://ferrosky-app.localhost`), which always need a token; `[api.cors] allowedOrigins = ["https://app.example"]`; preflight handled by tower-http |
| TLS | optional (`[api.tls] cert/key`), covering both REST and WebSocket connections |

Each route declares its scope in the router table. The scope is exported in OpenAPI as the `security` requirement plus `x-ferrosky-scope`.

### 4.1 Configuring TLS

Set `cert` to the PEM server certificate chain and `key` to its unencrypted PEM private key. The daemon
resolves relative paths against its working directory and loads the files at startup.

```toml
[api.tls]
cert = "/path/to/fullchain.pem"
key = "/path/to/privkey.pem"
```

Use `https://` for REST and `wss://` for WebSockets on the configured API port. The certificate
must match the host name or IP address in the URL. For certificates from a private CA, pass the CA's
PEM certificate to the Rust client's `Client::with_tls_root_certificates` for both transports.

### Device backends and LAN discovery

An `[alpaca]` section enables UDP discovery by default. Use `direct` in that section
for servers shared by all profiles. The equipment panel also accepts a host and port or an
HTTP(S) base URL for the active profile. Clients can read its entries with
`GET /devices/alpaca/hosts` and replace them with an admin-scoped
`PUT /devices/alpaca/hosts` using the same `{profileId, urls}` document.
An entry `<server>/api/v1/<class>/<number>`, for example
`http://192.168.1.20:11111/api/v1/telescope/1`, names one device of a server that does not list
its devices. Profile entries work independently of UDP discovery and take effect on the next
equipment rescan. The daemon merges results by hardware identity where a server provides one.

```toml
[alpaca]
discover = true
direct = ["http://127.0.0.1:32323"]
timeout_ms = 5000

[api.mdns]
enabled = true
```

On Windows, set `enabled = true` in `[ascom]` to enable local Windows ASCOM drivers. Run
the daemon in the observer's Windows session for drivers that may need a graphical setup
dialog. A host can enable both backend families and the Ferrosky simulator at once.

Instance names and data directory overrides do not change the shared device claim directory.
For daemons running as different users or in different service modes, set
`claim_runtime_dir` under `[paths]` to the same absolute directory in every daemon's
configuration. Each daemon account needs access to that directory and its claim files.

By default Ferrosky advertises a reachable instance while its web interface is shared
on the LAN. Set `[api.mdns] enabled = false` to suppress discovery even during sharing,
or `enabled = true` to advertise a reachable API independently of the web interface.
The service is published as
`_ferrosky._tcp.local.` on its bound API port. TXT keys are `instance`, `id`,
`apiVersion`, `tls` and `role`, with optional `computer` for the host name. Standalone instances report `role=standalone`.
Loopback-only listeners skip advertisement. Graceful shutdown withdraws the record.

## 5. Errors (RFC 9457)

```http
HTTP/1.1 409 Conflict
Content-Type: application/problem+json
{
  "type": "https://ferrosky.org/problems/resource-busy",
  "title": "Resource busy",
  "status": 409,
  "code": "resource-busy",
  "detail": "resource camera is busy: camera.capture is running (job 0193f2b4-...)",
  "instance": "urn:request:0193f2b4-7c1e-7a51-9d1c-5f2a0e6b9c11",
  "blockingJobId": "0193f2b4-...",
  "blockingJobKind": "camera.capture"
}
```

| Status | `code` values |
|---|---|
| 400 | `bad-request` (malformed JSON/query), `invalid-argument` |
| 401 / 403 | `unauthenticated` / `forbidden` |
| 404 | `not-found`, `device-not-found`, `image-not-found`, `job-not-found` |
| 409 | `not-connected`, `already-connected`, `resource-busy`, `invalid-state` (e.g. mount parked), `sequence-running`, `device-claimed` (another Ferrosky instance holds the device; `claimedBy: {instance, pid}`), `peer-read-only` (follower attempted a mount/guider write) |
| 412 | `precondition-failed` |
| 415 | `unsupported-media-type` |
| 422 | `validation-failed` with `errors: [{ "pointer": "/telescope/focalLengthMm", "message": "must be > 0", "reason": "value-positive" }]`. `reason` and `reasonArgs` of an item are ids as in [Reasons](#51-localizable-reasons-reason-reasonargs), see "Refused values" below. A body that does not parse (`400 bad-request`, reason `request-body-invalid`) names the field the same way when it is known |
| 429 | `too-many-requests` (`retryAfterS` and a `Retry-After` header; e.g. repeated wrong passwords) |
| 501 | `not-supported` (the device lacks the capability) |
| 502 | `driver-error` (`driverCode` included) |
| 503 | `unavailable` (shutting down, backend missing) |
| 504 | `timeout` |
| 500 | `internal` (detail is generic; correlate via `instance`) |

- The `type` URIs resolve to the docs page that describes each code.
- The `ErrorKind` → status mapping lives in one function, `ferrosky_api::problem::from_kind`.

### 5.1 Localizable reasons (`reason`, `reasonArgs`)

`detail` is always English. A problem can additionally carry a stable, kebab-case `reason` id and
named string arguments so a client can show the error in the user's language. Both members are
additive: they are omitted when empty, and a client that ignores them keeps working.

```json
{
  "type": "https://ferrosky.org/problems/resource-busy",
  "title": "Resource busy",
  "status": 409,
  "code": "invalid-state",
  "detail": "the mount is busy: mount.slew",
  "reason": "mount-busy",
  "reasonArgs": { "job": "mount.slew" }
}
```

- The same members appear in the `error` problem of a failed job and in `{"op":"error"}` frames.
- A client looks the id up in its own catalogue. Unknown id, or a missing variable: show `detail`.
  Errors without a `reason` also show `detail`.
- Internal errors (`500 internal`) never carry a reason. They are the documented exception to the
  rule that every `ApiProblem::new` in `ferrosky-api` has one (programmer errors, task failures,
  store faults); the ratchet exempts `ProblemCode::Internal` and allow-lists only the two
  pass-through sites in `problem.rs`.
- The CLI prints `detail`; it does not localize.
- Add a reason: call `.with_reason("id")` (`DeviceError`, `JobOutcome`) or
  `.with_reason("id", &[("name", value)])` (`ApiProblem`) in `ferrosky-app` or `ferrosky-api`, then
  add `error-<id>` to `bins/ferrosky-gui/locales/{en,de}/errors.ftl`. A test fails when a
  reason has no message or a message no reason, and a ratchet test
  (`crates/api/tests/reason_ratchet.rs`) fails for a new `DeviceError::new/invalid/busy/not_supported`
  in `ferrosky-app` or `ferrosky-api`, or a new non-`Internal` `ApiProblem::new` in `ferrosky-api`,
  without a reason. Driver crates may pass vendor text through
  without a reason: `ferrosky-equipment` then adds a general one that fits the kind of the error, such as
  `device-no-answer`, and hands the text of the driver on in the argument `detail`.

Reason ids (arguments in braces):

| Area | Ids |
|---|---|
| Mount | `slew-below-horizon` {altitudeDeg, horizonDeg}, `mount-busy` {job}, `mount-polar-alignment-active`, `mount-parked`, `mount-stop-guiding-first`, `mount-jog-rate-invalid`, `mount-tracking-offset-range` {max}, `mount-tracking-offset-unsupported`, `mount-tracking-refused` {detail}, `mount-tilt-equatorial`, `mount-tilt-range` {min}, `mount-tilt-unknown`, `mount-tilt-horizon`, `mount-tilt-too-few` {solved}, `mount-tilt-too-close`, `mount-tilt-no-fit`, `mount-tilt-no-position` |
| Connect / generic | `device-not-connected`, `no-device-connected` {device}, `no-device-selected`, `device-already-open` {device, slot}, `device-setup-needs-disconnect`, `operation-cancelled`, `resource-busy` {resource, job}, `daemon-shutting-down`, `device-driver-stopped` |
| Device errors, with the words of the driver or system in `detail` | `device-error` {detail}, `device-no-answer` {detail}, `device-connection-lost` {detail}, `device-connection-refused` {detail}, `device-unreachable` {detail}, `device-missing` {detail}, `device-busy` {detail}, `device-function-unsupported` {detail}, `device-port-busy` {port, detail}, `device-port-denied` {port, detail}, `device-port-missing` {port, detail}, `device-driver-missing` {driver, detail}, `device-driver-unusable` {driver, detail}, `device-claimed` {instance} |
| Device names and instances | `device-name-invalid` {max}, `instance-device-connected` {instance}, `instance-not-managed` {instance} |
| Vendor libraries | `vendor-library-crashed` {library}, `vendor-library-hung` {library}, `vendor-library-paused` {library, seconds}, `vendor-library-not-started` {library} |
| Camera / capture | `camera-disconnected`, `camera-not-exposing`, `camera-usb-claimed`, `camera-mode-not-manual`, `camera-needs-bulb`, `camera-raw-decoder-missing`, `camera-raw-format-unavailable`, `camera-shutter-stuck`, `capture-filter-wheel-missing` |
| Guiding | `guiding-stopped-before-dither`, `guider-not-connected`, `guider-busy`, `guider-cancelled`, `guider-invalid-state` {detail}, `guider-unsupported` {detail}, `guider-timeout` {detail}, `guider-failed` {detail}, `guider-entry-not-found`, `coach-busy`, `coach-near-pole` {declination, max}, `coach-not-started` {detail} |
| Polar alignment | `polar-session-conflict`, `polar-session-none`, `polar-field-far-from-pole` {degrees, limit}, `polar-same-field`, `polar-turn-too-small` {degrees, limit}, `polar-turned-other-axis` {degrees}, `polar-solver-off`, `polar-no-camera`, `polar-no-adjuster`, `polar-no-mount`, `polar-mount-not-ready`, `polar-no-start`, `polar-no-axis`, `polar-axis-rate` |
| Polar adjuster: use | `polar-adjuster-none`, `polar-adjuster-simulator-only`, `polar-adjuster-address-invalid` {address}, `polar-adjuster-settings-invalid` {detail}, `polar-adjuster-move-cap-unconfirmed` {arcmin}, `polar-adjuster-connected`, `polar-adjuster-not-connected`, `polar-adjuster-connect-failed` {detail}, `polar-adjuster-lost`, `polar-adjuster-busy`, `polar-adjuster-session-active`, `polar-adjuster-move-range` {limit}, `polar-adjuster-no-home`, `polar-adjuster-external` |
| Polar adjuster: other program | `polar-controller-missing`, `polar-controller-name`, `polar-controller-taken` {name}, `polar-controller-not-ready` {name}, `polar-controller-request-closed`, `polar-controller-failed` {detail}, `polar-controller-silent` {name}, `polar-controller-left` {name}, `polar-controller-timeout` {name}, `polar-controller-stop-unconfirmed` |
| Polar adjuster: motion | `polar-adjuster-stop-failed`, `polar-adjuster-stuck`, `polar-adjuster-ended-early`, `polar-adjuster-move-failed` {detail}, `polar-adjuster-limit`, `polar-adjuster-refused`, `polar-adjuster-fault`, `polar-adjuster-cannot-align`, `polar-adjuster-gear-ratio`, `polar-adjuster-not-converging`, `polar-adjuster-wrong-direction` |
| Polar adjuster: calibration | `polar-adjuster-cannot-calibrate`, `polar-adjuster-calibration`, `polar-adjuster-calibration-equipment`, `polar-adjuster-calibration-failed` {detail}, `polar-adjuster-calibration-field`, `polar-adjuster-calibration-frame`, `polar-adjuster-calibration-solve` {detail}, `polar-adjuster-calibration-steps` {limit} |
| Plate solving | `platesolve-no-solver`, `platesolve-needs-fits` {image} |
| Autofocus | `autofocus-device-missing`, `autofocus-focuser-busy`, `autofocus-preview-unavailable`, `autofocus-wrong-camera`, `focuser-position-range` {max} |
| Flats / sequence | `flat-device-power-unsupported`, `flat-safety-disconnected`, `flat-safety-unsafe`, `flat-safety-no-status`, `flat-red-clipped`, `flat-green-clipped`, `flat-blue-clipped`, `flat-run-not-found` {id}, `flat-exposure-not-found` {id}, `sequence-running`, `sequence-definition-locked`, `recovery-camera-selection-changed`, `recovery-camera-wrong-device`, `recovery-focuser-no-temperature`, `recovery-focuser-move-overflow`, `recovery-focuser-move-range` |
| Access / pairing | `auth-required`, `auth-token-required`, `auth-token-invalid`, `auth-address-not-allowed`, `auth-read-only`, `auth-scope-required` {scope}, `access-password-rules`, `access-setup-closed`, `access-no-password`, `access-wrong-password`, `access-rate-limited` {seconds}, `pairing-code-invalid`, `pairing-rate-limited` {seconds}, `pairing-revoke-not-paired`, `token-name-taken` {name}, `token-last-admin`, `token-unknown` {name} |
| Request handling | `request-body-unreadable`, `request-body-invalid`, `request-patch-not-object`, `request-content-type-invalid`, `request-header-invalid`, `request-wait-invalid`, `request-if-match-invalid`, `request-path-invalid`, `etag-mismatch`, `cursor-invalid`, `route-not-found`, `ws-message-invalid`, `ws-binary-unsupported` |
| Profiles / data / sequences | `profile-not-found`, `profile-active-delete`, `alpaca-profile-changed`, `client-data-key-invalid`, `client-data-not-found`, `sequence-inactive`, `sequence-item-type-unknown`, `sequence-node-unknown` {id}, `sequence-plugin-missing` {plugin}, `sequence-plugin-unavailable` {plugin}, `sequence-store-not-found`, `sequence-store-changed`, `sequence-store-read-only`, `favorite-target-unknown`, `catalog-object-unknown`, `catalog-layer-unknown`, `visibility-unavailable`, `night-window-invalid`, `night-unavailable` |
| Devices / images / files | `device-kind-unknown` {kind}, `device-not-found` {id}, `device-not-plugged-in`, `device-no-setup-dialog`, `device-cancel-timeout`, `device-disconnect-timeout`, `aux-operation-unsupported` {operation}, `camera-setting-unsupported` {setting}, `image-not-found` {id}, `image-left-memory` {id}, `image-file-missing` {id}, `range-not-satisfiable` {length}, `live-preview-unavailable`, `guide-frame-unavailable`, `file-not-found`, `file-path-invalid`, `file-image-unsupported`, `upload-invalid`, `upload-too-large`, `job-not-found` {id}, `prompt-not-found` {id}, `diagnostics-busy`, `host-power-refused`, `host-power-unsupported` |
| Autofocus / guiding / solving | `autofocus-no-reports`, `autofocus-report-not-found`, `incident-not-found` {id}, `incident-image-kind-unknown` {kind}, `platesolve-solver-not-configured`, `skyshot-not-supported`, `skyshot-install-busy`, `skyshot-install-blocked`, `skyshot-not-installed`, `skyshot-package-unknown` |
| Notifications | `notification-channel-invalid`, `notification-channel-not-found` {id}, `notification-channel-limit`, `notification-delivery-failed` {channel, detail}, `notification-report-not-found` {id}, `notification-report-no-session` |
| Plugins | `plugin-unknown`, `plugin-already-installed`, `plugin-incompatible`, `plugin-signature-invalid`, `plugin-hash-mismatch`, `plugin-in-use`, `plugin-busy`, `plugin-unavailable`, `plugin-permission-denied`, `plugin-invalid`, `plugin-no-previous-version` (all {plugin}), `plugin-catalog-unavailable`, `plugin-catalog-invalid`, `plugin-download-failed`, `plugin-stream-failed` |
| INDI jobs | `indi-operation-cancelled`, `indi-operation-running` (a failed INDI server job keeps the reason of the job) |
| INDI setup | `indi-server-not-configured`, `indi-restart-to-apply`, `indi-managed-unsupported`, `indi-server-missing`, `indi-port-in-use` {port}, `indi-device-unreachable` {device}, `indi-driver-not-installed` {driver}, `indi-server-not-started`, `indi-host-timeout`, `indi-host-unresolved` {host}, `indi-host-no-address` {host} |
| Refused values | `value-at-least` {min}, `value-at-most` {max}, `value-below` {max}, `value-duplicate`, `value-empty`, `value-flip-order`, `value-hfd-order`, `value-host`, `value-invalid` {detail}, `value-length` {min, max}, `value-odd` {min, max}, `value-out-of-range` {min, max}, `value-port-name`, `value-positive`, `value-required`, `value-taken`, `value-template-braces`, `value-template-token` {name}, `value-topic`, `value-unsupported`, `value-url`, `value-whole-number`: in the items of `errors` |
| Observatory steps | `observatory-safety-missing`, `observatory-not-safe`, `observatory-open-by-hand`, `observatory-shutter-not-open`, `observatory-shutter-not-closed`: in `reason` and `reasonArgs` of a failed step of `ObservatoryResult`, which can also carry the reason of a device |
| Driver advice | `driver-install-indi` {package, driver}, `driver-install-vendor` {vendor}, `driver-install-library` {vendor}, `driver-install-canon`, `driver-install-gphoto`, `driver-install-ascom` {vendor}: in `installReason` and `installArgs` of a USB driver candidate |
| Live stack | `livestack-io` |

## 6. Jobs

All operations that can take more than about 100 ms are jobs: capture, slew, park, focuser move, filter change, cooling, connect, plate solve, autofocus, centering, dither, and so on.

```http
POST /api/v1/devices/mount/slew          {"target":{"raDeg":83.82,"decDeg":-5.39,"epoch":"j2000"}}
-> 202 Accepted   Location: /api/v1/jobs/0193f2c0-...
{ "id":"0193f2c0-...", "kind":"mount.slew", "state":"running", "progress":{"fraction":null,"message":"slewing"},
  "resources":["mount"], "createdAt":"...", "startedAt":"...", "finishedAt":null, "result":null, "error":null }
```

| Item | Rule |
|---|---|
| States | `queued → running → succeeded \| failed \| cancelled` |
| Wait | `Prefer: wait=N` (N ≤ 60). The server waits up to N s; if the job finished, the response is `200` with the final Job and `Preference-Applied: wait=N`, else `202` |
| Read | `GET /jobs/{id}`; `GET /jobs?state=running&kind=camera.capture` |
| Cancel | `DELETE /jobs/{id}` → `202` (the job goes to `cancelled` when the device has aborted); idempotent |
| Resources | each job claims device resources (`camera`, `mount`, `focuser`, `filterWheel`, ...). A conflicting new job → `409 resource-busy` with `blockingJobId`. `?preempt=true` cancels the blocker first, for jobs that are cancellable (`control` scope) |
| Sequencer | while a sequence runs, device jobs that conflict with its claims → `409 sequence-running` unless `?force=true` (`admin` scope) |
| Events | `job.created`, `job.progress` (throttled to 4 Hz), `job.finished` (carries the final Job) |
| Retention | finished jobs are kept for 1 h or the newest 500 |
| Result | kind-specific, documented per endpoint (e.g. `camera.capture` → `{ "imageId": "..." }`) |

Short state setters that complete in under about 100 ms return `200` with the new resource state directly, not a job. Examples: set tracking, set binning, cooler on/off, abort.

## 7. WebSocket protocol

**Endpoint**: `GET /api/v1/ws`, subprotocol `ferrosky.v1`. Frames are JSON text frames. There are no binary frames in v1.

### 7.1 Server → client

```json
{"seq":10422,"at":"2026-11-19T20:31:07.412Z","topic":"device.state","data":{"kind":"camera","status":{ ... }}}
```

| Control frame (no `seq`) | Meaning |
|---|---|
| `{"op":"hello","serverVersion":"0.1.0","apiVersion":"1.0.0","lastSeq":10421,"sessionId":"..."}` | first frame after connect |
| `{"op":"subscribed","topics":["device.*","job.*"],"replayedFrom":10300}` | ack |
| `{"op":"gap","from":9000,"to":10299}` | the `resumeAfter` cursor is older than the journal (10,000 events), or the client lagged; re-read snapshots |
| `{"op":"pong","id":"x"}` | answer to ping |
| `{"op":"error","id":"x","problem":{...}}` | rejected client command |
| `{"op":"result","id":"x","data":{...}}` | result of a client command |

### 7.2 Client → server

```json
{"op":"subscribe","id":"1","topics":["device.*","job.*","image.*"],"resumeAfter":10300}
{"op":"unsubscribe","id":"2","topics":["log"]}
{"op":"ping","id":"3"}
{"op":"mount.jog","id":"4","direction":"east","rateDegS":0.5}        // deadman: must repeat every <=1 s; stops after 1.5 s silence; rateDegS 0 stops
```

- Topics accept `*` as a suffix wildcard.
- `mount.jog` directions are sky directions: `north` moves towards the north celestial pole, `east` towards increasing right ascension. The profile flags `telescope.reverseRa` and `telescope.reverseDec` (default `false`) swap East and West, or North and South, for a mount whose axes run the other way; the daemon does not invert them by pier side.
- `mount.jog` is refused with an `{"op":"error"}` frame (problem `invalid-state`, status 409, reasons `mount-parked`, `mount-busy`, `mount-polar-alignment-active`, `mount-stop-guiding-first`) while a non-zero rate would be unsafe: the mount is parked (`the mount is parked`), a job holds the mount (`the mount is busy: <job kind>`, which includes polar alignment, slews, park, home and sequences) or the guider is guiding (`stop guiding before moving the mount`). A non-connected mount answers `not-connected`. `rateDegS: 0` is always accepted, so a stop is never refused. Repeat a held direction every 500 ms; a refused repeat stops the axis through the deadman at the latest.
- Without a subscription a session receives nothing. `"topics":["*"]` subscribes to everything except the opt-in topics `log` and `guider.frame`.
- `resumeAfter` replays every journal event with `seq > resumeAfter` that matches the topics.

### 7.3 Delivery semantics

Guider topics: `guider.state` (state), `guider.step`, `guider.settle` (`phase`: begin, progress, done), `guider.alert`, `guider.starLost` (discrete) and the opt-in `guider.frame`. `guider.step` carries the running `rms` while guiding. Payload schemas are in the AsyncAPI document.

The latest frame metadata is also available from `GET /guider/frame`. Its `imageId` identifies a
transient image available through the image routes until the guider publishes its next frame.
These live frames are available by ID and are excluded from the capture list.
`GET /guider/steps?after=<seq>` returns guide steps in order, a cursor for the next request, and a
gap flag if the requested history has been evicted.
Each step uses the pixel scale recorded when it was measured. Its arcsecond fields are null when
that scale was unknown. `GET /guider/history` returns an aggregate RMS and pixel scale when all
returned steps share the same known scale. Both fields are null for mixed scales or missing scale.

Guide log viewer: `GET /guider/logs` lists the PHD2-format guide logs of the internal
guider (`<data>/guider/logs`, `active` marks the one being written) and, read-only, of PHD2's log
folder (`Documents/PHD2`, `~/PHD2`; `source: phd2`). `GET /guider/logs/{name}` parses a log into
sessions with calibration and guiding sections, header metadata and per-section statistics
(no rows; times are local wall-clock as written). `GET /guider/logs/{name}/sessions/{n}?section=&from=&to=&max=`
returns the rows of one section (default: the first guiding section; `from`/`to` in seconds
since the section start) downsampled to `max` (default 2000), plus dither/settle/info markers.
`GET /guider/logs/{name}/file` downloads the file. Only names from the listing resolve (404
otherwise), so no path can leave the log folders.

Native guider. These routes need the internal guider (source `internal` or
`simulator`); a connected PHD2 or direct guider answers 501, no connection 409 `not-connected`.
Coach reports and incidents stay readable and manageable while the guider is disconnected (the
daemon keeps an offline recorder over `<data>/guider`).

- **Guiding Coach.** `GET /guider/coach` is the status of the running or last session (`phase`
  `Idle`, `Running`, `Complete`, `Cancelled`, `Failed`; per-step status, camera check, drift,
  mount response, trials, findings and, once complete, the `report`). `POST /guider/coach`
  starts a session in the background; the optional body narrows `steps` (`CameraCheck`,
  `Drift`, `MountResponse`, `Trials`), `exposureSeconds`, `gains`, `framesPerCombination`,
  `driftSeconds`, `trialSeconds`, `repeatBaseline`, `exposureTrial`, `allowCalibration`
  (omitted = defaults; out-of-range values are 422). A refusal is 409 with the coach's
  `messageCode` (`coach.busy` as `resource-busy`, `coach.nearPole` as `invalid-state`) and
  `messageParameters`. `POST /guider/coach/skip` and `/cancel` return the status (409 when no
  session runs). `POST /guider/coach/actions {"ids": [...]}` applies the setting changes of
  findings, live hints or trials (`trial:<id>`), saves the changed settings in the profile and
  answers 204; an unknown id is 404, nothing to apply or a refused setting 422.
  `GET /guider/coach/history?max=` lists stored reports (newest first, default 20, max 200).
  `GET /guider/coach/hints` lists the active live hints while guiding; `DELETE
  /guider/coach/hints/{id}` dismisses one for the rest of the session (404 for an unknown id).
- **Incidents (flight recorder).** `GET /guider/incidents` lists summaries (newest first) with
  the storage budget and `recordingId`. `GET /guider/incidents/{id}` adds triggers, timeline
  markers, the diagnosis and per-frame telemetry. `GET
  /guider/incidents/{id}/frames/{frame}/images/{context|key}` serves a stored image as a 16-bit
  grayscale PNG with `X-Width`, `X-Height`, `X-Binning`, `X-X0`, `X-Y0` and `X-Bit-Depth`;
  `GET .../frames/{frame}/crops` returns the star crops as JSON with their 16-bit pixels.
  `GET /guider/incidents/{id}/archive` streams a zip (`incident.json`, FITS images,
  `settings.json`, `guide-log.txt`, `app-log.txt`, `README.txt`; site coordinates are masked)
  as an attachment `incident-<id>.zip`. `PUT /guider/incidents/{id}/kept {"kept": bool}` keeps
  an incident out of the budget rotation, `DELETE /guider/incidents/{id}` deletes one, `DELETE
  /guider/incidents` deletes every incident that is not kept (`{"deleted": n}`). `POST
  /guider/incidents/mark {"note"?}` records the last 2 minutes and the next 30 s as a manual
  incident (or marks the one being recorded) while guiding or calibrating (409 otherwise).
  Unknown ids are 404.
- **Learning state.** `GET /guider/algorithms` returns what Predictive learned on each axis
  (`ra`, `dec`: phase, gain, seeing, wander, drift, fit, model changes and, on RA, the periodic
  error), the Dec direction in Dec guide mode Drift (`decDrift`) and the Dec play model
  (`decBacklash`). `DELETE /guider/periodic-error` forgets the periodic error learned for the
  connected mount (engine and store; 204).
- **Actions.** `PATCH /guider/settings` runs the action settings `ForgetPeriodicError` and
  `SimulateFault` (simulator: `Clouds`, `Bump`, `MountStopsResponding`, `CameraFailure`,
  `Runaway`) immediately instead of saving them.

Further topics: `guider.coach` (state, `CoachStatusDto`), `guider.hint` (a new live hint,
`CoachFindingDto`), `guider.incident` (`action` `started`, `saved` or `deleted`, the incident
`id` and its summary) and `guider.note` (notes of Predictive, the periodic error, the Dec
direction, the pulse model and the Dec play probe: `at`, `source`, `axis`, `kind`, `message`).

Multi-frame light captures use the active profile's dither cadence while guiding is active.
The capture waits for settling before starting the next exposure. Saved FITS captures include
`GUIDRMS`, `GUIDRMSR` and `GUIDRMSD` in arcseconds when guide samples are available in the
exposure window.

| Topic class | Semantics |
|---|---|
| **state** (`device.state`, `imaging.state`, `guider.state`, `guider.coach`, `sequencer.state`, `polar.progress`, `polar.adjuster`, `polar.controllerRequest`) | coalesced, latest-wins per key (e.g. per device kind). The journal keeps the latest state per key; rate is at most the poll rate |
| **discrete** (everything else) | lossless in order. If a client's queue (1024 frames) overflows, the server sends `gap` and drops the backlog |
| send timeout | 15 s per frame, then the server closes with code 1013 |
| access | the token is checked every 2 s; after it was revoked or expired the server closes with code 1008 |
| ordering | `seq` is global and strictly increasing per daemon run. `hello.sessionId` changes on restart, so clients must re-read snapshots |

Long-poll alternative for HTTP-only clients: `GET /api/v1/events?after=<seq>&topics=job.*,image.*&wait=25&limit=200` returns `{ "events": [...], "lastSeq": n, "gap": false }`.
The default topic pattern is `*`. Pass `lastSeq` as the next `after` cursor.
On a full page it is the sequence of the last returned event. On `gap: true`, refresh snapshots before continuing.

## 8. Images

Every capture produces an image resource. Saved and unsaved captures both get one; unsaved ones (`saved: false`) live in memory: the last 2 captures plus whatever is still referenced.

| Endpoint | Returns |
|---|---|
| `GET /images?type=&target=&filter=&savedOnly=&cursor=&limit=` | list of `ImageSummary` |
| `GET /images/{id}` | `Image` (metadata, statistics, star metrics when computed, file info) |
| `GET /images/{id}/file` | the stored FITS (`application/fits`) or TIFF (`image/tiff`), with `Content-Disposition` and byte ranges. Unsaved images are streamed as FITS. |
| `GET /images/{id}/preview?width=1280&format=jpeg&quality=85&stretch=auto&targetMedian=0.2&shadowClipMad=-2.8&linked=false&debayer=auto` | `image/jpeg` or `image/png`. `width` is clamped to [64, native], aspect kept; `stretch=auto\|none`; stretch values that are left out come from the `preview` settings of the profile; `debayer=auto\|none\|<pattern>`. Responses are cacheable (`ETag` = hash of id + params) |
| `GET /images/{id}/thumbnail` | `image/jpeg`, 256 px wide, cached |
| `GET /images/{id}/pixels` | `application/vnd.ferrosky.pixels`: headers `X-Width`, `X-Height`, `X-Bit-Depth`, `X-Sensor-Type`, `X-Bayer-Offset` (two comma-separated integers in `x,y` order, e.g. `0,1`); body is raw little-endian u16 rows. For GPU stretching in rich clients |
| `GET /images/{id}/stats` | `ImageStatistics` incl. histogram (`?bins=256`, default 256, max 65536) |
| `GET /images/{id}/stars?limit=500` | `{widthPx, heightPx, starCount, hfrPx, stars: [{xPx, yPx, hfrPx, fwhmPx, eccentricity}]}`, brightest first (`limit` 1 to 4096, else `422`). Positions are pixels of the frame, 0 in the middle of the first pixel |
| `GET /images/{id}/tilt` | Tilt inspector: star size in nine zones and the tilt in numbers, see below |
| `GET /images/{id}/aberration` | `image/jpeg`: 3 x 3 crops of the corners, sides and centre at full resolution (256 px each, smaller for a small sensor) with 4 px between them, as in N.I.N.A.'s aberration inspector. Cacheable (`ETag`) |
| `DELETE /images/{id}?deleteFile=true` | `204`. The image leaves the catalog, and the file is deleted when requested |

Light and snapshot frames are analyzed after capture. The image summary reports `starCount`,
`hfrPx`, `fwhmPx` and `eccentricity` after preparation. A frame with no detected stars reports
a count of zero and null medians. Calibration frames leave these fields null.
`guidingRmsArcsec` is the total guiding RMS during the exposure, when the guider knew it.

`stars`, `tilt` and `aberration` are computed on request, one picture at a time. An unsaved picture that has
left memory answers `404`. All three describe the frame as the camera delivers it, also when
`viewRotated` is set.

```json
ImageTilt = { "starCount":412, "hfrPx":2.31, "zones":[{"row":0,"column":0,"starCount":41,"hfrPx":2.55}, ...],
              "tilt":{"worse":"topLeft","better":"bottomRight","percent":12.3,"level":"slight"} | null, "cornersPercent":6.1 | null }
```

`zones` has nine entries, row by row. `tilt` compares the four corners with each other: `worse` and `better` are
corners, or a side when both of its corners are alike (`topLeft`, `top`, `topRight`, `right`, `bottomRight`,
`bottom`, `bottomLeft`, `left`), `percent` says how much larger the stars are at `worse`, and `level` is
`none` (below 5 %), `slight` (below 15 %), `clear` (below 30 %) or `strong`. It is null when a corner has fewer than
5 stars. `cornersPercent` compares all corners with the centre: that is field curvature or the distance of the
flattener, not tilt.

Set `imaging.fileFormat` to `tiff` in the active profile to save unsigned 16-bit TIFF
captures. The saved files retain sensor layout, bit depth and exposure timing. The image
detail, preview and raw-pixel endpoints work with both FITS and TIFF captures.

Set `imaging.fileFormat` to `xisf` to save monochrome or Bayer UInt16 XISF. Set
`imaging.xisf.compression` to `none`, `zlib`, `lz4`, `lz4hc`, or `zstd`. A compressed
attachment can also use `imaging.xisf.shuffle` and a `checksum` from `sha1`, `sha256`,
`sha512`, `sha3-256`, or `sha3-512`. Captures retain FITS keywords and can be previewed
and read back from disk.

With `imaging.fileFormat` set to `fits`, set `imaging.fits.compression` to `rice` or `gzip`
to save lossless tiled FITS (`.fz`). The default `none` saves uncompressed `.fits`. Both
use `application/fits` for downloads. Compressed captures support preview and pixel reads.

#### Live view

Start `POST /imaging/live-view` with `{"exposureS":0.2}`. The returned
`camera.live-view` job reserves the camera. Set `camera` to `guideCamera` to use the guide
camera, or include `binning` and `subframe` to set the readout geometry. Cancel the job
with `DELETE /jobs/{id}` to release the camera.

Subscribe to `liveView.frame` by its exact topic name. Each notification carries a
`jobId` and `frameId`. Fetch the latest JPEG at `GET /imaging/live-view/{jobId}` or pass
`?frameId=<id>` to require the notified frame. The daemon keeps one preview per active
camera and returns 404 for a superseded frame. Live previews stay out of the capture
history and save queue.

#### File name templates

Each frame type can use its own template. Use `{token}` to insert a value, `/` to make a
subfolder and `{frame:04}` to pad a frame number to four digits. For example,
`{date12}/{target}/{filter}_{exposureS}s_{frame:04}` groups exposures by observing night and
target. `date12` rolls over at local noon.

| Values | Tokens |
|---|---|
| Time | `date`, `date12`, `dateUtc`, `datetime`, `time`, `timeUtc`, `mjd`, `applicationStartDate` |
| Acquisition | `type`, `exposureS`, `frame`, `imageId`, `binning`, `widthPx`, `heightPx`, `bitDepth`, `filter`, `target`, `profile`, `sequenceTitle` |
| Equipment | `camera`, `telescope`, `gain`, `offset`, `sensorTempC`, `targetTempC`, `readoutMode`, `usbLimit`, `focuserPosition`, `focuserTempC`, `rotatorAngleDeg` |
| Guiding and sky | `rmsPx`, `rmsArcsec`, `peakRa`, `peakDec`, `peakRaArcsec`, `peakDecArcsec`, `skyQuality`, `starCount`, `hfrPx` |

Unavailable measurements render as `NA`. Missing filter and target names render as
`NoFilter` and `NoTarget`. Integer padding supports widths up to 64.

#### Plate solving

Plate-solve jobs need control scope and support `Prefer: wait=N`. Every input path returns a
`PlateSolveResult`: image ID (camera inputs), solver, J2000 center, scale along both FITS
axes (`scaleXArcsecPerPx`, `scaleYArcsecPerPx`), position angle and parity. The position
angle measures increasing FITS Y east of north. All three routes claim the `platesolve`
resource, so only one solve runs at a time (`409 resource-busy` otherwise).

| Endpoint | Input |
|---|---|
| `GET /platesolve/solvers` | Read scope. `PlateSolverStatus`: `configured` lists the provider IDs in the active chain, for example `["arcsec","skyshot","astap"]`; `solvers` describes installable solvers (today Skyshot: `runtime` native or external, `state`, installed and available packages with size, field of view and resumable `partialBytes`, `lastError`, data licence). No executable paths or credentials. |
| `POST /platesolve/solvers/skyshot/install` | Admin scope. `{"package":"full"}` (`full`, `wide` or `deep`; default `full`) starts the index installation job, `202` with the `Job`. `409 resource-busy` while another install runs, `409 invalid-state` for `deep` without `full`, `501 not-supported` without the built-in solver. |
| `DELETE /platesolve/solvers/skyshot/packages/{package}` | Admin scope. Removes an installed index or a partial download, `204`; `404` when there is neither, `409 resource-busy` during an install. |
| `POST /platesolve/solve` | `{"imageId":"<uuid>","solver":"skyshot"}` solves a retained frame or saved FITS capture. Omit `solver` for automatic selection and fallback. An explicit provider runs alone. An unavailable provider returns `501 not-supported`. |
| `POST /platesolve/solve/capture` | `{"capture":{...}}`: a live-view style exposure, kept in memory only (also claims the camera) |
| `POST /platesolve/solve/file` | `{"root":"<alias>","path":"<relative>"}`: a FITS, XISF, TIFF or camera RAW file below a configured root |

File solves read the image through the file API decoders. The header's pointing (`RA`/`DEC`
or `OBJCTRA`/`OBJCTDEC`), `FOCALLEN` and `XPIXSZ`, when present, constrain the solve. RAW
files need the host LibRaw (see below). Capture solves use the mount position as a hint
(search radius 5 degrees) and the focal length and pixel size for the field size and a
plus or minus 20 % scale range.

Without a configured provider every solve route returns `501 not-supported`. Enable solving
with an optional `[platesolve]` section in the daemon configuration:

| Key | Meaning |
|---|---|
| `arcsec` | Absolute path to Arcsec. Install an ASTAP-compatible star database on the daemon host |
| `arcsec_database` | Optional absolute star database directory for Arcsec. Required only to override its catalogue discovery |
| `[platesolve.skyshot]` | Optional. `executable`: an external Skyshot program instead of the built-in solver; `index`: an index directory of your own instead of the installed packages; `mirror`: base URL serving the same release files for the install job |
| `astap` | Absolute path to ASTAP. Install its star database on the same host |
| `solve_field` | Absolute path to local astrometry.net `solve-field`. Install the index files |
| `platesolve2`, `platesolve3`, `asps` | Absolute paths to PlateSolve2, PlateSolve3 and All Sky Plate Solver. Windows only; other systems reject the configuration |
| `[platesolve.astrometry_net]` | Web provider with `base_url` (default `https://nova.astrometry.net`), `api_key_env` (default `ASTROMETRY_NET_API_KEY`) and `allow_upload` (default `false`). It is used only when `allow_upload = true`, because it uploads image data |
| `simulator` | `true` uses the simulator's true pointing plus bounded noise as the primary solver. Needs `--sim` or `[sim]`; for development and tests |
| `timeout_secs` | Time limit per solver attempt, default 120 |

Provider order is the simulator, Arcsec, Skyshot, ASTAP, PlateSolve3, PlateSolve2, ASPS,
`solve-field`, then astrometry.net. When both new local solvers are configured,
Skyshot goes first for requests without a pointing hint. The first configured provider
solves with any supplied hint. If that attempt fails,
the remaining providers that can search blind (all except PlateSolve2) are tried in order
without a hint. With no other blind-capable provider, the primary provider retries once
without a hint. Errors name the provider; when both stages fail the message reports the
primary and the blind failure.

Cancelling the job cancels the solve and kills the solver process tree. A timeout does the
same, and the scratch workspace below `<data-dir>/platesolve` is removed either way.

Solve jobs publish `platesolve.started` and `platesolve.finished` (`PlateSolveEvent`:
`jobId`, optional `imageId`, and on `finished` either `result` or a provider-labelled
`error`).

**Skyshot index.** The built-in Skyshot solver (cargo feature `skyshot`) needs an index that
Ferrosky never bundles or downloads by itself, because the data is for non-commercial use
only (see [plate solvers](PLATE-SOLVERS.md#skyshot-index)). On start the daemon
only checks `<data-dir>/solvers/skyshot-<package>`; without an index, Skyshot is left out of
`configured`. The install job (kind `platesolve.skyshot.install`, resource `skyshot-index`)
checks free space, compares `release.json` with the pinned release and SHA-256, downloads
with HTTP Range resume to `<data-dir>/solvers/<archive>.part`, verifies, unpacks into a
staging folder, test-opens the index, renames it into place and reloads the engine. Its
progress `detail` is a `SolverInstallProgress` (`package`, `phase`
`download|verify|extract|finalize`, `bytes`, `total`). Cancelling with `DELETE /jobs/{id}`
keeps the partial download for the next attempt. Every state change publishes
`platesolve.solversChanged` (state topic, payload `PlateSolverStatus`).

#### Observatory operations

The solver-driven routes below capture, solve and correct the mount (and rotator). They
need control scope and support `Prefer: wait=N`. They return `501 not-supported` without a
solver and `409 resource-busy` when a claimed resource is busy. Each claims `platesolve`,
`mount` and the selected camera slot; center-and-rotate also claims `rotator`. The mount
(and rotator) must be connected. These jobs are never pre-empted.

| Endpoint | Body | Job result |
|---|---|---|
| `POST /observatory/solve-and-sync` | `{"capture":{...}}` | `SolveAndSyncResult` |
| `POST /observatory/center` | `CenterRequest` | `CenterResult` |
| `POST /observatory/center-and-rotate` | `CenterRequest` with `positionAngleDeg` | `CenterResult` |
| `POST /observatory/mount-tilt` | `MountTiltRequest`, see below | `MountTiltState` |
| `POST /observatory/open` | `{"followDome"?, "coolCamera"?}` | `ObservatoryResult` |
| `POST /observatory/stop` | none | `ObservatoryResult` |
| `POST /observatory/secure` | `{"warmCamera"?}` | `ObservatoryResult` |

**Mount tilt** measures how far the base of an alt-azimuth mount leans (job `observatory.mount-tilt`). The
body has `capture`, optional `points` (3 to 8, default 4), `azimuthFromDeg` and `azimuthToDeg` (clockwise,
at least 40 degrees; the default is 60 degrees to both sides of where the mount points) and `compensate` (default
true). The mount slews to each direction, low and high in turn and above the horizon of the site, takes an
exposure and solves it. A field that does not solve is taken once more and then left out; three are needed. It
needs a mount that reports itself as alt-azimuth or the setting `telescope.mountType` = `altAzimuth`.

`GET /devices/mount/tilt` (scope `read`) returns `applies`, `measured` (`leanDeg`, `lowSideAzimuthDeg`,
`uncertaintyDeg`, `residualArcsec`, the zero points `azimuthOffsetDeg` and `altitudeOffsetDeg`, `points`,
`measuredAt`), `compensate`, `tracking` and `driftArcsecPerS`, the drift on the sky that the lean causes where the
mount points. `PUT` with `{"compensate": true}` switches the correction, `DELETE` forgets the measurement (both
scope `control`). While it is on, gotos to equatorial coordinates and `coordinatesJ2000` go through the model, and a
sync changes the zero points of the model instead of the mount. `tracking` says how the drift is handled: `rate`
(the mount takes a tracking rate), `pulses` (guide pulses), `gotoOnly` (it takes neither), `guiding` (the guider
does it), `waiting`, `tooFast` or `off`. The measurement ends with the connection of the mount.

**Open** prepares a night (job `observatory.open`, scope `control`, `Prefer: wait=N`). Its steps are
`check_safety`, `open_dome`, `unpark_mount`, `start_tracking`, `follow_dome`, `open_cover` and
`cool_camera`.

- It ends at the first step that fails, so nothing moves under a dome that stayed closed.
- `check_safety` fails when the safety monitor does not report safe, or when the profile has one
  that is not connected. Without a safety monitor in the profile the step is `skipped`.
- `followDome` (default true) needs the dome geometry of the profile. A dome that cannot turn is
  `skipped`.
- `coolCamera` (default false) starts a job of its own, `camera.cooling`, with the target
  temperature of the profile.
- It claims `sequencer`, `mount`, `dome` and `flatDevice` and takes them from no other job: a running
  sequence or slew gives `409`.

**Stop and secure** are the safety jobs (scope `control`, `Prefer: wait=N`). Both claim every
device resource (`sequencer`, `autofocus`, `platesolve`, `camera`, `guideCamera`, `mount`,
`focuser`, `filterWheel`, `rotator`, `dome`, the dome follower, `flatDevice`, `guider`) and pre-empt the jobs that
hold them, so a slew or exposure requested while one runs gets `409 resource-busy` with
`blockingJobId`. A second `secure` while one runs returns the running job.

- `stop` stops the sequence, cancels the other jobs, aborts the exposures (camera and guide
  camera) and stops all motion (mount slew and pulse guiding, focuser, rotator, dome rotation).
- `secure` does the same, then stops guiding, parks the mount, closes the dome shutter (refused
  when the mount failed to park), parks the dome, closes the flat cover and, with
  `warmCamera: true`, warms the camera with the profile's warming ramp. The progress message then
  carries the sensor temperature (`warming the camera: -4.2 °C`).
- Steps without a connected device are `skipped`. The job result is `{"steps":[{"step",
  "status": "done"|"skipped"|"failed", "message"}]}`. When a step failed the job state is
  `failed` with reason `observatory-step-failed` and the same `steps` list.

**Solve and sync** captures a frame (not saved), solves it and syncs the mount to the
measured center. The result holds `solution`, `mountBefore` (J2000 coordinates reported
before the sync) and `pointingErrorArcsec` between the two.

**Center** follows N.I.N.A.'s centering. It slews to `target`, then repeats capture and
solve. It stops when the measured center is within the tolerance and, for center-and-rotate,
the position angle is also within its tolerance. Otherwise it corrects and slews again.
An exposure that fails to solve (or times out) is repeated and uses up an attempt.

| `CenterRequest` field | Default and range |
|---|---|
| `target` | Required. J2000 `Coordinates` (`raDeg` in [0, 360), `decDeg` in [-90, 90]) |
| `capture` | Required. Exposure settings for each iteration |
| `toleranceArcsec` | 30; [1, 3600] |
| `maxAttempts` | [1, 10] exposures before giving up; left out, 5 and up to 10 while every correction leaves at most three quarters of the error |
| `sync` | `true`. Sync the mount to each solution, then slew to the target again. When `false`, or when the mount cannot or does not accept the sync, the slew target is offset by the measured error instead |
| `positionAngleDeg` | Required for center-and-rotate, [0, 360); rejected by center. East of north, increasing FITS Y |
| `rotationToleranceDeg` | 1; [0.01, 45]. Center-and-rotate only |

When the position angle is off, the rotator is first synced to the measured sky angle and
then moved to the requested angle. If the rotator cannot sync, it moves by the measured
difference instead.

`CenterResult` holds `iterations` (exposures used), the final `errorArcsec`,
`rotationErrorDeg` (center-and-rotate), the final `solution` and `history`. Each history
entry has `attempt` (from 1), `solution`, `errorArcsec`, `rotationErrorDeg`, `correction`
(`none`, `sync` or `offset`) and `solveError` for an exposure that did not solve. If the job
does not converge it fails with a timeout error (`centering did not converge in N attempts
(last error ...)`), and the failure carries the same `history` array. Invalid `target`,
angle, tolerance or attempt values return `422` validation errors that point at the field,
such as `/toleranceArcsec`.

#### Configured file roots

In the daemon configuration, add absolute directories under `[files.roots]`, with one
alias per directory. `GET /files` returns these aliases without disclosing host paths.
The `path` query parameter always takes a slash-separated path relative to the root.

| Endpoint | Scope | Result |
|---|---|---|
| `GET /files/{root}/list` | read | Sorted entries with `after` and `limit` pagination |
| `GET /files/{root}/stat` and `/download` | read | Metadata or streamed file contents |
| `GET /files/{root}/preview`, `/pixels`, `/header` | read | Preview, pixels, or metadata for FITS, XISF, TIFF and camera RAW (RAW needs LibRaw, see below) |
| `PUT /files/{root}/upload` | admin | Stream a file into place, replacing a previous file only after the write succeeds |
| `POST /files/{root}/mkdir` and `/rename` | admin | Create one directory or move an entry within the root |
| `DELETE /files/{root}/entry` | admin | Delete a regular file or empty directory |

Every path is checked twice. Names that are not plain, portable file names are rejected with
`400 invalid-argument`: `..` and `.` components, absolute paths, drive letters, UNC and device
paths, backslashes, alternate data streams (`:`), wildcards, control characters, NUL, Windows
device names (`CON`, `NUL`, `COM1`...), trailing dots or spaces, empty components and names
over 255 bytes. Valid names are then resolved through a directory handle opened on the root,
so symbolic links and junctions that lead outside the root are never followed. Percent escapes
are decoded once by the HTTP layer and the result is matched literally. Root aliases are
case-sensitive. Reading needs `read`; every write needs `admin`.

#### RAW files and LibRaw

Camera RAW files (`dng`, `cr2`, `cr3`, `crw`, `nef`, `nrw`, `arw`, `raf`, `orf`, `rw2`, `pef`,
`srw`, `raw`) are decoded with [LibRaw](https://www.libraw.org/) 0.21 or 0.22. Ferrosky never
ships LibRaw (LGPL-2.1 / CDDL-1.0). It loads a copy that you install, at runtime. Without it,
RAW requests return `501 not-supported` and everything else keeps working.

```toml
[files]
raw_library = 'C:\Tools\LibRaw\bin\libraw.dll'   # absolute path (single quotes keep backslashes literal); optional on Linux and macOS
```

When `raw_library` is not set the daemon looks in these places (a failed lookup is not an error):

| OS | Default search |
|---|---|
| Linux | `libraw_r.so.24`, `libraw_r.so.23`, `libraw_r.so`, `libraw.so.24`, `libraw.so.23`, `libraw.so` through the system loader (`apt install libraw23` or `libraw24`) |
| macOS | `libraw_r.dylib`, `libraw.dylib`, then `/opt/homebrew/lib` and `/usr/local/lib` (`brew install libraw`) |
| Windows | `libraw.dll` in the folder of `ferroskyd.exe`. Otherwise set `raw_library`; use the `bin\libraw.dll` of the official `LibRaw-<version>-Win64.zip` |

Decoded RAW frames are the visible sensor area as unsigned 16-bit samples without white
balance, demosaicing or curves. Monochrome and 2x2 Bayer sensors are supported; Foveon, X-Trans
and three-channel sRAW/mRAW files return `501`. The header lists the camera model (`INSTRUME`),
`BAYERPAT`, `EXPTIME`, `ISOSPEED` and `GAIN` (the ISO), `BLKLEVEL`, `WHTLEVEL`, and the
position of the visible area inside the readout (`VISLEFT`, `VISTOP`, `RAWWIDTH`, `RAWHEIGH`).
Files above 768 MiB are refused.

#### Catalogue and targets

Catalogue data is loaded from memory-mapped packs built by `cargo xtask catalog-packs`.
Catalogue routes need read scope; changing saved targets needs control scope.

| Endpoint | Result |
|---|---|
| `GET /catalog/packs` | Installed packs: `id`, `name`, `license`, `licenseUrl`, `source`, `version`, `attribution` (clients must display it), `modifications`, `distribution`, `sourceSha256`, `localOnly`, `objectCount` |
| `GET /catalog/search` | Objects matching `q` (name, identifier or alias). `q` is required: `422` when empty |
| `GET /catalog/query` | Filtered listing. With `q` it behaves like search; without it, it lists by filter only. `visibleTonight=true` (also for search) keeps the objects that reach `minAltitudeDeg` (default 30) in the dark time of the coming night at the site of the profile, or in its darkest part when it does not get fully dark, and stand above the horizon profile of the site at that moment. `visibleNow=true` asks for the altitude at this moment instead. `minSurfaceBrightness` and `maxSurfaceBrightness` (mag/arcsec², a smaller number is brighter) drop objects without a value; the bundled catalogue knows it for galaxies only |
| `GET /catalog/objects/{id}` | `id`, `name`, `aliases`, `objectType`, J2000 `coordinates`, `magnitude`, `surfaceBrightness` (when known), `sizeArcmin`, `constellation`, and `details` (catalogue-specific shape and cross-identifiers). `404` when unknown |
| `GET /catalog/objects/{id}/visibility` | 24-hour forecast from `at` (default: now) |
| `GET /sky/visibility` | The same forecast for any J2000 position, `raDeg` and `decDeg`; `id` is empty |
| `GET /catalog/export/{layer}` | `{meta, objects}` for the pack whose id is `layer`. `404` when unknown |

`distribution` is the licence tier: `bundled` (may ship in the default bundle), `optional`
(separately installable, never in the default install; ODbL and GPL data) or
`local-build-only` (rights unclear; built locally and never distributed, with `localOnly`
`true`). Every pack keeps its own data licence.

Search and query filters: `limit` (default 50, clamped to 1-500), `pack`, `objectType` and
`constellation` (exact, case-insensitive), `maxMagnitude`, `minSizeArcmin`, `maxSizeArcmin`,
a cone (`raDeg`, `decDeg`, `radiusDeg`, all three together) or a rectangle (`minRaDeg`,
`maxRaDeg`, `minDecDeg`, `maxDecDeg`, all four together). Invalid combinations return `422`.

Visibility uses the active profile's site and horizon points (interpolated around the
azimuth circle). The response has `at`, `end` (24 hours later), `rise`, `transit` and `set`
(the next events inside the window, or null), `moonSeparationDeg` and `curve`: samples every
30 minutes with `altitudeDeg`, `azimuthDeg` and `horizonDeg`. Comet objects use the comet
propagator, so their curve follows the moving position. Objects without coordinates return
`422`.

Saved targets (`GET`/`POST /targets`, `GET`/`PUT`/`DELETE /targets/{id}`) belong to the
active profile. A target has `name`, `raDeg`, `decDeg` (J2000), optional `rotationDeg`,
`notes` and `catalogObjectId`. `POST` returns `201` with the new UUID. Changes emit
`settings.changed` for `/targetFavorites`.

#### Observing night and solar system

`GET /night?at=<timestamp>` (read scope) uses the active profile site; `siteConfigured` is `false` while that is only the example of a new profile. The 24-hour forecast
window starts at local mean solar noon (`windowStart`, `windowEnd`). It returns `sunHorizon`,
`civil`, `nautical` and `astronomical` crossings (`rising` and `falling` UTC times),
`darkWindows` (Sun below -18 degrees, clipped to the window; empty without astronomical
darkness) and `moon` (altitude, azimuth, `illuminationFraction`, rise and set). Configure an
offline IERS table under `[astrometry]` with `iers_file` to use measured or predicted DUT1
when available.

| Endpoint | Result |
|---|---|
| `GET /solar-system/bodies` | Sun, Moon, planets, Pluto and the Galilean moons: apparent topocentric J2000 `coordinates`, `distanceAu`, `magnitude`, `phaseFraction` |
| `GET /solar-system/comets` | Positions from the bundled 1214-comet Minor Planet Center table, independent of the catalogue packs. Query: `q` (substring of name, id or packed designation), `maxMagnitude` (only comets at least this bright), `limit` (default and maximum 1214) |
| `POST /solar-system/comets` | Positions for caller-supplied elements: `{"at":..., "orbits":[{id, perihelionTt, qAu, eccentricity, argumentPerihelionDeg, ascendingNodeDeg, inclinationDeg, absoluteMagnitude?, slope?}]}`, returned in request order |

All three take `at` (query or body) and default to the daemon clock. Comet positions have
`id`, `name` (bundled table only), `coordinates`, `distanceAu`, `heliocentricDistanceAu`
and `magnitude`, which is set only when photometric parameters exist. Positions are
topocentric for the active profile's site.

## 9. Resource tree (sketch)

```
/api/v1
  system/                 info, health, time, logs (+ live WS topic "log"), log-level (PUT, admin)
                          metrics (cpu, memory, disks, temperatures, throttling), capabilities, serial-ports
                          shutdown | restart (daemon, admin); host/shutdown | host/reboot (admin; forbidden with
                          `[security] allow_host_power = false` and with simulated devices)
                          instances/ {name} {name}/start|stop|access; group, group/invitations, group/join (section 12)
  openapi.json asyncapi.json docs
  ws  events
  jobs/ {id}
  prompts/ {id}/answer    remote dialogs/message boxes (manual filter, cover confirm, flat panel, ...)
  coordination/           group state (role, peers + link status, active barrier, holds); requests (POST, GET {id}),
                          requests/{id}/ack (follower), requests/{id} DELETE (initiator cancel); holds (POST/DELETE)
  profiles/ {id} {id}/settings  active  settings/schema
  site                    location + horizon polygon (GET/PUT); gnss sync
  client-data/{clientId}/{key}   server-side KV store for apps (settings sync, UI state), ETag, size-limited
  devices/                summary of all 12 kinds
    {kind}                state; available, rescan, connection (PUT/DELETE), properties (driver-specific)
    camera|guide-camera   config, cooling, warming, abort; live-view
    mount                 slew, sync, park, unpark, home, flip, stop, tracking, park-position, pulse, guide-rates
    focuser               move, halt, temperature-compensation; commands (vendor: clear-stall, reset)
    filter-wheel          select, filters (projection of settings.filters; add/remove via settings PATCH)
    rotator               move, move-mechanical, sync, halt, reverse, backlash
    dome                  shutter/open|close, slew, sync, park, home, stop, following
    flat-device           cover/open|close, light, brightness; heater/positions via properties
    switch                channels/{id} (PUT value)
    weather, safety-monitor  state
  indi/                   servers, drivers (start/stop), devices/{name}/properties (generic browser + set)
  (mDNS/DNS-SD)           advertisement `_ferrosky._tcp` (TXT: apiVersion, tls, instance name)
  imaging/                state, captures (POST job), live-view
  images/ {id} file preview thumbnail pixels stats (bins up to 65536 = exact histogram)
  files/                  sandboxed browser over configured roots only (`[files] roots`): list, stat, download,
                          upload, mkdir, rename, delete (admin); {path}/preview|pixels|header for FITS/XISF/RAW
  platesolve/             solve (job: imageId | file in a root | capture), last
  analysis/               bahtinov (job: imageId), star-metrics; tilt later
  observatory/            center, solve-and-sync, center-and-rotate, meridian-flip
  guider/                 state (one-shot snapshot incl. settle, scale, star-lost diagnosis), connection, start,
                          stop, pause, resume, loop, dither, settle, calibration, lock-position, star (auto-find,
                          crop image), steps?after, frame, history, dark-library, settings (algorithm params),
                          logs/{name}[/sessions/{n}|/file]; coach (GET/POST), coach/skip|cancel|actions|history,
                          coach/hints[/{id}], incidents (GET/DELETE), incidents/mark, incidents/{id} (GET/DELETE),
                          incidents/{id}/kept|archive, incidents/{id}/frames/{frame}/images/{kind}|crops,
                          algorithms, periodic-error (DELETE)
  phd2/                   (PHD2 as guider) server connection, profiles list/select (PHD2 has no RPC to create or delete profiles), equipment connect,
                          algo params, calibration data, star image
  polar-alignment/        sessions, sessions/{id} pause|resume|reference-star|DELETE; adjuster
  autofocus/              runs (job), reports, reports/latest, runs/{id}/steps/{index}/preview|stars
  catalog/                packs (loaded data packs + licences/attribution), search (name / ID / alias: M, NGC, IC,
                          HD, HIP, SAO, GCVS, WR, A66, common names; filters: type, magnitude, size, constellation),
                          objects/{id} (details, cross-ids, shape, magnitudes, image refs), objects/{id}/visibility
                          (altitude curve, rise/transit/set, moon separation, horizon-aware), query (cone/box for
                          renderers), export/{layer} (Celestia Atlas viewer JSON, for apps embedding the JS atlas)
  import/                 nina/preview (what a profile, horizon file or target list would change),
                          nina/apply
  solar-system/           bodies?at= (Sun, Moon, planets, Pluto, Jupiter moons: position, illumination, magnitude),
                          comets?at=&q=&maxMagnitude=&limit= (bundled), POST comets (supplied elements)
  night                   twilight times, dark window, moon for a date/site
  targets/                favourites CRUD (name, coordinates, rotation, notes, catalog object id)
  framing/                fov (from profile or explicit train), mosaic (POST: centre, panels, overlap, rotation ->
                          panel centres; optional create targets / sequence targets), preview (server-side atlas
                          render, feature atlas-render)
  surveys/                sources (allow-listed registry only), {source}/properties, {source}/allsky,
                          {source}/tiles/{order}/{dir}/{npix}.{ext} (cached tile proxy; no arbitrary URLs),
                          downloads (offline survey manager: jobs with progress/cancel/delete)
  landscapes/             list (from data packs + custom), {id}/properties, {id}/tiles/..., custom (job: from panorama)
  sequences/              documents CRUD, templates/, targets/, import/nina
  sequencer/              state (light: status + structureRevision hash), tree (full), load, start (skipValidation),
                          stop, reset, skip, nodes/{id} (GET/PATCH/PUT/DELETE, move, duplicate, enable, reset-status),
                          nodes/{id}/children (POST insert), item-types (catalogue + per-kind field schema),
                          time-providers, target (set from coordinates, favourite or catalogue object)
  flats/                  runs (job; multi-filter list; autoExposure|autoBrightness|sky|trained|trainedDark;
                          dark flats; cover prompts; server-side, survives client disconnect; live ADU in
                          progress and flats.frame), runs/{id} (GET/DELETE), trained-exposures (GET/DELETE),
                          trained-exposures/{id} (DELETE); §9.6
  planetarium/            target, site (Stellarium, CdC, TheSkyX, HNSKY, C2A)
  livestack/              sessions, stacks/{target}/{filter}/(preview|pixels|info), rgb, calibration masters
  scheduler/              status, projects, priorities, preview, saved plans, pin and skip; §13
  plugins/                list, catalog, install, {id} (update, rollback, enable, disable, start, stop, logs, ui),
                          {id}/api/... (the plugin's own routes); §22
  notifications/          channels (ntfy/Pushover/Discord/webhook/email), test, night reports
  mcp (outside /api/v1: /mcp)
  /  (outside /api/v1)    the optional web client, switched at `system/web` (section 2.1)
```

### 9.1 What the API leaves out

- no open HTTP proxy;
- no state-changing `GET` requests: every mutation is `POST`/`PUT`/`PATCH`/`DELETE`;
- no always-200 responses or errors hidden in the body.

### 9.2 Platform resources

| Method and path | Scope | Result |
|---|---|---|
| `GET /client-data/{clientId}/{key}` | `read` | `200`, the stored JSON and an `ETag` |
| `PUT /client-data/{clientId}/{key}` | `control` | `200`, the stored JSON and a new `ETag` |
| `DELETE /client-data/{clientId}/{key}` | `control` | `204` |
| `GET /site` | `read` | `200`, the active profile's site and an `ETag` |
| `PUT /site` | `admin` | `200`, the updated site and an `ETag` |

Client data is isolated per instance and client ID. IDs and keys are 1–64 ASCII characters,
start with a letter or digit, and allow dots, underscores and hyphens. Client IDs use lowercase
letters. Keys are case-sensitive. Each value can be any JSON, including `null`, up to 64 KiB
in compact form. Each client can store up to 256 keys and 1 MiB of compact JSON values in total.
Unknown keys return 404 and quota violations return 422.

`PUT` and `DELETE` accept `If-Match`. A matching tag or `*` requires an existing value. A stale
precondition returns 412 and leaves the data unchanged.

The site response uses the profile settings shape with `name`, `latitudeDeg`, `longitudeDeg`,
`elevationM` and `horizon` (points containing `azimuthDeg` and `altitudeDeg`). `PUT /site`
replaces the active profile's site. Omitted fields use the same defaults as profile settings.
`If-Match` takes the tag returned by `/site`. Tags are scoped to the profile, so changing the
active profile invalidates a tag from the previous profile. Successful changes publish the
existing `settings.changed` event with pointers under `/site`.

### Platform queries

| Path | Scope | Response |
|---|---|---|
| GET `/system/metrics` | read | CPU load of the daemon and the host, daemon memory, total and available host memory, the folder and free space for images (`images.source`: `profile`, `drive` for an attached USB drive, or `default`; `images.missing`: the folder of the profile that cannot be used now), and available disk and temperature readings |
| GET `/system/capabilities` | read | Enabled equipment backends, TLS and mDNS settings, support for metrics and serial enumeration, and `hostPower`: whether an admin can restart and shut down the computer |
| GET `/system/serial-ports` | read | Latest scan time and interface names, connection types and available USB identifiers |

Metrics refresh every two seconds. CPU usage needs two samples and can exceed 100% when
the daemon uses several logical CPUs. Disk capacities and temperature readings refresh
every 30 seconds and carry a separate sample time. Serial enumeration refreshes every 15 seconds.
An empty serial list means the scan found no interfaces. Unavailable readings and scans
are omitted.

### 9.3 Polar alignment

| Method and path | Scope | Result |
|---|---|---|
| `POST /polar-alignment/sessions` | `control` | `201` with the session and a `Location` header, or `409` when another session is active |
| `GET /polar-alignment/sessions/active` | `read` | `200` with the session that runs, whoever started it; `404` with the reason `polar-session-none` otherwise |
| `GET /polar-alignment/sessions/{id}` | `read` | `200` with the current step, progress, latest measurement and frame, and terminal result when available |
| `POST /polar-alignment/sessions/{id}/pause` | `control` | `204` after requesting a pause |
| `POST /polar-alignment/sessions/{id}/resume` | `control` | `204` after resuming |
| `POST /polar-alignment/sessions/{id}/reference-star` | `control` | `204` after submitting an image position as `{"x":120,"y":240}` |
| `DELETE /polar-alignment/sessions/{id}` | `control` | `204` after requesting cancellation |

Connect the imaging camera and configure a plate solver before starting. Send `{}` to use the
current pointing and default acquisition settings, or supply
`exposureS`, camera overrides, an optional `start` with `altitudeDeg` and `azimuthDeg`, or
alignment options such as `toleranceArcmin`. Automatic sessions use a stationary, unparked
equatorial mount to rotate the RA axis between the three reference observations. Set `manualMode`
to rotate the RA axis yourself.

Subscribe to `polar.step`, `polar.progress`, `polar.measurement`, `polar.frame`, and
`polar.ended` to follow the session. Each event carries `sessionId`. Measurements report signed
altitude and azimuth errors and total error in arcminutes, together with the signed errors of
the initial three-point solve (`initialAzimuthErrorArcmin`, `initialAltitudeErrorArcmin`,
`initialTotalErrorArcmin`, absent from older daemons), `northern` and the time `at`. When the profile knows
what a turn of a knob does (`telescope.azimuthKnobArcminPerTurn`, `azimuthKnobClockwise` and the same for
altitude), `azimuthTurns` and `altitudeTurns` give the clockwise turns that correct the error. A positive altitude error
asks for a move down in the northern hemisphere and up in the southern one; a positive azimuth
error asks for a move left (west in the north, east in the south), a negative one for a move
right; a client words the direction from the sign and `northern`. Use a frame's `imageId` with
`GET /images/{id}/preview` and draw its overlay in image coordinates when available: the overlay
holds the reference star, the correction points and, when a plate solution is known,
`arcsecPerPx`, the mean image scale for drawing rings of a fixed angular size around the target.
Without `start` a session begins from the current mount position: Polaris does not have to be
visible, any clear part of the sky works.

`method` chooses how the axis is found:

- `threePoint` (default): three observations anywhere in the sky, as described above.
- `pole`: the camera looks at the pole. Two observations with one turn of the RA axis between them give
  the axis, then the live error starts; the step `measuring3` does not occur. `raStepDeg` is 90 when absent
  and must be at least 20 in either direction (`422`). With `manualMode` the turn counts once it has reached
  80 % of `raStepDeg` and two pictures in a row show the same orientation.

Everything else (pause, reference star, automatic finish, motors, knob turns) is the same for both, and
the `estimation` of the measurements is `pole`. The pole method compares how the camera stands over the
ground, so any turn of the RA axis between and after the observations drops out: tracking may be sidereal,
lunar, solar, King or off, and may change during the session. The declination axis must rest: no declination
drift rate, no dual-axis tracking and no guiding. A session stops guiding at its start.

The session ends with `failed`, `error` and `errorReason` (with `errorReasonArgs`) when the field is more
than 10 degrees from the pole, both pictures show the same field, the turn was under 20 degrees, or the camera
turned about a direction more than 20 degrees from the pole. When the camera turned more than 8 degrees more
or less than the mount was told to, measurements carry `turnMismatchDeg`: the camera or the tube has moved
against the mount, and the errors are not reliable. With `manualMode` nobody knows the turn, so this cannot
be noticed; the same holds for a small sag of the camera.

#### Motorized adjuster

One adjuster per profile turns the azimuth and altitude axis of the mount base: Avalon UPA
(`avalonUpa`), OAPA (`oapa`), MLAstro RPA (`mlastroRpa`), AAPA (`aapa`), another program (`external`, see
[below](#another-program-moves-the-axes-m15)), or `simulator` in a daemon with simulated devices.

| Method and path | Scope | Result |
|---|---|---|
| `GET /polar-alignment/adjuster` | `read` | `200` with the configuration, connection, identity, capabilities, state, settings in force, running `operation`, `lastError` and the kinds to choose from (`available`); also without a configured adjuster |
| `PUT /polar-alignment/adjuster` | `admin` | `200` with the same body after saving `kind`, `address`, `automatic` and `settings` in the profile and, while connected, in the controller |
| `POST /polar-alignment/adjuster/connect` | `control` | Job `polarAdjuster.connect`; moves nothing |
| `POST /polar-alignment/adjuster/disconnect` | `control` | `200` after stopping the axes and closing the connection |
| `POST /polar-alignment/adjuster/move` | `control` | Job `polarAdjuster.move` for `{"axis":"azimuth","arcmin":-5}` |
| `POST /polar-alignment/adjuster/stop` | `control` | `200` once both axes rest; `502` (`polar-adjuster-stop-failed`) when one may still move |
| `POST /polar-alignment/adjuster/home` | `control` | `200` after storing the present position as home, until the connection ends |
| `POST /polar-alignment/adjuster/home/go` | `control` | Job `polarAdjuster.home` |
| `POST /polar-alignment/adjuster/calibrate` | `control` | Job `polarAdjuster.calibrate`; `exposureS`, `binning`, `gain`, `offset` are optional, for AAPA also `axis` and `steps` |

`address` is a serial port (`GET /system/serial-ports`), or `host` or `host:port` for the kinds with
`network` in `available`. An empty address means `defaultAddress` where the kind has one. Kind and
address cannot change while the adjuster is connected. The settings in the answer are the ones in
force: limits are applied, and connecting can take values over from the device (the speed level of
an MLAstro RPA, the microsteps of an AAPA). On AAPA `stepsPerUnit` follows from the gear and is
read-only. A `settings.oapa.moveCapArcmin` above `moveCapConfirmAboveArcmin` needs
`confirmMoveCap: true`.

`capabilities.calibration` says what a calibration measures: `axes` (OAPA: steps per arcminute and
backlash of both axes) or `gearRatio` (AAPA: the ratio of `axis`, or of both). The telescope has to
point north or south, away from the zenith. While `gearRatioMissing` names an axis, its moves have
the wrong length and alignments do not use the motors. The AAPA result lists for each axis whether
the `reversed` setting fits the observed direction (`reversedFits`); it is not changed.

A session uses a connected adjuster when `automatic` of the profile says so; `automatic` in the
start request overrides that for one session, and `true` without a connected adjuster is refused.
After every live measurement the motors correct before the next image is taken. Each step is
published as `polar.adjusterStep` and kept as `adjuster` in the session: `outcome` is `started`,
`moved` (with `azimuthArcmin` and `altitudeArcmin` where known), `held`, `skipped`, `failed`,
`stopped` or `finished`; `reason` is `within-tolerance`, `no-useful-move`, `unstable`,
`near-east-west` or an error id. `automatic: false` in the step means that the motors dropped out:
the session goes on and the operator turns the knobs; pausing and resuming tries the motors again.
A pause stops the axes before it is reported, and leaves them to hand moves.

One operation moves the axes at a time. Hand moves, home and calibration are refused while a
session drives the motors (`polar-adjuster-session-active`), while guiding runs and while another
job uses the mount. `POST /observatory/stop`, securing the observatory, disconnecting, a profile
switch and the end of the daemon stop the axes too. `polar.adjuster` carries the body of the `GET`
after every change.

#### Another program moves the axes

With the kind `external` Ferrosky measures and a program, the controller, moves the axes with a driver of its
own. The kind has no address and no settings. It counts as connected while a controller is announced, alive
and `ready`; nobody has to connect it. Connecting without one is refused with the reason, and hand moves, home and calibration
answer `501` with `polar-adjuster-external`: they belong to the other program.

| Method and path | Scope | Result |
|---|---|---|
| `PUT /polar-alignment/adjuster/controller` | `control` | Announce the controller and show a sign of life with `{"name":"My rig","ready":true,"detail":"idle"}`: `200` with the orders. `409` (`polar-controller-taken`) while another one is there |
| `POST /polar-alignment/adjuster/controller/answer` | `control` | Answer a request with `{"requestId":"...","outcome":"moved"}`: `200` with the orders. `409` (`polar-controller-request-closed`) when it is no longer open; the same answer again is fine |
| `DELETE /polar-alignment/adjuster/controller` | `control` | `204` after signing off. Do so only when the axes rest |

The orders are also the payload of the event `polar.controllerRequest`, which is sent at every change:

- `request`: the error to correct, or `null`. It has an `id`, the `sessionId`, `azimuthErrorArcmin` and
  `altitudeErrorArcmin` with the signs of `polar.measurement`, `toleranceArcmin`, `northern`, `sampleIndex` and
  a `deadline` 10 minutes ahead.
- `stop`: stop both axes at once.
- `selected`: the active profile uses the kind `external`. A controller may announce itself without it.
- `heartbeatS` (5), `silenceS` (15) and `stopS` (5): the times below.

A controller works like this:

1. Send the `PUT` at least every 5 seconds, also during a move, and read the orders. The event only makes it
   faster. Keep `ready` true while the axes move.
2. On a `request`, turn the axes against the error and answer when they rest: `moved` (with `azimuthArcmin` and
   `altitudeArcmin` if known), `held` when no move is useful, or `failed` with a `detail` for the user. Ferrosky
   takes the next picture after the answer, so no picture is taken during a move. `failed` ends the use of
   the motors; the session goes on by hand.
3. On `stop: true`, stop both axes, then repeat the `PUT` with `stopped: true` until `stop` is false. A
   `stopped` that was sent before the controller could know of the stop does not count.

A stop comes from `POST /polar-alignment/adjuster/stop`, a pause or the end of the session, `POST
/observatory/stop`, securing the observatory, a profile switch and the end of the daemon. It withdraws the request.
Without a confirmation within 5 seconds the caller gets `polar-controller-stop-unconfirmed`.

After 15 seconds of silence the controller counts as gone. An open request then ends as `failed` with
`polar-controller-silent`, which says that an axis may still be moving, and the session goes on by hand. A
controller that comes back under the same name first gets `stop: true`; pausing and resuming the session uses it
again. This is not the external correction contract of the N.I.N.A. plugin TPPA, and programs written for that
one do not work here: there a lost controller ends the alignment, and requests travel over its message
broker.

### 9.4 Equipment setup

| Method and path | Scope | Result |
|---|---|---|
| `GET /devices/usb` | `read` | USB inventory on the daemon host with installed and suggested driver candidates |
| `GET /devices/alpaca/hosts` | `read` | The active profile's explicit Alpaca servers |
| `PUT /devices/alpaca/hosts` | `admin` | Store explicit Alpaca servers for the specified active profile |
| `POST /profiles/active/equipment/connect` | `control` | Connect saved slots in dependency order and report a job. The error of a failed job has the device it stopped at in `slot`, for example `filterwheel` |
| `POST /profiles/active/equipment/disconnect` | `control` | Disconnect the rig in reverse dependency order and report a job |
| `GET /indi/drivers` | `read` | Installed and described drivers, those of other makers too: family, manufacturer, version, all `models`, whether the program is installed, `suggestedFor` with the attached USB devices that need it, `possibleFor` with attached serial adapters it may belong to (the user has to choose), and `package` with the package of the distribution when it is known and missing |
| `GET /indi/server` | `read` | Configured endpoint, active session and managed server support; `setup` says whether `indiserver` is installed, how to install it, whether another server answers on port 7624, which running drivers found no device (`silentDrivers`) and which settings fit |
| `PUT /indi/server` | `admin` | Save the endpoint, the drivers and optional serial `ports` per driver in the active profile |
| `POST /indi/server/start` | `control` | Open the saved endpoint |
| `POST /indi/server/stop` | `control` | Disconnect INDI slots and close the session |
| `POST /indi/server/restart` | `control` | Close the current session and apply the saved settings |

Remote mode takes a host and TCP port. Managed mode starts a private Linux server on IPv4
loopback and accepts driver IDs from the daemon host's installed INDI catalogue. A profile can
save an endpoint without changing the open session. Restart applies the new settings. Start,
stop and restart return the resulting session state and fail with a resource conflict if
another job holds the equipment. After opening a session, rescan the desired equipment kinds
to find the connected server's devices.

The device chooser groups available descriptors by their `backend` field and displays their
`claimedBy` owner when present. Use the per-slot rescan after adding an Alpaca host. The
USB inventory updates independently of installed drivers. Subscribe to `device.usbChanged`
and fetch `/devices/usb` again to refresh it. The profile connect job starts a saved INDI
endpoint when the profile contains INDI selections.

#### Moving from N.I.N.A.

`POST /import/nina/preview` and `POST /import/nina/apply` (both `control`) take the same body:
`{fileName, content, profileName?, overwrite?}`, the text of the file (at most 2 MiB, XML with a
document type declaration is refused). The kind is read from the content: a `*.profile`, a horizon
file (`.hrz` text or `.hpts`), a target set or simple-sequencer XML, or a CSV target list
(Telescopius or `name, ra, dec` columns). The preview answers with `kind`, `lines` (each with a
stable `field`, `status` `take`, `replace`, `keep` or `skip` and a stable `reason`), the free
`profileName` and, for sequencer XML, a `sequence` that is not loaded or saved. Apply creates a
new profile (never changing one, devices left unselected, trained flats that fit any camera of
that profile until it is trained), sets the horizon of the active profile, or saves targets in the
active profile. An existing horizon or a target of the same name stays unless `overwrite` is true.
Errors have the reason `nina-import-too-large`, `-unreadable` or `-unknown-format`.

### 9.5 Sequences

`/sequences`, `/sequences/templates` and `/sequences/targets` manage separate daemon-side
collections. Create or replace an entry with `{name, data}`. Saved sequence and template data
uses the `ferrosky.sequence` version 1 document. `POST /sequences/import/nina` accepts a
N.I.N.A. JSON document and returns `{document, report}` for review before saving or running.

`/sequences/plans` stores reusable exposure-plan presets the same way (list, get with `ETag`,
create, replace and delete with `If-Match`). Their `data` is an exposure plan `{rows}`; each
row is `{filter?, exposureS, count, gain?, offset?, binning?}` with 1 to 64 rows, exposures in
(0, 3600] s and counts 1 to 10000. Other data is rejected with 422 at `/data`.

Every stored entry carries `builtIn`. `GET /sequences/templates` also lists the templates
shipped with the daemon ("Single target, LRGB, park at end", "Narrowband SHO with autofocus
and flip", "Calibration flats and darks at end") with fixed IDs and `builtIn: true`. They can
be read, loaded and linked like saved templates; PUT and DELETE answer 409 `invalid-state`.
Save a copy with `POST /sequences/templates` to change one. Their target has no position, so
the start check asks for one until it is set, for example with `PUT /sequencer/target`.

`POST /sequences/build` turns `{targets, options}` into an ordinary native document without
loading or saving it (read scope). A target is `{name, coordinates?: {raDeg, decDeg},
rotationDeg?, plan: {rows}}` with J2000 coordinates. `options` (all optional): `acquisition` (`center` default,
`slew`, `none`), `solveExposureS`, `autofocus {atTargetStart, afterExposures,
afterFilterChange, afterMinutes, afterTemperatureChangeC, afterHfrIncreasePercent}`,
`meridianFlip`, `ditherEvery`, `startGuiding`, `cooling {targetC, durationS?}`,
`unparkAtStart` (default `true`), `parkAtEnd`, `warmAtEnd` and `calibration {flats: [{filter?,
count, gain?, offset?, binning?}], darks: [rows], darksMatchingLights}`. The output uses only
registry types: a `container.root` with start area (cooling, unpark), one
`container.deepSkyObject` per target (acquisition, autofocus, guiding, one
`imaging.takeManyExposures` per row; flip, autofocus, dither and, with guiding,
`trigger.restoreGuiding` as triggers) and an end area
(stop guiding, park, flats, darks, warm). A field out of range answers 422 with its JSON
pointer in the spec. Rust clients can call `ferrosky_sequencer::build::build` offline.
The root carries `trigger.reconnect` (`kind: "all"`) and `trigger.reconnectOnDownloadFailure`,
and light rows have `attempts: 2`, so a lost device does not end the night.

`POST /sequencer/load` accepts the native document or, as `{id}`, the ID of a saved sequence or
of a template.
`GET /sequencer/tree` returns the full editable definition. `GET /sequencer/nodes` returns the current
status of every step, so that a client that joins late does not depend on the journal. `GET /sequencer/state` returns
the current run status, failure if any, and `structureRevision`. Responses containing
editable definitions include an `ETag`. Send its quoted value with `If-Match` on a
later edit to avoid overwriting concurrent changes.

`POST /sequencer/start` returns a daemon job. Run and node status changes are published as
`sequence.state` and `sequence.node`. `sequence.changed` (`structureRevision`) reports that a
sequence was loaded or edited, also by another client. `sequence.warning` (`kind`, `message`) reports what does not stop the run:
`autofocusRepeated` (failed twice in a row and every fifth time), `recenterFailed` (after a meridian flip), `diskLow` and `domeReopened`. Skipping an active node or stopping the run cancels
its participant jobs. A node uses the parameters it received when it started. Tree edits
are visible to nodes that have yet to start. An empty tree can be edited before saving.

`PUT /sequencer/nodes/{id}` replaces a node and everything inside it in one edit. The node
keeps its ID and position; descendants keep the IDs in the request, so steps that did not
change stay the same nodes. The sequence root cannot be replaced. The GUI uses it to point an
existing target block at another object together with its rotation step.

`errorBehavior` can continue the current block, skip the rest of the block, abort the
run or use `skipToEnd`. Sequences from `POST /sequences/build` continue after a failed
autofocus at the start of a target and after a failed target that is not the last one.

Item types with `traits.repeats` (`imaging.takeExposure`, `imaging.takeManyExposures` and
`imaging.takeSubframeExposure`) run one exposure at a time, as in N.I.N.A.:
- Flip, dither, autofocus and all other triggers are evaluated around every exposure.
- The `detail` of the running node is its position, for example `3/40`.
- `attempts` counts per exposure. With `errorBehavior: continue`, a failed exposure is followed
  by the next one.
- Every exposure is a capture job of its own.

**Failures and the end area:**
- After any failure outside the end area, including `abort` and `skipToEnd`, the root end
  area still runs (park, warm, close), and the run still reports the original failure.
- Only a user Stop skips the end area, as in N.I.N.A.
- `skipToEnd` raised inside the end area continues with the rest of the end area.
- A failing trigger is marked Failed on its node, and the item continues.
- A trigger whose item type has `traits.critical` instead ends acquisition and moves to the
  end area. This applies to Trigger on Unsafe and both meridian-flip triggers.

While a run is active, a tree edit is validated like a start. An invalid edit returns 422 and
leaves the definition and the run unchanged. `sequence.node` events may carry a `detail` text,
for example "waiting for safe conditions".

`trigger.triggerOnUnsafe` waits for safe conditions for at most `maxWaitS`. The default is
7200 s, and values up to 86400 s are allowed. When the limit is reached, the run goes to the
end area. A safety monitor that stops reporting during the run counts as unsafe. The message
box instruction defaults to Continue and does not stop an unattended run.

Flats:
- Only `flatDevice.skyFlat` requires a safe safety monitor.
- Panel and dark flats run while conditions are unsafe. They leave the flat cover closed and
  report this in the job result's `warnings`.
- A profile switch that fails reports `failedSlots` and `connectedSlots`, or
  `disconnectedSlots`, in the job outcome details.

Profile `settings.dome` (optional):

| Field | Meaning |
|---|---|
| `radiusMm` | Dome sphere radius, 1 to 100 000. Required. |
| `mountNorthMm`, `mountEastMm`, `mountUpMm` | Position of the mount-axes intersection relative to the dome centre. Positive is north, east and up; north stays north in the southern hemisphere. |
| `gemAxisMm` | Distance from the RA/Dec axes intersection to the optical axis. German equatorial mounts only; 0 otherwise. |
| `decOffsetMm` | Horizontal offset from a fork mount's declination axis, positive to the right. |
| `lateralAxisMm` | Side-by-side saddle offset, positive to the right. |
| `azimuthToleranceDeg` | 0.001 to 30, default 2. |
| `syncTimeoutS` | 1 to 900, default 120. |

Every offset must lie within ±`radiusMm`. Without this section, dome following is refused for
real devices; the simulator assumes a centred 1 m dome.

`settings.domeSafety` holds the [dome interlocks](#dome-interlocks); a roll-off roof needs no
`settings.dome` for them.

`GET /sequencer/item-types` provides category, parameters, execution availability and
`traits` for each type. The traits are `container`, `triggerRank`, `stages`, `customSource`,
`meridianFlip`, `critical`, `inheritsTarget` and `inheritsTargetName`. The engine reads its
behaviour from these traits, so plugin item types can declare it the same way.
For editor palettes each type also has `group` (the kind's namespace, such as `imaging`),
`groupName` (its display name, such as "Imaging") and `expressionParams` (top-level parameters
that accept an expression object). The registry derives them on registration, also for
plugin types.
For supported numeric parameters, `{"expr":"..."}` evaluates against a live symbol context.
The catalogue marks recognized types whose runtime support is pending.

| Expression symbols | Measurement |
|---|---|
| `camera.temperatureC`, `mount.raDeg`, `mount.decDeg`, `guider.rmsArcsec`, `safety.safe` | Latest device readings. Mount coordinates use J2000. |
| `image.mean`, `image.median`, `image.stdev`, `image.mad`, `image.min`, `image.max` | Pixel statistics in native sample units from the latest capture. |
| `image.starCount`, `image.hfrPx`, `image.fwhmPx`, `image.eccentricity` | Detected stars and median star measurements from the latest light or snapshot capture. |
| `astro.sunAltDeg`, `astro.sunAzDeg`, `astro.moonAltDeg`, `astro.moonAzDeg` | Geometric altitude and azimuth at the active site, in degrees. |
| `astro.moonIlluminationFraction`, `astro.localSiderealTimeDeg` | Illuminated Moon fraction in [0, 1] and apparent local sidereal angle in degrees. |
| `site.latitudeDeg`, `site.longitudeDeg`, `site.elevationM` | Active profile's geodetic observing location, with east-positive longitude. |

Image analysis runs after frame registration. A symbol is undefined until its measurement
exists for the latest capture. Use `Defined('image.hfrPx')` to guard an expression that
needs a star measurement. Sky symbols use a single sample of the daemon clock per evaluation.

`variable.constant`, `variable.globalConstant`, `variable.variable`,
`variable.globalVariable` and `variable.resetVariable` take `{name, expression}`.
Names are case-sensitive ASCII identifiers. A local declaration is visible in its
containing container and its descendants. The nearest local declaration shadows names
in outer scopes, including global declarations. Constants resolve on reference and can
refer to other constants. A variable receives its initial value when its declaration runs,
and `resetVariable` can assign only to an initialized variable. Each run starts with
fresh values and rebuilds the declaration and scope index.

`variable.resetVariableToDate` takes `{name, provider, hours, minutes, seconds}`.
The `localTime` provider sets an initialized variable to Unix seconds for the specified
time on the daemon's current local date. N.I.N.A. imports preserve other date providers
in the conversion report for review.

#### Time and observing conditions

`GET /sequencer/time-providers` lists the daemon's local clock, UTC, sunrise,
sunset, and civil, nautical and astronomical dawn and dusk. Both
`utility.waitForTime` and `condition.time` accept `time` in `HH:MM` or `HH:MM:SS` form,
an optional `provider` of `local` or `utc`, and an optional `rolloverTime` in the same
format. The defaults are local time and noon. The rollover divides consecutive observing
nights so that a morning deadline can follow an evening start through midnight. An
already-passed time in the same observing night completes a wait immediately.

For a solar event, set `provider` to its provider ID, such as `nauticalDawn`,
and optionally set the signed `offsetMinutes`. For example, an offset of
`-15` sets the deadline 15 minutes before the event. The daemon uses the
active site's coordinates and the observing night at container entry. The
observing night runs from local mean noon at the site's longitude to the next
local mean noon, computed in UTC, so the result does not depend on the
daemon's time zone. If the chosen event does not occur that night (polar day
or polar night), the step logs a warning and uses an edge of the night: the
start of the night when the Sun stays past the event's altitude in the event's
direction (for example dawn under the midnight Sun), otherwise the end of the
night (for example dusk under the midnight Sun). A wait then completes
immediately or lasts until the night ends; a condition ends immediately or
holds for the whole night. N.I.N.A. instead rejects such an item during
validation.

`utility.wait` sleeps for `durationS`. `utility.waitUntil` evaluates its `expression`
immediately and then every five seconds until it is true. It resolves variables in
the instruction's scope. `condition.timeSpan` allows a container to run for
`durationS` from entry using elapsed time. `condition.time` stops a running container
at its wall-clock deadline. Both deadlines are checked by the container watchdog
while children run, including long instructions. Waits can be cancelled by skipping
the item or stopping the run.

`utility.externalScript` selects a daemon-registered program by `commandId`.
The operator configures its absolute executable path and fixed arguments under
`[sequence_commands.<id>]`. The registry is empty by default. Import preserves
N.I.N.A. script fields in the conversion report so the operator can select a
registered program. An exit status other than zero fails the step.

`autofocus.runAutofocus` runs the main camera and focuser using the active
profile. Its overrides match the body of `POST /autofocus/runs`.
Autofocus triggers can use completed light-frame counts, filter changes or
the trend in light-frame half-flux radius. `trigger.restoreGuiding` checks
guiding before a light frame and starts or resumes it when needed.

`trigger.reconnect` connects a device again after its connection was lost. `kind` names one
device kind, or `all` for every device of the profile. It is evaluated before each item and after
a failed one.
- A device that a client disconnected on purpose stays disconnected.
- Each lost device gets up to three attempts of at most 60 s.
- A camera gets its cooling target and dew heater back.
- A mount is unparked when the driver comes back parked, tracks again and is centered on the
  target, unless the next item moves the mount itself. A failed attempt is repeated before the
  next two items; an attempt made while the camera is still away does not count.

`trigger.reconnectOnDownloadFailure` does the same for the camera of a failed exposure.

`trigger.meridianFlip` protects a German equatorial mount near upper transit.
It is evaluated before every enabled item while the mount tracks, except before an item
that starts by slewing the mount itself (slew, home, park, center). Hour angles
are in degrees, normalized to `[-180, 180)`: negative east of the meridian
(before transit), positive west of it (after transit). The window is set in
sidereal minutes after transit by `earliestMinutesAfterMeridian` and
`latestMinutesAfterMeridian`, both in `[0, 60]` with earliest ≤ latest. Both are
required for a physical mount; the simulator defaults to 5 and 10 minutes. A limit missing on
the trigger comes from the profile (`telescope.flipEarliestMinutes` and
`telescope.flipLatestMinutes`, unset by default), so wizard and scheduler runs need it once.
Set `telescope.pierSideReversed` for a driver that reports `east` while it points east;
without it, a target that is already west of the meridian ends the run as a missed window.

| Parameter | Meaning |
|---|---|
| `postTransitSide` | Optional `east` or `west`: the pier side the mount must report after the flip. |
| `settleSeconds` | Pause after the flip, `[0, 300]`. Default 30, or 0 on the simulator. |
| `recenter` | Plate-solve and center after a flip. Default `true`, as in N.I.N.A. |
| `target` | J2000 recenter target. Default: the enclosing deep-sky target when the runtime supplies it, otherwise the mount's J2000 position before the flip. |
| `capture` | Live-view request for the recenter exposure. Default: main camera, 2 s. |

Without `postTransitSide` the daemon derives the post-transit side. It takes the
opposite of the pier side the mount reported while the target was at least
15 sidereal minutes before transit; the daemon remembers that observation per
mount device for the life of the process. Before any such observation it uses
the backend convention: ASCOM, Alpaca and INDI report `east` for the normal
pointing state west of the meridian, so the post-transit side is `east`; the
Ferrosky simulator reports `west`. Set `postTransitSide` for a mount that
changes side before transit or reports its side in another convention.

Before an item, the trigger flips when the hour angle is inside the window. A
capture (any frame type and either camera, since the mount keeps tracking)
reserves its duration: if it would end after the latest flip time, the trigger
waits for the window and flips first. A row of exposures is checked one exposure
at a time. A single reservation can last at most six hours. Other items reserve no time and
are protected only when the window is already open before they start. If an
item runs past the latest flip time, the next evaluation stops tracking and
fails the item. The trigger checks available safety data before moving the
mount and verifies the resulting pier side. Tracking is stopped only when the
pier-side change itself fails or conditions become unsafe; a failure after a
completed flip leaves the mount tracking. After the flip the trigger recenters
(best effort: a failed solve is logged and the run continues) and then restarts
guiding when it was active before the flip, unless conditions are unsafe or the
mount no longer tracks.

The simple flip also takes three settings of the profile; `trigger.programmableMeridianFlip` does
not, because its own steps decide:

- `telescope.flipPauseMinutes` (0 to 60, default 0): the mount stops tracking this many minutes
  before the meridian and waits for the window, for a mount that must not track up to the meridian.
  An exposure that would run into the pause is not started. Tracking starts again for the flip. A
  run that is stopped during the pause leaves the mount stopped.
- `telescope.flipAutofocus` (default `false`): run an autofocus after the flip, before recentering.
  A failed one is logged and the run continues.
- `telescope.flipRotateImage` (default `false`): clients show pictures taken on the new pier side
  turned by half a turn, so that they match those before the flip. Their `viewRotated` is `true`.
  The files and the preview data stay as taken.

`trigger.centerAfterDrift` restarts guiding after its centering attempt
whether or not the centering succeeded.

`utility.waitForAltitude` and `condition.altitude` accept `altitudeDeg` and an
optional equatorial `target`. Omitting `target` uses the nearest enclosing deep-sky
target. The wait defaults to `gte`. The condition without an explicit comparison
allows the container to continue while the target is rising or at or above the
specified altitude. `utility.waitUntilAboveHorizon` and `condition.aboveHorizon`
compare against the active site's horizon profile plus an optional
`offsetDeg`. An empty profile uses the geometric horizon.

`utility.waitForSunAltitude`, `utility.waitForMoonAltitude`,
`condition.sunAltitude` and `condition.moonAltitude` take `altitudeDeg` and
`comparison`. `condition.moonIllumination` takes `illuminationFraction` in
`[0, 1]` and `comparison`. The comparison is one of `lt`, `lte`, `gt` or `gte`.
It describes when a wait completes or a condition continues. Sky positions use
the daemon clock and active profile site. Astronomical waits sample once per second.

For a selected N.I.N.A. solar event or meridian provider, choose a fixed clock time
before running. A child can start shortly before a deadline and be cancelled by the
watchdog when the deadline passes.

#### Continue after a restart of the daemon

A running sequence stores its definition and progress in `sequence-run.json` in the data directory:
at the start, after changes at most every 30 s, every 10 minutes during a long item, and when the
daemon stops. After a crash at most the last 30 s of progress are missing, so an item or frame can
run twice. The file is deleted when the run finishes, fails or is stopped by a client. A stop of the
daemon and a crash leave it.

| Method Path | Scope | Notes |
|---|---|---|
| GET `/sequencer/advice` | read | Likely mistakes in the loaded sequence, `[{node, kind}]`. They do not keep it from starting. `kind`: `lights-before-slew`, `endless-loop`, `autofocus-every-light`, `no-meridian-flip`, `flip-without-window`, `dome-closes-over-mount` |
| GET `/sequencer/resume` | read | `{offer: null}` or the interrupted run: `startedAt`, `savedAt`, `earlierNight`, `done` and `total` items, `next` (`id`, `kind`, `completed`, `count?`), `targetName?`, `movesMount`, `needsAdmin`, `jobId?` while it is being continued and `error?` of the last attempt |
| POST `/sequencer/resume` | control | 202 `sequence.run` `Job` (`Prefer: wait`); 404 `sequence-resume-none`; 409 `sequence-running`, `sequence-resume-profile`. Needs admin when the sequence switches profiles |
| DELETE `/sequencer/resume` | control | 204: forget the run |

- **Nothing moves by itself.** After a start the daemon connects nothing and starts nothing; it only
  offers the run. `sequence.state` tells clients to read the offer again.
- **Continuing** connects the devices of the run, waits for a safe reading of its safety monitor,
  restores cooling, lets the dome follow again, slews to the target, centers it (best effort), starts
  guiding if it ran and goes on with the interrupted item. A step that fails ends the job with a
  reason, and the offer stays: `sequence-resume-device`, `-unsafe`, `-dome`, `-dome-closed`, `-parked`,
  `-target-set`, `-slew`, `-guiding`. The dome shutter is not opened and a parked mount is never
  unparked: that needs a person or a step of the sequence.
- **What goes on:** done items stay done, loops keep their iteration and running time (without the
  time the daemon was off), an item with a count takes the remaining repetitions, and variables keep
  their values. The interrupted item starts from its beginning, plugin items and autofocus included.
  The steps of a trigger and the counters of triggers (such as "after 10 exposures") start again, and
  a night scheduler decides anew.
- The mount is not moved when the next item moves it itself, when only the end area is left, when it
  did not track, and on a follower. A run that had failed goes on in its end area, also under
  unsafe conditions, and then reports its failure.
- **Another night:** a run stored before the last local noon has `earlierNight: true`. After 7 days
  it is not offered any more. The file stays until the next run replaces it, because a computer
  without a clock battery can start with a wrong time.
- A damaged file is renamed to `sequence-run.damaged` and logged. It never keeps the daemon from starting.
- In a group each instance has its own offer. Continuing on the leader does not start the followers.

### 9.6 Flats

A flat run is a `flats.run` job of the daemon's flats engine, the same engine the sequencer's
`flatDevice.*` instructions use (they run as one-entry runs of kind `flat-device.acquire` that
never prompt). A run holds `camera`, `filterWheel`, `focuser`, `flatDevice` and `mount`, and it
continues when the client that started it disconnects.

| Method Path | Scope | Notes |
|---|---|---|
| POST `/flats/runs` `FlatRunRequest` | control | 202 `Job` (`Prefer: wait` → 200); 409 `not-connected`, `resource-busy`, `sequence-running`; 422 with pointers `/entries/{i}/...` |
| GET `/flats/runs` | read | `{items: [Job], nextCursor: null}`, newest first (job retention applies) |
| GET `/flats/runs/{id}` | read | `Job`; honours `Prefer: wait=N`; 404 for unknown ids and jobs of other kinds |
| DELETE `/flats/runs/{id}` | control | 202 `Job`; 200 when already finished. The light goes off; the cover is left as it is |
| GET `/flats/trained-exposures` | read | `{items: [TrainedExposureDto]}` newest first: key (`profileId`, `cameraId`, `filter`, `binning`, `gain`, `offset`, `readoutMode`), `exposureS`, `brightness`, `updatedAt` |
| DELETE `/flats/trained-exposures` | control | `{deleted: n}` |
| DELETE `/flats/trained-exposures/{id}` | control | 204; 404 for an unknown id |

`FlatRunRequest = {entries: [FlatEntryRequest] (1..64), save = true, keepPanelClosed?,
coverPromptTimeoutS? (10..86400, default 1800), stopOnFailure = false, dither = true}`.
`FlatEntryRequest = {mode, filter?, binning?, gain?, offset?, readoutMode?, count = 20,
exposureS?, minExposureS?, maxExposureS?, brightness?, minBrightness?, maxBrightness?,
targetFraction = 0.5, toleranceFraction = 0.1, darkCount = 0}` with `mode` one of
`autoExposure`, `autoBrightness`, `sky`, `trained`, `trainedDark`.

Order and states:
- Light entries run in request order: `setup` (cover, light) → `awaitingCover` (only for a
  manual setup) → `calibrating` (exposure or brightness search) → `acquiring`. Auto entries
  store their result as a trained exposure.
- Then the dark phase: every entry's `darkCount` dark flats with the exposure that entry
  found, and `trainedDark` entries, with the light off and the optical path covered
  (`darkFlats`). Dark flats never move the filter wheel.
- `cleanup` switches the light off. After a fully successful run a motorized cover is
  restored to its state at the start (or as `keepPanelClosed` says); it is not reopened while
  the safety monitor reports unsafe (a `warnings` entry). Failed and cancelled runs leave it.
- Each entry has `state` and `darkState`: `pending`, `running`, `succeeded`, `failed`,
  `skipped` or `cancelled`. A failed entry skips its dark flats; the run continues unless
  `stopOnFailure`. The job fails when any item failed (`error.run` holds the run status),
  and is cancelled on `DELETE` or when the operator aborts a cover prompt.
- `dither` moves the mount a little between sky flats, so that stars do not fall on the same
  pixels. It uses the dither distance of the profile (`guiding.dither.pixels`, `guiding.dither.raOnly`)
  and pulses without a guider. It applies only while the mount tracks and takes pulses; a dither that
  fails is a `warnings` entry, and the flats go on.
- Only `sky` entries require a safe safety monitor. Interactive runs switch the panel light
  off and open a motorized cover for sky flats.

Cover prompts: where no motor can set up the path (a panel without a motorized cover, sky
flats after a manual panel, dark flats without a motorized cover or mechanical shutter), the
run opens a prompt of kind `flatCover` with options `["Done", "Skip", "Abort run"]` and puts its
id in the status `promptId`. Answer it with `POST /prompts/{id}/answer`. `Skip` skips the items
that need the setup; a timeout fails them; `Abort run` cancels the run. A confirmation holds
until another setup is needed, so a run asks once per setup.

Live status: `progress.detail` of the job is a `FlatRunStatus` (`phase`, `entryIndex`,
`promptId`, `entries` with frame counts, latest `exposureS`, `brightness`, `adu`,
`targetAdu`, `level`, `attempts`, `imageIds`, `error`, `errorReason` and `errorReasonArgs` (API.md 5.1; omitted without a reason), plus `warnings`); the job result is the
final status plus `imageIds`. `job.progress` carries it (state topic, 4 Hz). Every measured
exposure, including rejected probes, is also published losslessly on the discrete topic
`flats.frame` (`FlatFrameEvent`: `jobId`, `entryIndex`, `dark`, `exposureS`, `brightness`,
`adu`, `targetAdu`, `level`, `accepted`, `imageId`). `JobProgress.detail` is `null` for other
job kinds.

### 9.7 Autofocus runs and step data

`POST /autofocus/runs` starts a sweep as a job (`autofocus.run`); `GET /autofocus/reports`,
`/reports/latest` and `/reports/{id}` return the durable `RunReport`. Everything below is additive:
old clients keep working because every new field is optional or has a default.

**Sweep.** `samples` positions are planned around the start. If the best step then has too few usable
steps on one side (a quarter of `samples`, at least 2), the sweep goes on in that direction, up to twice
`samples` steps. A step is `rejected` and left out of the fit when it shows no stars, or when it has less
than a tenth of the best step's stars and is still sharper than the step next to it towards the focus.
Steps without stars are in `steps` but not in `points`.

**Star detection.** `RunOptions.starDetection` chooses how the HFR metric finds and measures stars:
`hocusFocus` (default) or `ferrosky`. A request or profile without the field uses the default. A report names it
in its own field `starDetection`, not in `options`, so that older clients can still read it; `null` in the reports of older
daemons, which measured with `ferrosky`, and for the contrast metric. `hocusFocus` is ported from the Hocus Focus
plugin. It also measures the large faint discs and rings far from focus, and its `hfrPx` is the mean radius weighted
with the flux, up to a fifth larger than the half-flux radius for a star in focus. The contrast metric ignores the
field, and `POST /analysis/star-metrics` and image statistics always use `ferrosky`.

**Per-step data.** Each measured point carries a `FocusStep`:

| Field | Meaning |
|---|---|
| `index` | zero-based acquisition order |
| `position`, `value` | focuser position and the metric used for the fit |
| `starCount`, `hfrPx`, `fwhmPx` | HFR metric only: stars used, median star radius (see `starDetection`) and median FWHM, in sensor pixels |
| `exposureS` | exposure of the frames |
| `rejected` | the fit excluded the step (reserved: no fit method rejects single steps yet, always `false`) |
| `preview` | `{width, height, scale}` of the kept preview (`scale` = preview pixels per sensor pixel), or `null` |

- `autofocus.point` events (`FocusPointEvent`) gain `step`. The preview is stored before the event is emitted, so a client can fetch it at once.
- `autofocus.fit` events (`FocusFitEvent`) gain `curve`: `{samples: [[position, value], ...]}`, 64 evenly spaced samples of the fitted curve over the measured range.
- `RunReport` gains `steps` (all `FocusStep`s, in acquisition order; empty in reports of older daemons) and `curve`. A report that is persisted before this change still deserializes.
- `RunOptions` gains `stepPreviews` (default `true`). Set it to `false` on very small hosts to skip the preview rendering; `steps` are still reported, with `preview: null`.

**Previews.** Both endpoints need the `read` scope.

| Method and path | Result |
|---|---|
| GET `/autofocus/runs/{id}/steps/{index}/preview` | `image/jpeg`, long edge at most 512 px, at most 64 KiB. Headers `X-Width`, `X-Height`, `X-Scale`, `ETag`, `Cache-Control: private, max-age=86400, immutable`; `If-None-Match` answers `304`. |
| GET `/autofocus/runs/{id}/steps/{index}/stars` | `{items: [StepStar], nextCursor: null}`: at most 64 stars by flux. `StepStar` is `{x, y, hfrPx, used}`: centre in preview pixels, `hfrPx` in sensor pixels (multiply by the preview `scale` to draw a radius), `used` = counted for the step's median. |

Both answer `404` with reason `autofocus-preview-unavailable` when the run is no longer kept, the step does not exist, or previews were turned off.

The daemon keeps previews only for the **current and the previous run** (bounded memory: at most 64 steps per run and 64 KiB per JPEG, in RAM only; nothing is written to disk). The preview is rendered from the frame that is already in memory, in the same blocking task that measures it; no frame is kept. With several frames per point, the preview is the frame whose value is nearest the point's value.

## 10. Core resources in full

All paths are relative to `/api/v1`. The scope is shown in brackets.

### 10.1 System

| Method Path | Scope | Response |
|---|---|---|
| GET `/system/health` | none | `{"status":"ok","instanceId":"<uuid>"}` |
| GET `/system/info` | read | `SystemInfo` |
| GET `/system/time` | read | `{"utc":"2026-11-19T20:31:07.412Z","timezone":"Europe/Berlin","utcOffsetS":3600,"clockSource":"system","offsetS":0,"canSetHostClock":false}`; see [section 18](#18-gnss-site-and-time-sync-m14) |
| GET `/system/logs?level=info&after=<seq>&limit=200` | read | `{"items":[LogEntry],"nextCursor":null}` newest first; `level` = **minimum** level |
| GET `/system/principal` | read | `{"name":"phone","scope":"control","kind":"token"}`: who the daemon takes the caller to be. `kind` is `token`, `loopback` (trusted local request without a token) or `tokenless` (an MCP caller without a token). Never returns a secret |
| GET, PUT `/system/web` | read, admin | The switch of the optional web client, see [2.1](#21-optional-web-client) |
| GET, PUT `/system/mcp` | read, admin | The switch of the MCP server, its tokenless scope and its toolsets, see [20](#20-mcp-m14) |
| GET, PUT `/system/update` | read, admin | The installed and a newer version, see [Updates](#updates) |
| POST `/system/update/check` | control | Look for a new version now; the same answer as `GET` |
| POST `/system/update/install` `{"version":"0.3.0"}` | admin | `202` job `update.install` |
| PUT `/system/practice` `{"enabled":true}` | admin | `202`; the daemon restarts with simulated devices in the empty slots, or without any. `practice` and `simulatorEnabled` in `/system/capabilities` report the state. `409` `practice-sequence-running`, `practice-not-saved` |
| POST `/system/shutdown` | admin | `202` |

```json
SystemInfo = {
  "product": "Ferrosky", "version": "0.1.0", "apiVersion": "1.0.0", "build": {"commit":"abc1234","date":"2026-11-19","profile":"release"},
  "os": "linux", "arch": "aarch64", "hostname": "astropi", "startedAt": "2026-11-19T18:00:00.000Z", "uptimeS": 9067.4,
  "features": ["sim","alpaca","indi","fits"], "dataDir": "/var/lib/ferrosky/default", "activeProfileId": "0193...",
  "instance": { "name": "default", "id": "0193...", "port": 7420, "role": "standalone" }   // role: standalone | leader | follower
}
LogEntry = { "seq": 812, "at": "...", "level": "info", "target": "ferrosky_equipment::actor", "message": "camera connected", "fields": {"deviceId":"sim:camera"} }
```

#### Updates

`GET /system/update` returns
`{installedVersion, configured, daily, channel?, checkedAt?, checkError?, method, available?, last?}`.

- `configured` is false while the daemon knows no source for releases. It then never looks for one.
- `daily` is the switch for the daily look: `PUT /system/update {"daily": false}`.
- `channel` is `stable` (finished releases) or `beta` (pre-releases too). `PUT /system/update` takes it beside
  `daily`; another choice forgets what was found and looks again before it answers. Absent from daemons before 0.2.37.
- `checkError` is the reason id of the last look, when it failed; what was known before stays.
- `available` is `{version, published, sizeBytes?, page?, changes: [{version, notes}]}`. `notes` is Markdown;
  show it as text. `sizeBytes` is absent when the release has no package for this computer.
- `method` says who can install it: `daemon` (`POST /system/update/install`), `desktopApp` (the desktop app
  on that computer), `command` (`ferrosky update` on that computer) or `manual`. Treat an unknown value
  like `manual`.
- `last` is how the last update ended: `{outcome, version, from, reason?, message?, at}` with `outcome`
  `installed`, `wentBack` (the new version did not start; the old one runs again) or `failed`.

`POST /system/update/install` takes the version that the person has confirmed. It answers `409` with the
reason `update-busy` while the equipment works and `update-not-offered` for another version, and
`501 update-not-supported` unless `method` is `daemon`. The job reports `downloading` with a fraction
and can be cancelled; from `installing` on it cannot. The daemon then restarts and forgets the job, so a client
waits for the connection and reads `last`. The topic `update.changed` (`{}`) tells that the
answer of `GET` is new. Failures carry the reasons `update-no-source`, `update-unreachable`,
`update-refused`, `update-changed`, `update-no-package`, `update-install-failed`, `update-io`,
`update-went-back` and `update-cancelled`. MCP does not offer the installation. How it works on each system:
[UPDATES.md](UPDATES.md).

```toml
[updates]                # only for another source of releases
url = "https://releases.example.org/ferrosky"
key = "RWQ..."           # the minisign key that signs them
```

### 10.2 Jobs and prompts

| Method Path | Scope | Notes |
|---|---|---|
| GET `/jobs?state=&kind=&cursor=&limit=` | read | `{items: [Job], nextCursor}` |
| GET `/jobs/{id}` | read | `Job`; honors `Prefer: wait=N` and returns the current snapshot at the deadline; 404 `job-not-found` |
| DELETE `/jobs/{id}` | control | 202 `Job`; already finished → 200 `Job` unchanged |
| GET `/prompts` | read | open prompts `[Prompt]` |
| POST `/prompts/{id}/answer` `{"option":1}` | control | 200 `Prompt` (closed); 404 if not open |

```json
Job = { "id":"...", "kind":"camera.capture", "state":"succeeded", "progress":{"fraction":1.0,"message":"saved"},
        "resources":["camera"], "createdAt":"...", "startedAt":"...", "finishedAt":"...",
        "result":{"imageId":"0193..."}, "error":null }
Prompt = { "id":"...", "kind":"manualFilterChange", "title":"Change filter", "message":"Insert filter Ha",
           "options":["Done","Abort"], "defaultOption":1, "expiresAt":"...", "state":"open", "answer":null }
```
Job kinds:
- `device.connect`
- `camera.capture`, `camera.cooling`, `camera.warming`
- `mount.slew`, `mount.park`, `mount.home`, `mount.flip`
- `focuser.move`, `filterWheel.select`

### 10.3 Profiles and settings

| Method Path | Scope | Notes |
|---|---|---|
| GET `/profiles` | read | `{items:[ProfileSummary]}` |
| POST `/profiles` `{"name":"Backyard","cloneFrom":"<id>"?}` | admin | 201 `Profile` + `Location` |
| GET `/profiles/{id}` | read | `Profile` (with `settings`), `ETag` |
| PATCH `/profiles/{id}` `{"name","description"}` | admin | 200 `Profile` with its new `ETag`; 412 on a stale `If-Match` |
| DELETE `/profiles/{id}` | admin | 204; active → 409 `invalid-state` |
| GET `/profiles/active` | read | `Profile` with its `ETag`; `siteConfigured` is false while the site still holds the default values |
| PUT `/profiles/active` `{"id":"..."}` | admin | 200 `Profile`; emits `profile.activated`; 409 `sequence-running` during a sequence; 412 on a stale `If-Match` for the current active profile |
| GET `/profiles/{id}/settings` | read | `Settings`, `ETag` |
| PATCH `/profiles/{id}/settings` (merge-patch) | admin | 200 `Settings`; 422 `validation-failed`; 412 on a stale `If-Match` |
| GET `/settings/schema` | read | JSON Schema of `Settings` (draft 2020-12); secret fields carry `"x-ferrosky-secret": true` |

<a id="secret-settings"></a>
**Secret settings are write-only.** API keys, passwords and tokens in the settings (today
`webWeather.openWeatherMapApiKey`, `webWeather.weatherUndergroundApiKey`,
`webWeather.weatherCompanyApiKey`) are never returned, whatever the scope (read, control or
admin, loopback included). Every response that carries settings (`GET /profiles/{id}`,
`GET /profiles/active`, `GET`/`PATCH /profiles/{id}/settings`, `POST /profiles`,
`PUT /profiles/active`) has a `SecretStatus` placeholder in their place:
`{"set": true}` when a non-empty value is stored, `{"set": false}` otherwise. In a settings merge
patch an absent member or a `{"set": ...}` placeholder keeps the stored value (so a document read
from the API can be sent back unchanged), `null` or `""` clears it and any other string replaces
it. The schema marks such a field with `"x-ferrosky-secret": true` and a `oneOf` of a `writeOnly`
string and a `readOnly` `SecretStatus`; clients, the diagnostics bundle and the GUI derive the
secret list from that marker, and plugin settings mark their secrets the same way.
`settings.changed` events name the changed pointer only. There is no profile export with
secrets: cloning a profile (`cloneFrom`) copies them inside the daemon. Profile files keep the
secrets in plain text in the data directory, written owner-only (`0600`) on Unix. The settings
`ETag` still covers the secrets, so a reader sees that a secret changed, not its value.

```json
ProfileSummary = { "id":"...", "name":"Default", "description":"", "active":true, "createdAt":"...", "lastUsedAt":"..." }
Settings = {
  "schemaVersion": 1,
  "app": { "pollingIntervalS": 1.0, "logLevel": "info" },
  "site": { "name": "Backyard", "latitudeDeg": 48.137, "longitudeDeg": 11.575, "elevationM": 520.0, "horizon": [] },
  "devices": { "camera": {"deviceId":"sim:camera","autoConnect":false}, "guideCamera": {"deviceId":null,"autoConnect":false},
               "mount": {...}, "focuser": {...}, "filterWheel": {...}, "rotator": {...}, "dome": {...}, "flatDevice": {...},
               "guider": {...}, "safetyMonitor": {...}, "switch": {...}, "weather": {...} },
  "telescope": { "name": "RedCat 51", "focalLengthMm": 250.0, "apertureMm": 51.0 },
  "camera": { "gain": null, "offset": null, "binning": 1, "readoutMode": null, "coolingTargetC": -10.0,
              "coolingDurationS": 300.0, "warmingDurationS": 300.0, "downloadTimeoutS": 60.0, "bayerOverride": null },
  "guideCamera": { ...same shape... },
  "filters": [ {"id":"...","name":"L","slot":0,"focusOffsetSteps":0}, {"id":"...","name":"Ha","slot":4,"focusOffsetSteps":35} ],
  "imaging": { "directory": "/var/lib/ferrosky/images", "fileFormat": "fits", "fits": { "compression": "none" }, "saveQueueLength": 2, "stopBelowFreeGb": 1.0, "syncToDisk": false,
               "nameTemplates": { "light": "{date12}/{type}/{datetime}_{filter}_{sensorTempC}_{exposureS}s_{frame:04}",
                                  "dark": "...", "flat": "...", "bias": "...", "snapshot": "..." } },
  "preview": { "stretch": { "targetMedian": 0.2, "shadowClipMad": -2.8, "linked": true }, "debayer": true },
  "scheduler": { "weights": { "priority": 50, "percentComplete": 50, "settingSoonest": 50, "meridianWindow": 75, "stickiness": 67, "moonTolerance": 0 },
                 "exposureThrottlePercent": 125, "idleWaitMaxS": 1800, "parkOnWait": false,
                 "overheads": { "targetChangeS": 180.0, "filterChangeS": 10.0, "autofocusS": 180.0, "flipS": 300.0, "ditherS": 10.0 },
                 "retainChildren": 50 }
}
```

`scheduler` (additive; a profile without it loads with these defaults, no schema bump):

| Pointer | Range | Default | Meaning |
|---|---|---|---|
| `/scheduler/weights/{priority,percentComplete,settingSoonest,meridianWindow,stickiness,moonTolerance}` | 0 to 100 | 50, 50, 50, 75, 67, 0 | Rule weights, normalised by their sum; a project may override them; weight 0 skips the rule |
| `/scheduler/exposureThrottlePercent` | 100 to 300 | 125 | Over-shoot allowance without grading |
| `/scheduler/idleWaitMaxS` | 60 to 86400 | 1800 | Longest single wait |
| `/scheduler/parkOnWait` | bool | false | Park for waits over 10 minutes (sequence handoff) |
| `/scheduler/overheads/{targetChangeS,filterChangeS,autofocusS,flipS,ditherS}` | 0 to 3600 | 180, 10, 180, 300, 10 | Modelled costs of the preview |
| `/scheduler/retainChildren` | 10 to 1000 | 50 | Finished visit children kept in the sequence tree |
| `/scheduler/defaultProject` | object, optional | absent | Template for new projects; validated as a project when the planner reads it |

The preview's dither interval comes from `/guiding/dither/everyNExposures`.

See [file name templates](#file-name-templates) for placeholders and time conventions.

### 10.4 Devices (generic, all 12 kinds)

| Method Path | Scope | Notes |
|---|---|---|
| GET `/devices` | read | `{ "camera": DeviceSummary, "guideCamera": ..., ... }` (all 12) |
| GET `/devices/{kind}` | read | `DeviceState` (kind-specific `capabilities` and `status`, both `null` when disconnected) |
| GET `/devices/{kind}/available` | read | `{items:[DeviceDescriptor]}` (cached discovery) |
| POST `/devices/{kind}/rescan` | control | 200 `{items:[DeviceDescriptor]}` (synchronous; discovery has a 5 s timeout) |
| PUT `/devices/{kind}/connection` `{"deviceId":"sim:camera"}` | control | 202 Job `device.connect`; `deviceId` omitted → the selected device from settings; 409 `already-connected` when a different device is connected |
| DELETE `/devices/{kind}/connection` | control | 200 `DeviceState` (disconnect completes within the request, 10 s cap) |
| GET `/devices/names` | read | `{"names":{"<device id>":"Main camera"}}`: the user's own names |
| PUT `/devices/names` `{"deviceId":"sim:camera","name":"Main camera"}` | control | 200 with all names; `"name": null` goes back to the name of the driver; 422 `device-name-invalid` |
| GET `/devices/{kind}/properties` | read | `{items:[DeviceProperty]}` driver-specific properties |
| PATCH `/devices/{kind}/properties` `{"fanSpeed":2}` | control | 200 `{items:[DeviceProperty]}`; 422 for unknown or invalid values |

Kinds without a backend (rotator, dome, flat-device, guider, safety-monitor, switch, weather) return `available: []` and a disconnected state.

A device can have a name of the user's own. All instances on the computer share these names. `displayName` is this name, and
`renamed` is `true` then; without one `displayName` comes from the driver. `name` is always the name the driver reports, and only that
goes into image headers (`INSTRUME`, `TELESCOP`), file names and logs, because calibration programs match images by it.

`unverified: true` marks a serial port that is offered because the device could be behind it. Nothing is known about it until it is
connected, and clients say so.

Available device descriptors include `claimedBy: {instance, pid}` while a daemon holds the physical device and `null` otherwise. Connect returns `409 device-claimed` for known contention. When contention is discovered by an asynchronous connect job, the failed job contains the same problem.

```json
DeviceDescriptor = { "id":"sim:camera", "kind":"camera", "backend":"sim", "name":"Simulator Camera", "displayName":"Simulator Camera",
                     "description":"Synthetic star field", "driverInfo":"ferrosky-dev-sim", "driverVersion":"0.1.0",
                     "hasSetupDialog":false, "supportedActions":[], "claimedBy":null, "renamed":true?, "unverified":true? }
DeviceSummary = { "kind":"camera", "connected":true, "deviceId":"sim:camera", "name":"Simulator Camera", "displayName":"Main camera", "renamed":true?, "state":"idle", "faulted":false }
DeviceProperty = { "name":"fanSpeed", "label":"Fan speed", "type":"integer", "value":2, "writable":true, "min":0, "max":3, "step":1, "choices":null, "unit":null }
```

### 10.5 Camera and guide camera (`/devices/camera`, `/devices/guide-camera`)

```json
DeviceState<camera> = {
  "kind":"camera", "connected":true, "faulted":false, "lastError":null, "device": DeviceDescriptor,
  // "lastErrorReason" and "lastErrorReasonArgs" follow when the last error has a reason id
  "capabilities": { "widthPx":3008, "heightPx":3008, "pixelSizeUm":3.76, "bitDepth":16, "sensorType":"rggb", "bayerOffsetPx":[0,0],
     "maxBin":4, "binningModes":[1,2,3,4], "hasShutter":false, "canSetTemperature":true, "hasDewHeater":false,
     "gain":{"canSet":true,"min":0,"max":600,"default":100,"presets":[]}, "offset":{"canSet":true,"min":0,"max":100,"default":10},
     "usbLimit":{"canSet":false,"min":0,"max":0,"default":0}, "readoutModes":["normal","highSpeed"],
     "exposureMinS":0.0001, "exposureMaxS":3600.0, "electronsPerAdu":1.0, "canSubframe":true, "canPulseGuide":true, "sensorName":"SIM-IMX533" },
  "status": { "state":"exposing", "temperatureC":-9.8, "coolerOn":true, "coolerPowerPct":43.0, "targetTemperatureC":-10.0,
     "atTargetTemperature":true, "temperatureRamp": {"active":false,"targetC":null,"endsAt":null},
     "gain":100, "offset":10, "usbLimit":null, "binning":1, "readoutMode":0, "dewHeaterOn":false, "batteryPct":null,
     "exposure": {"startedAt":"...","durationS":10.0,"endsAt":"...","jobId":"..."} }
}
```

| Method Path | Scope | Notes |
|---|---|---|
| PATCH `/devices/camera/config` `{"gain":120,"offset":12,"binning":2,"readoutMode":1,"usbLimit":40,"dewHeaterOn":true,"coolerOn":true}` | control | merge semantics; each field is applied in order; 200 `DeviceState`; 422 out of range; 501 `not-supported`; 409 `resource-busy` while exposing (binning/readout) |
| (automatic) | - | Job `camera.configure` (since 0.2.35): a change of `camera` or `guideCamera` in the settings of the active profile is passed on to the connected camera (`gain`, `offset`, `binning`, `readoutMode`, `bayerOverride`, `downloadTimeoutS`), after a running exposure. The same values are set when the camera connects; what the camera does not have is left out |
| POST `/devices/camera/cooling` `{"targetC":-10,"durationS":300}` | control | 202 Job `camera.cooling` (ramped set point, cooler on); `durationS` omitted → settings `camera.coolingDurationS`; holds `cameraCooler`, not `camera`: exposures run during the ramp (since 0.2.13). Replaces a running cooling or warming job, which ends as cancelled (since 0.2.59; `409 busy` before) |
| POST `/devices/camera/warming` `{"durationS":300}` | control | 202 Job `camera.warming` (ramp to ambient, then cooler off); replaces a running cooling or warming job like `cooling` |
| POST `/devices/camera/abort` | control | 200 `DeviceState`; cancels the running capture job too; 409 `invalid-state` if not exposing |

### 10.6 Imaging

| Method Path | Scope | Notes |
|---|---|---|
| GET `/imaging` | read | `{"busy":true,"currentJobId":"...","lastImageId":"...","saveQueue":{"length":1,"capacity":2}}` |
| POST `/imaging/captures` | control | 202 Job `camera.capture`, result `{"imageId"}`; `Prefer: wait=60` gives a synchronous capture |

```json
CaptureRequest = {
  "camera": "camera",            // or "guideCamera"
  "exposureS": 10.0, "type": "light",            // light | dark | flat | bias | snapshot
  "binning": null, "gain": null, "offset": null, "readoutMode": null,   // null = current camera config
  "subframe": null,              // {"xPx","yPx","widthPx","heightPx"}
  "filter": null,                // filter id (uuid) or name; changes filter first (claims filterWheel)
  "save": true,                  // false = in-memory image only
  "targetName": null, "count": 1 // count > 1: N frames in one job, progress per frame, result {"imageIds":[...]}
}
```
Capture progress is reported through `job.progress` with `message` values `"exposing"`, `"downloading"`, and `"saving"`. The fraction covers the whole capture job. Progress events are throttled. Subscribe to `image.saved` for confirmation that the file has been written.

### 10.7 Images

```json
ImageSummary = { "id":"0193...", "capturedAt":"...", "type":"light", "exposureS":10.0, "filter":"Ha", "targetName":"M42",
                 "cameraName":"Simulator Camera", "widthPx":3008, "heightPx":3008, "binning":1, "gain":100, "offset":10,
                 "sensorTemperatureC":-9.9, "saved":true, "fileName":"2026-11-19/LIGHT/2026-11-19_21-31-07_Ha_-9.90_10.00s_0001.fits",
                 "stats":{"mean":812.4,"median":790.0,"stdev":55.1,"mad":21.0,"min":500,"max":65535}, "starCount":null, "hfrPx":null, "guidingRmsArcsec":0.62, "viewRotated":false }
Image = ImageSummary + { "metadata": { "camera": {...}, "telescope": {...}, "mount": {"coordinates":{"raDeg":..,"decDeg":..,"epoch":"j2000"},
                 "altDeg":..,"azDeg":..,"pierSide":"west","airmass":1.2}, "focuser": {...}, "filterWheel": {...}, "site": {...},
                 "exposure": {"startedAt":"...","midAt":"...","durationS":10.0} },
                 "file": {"path":"...","format":"fits","sizeBytes":18108160} | null }
```

### 10.8 Mount (`/devices/mount`)

```json
DeviceState<mount>.status = {
  "coordinates": {"raDeg":83.8221,"decDeg":-5.3911,"epoch":"jnow"}, "coordinatesJ2000": {"raDeg":83.6331,"decDeg":-5.3750,"epoch":"j2000"},
  "altDeg":35.2, "azDeg":171.4, "siderealTimeDeg":80.1, "hourAngleDeg":-3.7, "pierSide":"east",
  "slewing":false, "tracking":true, "trackingMode":"sidereal", "atPark":false, "atHome":false, "pulseGuiding":false,
  "timeToMeridianS":888.0, "timeToFlipS":null, "site": {"latitudeDeg":48.137,"longitudeDeg":11.575,"elevationM":520.0},
  "utc":"...", "guideRateRaXSidereal":0.5, "guideRateDecXSidereal":0.5 }
capabilities = { "canSlew","canSlewAltAz","canSync","canPark","canUnpark","canSetPark","canFindHome","canPulseGuide","canSetPierSide",
  "canSetTracking","canMovePrimaryAxis","canMoveSecondaryAxis","axisRatesDegS":[{"minDegS":0.0,"maxDegS":3.0}], "trackingModes":["sidereal","lunar","solar","king","stopped"],
  "alignmentMode":"germanPolar","equatorialSystem":"jnow" }
```

| Method Path | Scope | Notes |
|---|---|---|
| POST `/devices/mount/slew` `{"target":{"raDeg","decDeg","epoch"}}` or `{"altAz":{"altDeg","azDeg"}}` | control | 202 Job `mount.slew`; a new slew preempts the running slew job; 409 `invalid-state` when parked. A target on the sky turns tracking on first, a direction above the horizon turns it off. With `"guard":true` the daemon refuses with 409 a target below the horizon of the site (`slew-below-horizon`, `altitudeDeg`, `horizonDeg`) and any slew during a sequence (`sequence-running`); without it, it slews as asked |
| POST `/devices/mount/sync` `{"target":{...}}` | control | 200 `DeviceState` |
| POST `/devices/mount/time-and-site` `{"time":bool,"site":bool}` | control | 200 `{"time","site"}`, each `set`, `unsupported` or `skipped`; sends the daemon clock and the site of the profile |
| POST `/devices/mount/park` / `/home` | control | 202 Job; already parked/home → 200 `DeviceState` |
| POST `/devices/mount/unpark` | control | 200 `DeviceState` |
| POST `/devices/mount/flip` | control | 202 Job `mount.flip`; result `{"flipped":bool}` |
| POST `/devices/mount/stop` | control | 200; aborts slews, stops axis motion, cancels slew jobs |
| PUT `/devices/mount/tracking` `{"mode":"sidereal"}` (`stopped` to stop) | control | 200 `DeviceState` |
| GET, PUT, DELETE `/devices/mount/tilt` | read, control | 200 `MountTiltState`. The measured tilt of an alt-azimuth mount and its correction, see `POST /observatory/mount-tilt` |
| PUT `/devices/mount/tracking-offset` `{"raArcsecPerS","decArcsecPerS"}` | control | 200 `DeviceState`. A rate on top of sidereal for a comet or asteroid: change of RA (not multiplied by cos Dec) and Dec in arcseconds per SI second; zeros stop it. Capability `canSetTrackingOffset`, active value `status.trackingOffset`. Turns sidereal tracking on first. Any change of the tracking mode, a park, a find-home, a slew to alt-az and a slew further than 1° from the current position end it; 422 above 1800"/s, 501 if the mount cannot |
| POST `/devices/mount/park-position` | control | 200 (sets current position as park) |
| POST `/devices/mount/pulse` `{"direction":"north","durationS":0.5}` | control | 200 after the pulse ends |
| WS `mount.jog` | control | §7.2 |

**Time, site and position of the mount.** Many mounts forget all three when switched off. They
connect anyway: `pointingKnown` is `false` and the coordinates are missing until the mount knows
where it points (sync, or a start position of its own). `clockOffsetS` is the mount clock minus the daemon
clock and `siteOffsetKm` the distance between the two sites; both are `null` when unknown. After
connecting, the daemon sends what `settings.telescope` allows: `mountTimeSync` is `whenMissing` (the
default), `always` or `never`; `mountSiteSync` is `ask` (the default: only a mount without a site gets
one), `toMount`, `fromMount` or `never`. The example site of a new profile is never sent.

### 10.9 Focuser and filter wheel

| Method Path | Scope | Notes |
|---|---|---|
| POST `/devices/focuser/move` `{"position":12500}` or `{"delta":-200}` | control | 202 Job `focuser.move`; result `{"position"}` |
| POST `/devices/focuser/halt` | control | 200; cancels the move job |
| PUT `/devices/focuser/temperature-compensation` `{"enabled":true}` | control | 200; 501 if unsupported |
| POST `/devices/filter-wheel/select` `{"filter":"Ha"}` (name or id) or `{"slot":4}` | control | 202 Job `filterWheel.select`; applies the focus offset delta when a focuser is connected (`applyFocusOffset`, default true) |
| GET `/devices/filter-wheel/filters` | read | the filters from `settings.filters` merged with wheel slot names: `[{"id","name","slot","focusOffsetSteps","current":bool}]` |

Focuser status: `{"position","moving","temperatureC","temperatureCompensation","maxStep","stepSizeUm"}`. Filter-wheel status: `{"slot","filterId","filterName","moving"}`.

Profile filters use their UUIDs. A slot reported by the wheel without a profile filter uses
`slot:<index>` as its ID, with a zero-based index. Both ID forms can be passed as `filter` to
the select endpoint.

When a wheel connects and the profile has no filters, `settings.filters` takes the names, slots and
focus offsets of the wheel (since 0.2.59; not from the simulated or the manual wheel).

### 10.10 Events (topics and payloads)

| Topic | Class | `data` |
|---|---|---|
| `device.connected` | discrete | `{kind, deviceId, name}` |
| `device.disconnected` | discrete | `{kind, deviceId, reason: "user" \| "lost" \| "shutdown"}` |
| `device.faulted` | discrete | `{kind, deviceId, problem}` |
| `device.state` | state (key = kind) | `{kind, connected, status}` (the same `status` object as `GET /devices/{kind}`) |
| `device.availableChanged` | discrete | `{kind, items: [DeviceDescriptor]}` |
| `device.namesChanged` | discrete | `{}`; `GET /devices/names` and the device lists have the new names |
| `job.created` | discrete | `Job` |
| `job.progress` | state (key = job id) | `{id, kind, progress}` |
| `job.finished` | discrete | `Job` |
| `image.captured` | discrete | `ImageSummary` (`saved:false` until saved) |
| `image.saved` | discrete | `ImageSummary` |
| `image.saveFailed` | discrete | `{imageId, problem}` |
| `image.deleted` | discrete | `{imageId}` |
| `imaging.state` | state | body of `GET /imaging` |
| `mount.slewStarted` | discrete | `{target}` |
| `mount.slewFinished` | discrete | `{from, to}` |
| `mount.parked`, `mount.unparked`, `mount.homed` | discrete | `{}` |
| `mount.trackingChanged` | discrete | `{tracking, mode}` |
| `mount.flipStarted`, `mount.flipFinished` | discrete | `{}` |
| `filterWheel.changed` | discrete | `{from: {slot, filterName} \| null, to: {...}}` |
| `focuser.moved` | discrete | `{from, to}` |
| `profile.created`, `profile.deleted`, `profile.activated` | discrete | `{id}` |
| `settings.changed` | discrete | `{profileId, pointers: ["/telescope/focalLengthMm", ...]}` |
| `update.changed` | discrete | `{}`; read `GET /system/update` again |
| `prompt.opened` | discrete | `Prompt` |
| `prompt.closed` | discrete | `Prompt` |
| `log` | opt-in | `LogEntry` |

### 10.11 ASCOM equipment additions

Use the generic discovery, connection and properties routes for rotators, domes, flat devices,
switches, weather sensors and safety monitors. Each `/devices/<kind>/state` route requires read
scope and returns the same snapshot as `/devices/<kind>`. An unavailable weather reading or
safety state is `null`. State queries read published snapshots, so request rates do not
increase driver polling.

The actions in the table require control scope. For jobs, the server returns `202` and a
`Job` by default. Use `Prefer: wait=N` to wait and `DELETE /jobs/{id}` to cancel. Immediate
commands return the refreshed equipment snapshot. An unsupported capability returns
`501 not-supported`. Conflicting jobs and disconnected equipment return `409`.

| Path under `/devices` | Method | Request | Result |
|---|---|---|---|
| `/rotator/move`, `/rotator/move-mechanical` | POST | `{angleDeg}` in `[0, 360)` | Job |
| `/rotator/sync` | POST | `{angleDeg}` in `[0, 360)` | State |
| `/rotator/halt` | POST | | State |
| `/rotator/reverse` | PUT | `{reversed}` | State |
| `/dome/shutter/open`, `/dome/shutter/close` | POST | | Job; `409` when an [interlock](#dome-interlocks) refuses |
| `/dome/slew` | POST | `{azimuthDeg}` in `[0, 360)` | Job |
| `/dome/sync` | POST | `{azimuthDeg}` in `[0, 360)` | State |
| `/dome/park`, `/dome/home` | POST | | Job |
| `/dome/stop` | POST | | State |
| `/dome/following` | PUT | `{enabled}` | State |
| `/flat-device/cover/open`, `/flat-device/cover/close` | POST | | Job |
| `/flat-device/cover/halt` | POST | | State |
| `/flat-device/light` | PUT | `{enabled}` | State |
| `/flat-device/brightness` | PUT | `{brightness}` from zero to the reported maximum | State |
| `/switch/channels/{id}` | PUT | `{value}` in the channel range | State |

**Dome following** keeps the slit in front of the telescope, with the
geometry of the profile (`settings.dome`). `status.following` reports it, and the job
`dome.follow` runs as long as it is on. Switching it on takes a parked dome out of its
park position once the mount is unparked. It rests while the mount or the dome is parked, while another
job moves them, and while the safety monitor does not report safe. It ends when the profile changes, a
device disconnects, or the observatory is stopped or secured. A sequence uses the same follower: one that
finds following switched on leaves it on. Reasons of a refusal: `no-device-connected`,
`dome-geometry-missing`, `dome-geometry-gem-axis`, `dome-follow-unavailable`,
`aux-operation-unsupported` (`501`).

<a id="dome-interlocks"></a>
**Dome interlocks** hold for the shutter routes, the sequence steps, `observatory.open` and
`observatory.secure`. Two need no setting: a connected safety monitor that does not report safe
prevents opening, and a shutter that is already at its end is left alone. The others are switches in
the profile's `settings.domeSafety`, all off by default:

| Field | Meaning |
|---|---|
| `closeOnUnsafe` | Close the shutter while the safety monitor reports unsafe. Cancels a running dome job, and a mount job when the mount has to be parked first. Up to five attempts per unsafe period, 30 s apart. |
| `requireSafetyMonitor` | Open only with a connected safety monitor. |
| `parkMountBeforeClosing` | Park the mount before the shutter closes; following ends. |
| `requireParkedMount` | Open and close only while the mount is parked. |
| `requireOpenToUnpark` | Unpark the mount only while the shutter reports open. |
| `parkDomeBeforeShutter` | Park the dome before the shutter moves; following ends. |
| `homeBeforeParking` | Find the home position before parking the dome. |
| `reopenAfterUnsafe` | A sequence goes on by itself after `closeOnUnsafe` closed the dome: see below. |
| `reopenDelayMin` | Minutes that conditions must stay safe before that, 0 to 240 (10). |
| `stayOpenWithReadOnlyMount` | `observatory.secure` leaves the dome open when the mount is not parked and this instance may only read it. Without it the dome closes, as long as `requireParkedMount` allows it. |

A dome that only opens and closes, such as a roll-off roof on INDI, closes when it is parked
(`capabilities.parkClosesShutter`). Parking such a roof therefore obeys the same interlocks as closing it, and `observatory.secure`
does not park it after closing was refused or failed.

**Lights after unsafe conditions.** Once conditions were unsafe during a run, a sequence takes no light frame while the dome is closed
or moving, the dome has disconnected or the mount is parked. It then goes to its end area, whatever the error behavior of the item is.
A sequence that opens the dome and unparks the mount in its own steps goes on. Without a dome nothing changes. With `reopenAfterUnsafe`
the daemon waits until it has been safe for `reopenDelayMin`, opens the dome, unparks the mount, restores tracking, dome following
and the pointing, centers the target and guides again, as far as each was on before. It undoes only what it closed and parked itself:
a dome that a person closed stays closed, also when `POST /devices/dome/shutter/close` comes after the
daemon closed it. If a step fails, it closes the dome again and the sequence ends.

A mount that is not connected counts as not parked. Reasons of a refusal: `dome-open-unsafe`,
`dome-open-without-safety-monitor`, `dome-mount-not-connected`, `dome-mount-not-parked`,
`mount-unpark-shutter-closed`, and `dome-shutter-stopped` when a shutter that something else moved
stopped on its way.

Native backends appear in `available` like any other device: `serial:<model>:<port>`
flat panels (`alnitak`, `artesky`, `flatmaster`; listed by USB IDs, any other port can be
connected by ID), `weatherweb:<source>` weather devices (`open-meteo`, `openweathermap`,
`weather-underground`, `weather-company`; configured in the profile's `webWeather`, whose API
keys are [write-only](#secret-settings)), and
`hub:<id>` safety monitor, switch and weather hubs from the profile's `hubs`. Switch hub
channel IDs are `<member number>:<member channel id>`; hub member details are read-only
`properties` (`member1`, ...).

ASCOM driver-specific actions are available through `properties` as `action.<name>`.
Write a string argument using the equipment properties endpoint. The driver's response is
available as the property value for the current connection.

`POST /devices/{kind}/setup-dialog` requires admin scope and accepts optional
`{deviceId}`. Omitting it uses the active profile selection. Close the connection before
opening the dialog. The native dialog appears in the session running the Windows daemon
and holds the hardware claim until it closes. Cancellation can stop the job before the
driver opens the dialog. Entries with no native setup dialog return `not-supported`.

Auxiliary equipment publishes `rotator.state`, `dome.state`, `flatDevice.state`,
`switch.changed`, `weather.state` and `safety.changed`. These read-scope topics coalesce
by device and carry the same typed snapshot as the corresponding `/state` endpoint.
The existing `device.state` topic also covers these devices.

## 11. Contract tooling

- **DTOs**: every DTO lives in `ferrosky-proto` with `#[derive(Serialize, Deserialize, ToSchema)]` and `#[serde(rename_all = "camelCase")]`. Enums use `#[serde(rename_all = "camelCase")]`. An optional field without a value is `null` or absent; treat both the same.
- **OpenAPI**: handlers carry `#[utoipa::path]`. `ferrosky-api` assembles `ApiDoc` (OpenAPI 3.1) and serves it.
- The **AsyncAPI** document uses the event topic registry and references the OpenAPI component schemas. Run `cargo xtask asyncapi` to emit the same document as the daemon. Workspace CI runs `cargo xtask asyncapi --check` to validate it offline and compare it with the committed snapshot. [Vendored AsyncAPI 3.0 schema](../xtask/schemas/README.md)
- **Tests**:
  - `insta` snapshots of both documents.
  - A route-table test checks that every route has a scope, an operation id and a problem schema for 4xx/5xx.
  - CI generates TypeScript types (`openapi-typescript`) and type-checks `examples/ts-client`.
  - `oasdiff breaking` runs against the last released snapshot and fails the build.
- **Docs artifact**: `cargo xtask docs` writes `target/api-docs/{openapi.json,asyncapi.json,index.html}`, and CI uploads it on every build.
- **Examples** in `examples/`: `curl/m1-walkthrough.sh` (xh/curl + websocat), `ts-client/` (fetch + WebSocket, generated types), `rust-client/` (`ferrosky-client`).

### 11.1 Stability of v1

API v1 is frozen since 2026-12-20. A client written against it keeps working with every later
daemon that serves `/api/v1`.

**Stays as it is:** paths, methods, operation IDs, required scopes, names, types and units of
fields, meaning of values, problem types and reason IDs, event topics and their payload fields.

**Can be added at any time:**
- operations, event topics, problem reasons, capabilities and sequence item types;
- optional request fields and parameters. Leaving them out gives the earlier behaviour;
- response fields;
- values of an enum in a response or event.

**Rules for clients:**
- Ignore unknown response fields, topics and reasons.
- Treat an unknown enum value as "other". Show the `detail` text of an unknown reason.
- Ask `GET /system/capabilities` instead of comparing version numbers.
- Do not depend on the order of object fields, on message texts or on log lines.

**Deprecation:** an operation or field that gets a better replacement is marked `deprecated` in
the OpenAPI document, names its replacement and keeps working for the whole life of v1.

**Not covered:** the contents of `/system/logs`, diagnostics bundles, device
properties that a driver defines itself, and the coordination routes between two daemons
(section 12). Update both daemons of a dual rig together.

**How it is enforced:** CI compares the generated document with
[`docs/api-snapshots/v1.json`](api-snapshots/v1.json) using `oasdiff` and fails on every breaking
change. [`severity-levels.txt`](api-snapshots/severity-levels.txt) holds the one exception, new
enum values in responses. A release replaces the baseline with its own document.

### 11.2 Diagnostics bundles

Both operations require the `admin` scope, so `read` and `control` tokens get `403 forbidden`.
With `[security] read_only = true` every principal is capped to `read`, so bundles are not
available in read-only mode.

| Method and path | Response |
|---|---|
| GET `/system/diagnostics/preview` | Suggested ZIP name, file list, uncompressed sizes, effective options and redaction rules with `Cache-Control: no-store` |
| POST `/system/diagnostics` | Streamed `application/zip` attachment with `Cache-Control: no-store` |

Pass options as query parameters for the preview or as JSON for the download. An empty
request uses three days of logs (the range is 1–14) and includes internal guide logs.
Set `includeGuideLogs` to `false` to omit them. Set `includeIncidents` to `true` to include up
to three recent incident archives, which can contain guide-camera images and session metadata.
By default, the archive rounds the site latitude and longitude to one decimal in structured
data (profile fields, device properties such as INDI `GEOGRAPHIC_COORD` and any decimal number
within 0.05° of the site), rounds elevations to 100 m and masks the coordinates in logs. Set
`includeLocation` to `true` to retain the exact site coordinates. The profile's observer and
observatory names are masked unless `includeSiteNames` is `true`.

One bundle per daemon is created at a time. A download requested while another is being
created gets `409 resource-busy`; retry when the first download has finished. The preview is
not limited and does not read device properties.

The archive contains daemon and equipment state, effective configuration, profile information, the
state of the updater (`updates.json`), the sequence that was started last (`sequence.json`), up to ten
session reports (`reports/`), logs and any recent panic reports (crash reports share the 50 MiB log budget). It omits the
token store and masks recognized credentials: secret-named fields, `{name, value}` device
properties with a secret name or label, `Authorization` values, the argument after
`--token`/`--password`/`--key`-style options and the arguments of configured sequence
commands. It replaces the home directory by `~` and the user name in `C:\Users\<name>`,
`/Users/<name>` and `/home/<name>` paths by `<user>`. The text entries of optional incident
archives (`.txt`, `.log`, `.json`, `.csv`, `.toml`, `.md`) are masked the same way; other
entries such as images are copied unchanged. Review the ZIP before sharing it. In the GUI, use
**Help → Create diagnostics bundle**; the desktop app adds its own crash reports
(`crash-desktop-app/`). In the browser, use **System → Report a problem**. From the CLI, run
`ferrosky diagnostics --out diagnostics.zip`.

`logs/activity.<date>.log` tells what happened, one line for each step: connected and disconnected
devices, jobs with their result, sequence items, exposures, guiding, safety, changed settings, every
request that changes something or fails (without its body and query) and the load of the computer
every ten minutes. Equal lines are counted instead of repeated, and at most 600 lines are written in a
minute. Ferrosky keeps 14 days. Under Linux, `ferroskyd.<date>.log` also has the messages of the INDI
drivers that Ferrosky starts.

### 11.3 First-time setup and sign-in

A daemon has one **access password**. The first device sets it, and every further device signs in with it. Setting it
and signing in both answer with a token of its own for the device; the device keeps the token, not the password.

| Method and path | Request | Response |
|---|---|---|
| GET `/system/access` | No token | `passwordSet`, and `setupOpen`: this device may set the password now |
| POST `/system/access/setup` | No token; `password` and `clientName` | Sets the password. `token`, `tokenName`, `scope` and `expiresAt` (when limited) |
| POST `/system/access/login` | No token; `password` and `clientName` | The same answer for a device that knows the password |
| PUT `/system/access/password` | `password`, with the `admin` scope | `204`; sets or replaces the password. Signed-in devices stay signed in |
| DELETE `/system/pairing/token` | Token of a signed-in device | `204`; signs the device out. Other tokens get `409` `invalid-state` |

**Rules.** A password has at least 8 characters, at most 256 UTF-8 bytes and no control characters. `clientName` has 1 to
25 UTF-8 bytes. The daemon stores an Argon2 hash of the password in `tokens.toml`.

**Who may do the setup.** It is open only on an installation that never had a password, only for private addresses (local
network, link-local, `100.64.0.0/10` and `fc00::/7`), only when the request names the daemon by an address or a local name
(against DNS rebinding), and not with `read_only`. The first request wins; after that `setup` answers `403`
`access-setup-closed`. So set the password soon after the installation: `ferrosky setup` asks for it on the computer itself.
An installation from before 0.2.33 has access already, so its setup stays closed: set the password with `ferrosky password`
on that computer, in the desktop app, or with an `admin` token.

**Scope.** The password stands for the owner, so its tokens have the `admin` scope. For less, create a token with
`POST /system/tokens` or `ferrosky token create`. Tokens of devices do not expire by default;
`[security] paired_token_expiry_days = N` limits new ones to N days. They are named `pair-<id>-<clientName>`.

**Wrong passwords.** The daemon logs each one with the peer address. After 10 within one minute from one address (for IPv6
one /64), further attempts get `429` with `Retry-After` until the minute has passed, even with the right password.
The network allowlist applies to all of these routes.

**Forgotten password.** `ferrosky password` on the computer Ferrosky runs on sets a new one.

> **Plain HTTP sends the password and the tokens unencrypted.** Use it only in your own network, and HTTPS (`[api.tls]`) or a
> private tunnel such as Tailscale or WireGuard everywhere else.

Hosts advertising the API (see section 4) are found with DNS-SD as `_ferrosky._tcp`. A client can compare the `id` of the
advertisement with the public `instanceId` of `/system/health`.

**One-time codes (deprecated).** `POST /system/pairing/code` (`admin`) and `POST /system/pairing/redeem` still exchange a
single-use code of five minutes for a `control` token, because v1 only gains routes. No Ferrosky program uses them
any more.

## 12. Coordination (dual rig)

### 12.0 Instances and group setup

All routes need `admin`; the `GET`s need `read`. They give the same answer on every instance the main one started. Actions
answer `202` and take effect shortly after the answer, because the instance that answers may restart. `?force=true` interrupts an
instance that is working; without it the answer is `409` reason `instance-busy` with `reasonArgs.instance`.

| Route | Meaning |
|---|---|
| `GET /system/instances` | `200 { supported, instances: [{ name, port, state, main, current, managed, busy, role, group?, error? }] }`. `state` is `stopped`, `starting`, `running`, `stopping` or `failed`. `managed` instances were started by the main one. |
| `POST /system/instances` | `{ "name": "camera-2" }` creates an instance and starts it. `409 instance-exists`, `422 instance-name-invalid`. |
| `POST /system/instances/{name}/start`, `/stop` | Start or stop it. It stays that way after a restart of the main instance. `409 instance-main`. |
| `DELETE /system/instances/{name}` | Stop it and take it off the list. Its files stay. `409 instance-in-group`. |
| `POST /system/instances/{name}/access` | `{ "clientName": "..." }` gives `200 { port, client? }` with a credential of that instance for this device. `client` is absent for an instance Ferrosky did not start. |
| `GET /system/instance-devices` | `200 { instances: [{ instance, known, assignable, profile?, devices: [{ kind, deviceId, name?, connected, sharedWith? }] }] }`: the devices in the active profile of every instance, connected or not. `sharedWith` names other instances that are set up for the same hardware. |
| `PUT /system/instances/{name}/devices/{kind}` | `{ "deviceId": "sim:camera" }` chooses the device of a slot in the active profile of that instance, `null` chooses none. `204`; it applies at once and does not connect. `409 instance-device-connected` while another device is connected in the slot, `409 instance-not-managed` for an instance Ferrosky did not start. |
| `GET /system/group` | `200 { source, name?, role, leaderUrl?, followers: [{ name, remote }], rules }`. `source` is `none`, `file` (`[peers]`) or `api`. |
| `PUT /system/group` | `{ name, leader, followers, remote, rules: { maxWaitS, onLeaderLost, followTarget, followGroupSequence } }` forms or changes the group of this computer. `remote` keeps members on other computers. The instances restart. |
| `DELETE /system/group` | Dissolve the group on this computer. A follower of another computer leaves it. |
| `POST /system/group/invitations` | Leader only: `{ "name": "nuc" }` gives `200 { name, code }`. The code contains a token. `409 group-not-in-network` when the daemon only listens on loopback. |
| `POST /system/group/join` | `{ "code": "fskgroup-..." }`. `422 group-code-invalid`, `409 group-exists`, `503 group-leader-unreachable`. |

### 12.1 Coordination

The model is in ARCHITECTURE §15.3. All coordination calls are made **on the leader**. A follower's own `coordination/requests` call is forwarded to the leader by the follower's daemon.

```json
POST /api/v1/coordination/requests          (control)
{ "kind": "dither", "params": { "pixels": 5, "raOnly": false }, "scope": "group", "reason": "ditherAfterExposures" }
-> 202  CoordRequest = { "id": "0194...", "kind": "dither", "initiator": {"instance":"rig-b","id":"..."}, "phase": "preparing",
        "params": {...}, "createdAt": "...", "deadlineAt": "...",
        "peers": [ {"instance":"rig-a","role":"leader","state":"ready"}, {"instance":"rig-b","role":"follower","state":"pending"} ],
        "mergedWith": [], "result": null, "error": null }
POST /api/v1/coordination/requests/{id}/ack  { "state": "ready" | "declined", "detail": "finishing exposure, 12 s left" }
POST /api/v1/coordination/holds              { "reason": "autofocus", "ttlS": 300 }  -> 201 Hold { id, instance, reason, expiresAt }
DELETE /api/v1/coordination/holds/{id}
GET  /api/v1/coordination  -> { "group":"dual", "role":"leader", "peers":[{instance,id,role,link:"up|lost",lastSeenAt}], "active": CoordRequest|null, "holds":[Hold] }
```

### Routes

| Method and path | Scope | Result |
|---|---|---|
| `GET /coordination` | read | `200` role, group, peers, `leaderLink` (follower), `active`, `queued`, `holds`, `policies`, `sharedTarget`. An instance without `[peers]` answers `200` with role `standalone`. |
| `POST /coordination/requests` | control | `202 CoordRequest`. A barrier kind creates (or merges into) a request; a notification kind is delivered at once and answers a request in phase `released`. A follower daemon forwards the call to its leader. A body `id` makes the call idempotent. |
| `GET /coordination/requests/{id}` | read | `200 CoordRequest` (also the request a call was merged into); `404` reason `coordination-request-not-found`. |
| `POST /coordination/requests/{id}/ack` | control, leader | `200 CoordRequest`; `409` reason `coordination-not-leader` on a follower. |
| `POST /coordination/requests/{id}/cancel` | control | `200 CoordRequest`: peers get `released` first, then the request ends `cancelled`. |
| `POST /coordination/holds` | control | `201 Hold`; `422` pointer `/ttlS` reason `coordination-hold-ttl` (1 to 600 s). |
| `DELETE /coordination/holds/{id}` | control | `204`; `404` reason `coordination-hold-not-found`. |
| `GET /coordination/history?limit=` | read | `200 { requests, motion }`: finished requests (newest first) and the leader's mount motion windows (`barrier`, `slew`, `pulseGuide`). `limit` 1 to 256, default 64, else `422` pointer `/limit`. |
| `POST /coordination/peers/heartbeat` | control, leader | `200 { group, leader, sessionId, policies }`. The token name `peer-<instance>` must match the body's `instance` (`403` reason `coordination-not-permitted`); joining is implicit in the first heartbeat. |
| `POST /coordination/peer-tokens` | admin, leader | `201 { name: "peer-<instance>", token }` (scope control, plaintext shown once); `409` reason `coordination-peer-token-exists`; `422` pointer `/instance`. |

Refusals (all `application/problem+json` with a localizable `reason`):
`403 forbidden` / `coordination-not-permitted` (a follower may not request the kind),
`409 invalid-state` / `coordination-no-group` (no `[peers]`) or `coordination-not-leader`
(leader-only route on a follower), `422` pointer `/kind` (unknown kind, or `hold`, which has its
own route), `503 unavailable` / `coordination-leader-unreachable` (a follower cannot reach its
leader after retrying with the same request id).

Liveness: the follower heartbeats every `heartbeat_s`; either side declares the link `lost`
after `link_lost_s` without a round trip. The heartbeat reply carries the leader's session id;
a changed id means the leader restarted and forgot every request, so the follower ends its
in-flight requests as `cancelled` (a `coord.request` event with `error` "the leader restarted")
and reopens its pause gate. The WebSocket `hello` carries the instance role
(`instance.role`).

| Topic | Class | `data` |
|---|---|---|
| `coord.request` | discrete | `CoordRequest` (new or merged) |
| `coord.phase` | state (key = request id) | `{id, kind, phase, peers}` |
| `coord.notification` | discrete | `{kind: guidingLost \| guidingRecovered \| guidingStarted \| guidingStopped \| sequenceStart \| sequenceStop \| sequenceAbort \| targetChanged \| custom, from, payload}` |
| `coord.hold` | discrete | `{hold, state: "created" \| "released" \| "expired"}` |
| `coord.peer` | discrete | `{instance, id, link: "up" \| "lost", role}` |

A follower daemon mirrors the leader's `coord.*` events into its own stream, so a client of either instance sees the same group.

Peer devices (wave 4). A follower with `--sim`/a configured leader selects the leader's mount as
device `peer:mount` (backend `peer`, read-only) and the guider source `peer` (`GET guider`
`source: "peer"`, `GuiderSourceDto`/`GuidingSource` `peer`, device id `guider:peer`). Both mirror the
leader's `device.state` and `guider.state` events; while the peer link is down the mirrored status
is blank and the mount property `peer.stale` is `true`. A device selection may carry
`readOnly: true` (omitted when false): an `alpaca`/`indi` mount opened that way answers every
write with `409 peer-read-only`. Refusals on a follower: every mount write (`slew`, `sync`, `park`,
`unpark`, `home`, `flip`, `stop`, `tracking`, `park-position`, `pulse`, jog, sequence slews) and
every guider write (`start`, `stop`, `dither`, `pause`, ...) answer `409 peer-read-only` with reason
`peer-read-only` (argument `leader`); connecting a writable mount on a follower answers `409
peer-read-only` with reason `follower-mount-must-be-read-only`. Stills of a coordinated capture
wait at the group gate between frames; `GroupAction::AbortExposure` discards the running frame
and retakes it. Group frames carry the FITS/XISF keywords `FSKINST`, `FSKGRP`, `FSKBARR`,
`FSKDIST`, `FSKDITH`, `FSKGUIDE`.

Kinds:
- barrier: `dither`, `meridianFlip`, `centering`, `targetChange`, `park`, `safetyUnsafe`;
- lease: `hold`;
- notification: `guiding*`, `sequence*`, `custom`.

Validation:
- A follower creating a mount-moving kind without `followerMayMoveMount` gets `403 forbidden` with `code: "coordination-not-permitted"`.
- An unknown kind gets `422`.

A follower set up through the API (`leader_rules`) takes `maxWaitS`, `onLeaderLost`, `followTarget` and `followGroupSequence` from the leader each time the link comes up. Policies are read from `ferroskyd.toml [peers]`: `maxWaitS`, `prepareTimeoutS`, `settleTimeoutS`, `coalesceS`, `onLeaderLost`, `pauseOnGuidingLost`, `followTarget` and `followGroupSequence`. They are reported in `GET coordination`.

Sequencer integration (wave 5). In a group every sequence instruction first waits at the group
gate; while it waits, a `sequence.node` event carries `detail: "waiting for group"`. Items that
move the mount run inside a barrier on the leader: `trigger.ditherAfterExposures` and
`guider.dither` (`dither`; through the guider job when a guider is connected, else by mount
pulses), `trigger.meridianFlip`/`trigger.programmableMeridianFlip` (`meridianFlip`), `mount.slew`,
`plateSolve.center` and `plateSolve.centerAndRotate` (`targetChange` when the J2000 target is more
than 1 arcmin from the shared target or none is shared, else `centering`; the shared target then
moves), `trigger.centerAfterDrift` (`centering`) and `mount.park` (`park`). On a follower the dither
is forwarded to the leader (skipped while the leader is lost), and the other mount-moving items do
nothing (with the node detail "the group leader moves the mount"), except a slew or centering with
a J2000 target under `followerMayMoveMount`, which is forwarded. `autofocus.runAutofocus` and the
autofocus triggers place a hold (`reason: "autofocus"`, at most 600 s) for the run. A stop from
the group (`safetyUnsafe`, `onLeaderLost = "abort"`, the leader's `sequenceStop`/`sequenceAbort`
under `followGroupSequence`) cancels the run like `POST sequencer/stop`; `sequenceStart` starts the
loaded sequence (not one that switches profiles). With `followGroupSequence`, the leader's
`POST sequencer/start` and `POST sequencer/stop` send `sequenceStart`/`sequenceStop` with payload
`{ "scope": "group" }`. The follower's heartbeat carries `sequence` (`ready`, `running`,
`finished`, `failed`, `stopped`). A follower that never reached its leader reports the link lost
after `link_lost_s` as well.

Instructions (group `peer`, "Group"; an instance without `[peers]` fails preflight validation with
"requires a group"):

| Kind | Parameters | Behaviour |
|---|---|---|
| `peer.waitForGroup` | `timeoutS` 1 to 86400 | Waits until every instance in the leader's `expected` list has its link up (at least one follower when the list is empty; a follower waits for its own link). |
| `peer.signal` | `name` 1 to 64 characters, optional `payload` (any JSON) | Sends a `custom` notification `{ "name", "data": payload }`. |
| `peer.waitForSignal` | `name`, `timeoutS` 1 to 86400 | Consumes a latched signal of that name received earlier in the run, or waits for one. |

A timeout fails the item (its retry policy applies). Expression symbols: `group.role`
(`leader`, `follower`, `standalone`), `group.targetName`, `group.targetRaDeg` and
`group.targetDecDeg` (the shared target, J2000).

## 13. Night scheduler

The scheduler plans the night from projects (targets, exposure goals, constraints), the sky, the
safety state and the booked progress. Projects are instance-wide data; the site, horizon and filters come from
the active profile, the preferences from `settings.scheduler` (section 10.3). Every call is made
on the instance that owns the equipment.
Preview serializes the progress map in project UUID order. Use the project rank for priority.

Planning is event driven: a decision is made when the sequence host asks for the next action
(`next`), once per exposure; nothing polls. `evaluate` and `preview` never change the store, the
engine or the event stream.

### Routes

| Method and path | Scope | Result |
|---|---|---|
| `GET /scheduler` | read | `200 SchedulerStatus {running, visit, last, pinNext, skipped, lastDecisionAt}` |
| `GET /scheduler/projects` | read | `200 {projects: [StoredProject], unreadable: [{path, message}]}` by rank; one unreadable file does not hide the others |
| `POST /scheduler/projects` | control | `201 StoredProject` with `ETag` and `Location`; the project is added at the end of the priority order; `422` pointers into the project; `409` reason `scheduler-project-limit` |
| `GET /scheduler/projects/{id}` | read | `200 StoredProject {project, revision, updatedAt}` with `ETag`; `404` reason `scheduler-project-not-found` |
| `PUT /scheduler/projects/{id}` | control | `200` with the new `ETag`; the rank stays; `412` reason `scheduler-project-changed` on a stale `If-Match`; `422` pointers. Editing the running target ends its visit at the next check |
| `DELETE /scheduler/projects/{id}` | control | `204` (project and ledger); `409` reason `scheduler-project-active` during its visit; `412` on a stale `If-Match` |
| `PUT /scheduler/priorities` | control | body `{order: [projectId]}`, every id exactly once, highest priority first; `200` the project list; `422` pointer `/order` reason `scheduler-order-invalid` |
| `GET /scheduler/projects/{id}/progress` | read | `200 [TargetProgress]` with `acquired`, `accepted`, `rejected`, `pending`, `complete` per goal and `percent` per target (integration time) |
| `GET /scheduler/projects/{id}/frames?targetId&goalId&grade&limit&cursor` | read | `200 {frames, next}` in booking order; `grade` is `pending`, `accepted` or `rejected`; `limit` 1 to 500 (default 100); `422` pointers `/limit`, `/grade`, `/cursor` |
| `PATCH /scheduler/projects/{id}/frames/{imageId}` | control | body `{grade: "accepted" \| "rejected"}`; `200 FrameEntry`; the grade is final (`manual`); `404` reason `scheduler-frame-not-found` |
| `GET /scheduler/decision` | read | `200 Outcome`, the last decision shown; `404` reason `scheduler-no-decision` before the first |
| `POST /scheduler/evaluate` | read | body `{at?}`; `200 Outcome` for that time (default now), nothing recorded |
| `POST /scheduler/preview` | read | body `{at?, until?}`; `200 Preview {blocks, first, progress, estimates}`: the night simulated with the same planner on a virtual clock, including the configured overheads; without `at`, from now on, or the coming night when this one is over |
| `GET /scheduler/plans` | read | `200 [PlanSummary {id, name, savedAt, projects, targets}]`: the saved night plans by name; `targets` are the names of the targets that are switched on |
| `POST /scheduler/plans` | control | body `{name}`; `200 PlanSummary`: the current projects are saved under this name, a plan with the same name is replaced; `409` reasons `scheduler-plan-empty`, `scheduler-plan-limit` (200) |
| `POST /scheduler/plans/example` | control | body `{name}`; `200 PlanSummary`: an example with four well-known targets that follow each other over the coming night at the site of the profile; saved, not loaded; `409` reason `scheduler-no-dark-time` when the night has no two dark hours |
| `POST /scheduler/plans/{id}/load` | control | `200` the project list: the projects of the plan return as saved, first in the order and with their progress; all others are switched off, none is deleted; `404` reason `scheduler-plan-not-found` |
| `DELETE /scheduler/plans/{id}` | control | `204`; the projects stay |
| `PUT /scheduler/pin` | control | body `{targetId}`; `200 SchedulerStatus`; the target runs first the next time it is ready (one shot); a running visit ends, and the scheduler decides anew at its next step; `404` reason `scheduler-target-not-found` |
| `DELETE /scheduler/pin` | control | `200 SchedulerStatus`, the pin is cleared |
| `POST /scheduler/skip` | control | body `{targetId}`; `200 SchedulerStatus`; skips the target for the current night; `404` reason `scheduler-target-not-found` |

`POST /scheduler/build` (read scope) returns an unsaved native sequence with
the normal start and end areas, a root unsafe trigger and one dynamic scheduler.
The body accepts `options` (sequence-wide settings) and `scheduler` with
`idleWaitMaxS` (60–86400), `retainChildren` (10–1000) and `targetOptions`
(acquisition, solveExposureS, autofocus, meridianFlip, ditherEvery, startGuiding).
Omitted limits use profile settings. Invalid options return 422 with field pointers.
Building neither starts a visit nor loads the sequence. Use the normal sequencer load
and start routes. The item descriptor flag `dynamicChildren` identifies containers
that request further children at runtime.

Planning failures on `evaluate`, `preview` and project writes: `409 invalid-state` reason
`scheduler-site-missing` (no valid observing site), `503 unavailable` reason
`scheduler-plan-unavailable` (a sky calculation failed), `422` with pointers under `/scheduler`
for invalid profile settings (for example `/scheduler/defaultProject/...`). The reasons have
messages in `errors.ftl` of both languages.

### Decision, reasons and scores

```json
Outcome = {
  "decision": { "kind": "exposure", "visit": {...}, "projectId": "...", "targetId": "...", "goalId": "...",
                "targetName": "M 81", "coordinates": {"raDeg": 148.888, "decDeg": 69.065}, "filter": "L",
                "exposureS": 120.0, "gain": 100, "offset": 30, "binning": 1, "newVisit": true }
              | { "kind": "wait", "until": "...", "reason": "nothingVisible" | "unsafe" | "twilight", "nextTarget": "..." | null }
              | { "kind": "done" },
  "rejections": [ { "projectId": "...", "targetId": "..." | null, "goalId": "..." | null, "reason": Rejection } ],
  "scores": [ { "targetId": "...", "total": 0.71, "priority": 1.0, "percentComplete": 0.4, "settingSoonest": 0.8,
                "meridianWindow": 0.9, "stickiness": 0.0, "moonTolerance": 0.0, "tieRank": 0 } ],
  "continued": false
}
Rejection = { "kind": "disabled" | "skipped" | "complete" | "noFilter" | "dateRange" | "notVisible" | "maxAltitude"
              | "meridianWindow" | "flipPause" | "hourAngle" | "twilight" | "moon" | "moonMustBeDown"
              | "unsafe" | "outscored" }
          | { "kind": "visibleLater", "at": "..." }
```

Every project, target and goal that does not run appears once with the reason of the filter at
which it dropped out (a target or project takes the reason of its latest-failing child; the
filters run in the order disabled, skipped, complete, noFilter, dateRange, visibility, twilight,
Moon, later, unsafe, outscored). `visibleLater.at` is the start of the next usable window. While
the minimum time span of a visit runs only the continue check is evaluated (`continued: true`, no
scores).

The reason ids are the kebab-case form of the `kind`; clients show the messages
`scheduler-reject-<id>` and `scheduler-wait-<id>` of their catalogue (the GUI ships them in
`locales/<lang>/scheduler.ftl`; `scheduler-reject-visible-later` takes a variable `at`).

### Events

| Topic | Class | `data` |
|---|---|---|
| `scheduler.decision` | state | `{at, decision, rejections (first 10), rejectionTotal, scores (first 10), continued}`; also published after an event that changes the plan (project, priority, pin, skip, safety, profile) |
| `scheduler.visit` | discrete | `{projectId, targetId, state: "started" \| "ended", why?}`; `why` is `switched`, `complete`, `windowEnd`, `invalidated`, `stopped` or `failed` |
| `scheduler.progress` | state (key = project id) | `{projectId, targets: [TargetProgress]}` |
| `scheduler.frame` | discrete | `{projectId, entry: FrameEntry}` after booking and after each grade |
| `scheduler.project` | discrete | `{id, revision?, deleted}` |

### Booking and keywords

A frame is booked only when a light frame from the main camera has been saved (`image.saved`)
inside a running visit and matches the decided goal (filter, exposure within 1 %). A cancelled
exposure books nothing. With grading off a booked frame is accepted at once; with grading on it is
`pending` until the grading job (own task, bounded queue of 64) has judged it against the recent
accepted frames of the same target, filter and exposure. Frames taken inside a visit carry the
FITS and XISF keywords `FSKPROJ` and `FSKTARG` (project and target UUID, simple form).

## 14. Photographic surveys

The daemon fetches the pictures and hands them to its clients. `GET /surveys/sources` lists the
surveys, the default first, each with `attribution`, `license`, `licenseUrl`, `maxOrder`,
`skyPercent` (part of the sky with pictures) and `offline`. Clients must show the attribution.
The list and its hosts are fixed; clients cannot supply URLs, paths or filenames. Only HTTPS,
redirects are disabled.

| ID | Finest order | Sky | Credit | Terms |
| --- | --- | --- | --- | --- |
| `dss2-color` (default) | 9 | 100 % | STScI, NASA, CDS | [CC BY-NC-SA 4.0](https://archive.stsci.edu/publishing/data-use) |
| `dss2-red` | 9 | 100 % | Digitized Sky Survey, STScI/NASA, CDS | [CC BY-NC-SA 4.0](https://archive.stsci.edu/publishing/data-use) |
| `sdss9-color` | 10 | 36 % | Sloan Digital Sky Survey, CDS | [CC BY 4.0](https://www.sdss.org/collaboration/image-use-policy/) |
| `panstarrs-color` | 11 | 76 % | PS1 Science Consortium, STScI/MAST, CDS | [free use with credit](https://registry.opendata.aws/mast-panstarrs/) |
| `2mass-color` | 9 | 100 % | University of Massachusetts, IPAC/Caltech, CDS | [public domain](https://irsa.ipac.caltech.edu/data/2MASS/docs/releases/allsky/faq.html) |
| `nsns-halpha` | 6 | 64 % | Northern Sky Narrowband Survey, Stefan Ziegenbalg | [CC BY-NC-SA 4.0](https://www.simg.de/nebulae3/dr0_2/) |

The terms were read on 2026-12-25. The H-alpha surveys of Finkbeiner, SHASSA and VTSS are left
out, because their finest tiles are far too coarse for a camera frame.

Settings > HiPS manages DSS2 Color, the only survey for use without internet, on the connected
daemon. The other surveys are only fetched while somebody looks at them.

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/api/v1/surveys/sources` | read | Available survey IDs, attribution and geometry |
| GET | `/api/v1/surveys/{source}/properties` | read | HiPS properties as text |
| GET | `/api/v1/surveys/{source}/allsky` | read | JPEG preview sheet |
| GET | `/api/v1/surveys/{source}/tiles/{order}/{dir}/{file}` | read | JPEG tile, e.g. `dss2-color/tiles/3/0/334.jpg` below the surveys root |
| GET | `/api/v1/surveys/downloads` | read | Local inventory, active job ID, free bytes when available and cumulative levels |
| POST | `/api/v1/surveys/downloads` | admin | `{"order":3}` starts or resumes a `surveys.download` job |
| DELETE | `/api/v1/surveys/downloads` | admin | Start a `surveys.delete` job for all managed DSS2 files |

Orders 0 through 5 include every lower order and the order-3 Allsky preview.
The UI defaults to order 3 (1,021 files). The estimate assumes 64 KiB per
missing JPEG and 1 MiB for the preview. The daemon reserves another 128 MiB
when free space is known. File sizes vary.

Writes return HTTP 202. Use the standard jobs interface for progress and
cancellation. Completed tiles remain available after cancellation or a failed
transfer. Repeat the POST to fetch only missing files. Each file is published
with an atomic rename under `surveys/dss2-color` in the shared data root, alongside the instance directories.
The image routes check these files before the cache on disk: 256 MiB for DSS2 Color and 64 MiB for
each other survey, the oldest pictures go first.
Use `?offline=true` to skip network requests and return 404 on a miss.
A place that the survey did not photograph answers 404 with the reason `survey-empty`; it is no
failure. Tiles in PNG arrive as JPEG. Individual tiles accept orders 0 to `maxOrder`, with
the directory rounded down to the nearest 10,000 indices. The proxy uses
at most eight concurrent transfers per daemon. Duplicate requests share a
cache fill. Interrupted writes never replace a complete image.

## 15. Camera field and mosaic planning

`POST /api/v1/framing/fov` (read) takes `{}` for connected sensor geometry
and active telescope focal length, or an explicit `train` as below. Fields
are in degrees and the sampling scale is in arcseconds per unbinned pixel.

`POST /api/v1/framing/mosaic` (read) previews a row-major tangent-plane
layout. `POST /api/v1/framing/mosaic/targets` (control) saves the same layout
as favourites in one profile update. Neither operation moves the mount.
Use a distinct target name and 1 to 256 panels, J2000 degrees, camera angle
north through east, and a fractional overlap in [0,1).

```json
{"name":"M42","raDeg":83.81866666666664,"decDeg":-5.389666666666667,
 "rotationDeg":-12,"rows":2,"columns":3,"overlap":0.2,
 "train":{"widthPx":3000,"heightPx":2000,"pixelUm":3.76,"focalMm":500}}
```

**The framing of a picture.** `POST /api/v1/framing/file` (control) takes `{"root":"images","path":"M42/old.fits"}`
below the configured file roots; `POST /api/v1/framing/file/upload` (control) takes the picture itself
as `application/octet-stream`, at most `files.max_upload_bytes`, and deletes it after the job. Both start a
`framing.file` job (202) that can be cancelled. A FITS file with valid WCS keywords is only read;
any other FITS or XISF picture goes to the configured plate solvers, with the position, focal length and pixel
size of its header as hints, and once more without them when that finds nothing. The result:

```json
{"center":{"raDeg":83.82,"decDeg":-5.39},"positionAngleDeg":30.2,
 "widthDeg":1.72,"heightDeg":1.15,"objectName":"M 42","solver":"astap"}
```

`positionAngleDeg` is the angle for `rotationDeg` of a target and for the rotator, also for a mirrored picture;
`solver` is absent when the header had the position. Reasons of a failure: `framing-file-not-fits`,
`framing-file-too-large`, `framing-file-unreadable`, `framing-file-no-match` (the solver found nothing),
`framing-file-no-solver`, `framing-file-solver-failed`, `framing-file-busy` (another upload is running) and
`file-not-found`.

## 16. Local landscapes

All routes below are relative to `/api/v1`. Landscape identifiers use one to
64 lowercase ASCII letters, digits, hyphens or underscores.

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/landscapes` | read | Installed identifiers including the built-in `touchnstars` |
| GET | `/landscapes/{id}/properties` | read | Horizontal frame, order 0, PNG, tile width 256 |
| GET | `/landscapes/{id}/tiles/0/{index}` | read | RGBA PNG of one NESTED face from 0 to 11 |
| GET | `/landscapes/{id}/allsky` | read | 1024 by 768 RGBA PNG with four columns of faces in row-major order |
| POST | `/landscapes/custom` | admin | 202 conversion job, replacing `custom` on success |

Upload a binary `image/png` panorama with an alpha channel, transparent sky
and opaque ground. Use a 2:1 equirectangular image up to 4096 by 2048 pixels
and 8 MiB. North is at the left edge, east at 25 percent and the zenith at
the top. Local tile longitude is negative azimuth. Image columns use the
second face axis. The client treats alpha values of 128 and above as opaque
when picking objects. The active site horizon still applies.

Read progress with `GET /jobs/{id}` and cancel with `DELETE /jobs/{id}`.
Conversion runs on a blocking worker. Cancellation before publication or a
failed conversion keeps the previous pack. To add a local data pack, place
a complete sheet in `surveys/landscapes/{id}.png` under the shared data
root. Reserve `touchnstars` and `custom` for the supplied and imported packs.

## 17. Notifications and night reports

All routes are relative to `/api/v1`. Additive to v1. The daemon sends short messages to
ntfy, Pushover, Discord, generic JSON webhooks and email, and builds one report per session.
`GET /system/capabilities` lists the channel kinds the build supports in `notificationChannels`
(`ntfy`, `pushover`, `discord`, `webhook`, `email`).

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/notifications/channels` | read | `200 {items: NotificationChannel[]}` in creation order |
| POST | `/notifications/channels` | admin | `201 NotificationChannel` with `Location` and `ETag`; `422` reason `notification-channel-invalid` (also a duplicate name); `409` reason `notification-channel-limit` (16 channels) |
| GET | `/notifications/channels/{id}` | read | `200 NotificationChannel` with `ETag`; `404` reason `notification-channel-not-found` |
| PUT | `/notifications/channels/{id}` | admin | `200 NotificationChannel`; `If-Match` is checked (`412` reason `etag-mismatch`) |
| DELETE | `/notifications/channels/{id}` | admin | `204`; `If-Match` is checked when sent |
| POST | `/notifications/channels/{id}/test` | control | `202` job `notifications.test`; it fails with reason `notification-delivery-failed` {channel, detail} |
| GET | `/notifications/rules` | read | `200 {items: {id, summary, severity, defaultEnabled, coalesceSeconds}[]}` |
| GET | `/notifications/deliveries` | read | `200 {items, nextCursor, counters}`, newest first (the last 200 are kept); `limit`, `cursor` (`400` reason `cursor-invalid`) |
| GET | `/notifications/reports` | read | `200 {items: ReportSummary[], nextCursor}`, newest first; `limit`, `cursor` |
| POST | `/notifications/reports` | control | `201 SessionReport` with `Location`: closes the open session by hand; `409` reason `notification-report-no-session` when none is open |
| GET | `/notifications/reports/latest` | read | the newest report; `404` reason `notification-report-not-found` |
| GET | `/notifications/reports/{id}` | read | `SessionReport`; `?format=json` (default), `markdown` or `html` (one page without scripts or external resources; `?lang=en\|de` picks its language, default from the report settings); another value is `422` pointer `/format` or `/lang` |
| DELETE | `/notifications/reports/{id}` | control | `204`; the pictures of the night and saved pages stay |
| GET | `/notifications/reports/{id}/pictures/{index}` | read | `image/jpeg`, at most 1024 px wide: the sharpest frame of target `index`; `404` reason `notification-report-no-picture` when there is none |
| GET | `/notifications/report-settings` | read | `200 ReportSettings` `{language, savePage, attachPage}` |
| PUT | `/notifications/report-settings` | admin | `200 ReportSettings`; a field left out gets its default (`en`, `true`, `true`) |
| POST | `/notifications/reports/{id}/send` | control | `202` job `notifications.send-report`; optional body `{channelIds}` (default: every enabled channel); it fails with reason `notification-delivery-failed` only when no channel accepted the message |

**Channels.** A channel has `name` (1 to 64 characters, unique), `enabled` (default `true`),
`rules` (default: the rules marked `defaultEnabled`) and `settings`, tagged by `kind`:
`ntfy {server, topic, token}`, `pushover {apiUrl, appToken, userKey, device}`,
`discord {webhookUrl}`, `webhook {url, token}` and
`email {server, port, security, username, password, from, to[]}`. `security` is `tls` (default,
port 465), `startTls` (587) or `none` (25, for a mail server in the own network); `from` defaults
to the user name, `to` has 1 to 10 addresses. A stored password belongs to its `server`: a request
that names another server must send the password again. URLs must be `http` or `https`. Fields that
are secrets (`token`, `appToken`, `userKey`, `webhookUrl`, webhook `url`, `password`) are **write-only**:
a response, an event, a log line and a diagnostics bundle show `{set: true|false}` only, and
`target` shows host and port without path or credentials. In a request, a string sets the
secret, `""` clears it, and `{set: true}` or leaving it out keeps the stored value. The `etag`
field of a channel equals its `ETag` header.

**Rules.** `sequenceFinished`, `sequenceFailed`, `jobFailed`, `deviceLost`, `safetyUnsafe`,
`guidingLost`, `meridianFlipFailed`, `promptOpened`, `imageSaveFailed`, `sequenceWarning`,
`sessionReport`. All
except `jobFailed` and `promptOpened` are on by default. `jobFailed` ignores sequence jobs,
meridian flips and notification tests.

**Delivery.** The service never blocks the event bus. A bounded queue of 64 feeds the delivery
task; a message that finds the queue full is counted as `dropped`, repeats of the same rule and
subject inside 60 s are counted as `coalesced`. A transport error, timeout, `429` or `5xx` is
retried after 2, 8 and 30 s (at most 4 attempts); other `4xx` answers fail at once. Every
request has a 10 s timeout and redirects are not followed. `errorClass` is `timeout`,
`connect`, `rejected`, `rateLimited`, `unavailable` or `invalid`.

**Night report.** A session starts with the first light frame or sequence run and ends when
the sequence finishes, fails or stops (`closeReason` `sequenceFinished`, `sequenceFailed`,
`sequenceStopped`), when you close it by hand (`manual`) or at astronomical dawn (`dawn`; the
sun altitude comes from the active profile site). The report holds counts and exposure per
target and filter, median HFR and star count, guiding RMS and star-lost count, autofocus runs,
flips, faults and a timeline of at most 200 moments.

`details` (since 0.2.56, missing in older reports) adds:

- `profile`, `devices` and `utcOffsetMin`, the offset for local times;
- `time`: seconds and count per use (`exposure`, `unsafe`, `offline`, `flip`, `autofocus`,
  `centering`, `guiding`, `calibration`, `devices`, `waiting`, `other`). Steps overlap, so each
  instant counts for the first use in this order; the sum is the length of the session;
- `yieldShare`: exposure as a share of the time that was neither `unsafe` nor `offline`;
- `spans`: the same as a course without gaps, with the target of each exposure;
- `frames`: every light frame (at most 3000) with HFR, FWHM, eccentricity, stars, background,
  guiding error, altitude, temperatures and focuser position. `blurred` marks an HFR above 1.3
  times the median of the same target and filter, `fewStars` a star count below half of it, with
  at least four frames to compare;
- `autofocus` and `quality` (minimum, maximum, median and variation of each measurement);
- `targets`, in the order of the report: first and last frame, coordinates, position angle,
  quality, altitude curve of the target and the Moon, whether a picture is stored, earlier
  sessions with the same target name, and the exposure of all sessions per filter.

`GET /notifications/reports/latest` and `/{id}` return the details (`?details=false` leaves them out), `ReportSummary` has none.

A report lives in `<data>/reports/<uuid>.json`, its details and pictures in the folder
`<data>/reports/<uuid>/`; the newest 365 are kept. The open session is written to
`<data>/session-open.json` 10 s after a frame and otherwise every minute. After a crash or a
restart the session continues, the gap counts as `offline` and the timeline has an `interrupted`
entry. A session older than 12 h is closed instead.

When the save queue is drained, the `sessionReport` rule sends a short summary with a JPEG of
the last image to every channel that has the rule. With `attachPage`, email and Discord channels
get the page as a file (Discord up to 9 MB). With `savePage`, the page is also saved as
`Reports/night-<date>-<time>.html` in the picture folder.

**Topics.** `notification.delivered` and `notification.failed` (payload `NotificationDelivery`:
`id`, `at`, `channelId`, `channelName`, `rule`, `title`, `outcome`, `attempts`, `error`,
`errorClass`) and `report.created` (payload `ReportSummary`), all discrete.

**Config file.** `<data>/notifications.toml` holds the channels and their secrets in clear
text. It is written atomically with owner-only permissions (`0600` on Unix) and is never part
of a diagnostics bundle. Edit channels through the API.

## 18. GNSS, site and time sync

All routes are relative to `/api/v1`. Additive to v1. There is usually no internet in the field,
so the daemon can take its position and the time from a GNSS receiver on the host or from the
client's device (phone or laptop). `GET /system/capabilities` lists the receiver kinds the build
can read in `gnssSources` (`nmeaSerial`, `gpsd`) and, since wave 3, the planetarium programs in
`planetariumSources` (section 19).

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/site/gnss` | read | `200 GnssState` |
| POST | `/site/sync` | admin | `202` job `site.sync` (result `SiteSyncResult`); `409` reason `site-far-move-unconfirmed` (with `distanceKm`, `confirmDistanceKm`) or `gnss-not-configured`; `422` for an invalid position or timeout |
| GET | `/system/time` | read | `200 {utc, timezone, utcOffsetS, clockSource, offsetS, lastSyncAt?, lastSyncSource?, canSetHostClock}` |
| POST | `/system/time/sync` | admin | `200 TimeSyncResult`; `403` reason `clock-set-not-permitted`; `409` reasons `time-sync-busy`, `gnss-no-fix`, `gnss-no-time`, `gnss-not-configured`; `422` for a missing or implausible `utc` |

**GNSS receiver.** The active profile selects it in `settings.gnss`:
`{source: none|nmeaSerial|gpsd, serialPort, baud, gpsdHost, gpsdPort}`. The default is `none`
and nothing runs. An empty `serialPort` searches every serial port and `baud: 0` tries 9600,
4800, 2400, 19200, 38400, 57600 and 115200 (the NINA search). `gpsd` connects to
`gpsdHost:gpsdPort` (default `localhost:2947`) and reads `TPV` and `SKY` reports. A fix needs
the receiver to say so (NMEA GGA or GNS quality above 0 and not manual or simulated, gpsd mode
3). Changing the profile or its `gnss` section restarts the reader. Reading runs on a dedicated
thread, never on a tokio worker, and the daemon reconnects after 1 s, doubling up to 10 s.

`GnssState` has `state` (`off`, `searching`, `fix`, `error`), `source`, `reason` and `detail`
while in error, `fix` (`latitudeDeg`, `longitudeDeg`, `elevationM`, `utc?`, `quality`,
`satellites?`, `hdop?`, `receivedAt`), `fixAgeS` and `since`. The last fix stays after a link
loss so that its age shows how stale it is. Reasons: `gnss-host-invalid`, `gnss-connect-failed`,
`gnss-device-not-found`, `gnss-no-fix` (a serial receiver sent no fix sentence for 5 s or gpsd
sent nothing for 10 s) and `gnss-link-lost`. Topic `gnss.state` (payload `GnssState`, a state
event that coalesces) is published when `state` or `reason` changes, not for every fix.

**Site sync.** `POST /site/sync` takes `{source: device|gnss|planetarium|mount, latitudeDeg?, longitudeDeg?,
elevationM?, timeoutS?, confirm?}`. Source `device` needs both coordinates (elevation keeps its
value when absent). Source `gnss` waits up to `timeoutS` (default 30, at most 300) for a fix at
most 15 s old and uses its latitude, longitude and elevation; without one the job fails with
reason `gnss-no-fix`. The site is written through the same path as `PUT /site` (validation,
`settings.changed` with pointers under `/site`), so `GET /site` and its `ETag` change; name,
observer and horizon are kept. A move of more than `[site] confirmDistanceKm` (default 10) is
refused with `409 site-far-move-unconfirmed` unless `confirm` is `true`; for source `device`
this answers the request itself, for source `gnss` it is checked at once when a fresh fix
exists and otherwise fails the job with the same reason. The job result is `{source,
distanceKm, latitudeDeg, longitudeDeg, elevationM, etag, changed, fix?}`. A sequence that is
already running keeps the site it cached for its current target and uses the new site from its
next target. Source `mount` takes the site of the connected mount (`409 mount-no-site` without one).
A site from any other source, also from `PUT /site`, goes on to the connected mount as
`mountSiteSync` allows. Source `planetarium` takes the site from a planetarium program, see
[section 19](#19-planetarium-m14).

**Time sync.** `POST /system/time/sync` takes `{source: client|gnss|mount, utc?, mode?, force?}`.
Source `client` needs the client's current `utc` (a year between 2020 and 2100); network latency
counts as error, so send it from a fresh request. Source `gnss` uses the satellite time of the
newest fix plus the time it has waited. Source `mount` uses the clock of the connected mount
(`409 mount-no-time` without one). A time from any other source goes on to the connected mount unless
`mountTimeSync` is `never`. `mode` is `auto` (the default), `host` or `offset`:

- `offset` installs a **daemon clock offset**. Every service reads the corrected clock: image
  timestamps (`DATE-OBS`), astrometry, the scheduler, jobs and events. The host clock is not
  touched. The offset is lost at a daemon restart; sync again.
- `host` sets the host clock and is refused with `403 clock-set-not-permitted` (argument
  `detail`: `disabled`, `unsupported` or `refused`) unless `[security] allowHostClock = true`,
  the host runs Linux with systemd-timedated and the operating system's policy accepts a
  non-interactive `org.freedesktop.timedate1.SetTime` (timedated refuses while NTP is active).
  On Windows and macOS it is always refused.
- `auto` tries `host` when `canSetHostClock` is true and falls back to `offset` otherwise or
  when the helper refuses; `fallbackReason` then says `clock-set-not-permitted`.

A difference below `[time] minOffsetS` (default 2 s) changes nothing (`applied: none`). A sync
during an exposure or a sequence answers `409 time-sync-busy` unless `force` is `true`. The
result is `{applied: host|offset|none, source, deltaS, offsetS, utc, fallbackReason?}`;
`deltaS` is how far the daemon clock was behind the source.

`GET /system/time` adds `clockSource` (`system`, or `offset` while an offset is installed),
`offsetS`, `lastSyncAt` and `lastSyncSource` (only after a sync that changed something) and
`canSetHostClock`. Clients that predate these fields ignore them. `uptimeS` in
`/system/info` is measured on a monotonic clock, so a sync does not change it.

**Config file (`ferroskyd.toml`).**

```toml
[security]
allowHostClock = false   # Linux only: let admin clients set the host clock via timedate1

[site]
confirmDistanceKm = 10.0 # site sync beyond this distance needs confirm

[time]
minOffsetS = 2.0         # smaller differences are ignored
```

## 19. Planetarium

All routes are relative to `/api/v1`. Additive to v1. Ferrosky reads what a planetarium program
on the observer's PC or the Pi shows: the selected object (or the centre of the chart), the
observing site and, where the program offers one, the rotation of its field-of-view frame. It
only asks when a client calls a route; nothing runs in the background. The protocols are ported
from NINA. `GET /system/capabilities` lists the programs in `planetariumSources`.

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/planetarium/target?source=` | read | `200 PlanetariumTarget`; `409` `planetarium-not-configured` or `planetarium-no-selection`; `502` `planetarium-unreachable` or `planetarium-bad-answer`; `504` `planetarium-timeout` |
| GET | `/planetarium/site?source=` | read | `200 PlanetariumSite`; the same errors except `planetarium-no-selection` |
| POST | `/site/sync` | admin | source `planetarium` with optional `planetarium` (program) in the body; see [section 18](#18-gnss-site-and-time-sync-m14) |

**Programs.** `source` is `stellarium`, `cartesDuCiel`, `theSkyX`, `hnsky` or `c2a`; without it
the daemon uses `settings.planetarium.preferred`, and without that answers `409
planetarium-not-configured`. Every exchange has a 5 s timeout.

| Program | Transport and default port | Target | Rotation |
| --- | --- | --- | --- |
| Stellarium (remote control plug-in) | HTTP 8090 | the selected object; the centre of the view when nothing is selected (`404`) or the Oculars CCD frame is on (then named after the selection) | the Oculars CCD angle, reversed (`360 - angle`), when the CCD frame is on |
| Cartes du Ciel | TCP 3292 | `GETSELECTEDOBJECT`, else the chart centre (`GETRA F`, `GETDEC F`); positions of date are converted to J2000 | none |
| TheSkyX | TCP 3040 | with `theSkyXUseSelectedObject` the selected object (no selection is an object at 0, 0 without a name), else the chart centre | the first visible field-of-view indicator tied to the chart centre (only with `theSkyXUseSelectedObject` off) |
| HNSKY | TCP 7700 | `GET_TARGET` (`?` means nothing) | none |
| C2A | TCP 5876 | `GetRa;GetDe;` (empty means nothing) | none |

**PlanetariumTarget.** `{source, name?, coordinates, canGetRotation, rotationDeg?,
catalogObjectId?, catalogObjectName?, catalogSeparationArcmin?}`. `coordinates` are J2000
degrees (`epoch` `j2000`). `name` is absent for a chart centre. `rotationDeg` is in `0..360`
and absent when the program shows no frame or cannot tell. The catalogue fields name the object
of the loaded packs within 1 arcminute of the position: the one whose id, name or alias equals
the program's name (`M 42` equals `M42`), otherwise the nearest. They are absent when the
catalogue holds none. **PlanetariumSite.** `{source, latitudeDeg, longitudeDeg, elevationM}`,
longitude east positive (Cartes du Ciel, TheSkyX and HNSKY count it west positive; the daemon
flips it). Programs without an elevation report 0.

**Site sync.** `POST /site/sync` with `source: planetarium` reads the site of the program
(`planetarium` in the body, else the preferred one) and writes it like the other sources,
including the confirmation beyond `[site] confirmDistanceKm`. The elevation is kept when the
program reports 0. The job result has `planetarium` (the program) in addition to the fields of
section 18. Failures: `409 planetarium-not-configured` at once, and the reasons of the table
below as job failures.

**Reasons** (problem `reason`, with `reasonArgs`): `planetarium-not-configured`,
`planetarium-unreachable` (`address`, `detail`), `planetarium-timeout` (`address`, `seconds`),
`planetarium-no-selection`, `planetarium-bad-answer` (`detail`; a reply the protocol does not
allow, such as text where numbers belong) and `planetarium-catalog-failed` (`detail`).

**Profile.** `settings.planetarium` is `{preferred, stellarium, cartesDuCiel, theSkyX, hnsky,
c2a, theSkyXUseSelectedObject}`. `preferred` is `null` or a program name. Every program has an
endpoint `{host, port}` (defaults `localhost` and the port above; an endpoint is given whole).
Not built: SkytechX and planetarium server mode (Ferrosky as a telescope for Stellarium).

## 20. MCP

Ferrosky serves the [Model Context Protocol](https://modelcontextprotocol.io) on the API
listener, at `/mcp` (not under `/api/v1`). It uses Streamable HTTP, so agent clients such as
Claude Desktop, Claude Code, Cursor or MCP Inspector connect to `http(s)://<host>:7420/mcp`.
The endpoint sits behind the same request-id, compression, CORS, TLS and authentication layers as
the REST API, and a tool call runs through the same route table, scope check and job model as the
matching REST call. `GET /system/capabilities` reports `mcpEnabled`. A daemon built without the
cargo feature `mcp` has no endpoint.

**Protocol versions.** `2025-11-25` (sessions, `Mcp-Session-Id`) and `2026-07-28` (stateless:
no sessions, per-request protocol header). Older versions down to `2025-03-26` still negotiate.

**Authentication.**

| Caller | Result |
|---|---|
| `Authorization: Bearer <token>` | the token's scope (`read`, `control`, `admin`) |
| no token, from a loopback address, `[security] trustLoopback` on | capped to `[mcp] tokenlessScope` (default `read`), whatever REST grants loopback |
| no token, from any other address | `401` `auth-token-required` |
| token of a client outside `[security] allowFrom` | `403` `auth-address-not-allowed` |

`GET /system/principal` (scope `read`) answers with the identity the daemon applies: `{name,
scope, kind}`. Through MCP it shows the capped scope of a tokenless caller (`kind: tokenless`).

**Origin check.** A request with an `Origin` header (a browser) passes only for loopback and
private addresses (`10/8`, `172.16/12`, `192.168/16`, `169.254/16`, `fc00::/7`, `fe80::/10`),
`localhost`, `*.local`, the daemon's own host name and the origins in `[mcp] allowedOrigins`.
Anything else gets `403` with reason `mcp-origin-not-allowed`. Requests without an `Origin`
(agent clients, scripts) are not browsers and pass.

**Sessions.** At most `[mcp] maxSessions` sessions of protocol `2025-11-25` are open; a further
`initialize` gets `503` with reason `mcp-session-limit` and `Retry-After: 5`. A session without
traffic ends after `[mcp] sessionIdleS`; its next request gets `404` and the client initializes
again. Sessions of `2026-07-28` do not exist.

**Switch at run time.** `GET /system/mcp` returns `{available, enabled, tokenlessScope, toolsets}`;
`PUT /system/mcp` (admin) changes any of the last three without a restart. The choice is stored in
`<data>/mcp.json` and from then on wins over the values of `[mcp]` in the table below. While the
server is off, `/mcp` answers `403` with reason `mcp-switched-off`. A damaged file keeps it off. Turning it off or changing the toolsets ends the open MCP
sessions. An MCP client cannot use this route: a program must not extend its own rights.

**Settings** (`ferroskyd.toml`, section `[mcp]`):

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | serve `/mcp` |
| `tokenlessScope` | `"read"` | scope of a caller without a token (`read`, `control`, `admin`) |
| `allowedOrigins` | `[]` | extra browser origins for the Origin check |
| `maxSessions` | `8` | open sessions |
| `sessionIdleS` | `900` | idle lifetime of a session |
| `toolsets` | `["core"]` | `core` is always on; add `operations` for one tool per REST operation |

**Tools.** The catalogue is generated from the OpenAPI document, so it grows with the API.

- Toolset `core`: `list_operations` (filter with `query`, whose words must all appear in the id, texts,
  path or tag, or with `tag`; `operationId` returns one
  operation with its input and output schema; operations above the caller's scope are
  counted in `notAllowed`, not listed)
  and `call_operation` (`{operationId, arguments}`).
- Toolset `operations` (opt-in): one tool `api_<operationId>` per operation. The input schema has
  the path and query parameters as properties, the JSON request body as `body`, and for job
  operations `waitS`. `$ref`s are inlined as `$defs`; the schemas are JSON Schema 2020-12. The
  output schema is the 2xx JSON body when that is one object. Annotations: `readOnlyHint`
  (GET), `destructiveHint` (DELETE and stop, shutdown, restart), `idempotentHint`,
  `openWorldHint: false`; `_meta` carries `x-ferrosky-scope`. `tools/list` hides tools above the
  caller's scope.
- Toolset `core` also holds the curated tools (declarative, defined in `ferrosky-mcp`
  `core_tools`). They follow the names of the PINS `NINA.Mcp` server where the meaning matches. Their input schemas are closed
  (`additionalProperties: false`), validated before anything runs, and list ranges and enums.
  Tools that start a job also take `wait_seconds`. Right ascension is in hours and declination
  in degrees; both accept sexagesimal text.
  - Status: `get_status`, `get_system_health`, `get_recent_images`, `get_session_summary`,
    `get_events`, `read_log`, `get_night`, `find_targets`, `get_target_visibility`, `get_image`,
    `get_planetarium_target`, `get_job`, `list_jobs`, `cancel_job`.
  - Observatory: `open_observatory` (`POST /observatory/open`, `cool_camera`),
    `stop_all` (`POST /observatory/stop`) and `secure_observatory`
    (`POST /observatory/secure`, `warm_camera`). `stop_all` needs a bearer token: a caller
    without one is refused with `403 mcp-token-required`, whatever its scope.
  - Devices: `connect_equipment`, `connect_device`, `disconnect_device`, `capture_image`, `cool_camera`,
    `warm_camera`, `move_focuser`, `run_autofocus`, `change_filter`, `move_rotator`,
    `control_flat_device`, `control_dome`, `set_switch`.
  - Mount and guiding: `slew_mount`, `park_mount`, `unpark_mount`, `home_mount`,
    `set_tracking`, `plate_solve`, `center_target`, `start_guiding`, `stop_guiding`, `dither`,
    `get_guider_report`, `get_guiding_coach_report`, `list_guide_incidents`,
    `get_guide_incident`.
  - Sequence: `get_sequence`, `list_saved_sequences`, `list_target_templates`, `load_sequence`,
    `add_target`, `clear_targets`, `save_sequence`, `start_sequence`, `stop_sequence`,
    `reset_sequence`, `get_interrupted_sequence`, `resume_sequence`.
  - Platform (admin): `sync_site`, `sync_time`; `test_notification_channel` (control).
  - `get_job` with `wait_seconds` (at most 55) answers when the job ends.
  - Answers are shorter than those of REST: a job that succeeded comes without its last progress
    text, an autofocus run without curve and step details, a guide step with eight values, a
    catalogue object without its source record but with `raHours`.
  - `start_guiding` connects the guider of the profile when none is connected.
  - `get_guide_incident` leaves out the single guide frames; `getGuideIncident` has them.
  - `capture_image` returns the job, the star metrics of the frame (it waits up to 10 s for their
    measurement) and a JPEG of at most 1024
    px on the long side as an image block; `get_image` returns the metrics and a JPEG
    (`width`, at most 1024) of an image by `id`, default the newest.
  - **Sequence guard.** A tool that moves or changes hardware returns `409 sequence-running`
    while a sequence runs. `force: true` overrides it and needs scope `admin` (otherwise
    `403`). Read tools, `stop_all`, `secure_observatory`, `stop_sequence` and job control are
    not guarded.
  - A job that finishes `failed` or `cancelled` within the wait is an `isError` result.
- Operations that cannot be tools: the WebSocket upgrade and routes with a non-JSON request body
  (uploads).
- Job operations take `waitS` (default 30, at most 55; `0` returns at once) and send
  `Prefer: wait=N`. The result is the job: finished, or still running (`state`), poll it with
  `getJob`.
- A problem (4xx, 5xx) is an `isError` result. Its first text block reads `<status> <code>
  [<reason>]: <detail>`, the second is the problem document.
- A response that is not JSON is reported by type and size; fetch it with REST.

### 20.1 Resources (wave 5)

Read-only state as MCP resources. Every read goes through the same route table, scope check and
errors as the matching tool. Both protocol versions list and read them.

| URI | Content | Same as |
|---|---|---|
| `ferrosky://status` | devices, sequencer, guider, running jobs (`application/json`) | `get_status` |
| `ferrosky://sequence/current` | loaded sequence: run state and tree | `get_sequence` |
| `ferrosky://logs/recent` | the newest log lines | `read_log` |
| `ferrosky://images/latest` | the newest image as `image/jpeg`, at most 1024 px on the long side (blob) | `get_image` |
| `ferrosky://session/report` | the report of the latest session | `getLatestSessionReport` |
| `ferrosky://site` | the observing site | `GET /site` |
| `ferrosky://night` | dark window, moon and twilight | `get_night` |

Templates: `ferrosky://images/{id}` (JPEG), `ferrosky://jobs/{id}` and
`ferrosky://notifications/reports/{id}`. An id must be a UUID (otherwise the read fails with
the daemon's `400`). A missing report or image is a resource error (`-32002`, with the daemon's
status and reason in the message), not an empty result.

### 20.2 Notifications

- **`notifications/resources/updated`.** A client subscribes with `resources/subscribe`
  (`2025-11-25`) or `subscriptions/listen` (`2026-07-28`) to one or more of the URIs above. The
  daemon maps its events to the resources they change (`image.saved` changes
  `images/latest`, `job.*` changes `jobs/{id}` and `status`, and so on). Updates are coalesced
  to one per URI per second, so a capture shows up within 2 s.
- **`notifications/progress`.** A tool call that carries a `progressToken` and starts a job
  gets progress from the job's `job.progress` events, at most 4 per second, strictly
  increasing, ending when the job finishes. A slew reports progress.
- **`notifications/message`.** After `logging/setLevel` the daemon sends warnings and errors
  (failed or cancelled jobs, guide star lost, unsafe weather, device faults) with the severity
  map `info`→`info`, `warning`→`warning`, `error`→`error`, `critical`→`critical`; at most 20 per
  second. `2026-07-28` listeners get no log messages.
- **`get_events`.** The long-poll tool for clients without notifications: `{since_id, topics,
  limit, wait_seconds}` returns the events after `since_id` (`listEvents`).
- **Bounded.** Every client has a queue of 64 messages. A client that stops reading loses the
  oldest messages (counted in `McpService::dropped_notifications`), never stalls the daemon
  or the other clients.

### 20.3 Prompts

`prompts/list` and `prompts/get` offer `plan_tonight` (`target?`), `diagnose_guiding`,
`start_session` (`target?`), `end_of_night` and `troubleshoot_focus`. Each prompt is a user
message that names the tools and resources to use, in order.

### 20.4 Confirmation

These calls need the user's confirmation: tools or operations with scope `admin`, every
`DELETE` except cancelling a job, `force: true` and `preempt: true` (asked only from a caller
that has admin, because anyone else is refused at once), shutdown, restart and host power,
token changes, and `load_sequence` or `reset_sequence` while a sequence runs. `stop_all` and
`secure_observatory` never ask.

| Client | How it is asked |
|---|---|
| declares `elicitation`, protocol up to `2025-11-25` | an `elicitation/create` form with one `confirm` boolean |
| declares `elicitation`, protocol `2026-07-28` | the call returns an `InputRequiredResult` carrying the elicitation; the client retries with `inputResponses` and the `requestState` |
| no `elicitation` capability | `428 precondition-required`, reason `mcp-confirmation-required`; the agent asks its user and repeats the call with `confirm: true` |

A client that can ask is always asked: `confirm: true` does not skip it. A decline or cancel
returns `403`, reason `mcp-confirmation-declined`, and nothing has changed. The `confirm`
property is added to the input schema of every tool that is not read-only.

### 20.5 Toolset `sequencer`

`[mcp] toolsets = ["core", "sequencer"]` adds one tool `seq_add_<kind>` per sequencer item type
whose availability is `available` (the item registry of `listSequenceItemTypes`; the name is the
kind with every character that is not a letter or digit replaced by `_`). The input is the
item's parameter schema plus an optional `parent` node id (default the root) and `index`; the
call inserts the node through `insertSequenceNode`. Needs scope `control`. When the registry
changes, the daemon sends `notifications/tools/list_changed` (and `2026-07-28` listeners see the
new list).

### 20.6 Stdio: `ferrosky mcp`

For clients that start a command, `ferrosky mcp` serves the same server on standard input and
output, as a client of a running daemon (`--instance` or `--url`, token from `--token` or
`FERROSKY_TOKEN`). It logs one line to standard error and nothing else. Without a token (or
with a token the daemon does not report as one) the scope is capped to `tokenlessScope`. `enabled`
and `toolsets` of `/system/mcp` count here too. `ferrosky mcp
config --client generic|claude|claude-code|vscode` prints the configuration for a client. See `docs/CLI.md`.

### 20.7 Coverage

`ferrosky-mcp` classifies every `operationId` of the OpenAPI document as a tool, a resource,
generic (`call_operation`) or a waiver. A test fails for any route that is not classified, so a
new route always gets an explicit decision. Waivers: the WebSocket upgrade (`eventStream`), the
routes with a non-JSON request body (`uploadFile`, `installLandscape`), plugin administration
(install, update, rollback, remove, enable and disable: a person decides which programs run on
the daemon host) and the proxied plugin routes. `startPlugin` and `stopPlugin` always need a
confirmation.

## 21. Live stacking

All routes are relative to `/api/v1`. Additive to v1. The daemon can stack the light frames the
camera saves while the night runs. Live stacking is always built; `GET /system/capabilities`
has `livestackAvailable` (true), which lets a client tell a daemon that has it from an older one.
It holds no memory until a session exists.

**What it does.** Every saved light frame (`image.saved`, type `light`) that matches a running
session is read back from its file, debayered when the sensor is a colour mosaic, binned,
calibrated, registered onto the first accepted frame (the reference) by matching triangle
asterisms of the detected stars (a RANSAC similarity fit: shift, rotation and a scale within
0.8 to 1.25), and added to the stack. A frame with too few stars (`too-few-stars`), a star
pattern that does not match (`no-match`), stars softer than `hfrFactor` times the reference
(`hfr`) or another size than the stack (`geometry`) is counted in `rejectedFrames` and not
stacked.

**Off the hot path.**
- It reads the saved file; it never touches pooled frames or the save queue, so the capture
  cadence and the save queue are unchanged (the sim loop of 200 frames moves by under 10 %).
- One dedicated thread with its own pool of `[livestack] threads` (default 2) does the work.
- At most 2 saved frames wait. When a third arrives, the oldest waiting one is dropped
  (`livestack.frame` with `outcome: dropped`, counter `droppedFrames` of the list).
- All running sessions share `[livestack] memoryBudgetMiB` (default 512). A stack's size follows
  from the frame size, the binning, the channels and the combine mode, plus the frame in
  flight. `POST /livestack/sessions` is checked against the budget at once when the daemon
  knows a saved frame size (the newest saved light); otherwise the session waits for its first
  frame and fails with `reason: livestack-memory-budget` if it does not fit.
- Stopping a session frees its stack and masters.

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/livestack/sessions` | read | `200 LivestackSessionList` (`items`, `memoryBudgetBytes`, `memoryUsedBytes`, `droppedFrames`) |
| POST | `/livestack/sessions` | control | `201 LivestackSession` + `Location`; `409` `livestack-memory-budget`; `422` `livestack-invalid` |
| GET | `/livestack/sessions/{id}` | read | `200 LivestackSession`; `404` `livestack-no-session` |
| DELETE | `/livestack/sessions/{id}` | control | `204`; stops and removes |
| POST | `/livestack/sessions/{id}/start` | control | `200`; a stopped or failed session runs again, empty; `409` `livestack-session-state` when it runs |
| POST | `/livestack/sessions/{id}/stop` | control | `200`; frees stack and masters (save first); idempotent |
| GET | `/livestack/sessions/{id}/stack` | read | `200 LivestackStack`; `409` `livestack-no-session` without a stack |
| GET | `/livestack/sessions/{id}/stack/preview` | read | JPEG or PNG; query `width` (default 1024), `format`, `quality`, `stretch`, `targetMedian`, `shadowClipMad`, `linked`; `ETag`, `304` |
| GET | `/livestack/sessions/{id}/stack/pixels` | read | `application/vnd.ferrosky.pixels`: little-endian `u16`, channels interleaved; headers `X-Width`, `X-Height`, `X-Channels`, `X-Frames` |
| POST | `/livestack/sessions/{id}/stack/save` | control | `202` job `livestack.save`; result `{imageIds, frames}`; body `{name?}` optional |
| GET | `/livestack/composite?red=&green=&blue=&width=` | read | PNG (RGB) of up to three mono stacks of one size; `422` for none, colour or unequal stacks |
| GET | `/livestack/sessions/{id}/masters` | read | `200 {items: [{kind, frames}]}` |
| PUT | `/livestack/sessions/{id}/masters/{kind}` | control | `202` job `livestack.master`; body `{imageIds}` (1 to 64 saved images); kind `bias`, `dark` or `flat` |
| DELETE | `/livestack/sessions/{id}/masters/{kind}` | control | `204` |

**Session.** Body of `POST`: `{target?, filter?, binning?, combine?, kappa?, hfrFactor?}`.
`target` and `filter` (case-insensitive) pick the frames; an absent one takes all. A session is
therefore one stack per target and filter. `binning` is 1 to 4 (default 2 on arm64, 1
elsewhere, `[livestack] defaultBinning`) and is applied after the debayer: a colour mosaic
becomes a 3-channel stack, at binning 2 as superpixels (no interpolation). `combine` is `mean`
(default) or `kappaSigma` (Welford variance per sample, samples beyond `kappa` standard
deviations, default 3, are skipped, counted in `rejectedSamples`). `hfrFactor` (1.1 to 10) rejects
soft frames. States: `waiting` (no frame yet), `running`, `stopped`, `failed` (with `reason`).

**Masters.** A master bias is subtracted alone; a master dark is expected to contain the bias
(same exposure, gain, offset and temperature as the lights) and replaces it; a master flat has
the bias removed and is normalised to a mean of 1 per channel before it divides. The images
are averaged after the same debayer and binning as the lights and must have the sensor size of
the session. Masters count against the memory budget.

**Saving.** `livestack.save` writes the stack as 16-bit FITS under `livestack/` in the images
directory (name from `name`, default `<target>_<filter>_stack_<N>x`, never overwriting) and
registers it as an image of type `snapshot` (so reports and the scheduler never count it and
it never feeds a session). Mono stacks give one file. A colour stack gives three (`_R`, `_G`,
`_B`), because the image store reads 2-D FITS only. The header carries the camera's keywords
plus `NCOMBINE` and `STACKCNT` (frames), `STACKMOD` (`mean` or `kappa-sigma`) and `STACKBIN`.
Pixel values keep the ADU scale of the input frames (rounded, clamped to 0 to 65535).

**Topics.** `livestack.frame` (discrete, `LivestackFrameEvent`: `sessionId` absent for a
dropped frame, `imageId`, `outcome` `reference|accepted|rejected|dropped`, `reason`, star
count, inliers, registration residual, shift in stack pixels, rotation in degrees, HFR) and
`livestack.stack` (state topic keyed by session, `LivestackStackEvent`). A client that joins late reads
the number of rejected frames per `reason` from `rejections` of the session.

**Reasons** (problem `reason`): `livestack-no-session` (404 unknown session; 409 a session
without a stack), `livestack-memory-budget` (`needed`, `available`, `budget`),
`livestack-invalid` (`detail`), `livestack-session-state` (`detail`), `livestack-image-not-found`
(`id`, as job failure for masters) and `livestack-master-mismatch` (`detail`).

**Configuration.** `[livestack] memoryBudgetMiB = 512`, `threads = 2`, `defaultBinning`.

## 22. Plugins

All routes are relative to `/api/v1`. Additive to v1. A plugin is a separate program that the
daemon installs, starts and supervises. `GET /system/capabilities` has `pluginsAvailable` (true)
and `pluginProtocol` (1, the version of the plugin channel).

| Method | Path | Scope | Result |
| --- | --- | --- | --- |
| GET | `/plugins` | read | `200 PluginListDto` (`items`, sorted by id) |
| GET | `/plugins/{id}` | read | `200 PluginDto`: version, previous version, trust, state, requested and granted permissions, extensions |
| GET | `/plugins/catalog` | read | `200 PluginCatalogDto`, the cached index; `cached: false` and no entries without one. `?refresh=true` needs control, downloads the index and checks its signature first. When that fails, the saved index stays |
| POST | `/plugins/install` | admin | `202` job `plugin.install`; JSON `{id, version?, enable?}` or an upload |
| POST | `/plugins/{id}/update` | admin | `202` job `plugin.update`; JSON `{version?}`, an empty body or an upload |
| POST | `/plugins/{id}/rollback` | admin | `202` job `plugin.rollback` to the kept previous version |
| DELETE | `/plugins/{id}` | admin | `202` job `plugin.remove`; the plugin's data and logs stay |
| POST | `/plugins/{id}/enable`, `/disable` | admin | `200 PluginDto`; also starts or stops the plugin |
| POST | `/plugins/{id}/start`, `/stop` | control | `200 PluginDto`; does not change `enabled` |
| GET | `/plugins/{id}/logs?tail=N` | read | `200 PluginLogsDto`; default 200 lines, at most 5000 |
| GET | `/plugins/{id}/ui` | read | `200 PluginUiDto`: the panels the running plugin registered, see **Panels** below |
| GET, POST, PUT, PATCH, DELETE | `/plugins/{id}/api/{path}` | read, or the scope of the route | the plugin's own answer |

**Permissions.** Install and update open a prompt that lists the scope, device kinds, network
access and frame streams the plugin asks for. The job waits until the prompt is answered with
`POST /prompts/{id}/answer` (option 0 installs, option 1 cancels, no answer in 10 minutes
cancels). Answering this prompt needs `admin`, like the install itself. `PromptDto.plugin` has the same
facts as data (`PluginApprovalDto`), for a question in the language of the user.
`?acceptPermissions=true` grants everything at once.

**Upload.** `multipart/form-data` with the parts `archive` (the package, at most 256 MiB),
`signature` (the text of its `.minisig` file, required), `publicKey` (the author's minisign key,
needed for the first installation of an id that is not in the catalogue; an update must have the
key of the installed version) and `enable` (`true` by default, install only). The
files are deleted when the job ends. A package that fails its check fails the job; with
`Prefer: wait` the request answers `422` instead.

**Trust.** `official` and `catalog` plugins are listed in the catalogue and signed with the listed
key. `unlisted` ones come from an upload. The catalogue vouches for origin and integrity, not for
the code.

**Plugin routes.** The daemon passes the method, path, query, body (at most 720 KiB) and the
headers `Accept`, `Accept-Language`, `Content-Type`, `If-Match`, `If-None-Match` and
`X-Request-Id` to the plugin. It adds `X-Ferrosky-Principal` and `X-Ferrosky-Scope`, and never
passes on a token. The scope is that of the longest matching `permissions.routes` entry of the
manifest, relative to `/plugins/{id}/api`. Without an entry, GET needs `read` and every other method
`control`. Paths with `.`, `..` or empty segments are refused. Status and body come back as the plugin
sent them, without cookies and with `Content-Security-Policy: sandbox`.

**Plugin tokens.** Each start mints a new token (`FERROSKY_TOKEN`), which lives in memory only and is
revoked when the plugin stops. It is not in `tokens.toml` or `GET /system/tokens`. The principal is
`plugin:<id>` with the manifest's scope; `admin` is for official plugins only. On top of the scope,
`403 plugin-permission-denied` refuses:

- everything outside `/api/v1`, such as `/mcp`;
- `/plugins` routes other than its own `/plugins/{id}` and below;
- answering prompts, because a plugin could approve its own permissions;
- device routes, reads included, whose kind was not granted: `/devices/<kind>`, `/guider` and
  `/phd2`. `guide-camera` needs `guider`, `flat-device` needs `flatPanel` and `safety-monitor`
  needs `safety`;
- requests that use devices indirectly. Captures, flats and solve-and-capture need `camera`;
  autofocus needs `camera` and `focuser`; polar alignment, centring, changes to the sequencer and
  connecting the profile's equipment need `camera` and `mount` (centre and rotate also
  `rotator`); `/observatory/open`, `/observatory/secure` and the WebSocket command `mount.jog` need `mount`.

These limits hold for calls with the plugin's token. They are not a sandbox: a plugin is a program that
runs with the rights of the daemon's user, and with `[security] trustLoopback` on (the default) a local
request without a token is trusted. Install only plugins whose author you trust.

A loaded sequence can use any device of the rig, so grant `camera` and `mount` with that in mind.

**Sequence items.** The instructions and triggers of a plugin's manifest are item types with the
kind `plugin.<id>.<kind>`. Instructions and triggers of one plugin share one namespace.

- `GET /sequencer/item-types` lists them for every installed plugin, with the plugin's name as
  `groupName`. `availability` is `available` only while the plugin runs, has registered the kind and
  no install job changes it. `plugin.state` is published again when a plugin has registered, so a
  client reads the list again on that topic.
- `paramsSchema` is the schema from the manifest. As with the built-in items, a top-level number also
  takes `{"expr": "..."}`. Fields with a default are not required.
- A document may hold items of any plugin. It loads, saves and keeps the item unchanged when the
  plugin is missing or stopped.
- `POST /sequencer/start` then answers `422 validation-failed` with the pointer of each such node in
  `errors` and the reason `sequence-plugin-missing` (not installed) or `sequence-plugin-unavailable`
  (stopped, not registered, or being changed). Disabled nodes are not checked. Settings that break
  the schema answer `422` too. With `skipValidation` the run starts and the item itself fails.
- `runInstruction` carries the settings with defaults filled in and expressions resolved, and the
  context `{runId, containerId, itemId, target, filter}`. `target` is
  `{name, coordinates}` of the enclosing deep-sky target and `filter` is `{id, name, slot}` of the
  wheel's current slot; both can be `null`.
- Progress appears as `detail` of the node state, at most every 200 ms. `failed` fails the item, and
  so does `cancelled` when the sequence did not ask for it, a crash or a stop of the plugin.
- Skipping the item or stopping the sequence sends `cancelInstruction`. If no result follows within
  10 s, the item ends as `failed` instead of `skipped`; the run still ends as `stopped`.
- While a sequence that holds an item of the plugin runs, `inUse` is true. Stop, disable, update,
  rollback, remove, and a `start` that would restart the plugin, answer `409 plugin-in-use`. A plugin
  stays in use until the run ends, also when its item is removed from the running sequence.

**Triggers.** A plugin trigger is evaluated before each item in its scope. It gets the item's context
with `triggerId`, `itemKind` and `phase` (`before`) added. When it fires, the containers in the trigger's
`items` (at most two) run before the item. It can also be the source of a custom trigger. The plugin
has 2 s to answer. **On a timeout or an error the trigger does not fire, the item runs, and the
trigger's node state shows `failed` with the cause**; it is asked again before the next item. A late
answer is ignored.

**Settings section.** A plugin with `extensions.settings` has a section in the profile settings:

- `GET /settings/schema` has it as `properties.plugins.properties.<id>`, and the settings document as
  `plugins.<id>`, with defaults filled in. Without such a plugin there is no `plugins` member.
- `PATCH /profiles/{id}/settings` with `{"plugins": {"<id>": {...}}}` changes it. The daemon checks the
  values against the plugin's schema and answers `422` with pointers such as `/plugins/<id>/level`.
  `null` as the section resets it, also for a plugin that is no longer installed.
- Values belong to the profile. They survive a stopped, updated or removed plugin. A stored value
  that the current version's schema refuses is not used and not shown, but kept for a rollback.
- Fields with `"x-ferrosky-secret": true` (strings) are write-only as in the built-in settings: they
  read as `{"set": bool}`. The values never leave through REST, MCP, logs, events or diagnostics. They
  are stored in the profile file, and the plugin itself gets them over its channel. What the plugin
  then writes to its own output is up to the plugin.
- A plugin that registers `settings: true` gets `settingsChanged` with all values after `register`,
  and again after each change of its values, a change of the active profile included.

**Panels.** A plugin with `[[extensions.panels]]` describes user interface as data; it never draws. A
client reads `GET /plugins/{id}/ui` and shows every item in its own style. A panel is
`{id, title, placement, items}` with `placement` `rigTab` (beside the devices), `imagingSide` (beside
the image) or `toolsPage` (a page of the plugin's own, with an entry in the navigation). At most 8 panels with 50 items each.

| `type` | Fields | Shows |
| --- | --- | --- |
| `text` | `text` | a paragraph, as it is |
| `value` | `label`, `source`, `unit?`, `decimals?` | a labelled reading |
| `chart` | `title`, `series: [{label, source}]`, `unit?`, `points?` (120) | lines. A number is added to the line; a list of numbers or `[x, y]` pairs replaces it |
| `table` | `source` (a list), `columns: [{title, pointer}]`, `title?` | one row per entry |
| `image` | `label`, `route`, `everyS?` (once) | a JPEG or PNG of a route; `label` is also the text for screen readers |
| `button` | `label`, `route`, `method?` (`POST`), `body?`, `confirm?` | a button that calls a route, after the question `confirm` |
| `form` | `schema`, `route`, `submit`, `method?` (`POST`), `title?` | the fields of an object schema, sent as one JSON object |

- `source` is `{route, pointer?, everyS?}`, polled with `GET` every `everyS` seconds (5) while the panel is
  on the screen, or `{event, pointer?}` for the payload of `plugin.<id>.<event>`. `pointer` is a JSON
  pointer into the answer or the payload.
- `route` is a path below `/plugins/{id}/api`, for example `/stars`. Empty and dot segments, `%`, `#` and
  `\` are refused, so a panel only reaches the routes of its own plugin. The calls carry the token of
  the user, and the scope of the route applies.
- The daemon checks panels with the rest of the manifest when a package is installed and names the
  field that breaks a rule. An item with an unknown `type` is allowed, because a newer Ferrosky may know
  it; clients show a placeholder with the name of the plugin.

**Schemas in a manifest** may use `type`, `properties`, `required`, `additionalProperties`,
`items`, `enum`, `const`, `oneOf`, `anyOf`, `default`, `title`, `description` and the usual limits for
numbers, strings and lists. Anything else, `$ref` included, refuses the package. Item settings cannot
have secrets, because documents are shared and exported.

**Topics.** `plugin.state` (state topic keyed by plugin), `plugin.log` (opt-in) and
`plugin.<id>.<name>` for events a plugin publishes.

**Reasons** (`plugin` names the id): `plugin-unknown` (404), `plugin-in-use`, `plugin-busy`,
`plugin-already-installed`, `plugin-no-previous-version` and `plugin-catalog-unavailable` (409),
`plugin-permission-denied` (403), `plugin-incompatible`, `plugin-signature-invalid`,
`plugin-hash-mismatch`, `plugin-invalid` and `plugin-catalog-invalid` (422), `plugin-unavailable`
(502, the plugin does not run or did not answer in 30 s) and `plugin-download-failed`.
