# Ferrosky installers

Use the daemon, CLI and GUI from the same release. The desktop packages keep all three
executables as siblings so the GUI can find the bundled daemon. Build the executables with the
workspace's pinned Rust toolchain and the web interface with Node.js 22 or newer. Run all commands from the repository root. The
examples use version 0.2.59; use the version in `Cargo.toml`.

~~~sh
(cd web && npm ci && npm run build)
cargo xtask licences
cargo xtask release
~~~

`cargo xtask licences` needs `cargo about` (`cargo install cargo-about --locked --features cli`) and writes the
licence notices that every package contains. `cargo xtask release` builds the three programs and refuses one
that contains a directory of this computer, for example the home directory with the name of its user.

Every package contains the web interface from `web/dist`. It stays off until someone turns it on.

| System | Command | Result |
|---|---|---|
| Windows x64 | [`windows/build-msi.ps1`](#windows-msi) | `Ferrosky-<version>-x64.msi` |
| Debian, Ubuntu, Raspberry Pi OS | [`debian/build.sh --split`](debian/README.md) | `ferrosky_*.deb`, `ferrosky-gui_*.deb` |
| Arch Linux, CachyOS | [`arch/build.sh`](#arch-linux) | `ferrosky-*.pkg.tar.zst`, `ferrosky-gui-*.pkg.tar.zst` |
| Any Linux, desktop | [`linux/build-appimage.sh`](#linux-appimage) | AppImage |
| Any Linux, archive | `linux/build-tarball.sh` | `ferrosky-<version>-linux-<arch>.tar.gz` |
| macOS | [`macos/build-dmg.sh`](#macos-disk-image) | `Ferrosky-<version>-<arch>.dmg` |

## A release

The workflow **Release** (`.github/workflows/release.yml`) builds all packages and the Android app, signs the app
and the feed that Ferrosky reads to find an update, and leaves the draft of a pre-release for the maintainer. It is
started by hand only. The steps and the keys are in [Updates](../docs/UPDATES.md#publishing-a-release). The text of
the release comes from `release/notes.md` and `CHANGELOG.md`; look at it with
`sh packaging/release/notes.sh 0.2.59 true` (`false` without packages for the Mac). The feed by hand, with all
packages in `target/installers`:

~~~sh
cargo xtask release-feed target/installers
ferrosky plugin sign --key ferrosky-release.key target/installers/ferrosky-release.json
~~~

## Two questions

The installers ask in plain words whether browsers and phones in the network may operate Ferrosky, and
whether AI programs may connect (MCP). Both are off unless chosen. The answers are only the first values:
a later choice in the desktop app, in the web interface or with `ferrosky setup` counts, and an
update never asks again. They are kept in `setup.toml` (`/etc/ferrosky` on Linux, the program directory on
Windows). Windows asks on a page of the installer and Debian through `debconf`. Packages for `pacman` ask
nothing; there, and on every computer without a screen, `sudo ferrosky setup` asks and then shows the
address and how to sign in the first device. On macOS both are switched in the app.

`linux/completions` holds the shell completions of the `ferrosky` command. A test fails when they are out of
date and names the command that renews them.

## Arch Linux

Arch and CachyOS install the release tarball as pacman packages. Run the second command on Arch or in
a container of it, as a normal user (`makepkg` comes with `base-devel`):

~~~sh
export SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
sh packaging/linux/build-tarball.sh x86_64 0.2.59 target/release target/installers
sh packaging/arch/build.sh 0.2.59 target/installers/ferrosky-0.2.59-linux-x86_64.tar.gz target/installers
sudo pacman -U target/installers/ferrosky-0.2.59-1-x86_64.pkg.tar.zst
# with a desktop, also: sudo pacman -U target/installers/ferrosky-gui-0.2.59-1-x86_64.pkg.tar.zst
sudo ferrosky setup
~~~

## Test the Linux packages

`packaging/test/run.sh` builds the packages in containers and tests installation, first start, the two
questions, removal and [updates](../docs/UPDATES.md) on Debian 12 and 13, Ubuntu 24.04, Arch and CachyOS. The
updates go through a release server in the container, signed with a key of the test. Run it before a
release:

~~~sh
bash packaging/test/run.sh target/release 0.2.59 target/installers/test
~~~

## Linux AppImage

Use `appimagetool` with `--runtime-file` support and the corresponding Type 2 runtime
already available locally. Build on a GNU/Linux baseline supported by your target distributions.
The host provides its normal graphics stack and drivers, including Vulkan or EGL and an X11
or Wayland session. The image includes the Ferrosky executables, launcher and desktop assets.

~~~sh
export SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
sh packaging/linux/build-appimage.sh x86_64 0.2.59 target/release \
  /path/to/runtime-x86_64 target/installers
~~~

Use `aarch64` for ARM64 builds and its matching runtime. When the GUI runs from an AppImage,
it copies `ferroskyd` to `~/.cache/ferrosky/appimage/<version>/` (or `$XDG_CACHE_HOME`) and
starts the daemon from there, so an acquisition that continues after the GUI closes does not
lose its executable when the AppImage mount goes away. Use the daemon package for a
machine-wide Linux service.

## macOS disk image

On macOS, supply native executables built for one architecture or binaries containing both
Apple Silicon and Intel slices. The script assembles `Ferrosky.app` and a read-only DMG with
an Applications drop target.

~~~sh
sh packaging/macos/build-dmg.sh arm64 0.2.59 target/release target/installers
~~~

The other architecture choices are `x86_64` and `universal`. The bundle has an ad hoc
signature and is not notarized (that needs Apple's paid program), so macOS asks the user to confirm it with
"Open Anyway", see [Install Ferrosky](../docs/INSTALL.md).
For headless use, install the app in `/Applications`, make it root-owned
(`sudo chown -R root:wheel /Applications/Ferrosky.app`) and configure the system
LaunchDaemon; `ferrosky service install` refuses a user-writable daemon executable.
[Service installation](../docs/SERVICES.md)

## Windows MSI

Windows has **one** per-machine MSI that installs below `%ProgramFiles%\Ferrosky`. `cargo xtask release`
builds the x64 programs and, after `rustup target add i686-pc-windows-msvc`, the x86 program
`ferrosky-devhost.exe`, and puts them in `target/release`. The daemon starts `ferrosky-devhost.exe` from its
own directory for ASCOM drivers that are 32-bit libraries. Build the MSI from that directory with a local WiX Toolset v4 or v5 and the matching
`WixToolset.UI.wixext` and `WixToolset.Firewall.wixext` extensions. WiX v5.0.2 builds and
validates the package. WiX v7 requires accepting the Open Source Maintenance Fee EULA first.
[WiX command line reference](https://docs.firegiant.com/wix/tools/wixexe/)

~~~powershell
dotnet tool install --global wix --version 5.0.2
wix extension add -g WixToolset.UI.wixext/5.0.2 WixToolset.Firewall.wixext/5.0.2
& .\packaging\windows\build-msi.ps1 -Version 0.2.59 -BinaryDirectory target/release -OutputDirectory target/installers
wix msi validate -sice ICE38 -sice ICE43 -sice ICE57 target/installers/Ferrosky-0.2.59-x64.msi
~~~

ICE38, ICE43 and ICE57 report the optional desktop shortcut's machine-wide registry key as
per-user data. That does not apply to this `ALLUSERS=1` package, so suppress them.

The installer's **Setup type** page offers three choices. Each sets the `SETUPTYPE` property.

| Setup type | `SETUPTYPE` | Installs |
|---|---|---|
| Desktop | `Desktop` (default) | GUI, CLI and daemon. The GUI starts its daemon for the signed-in user while it is used. |
| Desktop + background service | `DesktopService` | As Desktop, plus the `Ferrosky-default` Windows service, started at boot. The GUI attaches to the service. |
| Headless service only | `Headless` | Daemon, CLI and the Windows service; no GUI or shortcuts. Operate it from another computer. |

The same page offers a desktop shortcut (`DESKTOPSHORTCUT=1`). The next page, **Who may connect to
Ferrosky?**, asks the two questions (`WEBINTERFACE=1` and `MCP=1`) and, for a service, whether the desktop app
on other computers may connect (`REMOTEACCESS=1`). The web interface and remote access open TCP 7420
in the firewall for the local subnet in the private profile. The headless choice suggests the web interface
in the dialog; an unattended install has to name it. For an unattended install, pass the properties on the command
line, for example:

~~~powershell
msiexec /i Ferrosky-0.2.59-x64.msi SETUPTYPE=Headless WEBINTERFACE=1 /qn
~~~

`ADDLOCAL` and `REMOVE` still select the features `Core` (daemon and CLI, always installed),
`Gui`, `DesktopLink`, `Service`, `RemoteAccess` and `WebAccess` directly. **Change** in Apps & Features
reopens the setup type page.

The service runs as `NT SERVICE\Ferrosky-default` from its own copy of the daemon in
`%ProgramFiles%\Ferrosky\service`. Windows Installer binds a service to its component's key
file, and WiX stores the identical file only once in the package. The service keeps its
configuration, data and images in `%ProgramData%\Ferrosky`. Because the binaries live below
Program Files, `ferrosky service install` also accepts this installation for further
instances. The API applies the instance's authentication and allow-list settings in every
mode.

Upgrades keep the setup type and the answers. The MSI owns the application binaries, the shortcuts and the
service registration. Profiles, tokens and images live in their normal application data
directories and survive uninstall. Earlier development builds produced a per-user
`Ferrosky Desktop` MSI and a `Ferrosky Headless Service` MSI. Uninstall those before
installing this package. Windows signing is scheduled for a later release.

## Headless discovery

To advertise a headless instance to Ferrosky clients on the local network, add the following
setting to its `ferroskyd.toml` and start or restart the service.

~~~toml
[api.mdns]
enabled = true
~~~

For the default instance, configuration lives in `/etc/ferrosky/default` on Debian,
`%ProgramData%\Ferrosky\default` on Windows, or
`/Library/Application Support/Ferrosky/default` on macOS. Packages preserve the active
configuration during upgrades.
