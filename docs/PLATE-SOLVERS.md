# Local plate solvers

Skyshot is built into the daemon (cargo feature `skyshot`, on by default). Arcsec and ASTAP
are optional local executables. Ferrosky starts with Arcsec for a known pointing and Skyshot
for a blind solve. ASTAP follows both. The simulator still takes precedence when enabled.
The API reports the successful provider.

## Skyshot index

The Skyshot code is Apache-2.0. Its index data is **not** open: it is published at
[skyshot.app](https://skyshot.app/downloads/releases/2026.10.17.2/) for non-commercial use
and may not be redistributed. Ferrosky therefore never bundles it and never downloads it on
its own. On start the daemon only checks `<data>/solvers/skyshot-<package>` and reports the
state in `GET /api/v1/platesolve/solvers`. Without an index, Skyshot is left out of the
solver chain and blind solves fall back to the other solvers.

| Package | Download | On disk | Field of view | Notes |
|---|---:|---:|---|---|
| `full` | 838 MB | 883 MB | 0.24° to 12.5° | default |
| `wide` | 17 MB | 22 MB | 5.3° to 12.5° | small, wide fields only |
| `deep` | 4.09 GB | 4.33 GB | 0.17° to 0.5° | companion, needs `full` |

A client starts the installation, which runs as a daemon job (`platesolve.skyshot.install`):

- **Desktop:** Settings > Plate solving > Skyshot index. Works for local and remote daemons.
  Tonight shows a hint with a link there while no blind index is installed.
- **CLI:** `ferrosky solvers status`, `ferrosky solvers install skyshot [--package full]`
  (Ctrl+C cancels), `ferrosky solvers remove skyshot --package full`.
- **API (admin):** `POST /api/v1/platesolve/solvers/skyshot/install {"package":"full"}`
  returns the job; cancel it with `DELETE /api/v1/jobs/{id}`;
  `DELETE /api/v1/platesolve/solvers/skyshot/packages/{package}` removes an index or a
  partial download.

The job checks free space, compares the release's `release.json` with the release and
SHA-256 pinned in the code, downloads to `solvers/<archive>.part` (resumed with HTTP Range
after a cancel or a dropped connection), verifies the SHA-256, unpacks into a staging
folder, checks that Skyshot can open the index and renames it into place. The engine is
reloaded without a restart. `platesolve.solversChanged` events and the job's progress
detail report each phase. `[platesolve.skyshot] mirror = "https://…"` points the job at a
mirror with the same files.

## Desktop setup

Open **Settings > Plate solving** or **Capture > Solver setup** with a loaded frame.
A local desktop session checks standard installation folders, adjacent programs,
`PATH` and solver data locations. **Detect again** refreshes the suggestions.
**Fill empty fields** keeps manual entries.
Nothing found by the scan is launched. The detected paths are suggestions until saved.

- **Arcsec**. Browse for an executable or expand **Set up Arcsec**. On Windows x64,
  GNU Linux x64 and ARM64, and Apple silicon, the portable install button downloads
  [Arcsec 0.7.1](https://github.com/cruzzil/arcsec/releases/tag/v0.7.1), checks its
  release SHA-256 and installs it beside the local configuration under
  `solvers/arcsec-0.7.1`. Reuse an ASTAP database, leave the folder empty for
  discovery, or explicitly authorize the displayed program and choose **Install D50**.
  This runs the selected Arcsec CLI to download about 901 MB and build the blind
  index in `solvers/arcsec-d50`. Only authorize an executable you trust.
- **Skyshot**. The **Skyshot index** card shows the daemon's state, the packages with
  size and field of view, and the data terms. **Install** starts the daemon job with a
  progress bar and **Cancel installation**; **Remove** asks first. **Own Skyshot program
  or index** optionally points the daemon at an external Skyshot executable or an index
  folder of your own.
- **ASTAP**. The download link opens the provider's site. Install the program and a
  suitable star database, then detect again or select the executable.
- **Other local solvers** includes solve-field and, on Windows, PlateSolve3,
  PlateSolve2 and All Sky Plate Solver. Install their data separately.

**Save solver settings** validates the paths and timeout and preserves unrelated
settings, including web upload policy. Discarding a draft leaves installed files on
disk. Restart the local daemon after the session to apply the changes. For services
and remote daemons, configure the programs on the host as described below.

In **Capture**, choose **Automatic** or a configured provider before solving the latest
exposure. A manual selection restricts that solve to the selected program and bypasses
fallback. It does not change automatic centering or sequence jobs. The object search
catalogue and solver indexes are separate data sets.

## Configure the daemon

Install [Arcsec][arcsec] and its catalogue on the daemon host. The Skyshot index is
installed through the daemon as described above; the `[platesolve.skyshot]` keys are
only needed for an external [Skyshot][skyshot] program or an index folder of your own. Set the paths in
`ferroskyd.toml`, using absolute paths appropriate to the host:

```toml
[platesolve]
arcsec = "/opt/arcsec/arcsec"
arcsec_database = "/opt/astap"
astap = "/usr/local/bin/astap_cli"
timeout_secs = 120

[platesolve.skyshot]
executable = "/opt/skyshot/skyshot"
index = "/opt/skyshot/full/index"
```

Arcsec can reuse an existing ASTAP catalogue. Omit `arcsec_database` to use Arcsec's
catalogue discovery. Blind solving with Arcsec also depends on the catalogue and index
available to its CLI. To keep the Arcsec blind index outside the ASTAP database directory,
set `ARCSEC_CATALOG_DIR` in the daemon's environment. Skyshot's index is separate.
Solver programs and indexes are separate from the Ferrosky installer. The setup continues to work offline after these
assets are installed. Existing configurations with ASTAP alone continue to work.

## Speed

Twenty rendered test pictures (real Gaia DR3 star positions), solved three times each on a
Raspberry Pi 5 with a limit of 15 seconds. "Known position" means that the solver was given the
mount position or the pixel scale; "blind" means no hint at all. No solver returned a wrong
solution.

| Solver | Known position: solved | Median | Blind: solved | Median |
|---|---:|---:|---:|---:|
| Skyshot (built in) | 60 of 60 | 31 ms | 60 of 60 | 31 ms |
| Arcsec 0.7.1 | 60 of 60 | 77 ms | 57 of 60 | 546 ms |
| ASTAP 2024.05.01 | 60 of 60 | 147 ms | 0 of 60 | over 15 s |

The numbers describe these pictures and the installed star data, not every telescope. The
[comparison harness](../testdata/solve/README.md#native-solver-comparison) repeats the
measurement on your own computer.

[arcsec]: https://github.com/cruzzil/arcsec
[skyshot]: https://github.com/ashtree74/skyshot-solver/tree/76f01812fe0fc0fcdcbeba1ab89b339b19e1bc9e
