# Ferrosky in a browser

The web interface is optional. It runs in a browser on the same origin as
the daemon. The desktop app and CLI work with web hosting disabled.

## Quick start

- **Installed with a desktop:** start Ferrosky, open **Settings > Phone and web**
  and select **Turn web server on**, then **Open in browser**.
- **Computer without a screen:** run `sudo ferrosky setup` and scan the QR code.
- **From source:** see [Run a local build](#run-a-local-build).

## Turn it on and off

In the desktop app open **Settings > Phone and web** (Settings is at the bottom
of the left rail) and select **Turn web server on**. The
daemon remembers the choice. When no access password is set yet, the page
asks for one first. **Open in browser** opens the page; on the computer
Ferrosky runs on it needs no password. **Turn web server off** stops the page at once and
disconnects every device that came in through it.

A daemon started by the desktop app listens on this computer only. Select
**Let other devices on the network in** to open the port on the local
network while the web server is on. Then scan the QR code with a phone:
it opens the page, where you sign in with the password. Windows can ask whether `ferroskyd` may be
reached. Allow it for private networks only. This connection uses plain
HTTP. Use it only in a network that you trust.

A daemon whose own configuration already listens on the network keeps its
listeners. There the switch only controls the web pages.

The daemon looks for the client in `web` beside its executable, in
`../share/ferrosky/web` and in `../Resources/web`. The installers contain
it and ask whether to turn it on. On a computer without a screen,
`sudo ferrosky setup` does the same and shows the QR code in the terminal.

## Run a local build

1. Use a matching daemon and client checkout. The client needs
   `GET /api/v1/system/principal` to determine its permissions.
2. With Node.js 26 (at least 22.22.2 or 24.15), run `npm ci` and `npm run build` in `web/`.
3. A debug build of the daemon finds `web/dist` in its checkout. To try it
   with simulated devices, start the daemon from the repository root:
   `cargo run -p ferroskyd -- --sim --data-dir target/ferrosky-demo`.
   In a second terminal switch the web server on, then open
   <http://127.0.0.1:7420/>:
   `cargo run -p ferrosky -- api call set-web-interface enabled=true --url http://127.0.0.1:7420`.
4. For any
   other daemon copy the contents of `web/dist/` into a dedicated `www` directory beside
   the daemon configuration file. Keep the directory structure intact.
5. In that case set `staticDir` in the existing API section of the daemon configuration.
   If there is no such section, add it as shown below. Restart the daemon
   between observing sessions.

```toml
[api]
staticDir = "www"
```

Open [the local home page](http://127.0.0.1:7420/) when using the default
local HTTP listener. For a remote connection use the configured daemon
address, scheme and port. The daemon's address policy still applies.
With `staticDir` the web server starts switched on. The switch in the
desktop app overrides this.

Only serve a trusted build. Anyone admitted by the address policy can read
the static files. Keep tokens, configuration, logs and images outside
that directory. See [static hosting](API.md) for the serving rules.

## Sign in

On the computer Ferrosky runs on, the page opens directly. The first other device asks for a new
password (first-time setup); every further one signs in with this password. The browser keeps a token
of its own for this daemon, not the password. Use HTTPS outside your own network and sign out on shared
devices. **System → Access** lists the signed-in devices, takes their access away and changes the password.
`ferrosky password` on the computer sets a new one when it is forgotten.

The daemon grants read, control or admin access. A read-only session can
monitor equipment. Equipment commands and STOP require control or admin.
Use **More** on narrow screens to reach additional workspaces.

## Observing console

On a wide display, choose a workspace in the left rail. On a phone, use
the bottom bar and **More**. The top strip links to the current activity,
guiding and safety monitor. When the connection drops, dashed outlines
identify last known values. Check the instance before sending commands.

**Home** requests an automatically stretched preview of the latest frame
at 800 pixels wide, falling back to the thumbnail if unavailable. The image
heading opens **Capture**. The suggested action opens the relevant screen
without starting an exposure or changing device connections. The other
headings open the equipment, sequence and guiding controls.

In **Capture**, select the exposure time directly or choose a preset.
On a narrow screen, the shutter appears before the image. On a wide screen,
the camera controls sit beside it. In **Sequence**, the brighter row with a
side marker identifies the current step. Active parent containers keep
their running indicators. In **Guiding**, compare the star with the RMS
readout and the RA and Dec curves. The curves and the autofocus plot grow
on larger displays.

## First simulator session

1. Use an isolated daemon started with `--sim`, with the web server on as in
   [Run a local build](#run-a-local-build). Check the instance name.
2. Connect the simulator camera in **Equipment**. Open **Capture** and
   start a short light exposure. Review the result and image list.
3. For live stacking, start a session in **Capture → Live stack** and
   capture matching lights. If the stack keeps waiting, check the rejection
   reasons. Registration needs enough visible stars. Save before stopping
   because stopping discards the in-memory stack.
4. Open **Sequence** to load and run a prepared sequence. Watch progress
   and answer prompts. **System → Jobs** shows running and recent jobs.
5. In **Sequence → Night plan**, **Load example plan** gives four well-known
   targets for the coming night. Under **Saved plans** you can also save the
   current projects under a name, load them again or delete them. **Delete** at
   a project removes the project with its progress.

## Sky atlas

**Atlas** shows Celestia Atlas, the same sky as in the desktop app: stars, deep-sky
objects, planets, the horizon of your site and the telescope.

- Drag to move, pinch or use **+** and **-** to zoom, tap an object to choose it. With the
  keyboard: arrow keys, plus, minus and Enter.
- The first visit loads the catalogues from the daemon, about 6 MB. The browser keeps them
  until their version changes.
- **Framing** shows the field of the connected camera. **Move frame** shifts it with the
  arrows or by press and hold on the map. Save it as a target or a mosaic, or edit a target of
  the sequence: open its step in **Sequence** and choose **Edit framing in Celestia Atlas**.
- Sky images come through the daemon. **Layers** stores them on the Ferrosky computer for
  nights without internet.
- **Time** previews the sky at another time. The telescope does not move during the preview.
- **Point the device** follows the direction of the phone. A browser allows this only over
  https.

## If a connection drops

An offline screen cannot confirm what the equipment is doing. The daemon
can continue a sequence while the browser is disconnected. Check the
instance, current job and device states after reconnecting.

**STOP** sends a stop request immediately. If no confirmation arrives
within three seconds, another press is possible. The browser never resends
the command automatically. A second press does not undo the first request.
Check the result for failed steps. **System → Safety** separately offers
the confirmed secure-observatory operation.

## System

Open **System** for daemon and disk information, safety, jobs, alerts,
site and time, settings, files, notifications, access and plugins.
Available actions depend on permissions and daemon capabilities. Under
**System > Plugins** you find, install, update and remove plugins, like in the desktop app.

**System > Settings** has the same pages and names as the settings of the desktop app. A value is saved
as soon as you leave its field, and **Undo** takes the last change back. The settings of a device are also
below its controls under **Equipment**. Only what belongs to the computer itself stays in the desktop app:
its appearance and the paths of the plate solving programs.
