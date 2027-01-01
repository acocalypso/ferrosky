# Debian packages

One package per architecture (`amd64`, `arm64`) is meant for Debian 12 and newer, Ubuntu 24.04 and
newer and Raspberry Pi OS. So build the programs against the oldest of them, glibc 2.36 (on
Debian 12, or with `cargo zigbuild --target <triple>.2.36`), and assemble the package on Debian 12 of
the matching architecture, which fixes the library dependencies. The assembly script runs as the
current user without network access. It needs `dpkg-deb`, `dpkg-shlibdeps`, `readelf` and the
binaries' runtime libraries. Build the web interface first; the package contains it.

```sh
(cd web && npm ci && npm run build)
cargo build --release --locked --offline -p ferroskyd -p ferrosky -p ferrosky-gui
export SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
export DEBEMAIL='packager@example.org'
sh packaging/debian/build.sh --split "$(dpkg --print-architecture)" 0.2.60 \
  target/release/ferroskyd target/debian target/release/ferrosky target/release/ferrosky-gui
```

Use the release version and the package maintainer's email when assembling a release.
The split build writes reproducible `ferrosky_<version>_<architecture>.deb` (the headless
daemon, the CLI and the service unit) and `ferrosky-gui_<version>_<architecture>.deb` (the
desktop application) archives. The daemon package keeps the name `ferrosky` that it had before
G2, so `apt upgrade` on a headless host never pulls in desktop libraries. Omit the GUI path to
build only the daemon package. Inspect each archive with `dpkg-deb --info` and
`dpkg-deb --contents`.

## Desktop and headless installation

Install both archives in one `apt install` command for a desktop using local files. Then
open **Ferrosky** from the application menu. `ferrosky-gui` depends on the exact `ferrosky`
version and includes the desktop entry and icon. A fresh daemon package creates the
unprivileged `ferrosky` account and installs the systemd unit, but does not enable it: the
desktop GUI starts its own per-user daemon.

The daemon package asks two questions with `debconf`, see [the overview](../README.md#two-questions).
`DEBIAN_FRONTEND=noninteractive` keeps both off, preseeding answers them, and
`dpkg-reconfigure ferrosky` asks again.

On a headless host, install only `ferrosky` and run `sudo ferrosky setup`. It starts the default
instance now and at every boot, opens the firewall if one is active, and shows how to sign in the
first device. Without the command, enable the instance yourself. To advertise it to remote Ferrosky clients on the local network,
add `[api.mdns]` with `enabled = true` to
`/etc/ferrosky/default/ferroskyd.toml` before starting the service.

~~~sh
sudo systemctl enable --now ferroskyd@default.service
~~~

The unit uses `/etc/ferrosky`, `/var/lib/ferrosky`, and `/var/log/ferrosky`. Upgrades retain the
unit's existing enablement and restart it if active, subject to Debian service policy.
Upgrades restart every active `ferroskyd@` instance. Removal stops and disables every
`ferroskyd@` instance and retains service data.

An M3 host upgrades in place: the package name is unchanged and an enabled service stays
enabled. Pre-release G2 test builds named the daemon package `ferrosky-daemon` and the GUI
package `ferrosky`; the current packages declare those as replaced, so install both new
archives in one command on such a host. The build command without `--split` continues to
build the historical, headless M3 package with automatic service enablement.

The package adds the `ferrosky` account to the groups `dialout`, `plugdev` and `video`, if they exist.
The unit is hardened (`NoNewPrivileges`, `PrivateTmp`, `ProtectSystem=strict`,
`ProtectHome=read-only`, `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`) and
may write only to its configuration, state, log and runtime directories plus `/media`, `/mnt`
and `/srv`. Device access stays open for USB, serial and hotplug. For an `images_dir`
elsewhere, add `ReadWritePaths=<dir>` with `sudo systemctl edit ferroskyd@<instance>`.
`ferrosky service install` enables the packaged unit and never writes a copy to `/etc` that
would shadow later package updates.
The bundled udev rule (`72-ferrosky.rules`) grants access to USB devices of ZWO, QHYCCD, Player One,
SVBONY and ToupTek for the `ferrosky` group and for the user at the desk. Use the vendor or
distribution device rules for other equipment.
Install vendor SDK libraries separately. [ZWO ASI Linux manual](https://i.zwoastro.com/zwo-website/manuals/ZWO_ASI_Cameras_Software_Manual_EN%28Linux%20%26%20Mac%29.pdf)

An admin can restart the daemon, and restart or shut down the computer, in the apps. The polkit
rule `/usr/share/polkit-1/rules.d/50-ferrosky-host-power.rules` lets the service account do it.
To forbid it, set `[security] allow_host_power = false` in `/etc/ferrosky/ferroskyd.toml`.

`ferrosky-usb on` (also a question of `ferrosky setup` on a computer without a desktop) attaches
USB drives at `/media/ferrosky/usb`. While one is there, the service saves pictures on it.
