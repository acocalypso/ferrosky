# Install Ferrosky as a service

Build both binaries with `cargo build --release -p ferrosky -p ferroskyd`. Install the binaries
together in a permanent location. On Linux, the system unit expects `ferroskyd` at
`/usr/bin/ferroskyd`. User-level installations find `ferroskyd` beside `ferrosky`.

## Run the daemon alone

`ferroskyd` runs on its own on Windows, macOS and Linux, including Raspberry Pi OS. It needs no
GUI. In a terminal it runs in the foreground with readable logs until Ctrl-C:

```sh
ferroskyd --instance rig2             # API on 7420 + the instance's slot
ferroskyd --instance rig2 --port 7420 # fixed port
ferroskyd --sim --data-dir /tmp/fs    # simulator devices, every directory below /tmp/fs
```

The first start prints the initial admin token once. A GUI on another computer connects with
**Remote Ferrosky** on its connection screen, or with `ferrosky-gui --remote http://host:7420`.
Set a password with `ferrosky password` on the host and sign in with it instead of copying the admin token.
To start the daemon at boot, install it as a service as described below. The Windows MSI's
**Headless service only** setup type does that for the `default` instance.

## Several instances on one computer

One running `ferroskyd` starts further instances itself: **Settings > Instances and group** in the desktop app, **System > Instances
and group** in the browser, or `POST /system/instances`. They run as child processes, start and end with the main instance and
share its access password. The first gets port 7421, and so on. `<data>/instances.json` of the main instance remembers them. Use the
manual way below only for instances that have to run without the main one, for example under another user.

## Install as a service

The examples install an instance named `rig2`. Use the same instance name in the startup command and
configuration path. Place the backend settings in the instance's `ferroskyd.toml` before starting it.
Machine-wide services require the usual platform administration permissions. Add `--user` to
configure a login-session instance instead.

A machine-wide service runs at boot under a service account, so its executable must be one
that only administrators can replace. `ferrosky service install` refuses otherwise:

| Platform | Accepted `ferroskyd` location |
|---|---|
| Windows | Below `%ProgramFiles%`, `%ProgramFiles(x86)%` or `%SystemRoot%` (install with the MSI) |
| macOS | File and every parent directory owned by root, not writable by other users; group write only for `wheel` or `admin` |
| Linux | `/usr/bin/ferroskyd` from the package, root-owned along the whole path and not group- or other-writable |

The Windows check is location-based; it does not inspect ACLs, so do not grant users write
access to the Ferrosky folder under Program Files.

On a fresh system service with no configuration file, Ferrosky advertises the daemon through
mDNS on the local network. For an existing configuration, set `[api.mdns] enabled = true` to
advertise it. The first device in the network sets the password, further ones sign in with it. See the
[API guide](API.md#113-first-time-setup-and-sign-in).

An `[alpaca]` section enables network equipment discovery. For servers that should be reached
directly, list their base URLs in `direct`. This example configures an explicit server and turns
off broadcast discovery.

```toml
[alpaca]
discover = false
direct = ["http://192.0.2.20:32323"]
```

Replace the example address with the address of your Alpaca server.

## Linux

With the Debian or Arch package, `sudo ferrosky setup` does the steps below for the `default`
instance and asks who may connect. For another instance or without a package:

For a machine-wide service on Debian or Raspberry Pi OS, provision the `ferrosky` system user and
group, and add it to the groups for serial ports and cameras (`dialout`, `plugdev` and `video` on Debian,
`uucp` and `video` on Arch). The unit runs under
`ferrosky` and uses `/etc/ferrosky/rig2/ferroskyd.toml`, `/var/lib/ferrosky/rig2` and
`/var/log/ferrosky/rig2`. Grant the service user read access to its configuration and access to the
hardware it will drive.

```sh
sudo ferrosky service install --instance rig2
sudo systemctl status ferroskyd@rig2.service
```

The installer enables and starts the named unit. When the Debian package provides the unit
template in `/usr/lib/systemd/system`, the installer uses it and does not write a copy to
`/etc/systemd/system`, which would shadow later package updates. The unit is hardened
(`NoNewPrivileges`, `PrivateTmp`, `ProtectSystem=strict`, `ProtectHome=read-only`,
`RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6 AF_NETLINK`) and may write only to
`/etc/ferrosky`, `/var/lib/ferrosky`, `/var/log/ferrosky`, `/run/ferrosky`, `/media`, `/mnt` and
`/srv`. Device access is unrestricted for USB, serial and hotplug. For an `images_dir`
elsewhere, add `ReadWritePaths=<dir>` with `sudo systemctl edit ferroskyd@rig2`. The first start prints the initial admin token once
to the system journal for that unit. Store the token securely.

On a computer without a desktop nothing attaches USB drives. `sudo ferrosky-usb on` (also a question of `ferrosky setup`) does it from then
on: the first drive is at `/media/ferrosky/usb`, and the service saves pictures in the folder `Ferrosky` on it while it is there. `eject`
detaches it, `off` ends it. A folder that is set in the profile comes first. `[paths] drive_dir` names another mount point.

Admins can restart and shut down the computer in the apps. A polkit rule of the packages lets the service account do it. To forbid it, set
`[security] allow_host_power = false` in `ferroskyd.toml`.

The packages also bring `ferrosky-update.path` and `ferrosky-update.service`. They install an update that a
person has confirmed in an app, see [Updates](UPDATES.md#rights-on-linux).

For a personal installation with a running systemd user manager, run:

```sh
ferrosky service install --instance rig2 --user
systemctl --user status ferroskyd@rig2.service
```

The user unit loads `${XDG_CONFIG_HOME:-$HOME/.config}/ferrosky/rig2/ferroskyd.toml`. Check its logs
with `journalctl --user -u ferroskyd@rig2.service`. Both modes report readiness after the API binds
and use the systemd watchdog.

Run `sudo ferrosky service uninstall --instance rig2` to stop and disable the system unit.
Use `ferrosky service uninstall --instance rig2 --user` for the user unit. The reusable template
and instance data remain available for other installations.

## macOS

The machine-wide LaunchDaemon runs as the dedicated non-root `_ferrosky` account. Provision
that account before installing the service. Put the app in `/Applications` and make it root-owned
(`sudo chown -R root:wheel /Applications/Ferrosky.app`) before using its bundled CLI. The service uses `/Library/Application Support/Ferrosky` for configuration, logs,
and data.

```sh
sudo /Applications/Ferrosky.app/Contents/MacOS/ferrosky service install --instance rig2
sudo launchctl print system/org.ferrosky.daemon.rig2
sudo /Applications/Ferrosky.app/Contents/MacOS/ferrosky service uninstall --instance rig2
```

The LaunchDaemon definition is installed under `/Library/LaunchDaemons`. Uninstall stops
the instance and removes its definition. Profiles and images are retained.

For a login-session LaunchAgent, use `--user`. This mode keeps equipment access and any
driver dialogs in the logged-in user's session.

From the account that will run Ferrosky, start `ferroskyd --instance rig2` in a terminal once, save
the initial admin token, then stop it with Ctrl-C. Place instance configuration in
`~/Library/Application Support/org.Ferrosky.Ferrosky/rig2/ferroskyd.toml`.

```sh
ferrosky service install --instance rig2 --user
launchctl print "gui/$(id -u)/org.ferrosky.daemon.rig2"
ferrosky service uninstall --instance rig2 --user
```

The LaunchAgent definition is stored in `~/Library/LaunchAgents`.

## Windows

The machine-wide service starts at boot through Windows Service Control Manager. It runs under
the virtual identity `NT SERVICE\Ferrosky-rig2`. Its configuration, data, and images are
under `%ProgramData%\Ferrosky`. Install Ferrosky with the MSI (any setup type) so the daemon
lives below Program Files, then run the following in an existing administrator shell.

```powershell
ferrosky service install --instance rig2
Get-Service -Name 'Ferrosky-rig2'
ferrosky service uninstall --instance rig2
```

Uninstall stops the service and removes its SCM registration. Profiles and images are retained.
For equipment drivers that require a logged-in desktop session, use the login-task mode.

From the account that will run Ferrosky, start `ferroskyd --instance rig2` in a terminal once, save
the initial admin token, then stop it with Ctrl-C. The instance configuration is
`%APPDATA%\Ferrosky\Ferrosky\config\rig2\ferroskyd.toml`. To discover locally registered ASCOM
drivers, add the following to that file.

```toml
[ascom]
enabled = true
```

```powershell
ferrosky service install --instance rig2 --user
Get-ScheduledTask -TaskName 'Ferrosky (rig2)'
ferrosky service uninstall --instance rig2 --user
```

The task starts the daemon in a hidden window at the current user's next logon. This keeps ASCOM
COM and its dialogs in the user's desktop session. The installer registers an interactive task
through Task Scheduler.
