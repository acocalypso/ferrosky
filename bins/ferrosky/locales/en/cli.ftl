# Texts of the `ferrosky` command line for people. Help texts, JSON and `ferrosky mcp` stay English.
# How to translate: docs/TRANSLATING.md.

cli-answer-yes-or-no = Please enter y or n.
cli-question-unanswered = the question was not answered; nothing more was changed

## Daemon connection, errors and jobs
cli-not-running = no local daemon answered
cli-unreachable = Ferrosky is not running or cannot be reached at this address. ({ $detail })
cli-invalid-url = invalid URL { $url }
cli-url-not-allowed = expected an HTTP(S) daemon URL without credentials, query or fragment
cli-no-port = no port registered for instance '{ $instance }'
cli-asking = asking { $url }
cli-reading-ca = reading CA certificates from { $path }
cli-job-still-running = job { $job } is still running
cli-job-cancelling = Cancelling...
cli-job-cancelled = job { $job } was cancelled
cli-job-failed = job { $job } failed: { $reason }
cli-job-unknown-error = unknown error
cli-state-queued = queued
cli-state-running = running
cli-state-succeeded = succeeded
cli-state-failed = failed
cli-state-cancelled = cancelled

## ferrosky setup
cli-setup-start-first = Ferrosky is not running. Start the Ferrosky app or the service, then try again.
cli-setup-start-question = Ferrosky is not running yet. Start it now, and with the computer from now on?
cli-setup-not-running-unchanged = Nothing can be set up while Ferrosky is not running. Nothing was changed.
cli-setup-cannot-start = Cannot start it. This needs administrator rights: sudo ferrosky setup. If it does not start with them either, the log tells why: journalctl -u 'ferroskyd@*'
cli-setup-service-silent = the service does not answer; see: journalctl -u ferroskyd@{ $instance }
cli-setup-no-terminal = no terminal to ask in; use --web on|off, --mcp on|off, --password-stdin, --indi PACKAGES, --hotspot auto|always|off, --usb on|off, --start, or --status
cli-setup-web-not-installed = the web interface is not installed with this daemon
cli-setup-on = on
cli-setup-off = off
cli-setup-web = Web interface
cli-setup-not-installed = not installed
cli-setup-mcp = AI programs (MCP)
cli-setup-phone = How to sign in a phone, tablet or another computer:
cli-setup-scan = In the same network, scan the QR code or open this address:
cli-setup-sign-in = Sign in with the password.
cli-setup-password = Access password
cli-setup-password-set = set
cli-setup-password-missing = not set
cli-setup-password-purpose = Set a password. Every further device signs in with it, for example your phone.
cli-setup-password-change = The password is set already. To change it: ferrosky password
cli-setup-first-device = No password is set yet: the first device in your network that opens the address will set it. Better set it yourself now: ferrosky password
cli-setup-nobody = No password is set yet, so no device can sign in. Set it with: ferrosky password
cli-setup-firewall-question = A firewall is active on this computer. Open port { $port } so that other devices can reach Ferrosky?
cli-setup-firewall-unchanged = The firewall is unchanged. To open it yourself, run:
cli-setup-web-question = Operate Ferrosky from a browser, also from a phone in your network?
cli-setup-mcp-question = May AI programs such as Claude connect (MCP)? They can then answer questions about Ferrosky and, with an access token from you, also operate it.
cli-setup-mcp-next = Set up an AI program: ferrosky mcp config --client claude
cli-setup-change-later = You can change these answers at any time: in the settings or with ferrosky setup
cli-setup-installed = installed
cli-setup-indi = INDI server
cli-setup-indi-question = Do you use a mount, focuser or other device that runs through INDI? Then the INDI server is installed now. ZWO and Player One cameras can also work without it.
cli-setup-indi-more = Install further INDI drivers?
cli-setup-indi-list = The server brings drivers for many devices, among them OnStep, Celestron, iOptron, LX200 and Moonlite. These packages add more:
cli-setup-indi-which = Numbers or names of the drivers you need, separated by spaces (Enter for none):
cli-setup-indi-unknown = There is no driver package "{ $name }" to install.
cli-setup-indi-failed = INDI was not installed, the reason is above. Everything else is set. To try again: { $command }
cli-setup-indi-next = INDI is ready. Now choose your drivers in Ferrosky: open the page with your devices, then "Device not found?".
cli-setup-indi-aur = On Arch Linux, further drivers are in the AUR as libindi-<name>, for example for HEQ5 and EQ6 mounts: paru -S libindi-eqmod
cli-setup-indi-by-hand = Ferrosky can install INDI only on this computer and only with apt or pacman. Install it there with its package manager.
cli-setup-hotspot-question = This computer can open its own Wi-Fi when it finds no known network after a start, for example in the field. Your phone, tablet or laptop then connects to it directly. Set this up?
cli-setup-hotspot-impossible = This computer cannot open a hotspot from here. It needs a Linux package of Ferrosky, NetworkManager and Wi-Fi.
cli-setup-hotspot-failed = The hotspot was not set up, the reason is above. Everything else is set. To try again: sudo ferrosky-hotspot on
cli-setup-usb-question = This computer has no desktop that attaches USB drives. Ferrosky can do it and save pictures on the drive while it is there. Set this up?
cli-setup-usb-impossible = USB drives cannot be set up from here. It needs a Linux package of Ferrosky.
cli-setup-usb-failed = USB drives were not set up, the reason is above. Everything else is set. To try again: sudo ferrosky-usb on
cli-setup-pictures = Pictures: { $folder }

## ferrosky mcp config: what to do with the printed entry
cli-mcp-next-claude = Claude Desktop: Settings > Developer > Edit config. Paste this (if there is an "mcpServers" already, only the entry "ferrosky") and restart Claude.
cli-mcp-next-claude-code = Run this command in a terminal:
cli-mcp-next-vscode = VS Code: run the command "MCP: Open User Configuration" and paste this (if there is a "servers" already, only the entry "ferrosky").
cli-mcp-next-generic = Put this into the MCP settings of your program:

## ferrosky update
cli-update-no-source = This build of Ferrosky has no source for updates yet.
cli-update-current = Ferrosky is up to date.
cli-update-cannot = This command cannot update this installation. Get the new version here:
cli-update-restarts = Ferrosky restarts on the way. A running exposure is lost.
cli-update-question = Install now?
cli-update-unchanged = Nothing was changed.
cli-update-downloading = Downloading ...
cli-update-installing = Installing ...
cli-update-installed = Installed: Ferrosky
cli-update-installer-runs = The installer runs now and guides through the rest.
cli-update-needs-root = ferrosky update needs root: sudo ferrosky update
cli-update-another = another update is running

## ferrosky service
cli-service-installed = Set up: Ferrosky ({ $instance }) now starts on its own.
cli-service-removed = Removed: Ferrosky ({ $instance }) no longer starts on its own.
cli-service-refused = refusing to register a machine-wide service for { $daemon }: { $reason }. Any user who can replace that file could run code as the service account. { $remedy }
cli-service-windows-reason = the daemon must be installed below Program Files or the Windows directory
cli-service-windows-remedy = Install Ferrosky with the per-machine Service installer (MSI) and run `ferrosky service install` from its installation folder, or use `ferrosky service install --user` for a per-user logon task.
cli-service-unix-reason = the daemon and every directory above it must be owned by root and not writable by other users
cli-service-macos-remedy = Copy Ferrosky.app to /Applications and make it root-owned (`sudo chown -R root:wheel /Applications/Ferrosky.app`), or use `ferrosky service install --user` for a LaunchAgent.
cli-service-linux-remedy = Install the Ferrosky Debian package, which provides /usr/bin/ferroskyd and the service unit, or use `ferrosky service install --user`.

## ferrosky token
cli-token-created = Token '{ $name }' ({ $scope }) was created. It is shown only now:
cli-token-revoked = Revoked token '{ $name }'
cli-token-creating = creating a token on { $url }
cli-token-listing = listing the tokens of { $url }
cli-token-revoking = revoking a token on { $url }
cli-token-head-name = NAME
cli-token-head-scope = SCOPE
cli-token-head-prefix = STARTS WITH
cli-token-head-created = CREATED
cli-token-head-expires = EXPIRES
cli-token-never = never

## ferrosky password
cli-password-new = New password (not shown):
cli-password-repeat = Repeat password:
cli-password-rules = The password needs at least 8 characters.
cli-password-differs = The two entries differ. Once more from the start.
cli-password-not-set = No password was set
cli-password-no-terminal = no terminal to ask in; give the password as one line on standard input: --stdin
cli-password-saved = The new password is valid. Devices that are signed in stay signed in.

## ferrosky diagnostics
cli-diagnostics-requesting = requesting the diagnostics bundle from { $url }
cli-diagnostics-writing = writing { $path }
cli-diagnostics-saved = Saved diagnostics bundle ({ $bytes } bytes) to { $path }

## ferrosky solvers
cli-solvers-reading = reading the plate solvers of { $url }
cli-solvers-removing = removing the Skyshot index from { $url }
cli-solvers-removed = Removed the Skyshot { $package } index
cli-solvers-starting = starting the Skyshot index installation on { $url }
cli-solvers-installing = Installing the Skyshot { $package } index on { $url } (job { $job }). Skyshot index data is for non-commercial use only; see https://skyshot.app/downloads/. Press Ctrl+C to cancel; the download resumes when you install again.
cli-solvers-installed = Installed the Skyshot { $package } index
cli-solvers-ready = Ready solvers: { $solvers }
cli-solvers-none = none
cli-solvers-not-installed = not installed
cli-solvers-installing-state = installing { $package } ({ $phase }, { $done } of { $total })
cli-solvers-ready-state = ready
cli-solvers-error = error: { $message }
cli-solvers-in-use = installed, in use
cli-solvers-installed-mark = installed
cli-solvers-partial = partly downloaded
cli-solvers-available = available
cli-solvers-package = { $package } { $download } download, { $disk } on disk, FOV { $min }-{ $max } deg  [{ $mark }]
cli-solvers-last-failed = Last installation failed: { $error }
cli-phase-download = downloading
cli-phase-verify = verifying
cli-phase-extract = unpacking
cli-phase-finalize = finishing

## ferrosky plugin (install, list and run plugins)
cli-plugin-listing = listing the plugins of { $url }
cli-plugin-reading = reading plugin { $id } from { $url }
cli-plugin-reading-catalogue = reading the plugin catalogue of { $url }
cli-plugin-reading-log = reading the log of plugin { $id } from { $url }
cli-plugin-installing = starting the plugin installation on { $url }
cli-plugin-updating = starting the update of plugin { $id } on { $url }
cli-plugin-rolling-back = starting the rollback of plugin { $id } on { $url }
cli-plugin-removing = starting the removal of plugin { $id } on { $url }
cli-plugin-switching = changing plugin { $id } on { $url }
cli-plugin-source-missing = give --id (catalogue) or --archive
cli-plugin-asks = The daemon asks for the plugin's permissions with a prompt (job { $job }). Answer it in a client, or run again with --accept-permissions. Press Ctrl+C to cancel.
cli-plugin-installed = Installed { $plugin }
cli-plugin-updated = Updated { $plugin }
cli-plugin-rolled-back = Rolled back { $plugin }
cli-plugin-removed = Removed { $plugin }
cli-plugin-enabled = Enabled { $id } { $version } ({ $state })
cli-plugin-disabled = Disabled { $id } { $version } ({ $state })
cli-plugin-starting = Starting { $id } { $version } ({ $state })
cli-plugin-stopped = Stopped { $id } { $version } ({ $state })
cli-plugin-runs = State: running
cli-plugin-start-failed = State: failed{ $why }; see `ferrosky plugin logs { $id }`
cli-plugin-not-enabled = State: stopped (not enabled)
cli-plugin-still = State: still { $state }{ $why }; see `ferrosky plugin logs { $id }`
cli-plugin-state-stopped = stopped
cli-plugin-state-starting = starting
cli-plugin-state-running = running
cli-plugin-state-stopping = stopping
cli-plugin-state-failed = failed
cli-plugin-trust-official = official
cli-plugin-trust-catalogue = catalogue
cli-plugin-trust-unlisted = unlisted
cli-plugin-is-enabled = enabled
cli-plugin-is-disabled = disabled
cli-plugin-in-use = in use
cli-plugin-none = No plugins installed
cli-plugin-nothing = none
cli-plugin-yes = yes
cli-plugin-no = no
cli-plugin-info-state = State: { $state }{ $why }
cli-plugin-info-trust = Trust: { $trust }; { $enabled }
cli-plugin-info-in-use = In use by a sequence
cli-plugin-info-previous = Previous version: { $version }
cli-plugin-info-licence = Licence: { $licence }; { $repository }
cli-plugin-info-scope = Scope: { $scope }; devices requested: { $requested }, granted: { $granted }
cli-plugin-info-access = Network: { $network }; frame stream: { $frames }
cli-plugin-info-adds = Instructions: { $instructions }; triggers: { $triggers }; panels: { $panels }
cli-plugin-no-catalogue = No plugin catalogue is cached on the daemon
cli-plugin-catalogue-of = Catalogue of { $date }
cli-plugin-catalogue-unverified = Catalogue of { $date } (unverified)
cli-plugin-no-release = no compatible release
cli-plugin-has-version = installed { $version }
