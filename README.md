<img align="right" src="assets/icons/png/full-color/128.png" width="88" height="88" alt="Ferrosky logo">

# Ferrosky

**Astrophotography acquisition for the desktop, the Raspberry Pi and your own scripts**

Ferrosky runs your imaging night: equipment, polar alignment, focus, guiding, capture,
sequences and flats. A daemon (`ferroskyd`) drives the rig on Windows, macOS, Linux or a
Raspberry Pi, with or without a screen. The desktop app is the workstation you use at the
telescope, and a documented REST and WebSocket API lets you build your own clients. The
built-in simulator lets you try everything without a rig.

[Get started](#get-started) | [Desktop app](#desktop-app) | [API reference](docs/API.md) | [Command line](docs/CLI.md) | [Project status](#project-status)

## What you can do

- **Connect your rig.** Use ASCOM Alpaca (discovered on the network or added by address),
  ASCOM drivers on Windows, INDI on Linux and the Pi, and native drivers for ZWO, QHY,
  Player One, SVBONY and ToupTek through the vendor SDK libraries you install. Cameras,
  mounts, focusers, filter wheels, rotators, domes, flat panels, switches, weather and
  safety monitors are supported. Save each setup as an equipment profile.
- **Polar-align.** Three-point polar alignment with plate solves, live altitude and azimuth
  corrections, automatic or manual RA movement, and automatic completion within tolerance.
- **Focus.** Autofocus with a fitted V-curve, manual focuser control and Bahtinov mask analysis.
- **Guide.** A built-in guider whose algorithms match PHD2's, predictive periodic error correction,
  a guiding coach that measures your mount and suggests settings, an incident recorder, and
  a guide log viewer. PHD2 is supported as an external guider. Captures wait for the guider
  to settle after a dither.
- **Find and frame targets.** Offline search in the OpenNGC and HYG catalogues, visibility
  for tonight, slewing and centering with plate solving (Arcsec, Skyshot or ASTAP).
- **Capture.** Single frames and series with a live preview, image history, statistics and
  FITS files with full capture metadata.
- **Run sequences.** Build sequences in an editor with targets, instructions, conditions and
  triggers (autofocus, meridian flip, centering, dither and more), save them as documents and
  import N.I.N.A. sequences. Triggers are checked around every exposure, and a device that
  drops out during the night is connected again and picks up where it left off.
- **Plan several nights.** The night scheduler picks the best target for each moment from
  your projects, by priority, visibility, moon and progress per filter. Save plans under a
  name, or load an example plan for the coming night.
- **Frame on the sky.** A sky atlas with offline survey images, the camera field, mosaics and
  your own horizon panorama sends targets straight into a sequence.
- **Image with two rigs.** Two daemons work as leader and follower on one mount or two:
  dither, meridian flip, centering and safety are coordinated.
- **Take calibration frames.** Flat panel and sky flats with automatic exposure, dark flats
  and trained exposures you can reuse.
- **Work at night.** The desktop app has Day, Dark and a red-only Night theme, large
  controls for gloves and touch screens, full keyboard use, and English and German text.
  It can control the local daemon or a remote one, signed in with your password.
- **Automate.** Start and follow jobs over REST and WebSocket, with OpenAPI and AsyncAPI
  descriptions. API v1 is frozen: clients written against it keep working
  ([stability policy](docs/API.md#111-stability-of-v1)). The `ferrosky` command line calls
  every operation, follows events and manages access tokens. Run several named instances
  side by side, each with its own data.
- **Stack live.** Watch the picture grow from calibrated and registered frames, per filter or as
  an RGB composite.
- **Stay informed.** Notifications through ntfy, Pushover, Discord or a webhook, and a report
  after the session. Site and time can come from a GNSS receiver, and the target from
  Stellarium, Cartes du Ciel, TheSkyX, HNSKY or C2A.
- **Work with an AI client.** The built-in [MCP server](docs/API.md#20-mcp) lets Claude,
  Cursor or VS Code read the rig and, with a token, control it.
- **Extend it.** Plugins add steps, panels and camera modes, see [Writing plugins](docs/PLUGINS.md).
- **Use a browser if you like.** The optional [web interface](docs/WEB.md) for phones and tablets
  is off until you switch it on in the desktop app.

## Get started

Testers find packages on the [release page](https://github.com/acocalypso/ferrosky/releases);
[Install Ferrosky](docs/INSTALL.md) ([Deutsch](docs/INSTALL.de.md)) says which file you need,
the Raspberry Pi has a step-by-step guide ([English](docs/RASPBERRY-PI.md), [Deutsch](docs/RASPBERRY-PI.de.md)), and the hands-on guide
([English](docs/HANDSON.md), [Deutsch](docs/HANDSON.de.md)) leads you through a first night, also with simulated devices. To build from source, you need Git, Rust installed
through rustup and a C toolchain (on Debian `build-essential`, on Windows the Visual Studio C++
build tools). Clone the repository, then start the daemon with simulated devices from its root.
Rustup selects the pinned toolchain automatically.

```sh
cargo run -p ferroskyd -- --sim --data-dir target/ferrosky-demo
```

Open the [interactive API reference](http://localhost:7420/api/v1/docs) once the daemon
starts. To run a complete capture and download a preview and FITS file, follow the
[curl, TypeScript, or Rust walkthrough](examples/README.md).

## Desktop app

Run `cargo build` at the repository root, then start `ferrosky-gui` from the build
directory. It starts the local daemon for you. Keep `ferroskyd` and the adjacent
`ferrosky-catalog` directory together if you move the build.

The left rail follows the order of a night: Tonight, Rig, Polar alignment, Focus, Targets, Atlas,
Guiding, Capture, Sequence and Flats, with Settings at the bottom. The bar at the top always has
one STOP button that stops everything (Shift+Esc). Buttons for single stops appear only while
their action runs. Press Ctrl+Shift+N to switch the red light on or off.

### Catalogues and plate solving

Targets searches OpenNGC and HYG offline. These [data packs](assets/catalog/NOTICE) are
separately licensed under CC BY-SA. An explicit `catalog_dir` or existing packs in the
data directory's `catalog` folder take precedence.

The daemon has the Skyshot solver built in for blind solves. Its index is not included:
the index data is for non-commercial use and comes from skyshot.app. The daemon only
reports whether an index is installed. Install it from **Settings > Plate solving** (local
or remote), with `ferrosky solvers install skyshot`, or through the REST API; the daemon
downloads, verifies and unpacks it as a cancellable job. In a local desktop session the same
page also detects Arcsec and ASTAP, browses for executables and data folders, and installs
Arcsec with its solver data. Restart the local daemon after saving solver paths. For a
service or remote daemon, see [the solver setup](docs/PLATE-SOLVERS.md).

### Installers

[Install Ferrosky](docs/INSTALL.md) explains the installation of a finished package on every system.
The [packaging folder](packaging/README.md) builds a Windows installer, Debian and
Raspberry Pi OS packages, Arch Linux packages, an AppImage and a macOS bundle. Each contains the
daemon, the command-line tool, the desktop app and the optional web interface; the Debian and Arch
packages split off the desktop app, so a computer without a screen stays small.

| System | Build with |
|---|---|
| Windows x64 | `packaging/windows/build-msi.ps1` |
| Debian 12, Ubuntu 24.04, Raspberry Pi OS and newer | `packaging/debian/build.sh` |
| Arch Linux, CachyOS | `packaging/linux/build-tarball.sh`, then `packaging/arch/build.sh` |
| Other Linux desktops | `packaging/linux/build-appimage.sh` |
| macOS | `packaging/macos/build-dmg.sh` |

On a computer without a screen, `sudo ferrosky setup` starts the daemon and shows how to sign in
a phone or another computer.

## Plan a night

1. In **Rig**, select a profile and check the site, horizon and available filters.
2. Open **Sequence → Night plan**.
   Choose **New project**, find a target or enter J2000 coordinates in degrees, then
   set the filter, exposure, frame count and visibility constraints. Save the project.
3. Drag projects into priority order or focus the priority handle and use Alt+Up or Alt+Down.
   Choose **Preview tonight** to simulate the night without moving the equipment.
   Inspect **Why this plan?** and each target's visibility before changing a constraint.
4. Choose **Build sequence** and review the sequence in the editor. Building it does
   not start acquisition. Check the rig and safety conditions before starting a run.
   Return to **Night plan** to inspect progress and grade frames.

Under **Saved plans** in **Night plan** you can save the projects under a name and load them
again with their progress. **Load example plan** gives you four well-known targets for the
coming night, which is a quick way to try the planner with the simulator.

## Project status

Ferrosky is in active development and not yet 1.0. The daemon, the API, the command line
and the desktop app cover the features above. They are tested against the built-in
simulator, Sky Simulator, the INDI simulators and on a Raspberry Pi 5. We cannot try every
feature with every device ourselves, so reports from real rigs help a lot: please open an
[issue](https://github.com/acocalypso/ferrosky/issues) when something does not work with yours.
The plugin SDK is on [crates.io](https://crates.io/crates/ferrosky-plugin). The
[plugin catalogue](https://github.com/acocalypso/ferrosky-plugins), with
[Lucky Imaging](https://github.com/acocalypso/ferrosky-lucky-imaging) as its first plugin, opens
with the first release. Mobile apps follow.

## Contributing

Feedback on the simulator, the desktop app, the capture workflow and the API is welcome.
See the [contributing guide](CONTRIBUTING.md) for the project's checks and contribution
guidelines. Interface text lives in [Fluent catalogues](docs/LOCALIZATION.md), one folder
of `.ftl` files per language. To correct a text or add a language, read
[Translating Ferrosky](docs/TRANSLATING.md); no programming is needed.

## License

Ferrosky is licensed under the [Mozilla Public License 2.0](LICENSE). Catalogue data packs
keep their own licences.
