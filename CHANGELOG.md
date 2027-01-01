# Changelog

All notable changes to Ferrosky are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). The REST and WebSocket API has its own
stability policy in [API.md section 11.1](docs/API.md#111-stability-of-v1).

Every merged wave adds its user-visible changes under **Unreleased**. A release moves them
under a new version heading.

## [Unreleased]

## [0.2.60] - 2027-01-01

### Added

- Hotspot for computers without a screen, such as the Raspberry Pi: when it finds no known network after a start, it opens its own Wi-Fi. `sudo ferrosky setup`
  asks about it, `sudo ferrosky-hotspot` changes it.
- Restart Ferrosky, restart the computer or shut it down from the desktop app (Settings, Restart and shut down) and the web interface
  (System), on Windows, macOS and Linux. With `[security] allow_host_power = false` the computer stays out of reach.
- Pictures on a USB drive: a Linux computer without a desktop attaches it and saves the pictures on it while it is there, otherwise in the
  usual folder. `sudo ferrosky setup` asks about it, `sudo ferrosky-usb` changes it.
- An Alpaca server that is not found automatically can be added where you choose the device, in the desktop app and the web interface. Ferrosky
  searches for its devices right away. A device of a server that does not list its devices is added with its number. Proposed and written by
  DiMoGro1 (#2).
- Alpaca devices of the same kind and name are shown with their address and number.
- If the picture folder of the profile cannot be reached, pictures go to the usual folder instead of being lost, and both apps say so.
- Linux service: `sudo ferrosky setup` puts a link `Ferrosky` to the pictures into your home directory.
- Step-by-step guide for the Raspberry Pi in English and German, and the installation guide in German.
- A plugin with a page of its own has an entry in the menu of the desktop app and the web interface while it runs. Before, its page was
  hidden under Settings, Plugins.
- Plugins: a plugin that is older than Ferrosky keeps working when an answer contains a new value. Only that value is missing for it.

### Changed

- Windows: new pictures go to `Documents\Ferrosky` instead of `Pictures\Ferrosky`, and with the Windows service to
  `Public\Documents\Ferrosky`. Older pictures stay where they are, and a folder set in the profile counts as before.

### Fixed

- Desktop app: an arrow key in the menu on the left moves by one entry. It moved by two.
- Installing a plugin no longer fails when the connection breaks once: the download is tried up to three times.
- The dome keeps following a mount that was parked at the celestial pole. Sometimes an azimuth of 360 instead of 0 degrees was calculated, and
  following ended with an error. The same rounding is corrected for the rotator.

## [0.2.59] - 2027-01-01

### Added

- The official plugin catalogue is switched on. Plugins from it can be found and installed under Settings, Plugins, in the desktop app and the
  web interface.

### Fixed

- Windows: the desktop app no longer crashes at the start because of a faulty Vulkan or OpenGL driver. It now loads only Direct3D 12.
  Another interface can be chosen with the environment variable `WGPU_BACKEND`.
- Cooling can be ended at any time. While the camera cooled down, warming was refused and the desktop app locked the controls of the camera
  for the whole time. Warming now takes over from a running cooling, and the other way round.
- Desktop app: the camera has a button that switches the cooler off at once. In the web interface the button is always there, also when the
  driver does not report whether the cooler is on.
- The filter names stored in a filter wheel are used: a profile without filters takes names, positions and focus offsets from the wheel when it
  connects. Filters that are already in the profile stay as they are.
- Web interface: the target of the polar alignment no longer moves a little sideways with every measurement.
- Centering works with a mount that does not know where it points, such as a DWARF mini after switching it on. Ferrosky takes a picture,
  solves it and syncs the mount before the first slew. Before, a sequence stopped with the message of the driver.
- The live stack page opens the session that is stacking. With several sessions the web interface showed the oldest one.
- Web interface: on a phone the polar alignment shows both direction arrows without scrolling.

## [0.2.56] - 2026-12-31

### Added

- Night report: at the end of a session Ferrosky shows what the time of the night went into, the frames per target and filter with the
  sharpest one as a picture, the altitude curve, HFR, stars, background and guiding over the night, and earlier nights of the same target.
  Frames that are blurred or have few stars compared with the others are listed. It is under Sequence, Night reports, in the desktop app and
  the web interface.
- The night report can be saved as one HTML page, in English or German, that opens in every browser and can be printed. Ferrosky also puts
  it into the folder `Reports` of the picture folder. Both can be changed under Settings, Notifications.
- Email as a channel for notifications. Emails and Discord messages carry the night report as an attached page.
- Night reports can be deleted. The last 365 are kept, before it was 100.
- Settings > Instances shows which device belongs to which instance, connected or not, and warns when two instances want the same device.
  Devices can be assigned there without changing to the other instance, and a button opens the devices of an instance.
- Every device can have a name of your own. It appears in all instances on the computer. The way back to the name of the driver is one
  click. Image headers and file names keep the name of the driver, so that calibration images still match.
- For an EQDIR cable Ferrosky suggests the INDI driver EQMod. For a general USB serial adapter such as the CH340 it lists the drivers of
  devices that often have one.
- Safety monitors, weather stations and switch boxes are combined in a list with a choice of the known devices, instead of a text field
  with JSON.
- Practising without a telescope: a switch under Equipment fills the empty slots with simulated devices and takes them out again, in the
  browser, the app and the desktop app. Before, this needed the desktop app or a change in a file.
- A sequence can go on by itself after bad weather: when conditions have been safe for a set time, Ferrosky opens the dome, unparks the
  mount, centers the target and guides again. It only undoes what it closed and parked itself,
  and leaves a dome alone that a person has closed. The setting is under Dome and is off.
- When an instance may only read the mount and the mount is not parked, a new setting under Dome decides whether securing the observatory
  leaves the dome open. As before, it closes unless that is switched on or the dome waits for a parked mount.
- A sequence ends when the disk for the pictures has less free space than a limit (1 GB, can be changed), and warns well before that.
- New setting: write every picture through to the disk before the next one, for computers whose power may fail. It is off.
- Notifications for warnings of a running sequence: autofocus failed again, centering after a meridian flip failed, little disk space, dome
  opened again.
- Before a sequence starts, Ferrosky points out likely mistakes: pictures before the mount moves to the target, a loop without an end,
  autofocus before every picture, a missing meridian flip, and a dome that closes without parking the mount. They do not block the start.
- Frames of a sequence carry the coordinates of the target in the FITS header.

### Changed

- Polar alignment shows a target with rings and the tolerance in green. Every exposure adds a point, so the way to the pole is visible, and
  at the end the error before and after stand side by side.
- The sequence template "Single target, LRGB, park at end" has a meridian flip.
- When a device fails, the message says what happened and what to do, in the language of the interface. The words of the driver follow it.
- Serial ports are offered as "maybe OnStep" when nothing says that an OnStep mount is behind them.
- Autofocus, polar alignment with its motors, flats and the guiding assistant cannot be started while a sequence or a flat run uses the
  equipment. A line says why.

### Fixed

- After unsafe conditions a sequence no longer takes lights under a closed dome or with a parked mount.
- A roof on INDI that closes when it is parked obeys the same rules as closing it, so it does not move over a mount that is not parked.
- When an autofocus fails, the sequence no longer repeats it before every frame. It tries again after 5 frames or 30 minutes, or at once
  with another filter.
- A sequence ends when three pictures in a row cannot be saved. Before, it went on and lost them.
- Flats of a colour camera in which one colour is saturated are not kept, and the message names the colour.
- After a crash or a power failure the night report still contains the time before it.
- The desktop app waits longer for the answer of a service that already runs. On a slow or busy computer it could overlook a service with a
  password and try to start a second one.
- Red light: the lines at the pointer in the charts of the desktop app are no longer white.
- Web interface: the top bar shows the guider only while it does something.
- The notice about the connection without HTTPS stays closed after a reload, for each Ferrosky it was closed for.

## [0.2.55] - 2026-12-30

### Fixed

- Every picture of a session took 256 KB of memory until Ferrosky ended, because its full histogram was kept. It is now stored packed.
- On Linux the idle service takes 53 MB of memory instead of 113 MB, on a Raspberry Pi 5 49 MB instead of 106 MB. Waiting events are stored once and in small slots, and the description of
  the interface for programs is only built when a program asks for it.
- With one instance that has its own name, the desktop app no longer shows this name twice in the top bar.
- App and web interface on a phone: while the keyboard is open, the bar with the areas makes room, so that the search shows its results.

## [0.2.54] - 2026-12-30

### Added

- Mounts connected through INDI can be moved by hand with the direction pad, at the speeds that their driver offers. This also makes the
  automatic polar alignment available for them.
- When several instances run on a computer, the top bar shows the name of the current one and leads to the others, in the desktop app and the
  web interface.
- `sudo ferrosky setup` asks whether devices run through INDI. It installs the server, lists the driver packages of Debian, Ubuntu and
  Raspberry Pi OS, for example `indi-eqmod` for HEQ5 and EQ6 mounts, and installs the ones that are chosen. On Arch Linux it installs the
  server and names the command for drivers from the AUR. `--indi` does the same without questions.
- The desktop program has the Ferrosky icon. When `ferroskyd.exe` is opened directly, it says that it is the background service.

### Fixed

- The desktop app starts when Windows is set to light mode. Before, it closed at once without a message.
- The programs for Windows no longer need the Visual C++ runtime, which a fresh Windows does not have.
- If the graphics card cannot draw the desktop app, it starts again without it. If that fails too, a window says why, and a report is saved.
- The warning about a wrong clock of an INDI mount no longer appears by itself. INDI keeps the time that was last set and does not let it run,
  so the difference grew every second.
- The desktop app stays connected when Ferrosky starts again, for example after a change to the group. Before, it could take its own service
  for another one, ask for a password and end it.
- An INDI mount is not reported as moving because of its first coordinates after connecting.
- A new instance names its first profile after itself, so several instances no longer all show "Default".
- ZWO cameras, filter wheels and focusers from the profile show their model instead of "ZWO camera" after a restart.
- Under Linux, the libraries of the desktop app for assistive technologies are updated. Another program could cut the app off from them or
  use up its memory (RUSTSEC-2026-0724, RUSTSEC-2026-0740, RUSTSEC-2026-0741).

## [0.2.53] - 2026-12-29

### Fixed

- Centering, polar alignment and the measurement of the tilt work when Skyshot is the only plate solver. Every picture they took failed with
  "internal error", because a folder for it was missing. This affected each new installation with only the Skyshot index.
- A Seestar that is still folded can be sent to a target. It refuses to track while it looks below the horizon, so Ferrosky now goes to the
  target first and switches tracking on there.
- A failed job no longer fills the log with the same line.

## [0.2.52] - 2026-12-29

### Added

- Ferrosky measures how far an alt-azimuth mount leans when its tripod does not stand level. It says which side to raise, corrects every goto,
  and makes up for the drift with a tracking rate or, where the mount takes none, with guide pulses. The section "Tilt of the base" is on the
  page of the mount in the desktop app and the web interface. For a mount whose driver does not report its type, set "Type of the mount" in
  its settings.

### Fixed

- Every setting was sent to the daemon with its smallest, largest and wrong values. The fields now know their limits, and a refused value
  stays in its field with the reason below it, in German or English. This also covers notifications, saved targets, plans and forms.
- A decimal comma works for coordinates, rotation, exposure times and the brightness of the red theme. "1,000" is one thousand in English.
- Errors of devices, the guider, the Guiding Coach, polar alignment and the opening and closing of the observatory appear in the language of
  the app.
- A switch channel that is only on or off is a switch. Other channels take the nearest step.
- Focuser, rotator, dome, flat panel and switches say why they are locked during a capture. The focuser says when the way is too long and when
  it has reached an end.
- Blocked buttons in the sequence, the planner, the targets, the instances and the notifications say why. Slewing appears only with a
  connected mount.
- Autofocus previews, flat lists, guide logs and the history of the Guiding Coach load again after a failure and no longer stay on "Loading".
- The polar alignment page no longer flickers when it refreshes, and the port of a polar adjuster can be typed when it is not in the list.
- Undo in the settings works only on the page that is visible. Texts that were typed but not confirmed are kept when the page is left.
- The desktop app asks before it forgets a connection, ends the session of the notifications or closes the web server for other devices.
- Driver properties are read again after a reconnect, and a value outside the range is refused with the range.
- The web interface offers a guider of another instance and the simulator as sources, and its stretch sliders start at the values of the
  profile.
- In a small window the capture page always shows the picture, also in the red theme: its controls take fewer rows, and the page scrolls where
  they still need the room.
- The focus page shows no empty chart lines before the first autofocus, and values that round to zero have no minus sign.
- The lists of the guide logs and of the sequence items keep their width, so the names stay readable.
- Charts use the decimal comma in German, and the altitude curve of a target no longer runs through its label.
- Jobs have names that also read well when they are done, and the texts say "Ferrosky" instead of "daemon".
- The web interface follows a running "center and rotate" after a reload, and names the opening of the observatory in its list of jobs.

## [0.2.51] - 2026-12-29

### Added

- Several cameras, filter wheels or focusers of the same model from ZWO go by their serial number. The list shows its last four digits, and a
  profile keeps its camera when the cables are plugged in another way. Profiles with the old numbers stay valid.

### Fixed

- Cameras, focusers and filter wheels from ZWO and cameras from QHY connect again. They were found, but connecting failed with "ASI error 2",
  "ASI error 4" or "SDK error 2".
- A new profile no longer starts with the simulated camera, and existing profiles lose it when the simulator is off.

## [0.2.50] - 2026-12-29

### Fixed

- A horizon with a point at azimuth 360 can be saved. Horizon files often close the circle with it. A line that cannot be used is named with
  its number and the allowed range, and lines starting with `#` are comments.
- The atlas draws a horizon correctly whose points are not in the order of the azimuth.

## [0.2.49] - 2026-12-29

### Added

- The top bar of the desktop app, the browser and the phone app shows the version, and a button with a download sign when a newer one is
  available. The button opens the updates.

### Fixed

- A notice with buttons stays readable in a narrow column: the buttons go below the text. In a small window the text about different sites
  of mount and profile had one letter per line.
- The list of devices shows the whole kind ("Guide camera") and names a disconnected Alpaca device by its server.

## [0.2.48] - 2026-12-29

### Fixed

- Alpaca devices such as the DWARFLAB Draco are listed when their server leaves out the error number in its device list, which the
  Alpaca specification allows. Before, Ferrosky dropped the whole list, also for a server entered by hand.
- A mount that answers with an error number of its own as long as it does not know its position, such as the DWARFLAB Draco, connects.
  If it cannot be synchronised either, the page of the mount no longer asks for that.
- The search for Alpaca devices reaches every network of the computer. On Windows it left through one network adapter only, so a VPN such as
  Tailscale or a virtual machine could hide every Alpaca device in the home network.
- An update of the desktop app no longer asks whether Ferrosky may be closed after the download. The update page says that it closes and
  comes back by itself.
- An Alpaca server that does not answer no longer hides the devices of the other servers.

### Changed

- Ferrosky looks for new USB devices every two seconds. Before, it looked more often, which was more than half of its processor load
  on an idle Windows computer.

## [0.2.46] - 2026-12-29

### Added

- Several cameras on one mount are set up in the desktop app, the browser and the phone app: **Instances and group** creates and
  starts a further instance for each camera, opens it without a new sign-in, and forms the group that dithers and flips together.
  Editing `ferroskyd.toml` is no longer necessary.
- An instance on another computer joins the group with a code.
- The top bar of the desktop app names the instance when it is not the usual one.

### Changed

- A new group waits up to 600 seconds for the exposure of another camera. Groups in `ferroskyd.toml` without `maxWaitS` keep 60.

### Fixed

- A follower starts when its leader runs on another computer and both listen on all network addresses with the same port.
- A computer that is short of memory for a moment no longer refuses a valid sign-in as wrong. Ferrosky tries the check again.

## [0.2.45] - 2026-12-28

### Fixed

- On Linux and macOS Ferrosky knows the name of its computer. The phone app and the browser show it, also when that
  computer does not answer and in the list of instances in the network. Before, they showed only "default".

## [0.2.44] - 2026-12-28

### Added

- A project of the night plan can be deleted, in the desktop app and in the web interface.
- The night plan shows the coming night as a chart with the hours, the altitude of each planned target and of the Moon,
  the dark hours and the meridian flips. The values under the pointer are shown too.

### Changed

- The night plan simulates the night by itself. Below the chart, every visit is one line with its frames per filter, and
  targets without a turn are listed once, with the reason.
- The projects of the night plan are cards that say how many nights they still need.
- When the last used Ferrosky does not answer within ten seconds, the phone app says which one it is and what to check,
  tries again, and lists the other instances in the network. Before, it showed "Connecting" for a long time.

### Fixed

- The hours below the visibility chart of a target were in UTC. They are in the local time now.

## [0.2.43] - 2026-12-28

### Added

- Ferrosky keeps an activity log of the last 14 days: devices, jobs, sequence items, exposures, guiding, safety, requests and
  the load of the computer, one line for each step. It is part of the diagnostics bundle.
- The diagnostics bundle also has the last sequence, session reports, the state of the updater, the messages of the INDI
  drivers and, saved from the desktop app, the crash reports of that app.
- The web interface can save the diagnostics bundle: **System > Report a problem**.

### Fixed

- The night plan shows the coming night already in the morning. Until noon it said that there is nothing to do tonight.
- The web interface and the phone app show the orange Ferrosky logo instead of one in the colour of the buttons.
- The first update inside Ferrosky under Linux could stop with "file changed as we read it" while it saved the settings,
  and the old version stayed. A second try worked.
- The phone app offers its own update already on the page where it looks for Ferrosky, and looks at the start, at most
  once an hour, instead of once a day.
- On a minimal Linux system without CA certificates, Ferrosky says so and names the command that installs them. Before, it
  stopped with a message about Alpaca. The .deb and Arch packages install the certificates themselves.

## [0.2.40] - 2026-12-28

### Fixed

- The updater tries a broken connection again, up to three times, instead of giving up at once.
- The phone app installs its own updates. Before, it found them but refused them. The app in the 0.2.37 pre-release was
  replaced on 2026-12-28; install that one by hand if yours is older.
- AI programs no longer take the example site of a new profile for the real one: the site and the night data say when
  nobody has entered a site yet (`siteConfigured` in `GET /night`).
- Uploading a landscape, downloading or deleting survey pictures and installing the Skyshot index can be waited for with
  `Prefer: wait=N`, like every other job.
- Taking away the access of a device or program also ends its open live connection, within about two seconds. It could
  watch and move the mount by hand until it disconnected.

## [0.2.37] - 2026-12-27

### Added

- **Ferrosky updates itself.** It looks for a new version once a day, says so on the first page and installs it after a
  confirmation, with a signature check and a way back. This needs version 0.2.37; install it by hand over an older one.
- **Channels for updates** under **Settings > Updates** and in the browser: **Stable** offers finished versions, **Beta**
  pre-releases too. On the command line: `ferrosky update --channel`.
- The phone app looks for its own new version once a day and shows a note on its first page.
- **Ferrosky helps with missing drivers** (desktop and browser, under **Device not found?**). It lists the devices attached over USB
  and whether a driver for them is installed. On Linux it checks whether `indiserver` is there and shows the command that installs it.
- **The right INDI driver by model.** A search finds a driver by maker or any of its models, for example `GEM28`. Drivers of other makers
  (INDI 3rd party) are listed too, even those without a description file. For attached USB devices the driver is suggested, and
  a serial port can be chosen per driver. The browser had no INDI and Alpaca settings at all so far.

### Fixed

- **A Ferrosky without a screen finds the installed camera libraries by itself.** So far only the desktop app did; as a service each
  library needed an entry in `ferroskyd.toml`. The search now also covers ZWO focusers and filter wheels, Player One filter
  wheels, Oasis devices and the MGEN-3 library, on Linux also `lib64`, the directories of `/etc/ld.so.conf` and libraries that only exist
  with a version number in their name.
- **The Linux packages give access to more USB devices:** the ZWO focuser EAF, Astroasis Oasis and Atik.
- **ZWO focusers (EAF) and filter wheels (EFW) and Oasis devices work on Linux with the library of the maker.** These libraries use
  system libraries without naming them, so loading them failed.
- Centring no longer gives up after five pictures while each correction still brings the target closer. Mounts that point
  badly, such as an alt-azimuth mount on an uneven tripod, now get there.
- Pictures and live stacks of colour cameras no longer look green: each colour now gets its own stretch. In a profile
  from an earlier version, switch off "Stretch colours together" in the preview settings.
- A failed INDI connection says that the device does not answer and what to check, instead of "rejected the write".
- INDI names a port that another program already uses instead of failing without a reason.
- An INDI driver whose device is not attached no longer stops all other INDI drivers. The other devices work, and the
  equipment page names the driver that found nothing.

## [0.2.35] - 2026-12-27

Pre-release for testers.

### Security

- The client library sends a new access password in the body of the request, never in the URL.
- MCP excludes password setup, login and replacement from the generic API tool. Access status remains available.
- **Web pages can no longer use a daemon that trusts its own computer.** Requests from the same computer need no token by
  default. So far this also held for any web page opened in a browser there: it could read events, move the mount
  and send commands. Without a token, Ferrosky now accepts only requests that are addressed to this computer and do
  not come from a foreign page. Programs without a browser, Ferrosky's own web interface and clients with a token work as before.
  A reverse proxy on the same computer that passes on an outside host name now needs a token.

### Added

- **Hands-on guide** in [English](docs/HANDSON.md) and [German](docs/HANDSON.de.md): from the installation to the first sequence,
  with pictures.
- **The browser has all settings of the desktop app**, on the same pages and under the same names, saved at once and with undo.
  So far it had a short list of its own. The settings of a device are also below its controls. New in the browser: the star
  catalogue for plate solving can be installed there.
- **A clearer camera page** (desktop and browser): sensor, resolution, pixel size and what the camera is set to; the readout
  modes by name; cooling only for a camera with a cooler; the range of gain and offset. The guide camera has the same page.
- **Special functions of a driver can be changed** in the desktop app (Advanced mode) and in the browser. They were only listed.
- Capture offers the connected camera's readout modes. Compatible ToupTek-family
  cameras expose low and high conversion gain, HDR and Ultra mode according to their SDK flags.
  Capture shows conversion gain choices directly alongside the Ultra switch.
- ToupTek-family cameras report supported gain, offset, USB speed, sensor temperature,
  cooling and window heater controls. Capture now offers cooling and warming on desktop,
  web and Android. The desktop asks before closing and offers Disconnect all on partially
  connected rigs.
- **First-time setup with a password.** The first device in your network chooses a password, and every further one (app,
  browser, desktop) signs in with it. Pairing codes are gone from every interface. `ferrosky setup` asks for the password,
  `ferrosky password` sets a new one, and it can be changed in the desktop app and in the browser under System → Access.
  A device that signs in with the password has full access. API: `/system/access`, `/system/access/setup`,
  `/system/access/login` and `/system/access/password`; the routes for codes stay for older clients, but are deprecated.
- **Celestia Atlas in the browser and the mobile app:** the sky map with deep-sky objects, stars, survey pictures, landscapes
  and your own horizon, camera field with rotation and mosaic, slew and centre, the best objects of the night, time
  preview, and targets from and to the sequence. In the app the map can follow the direction in which you hold the phone.
- **Autofocus with the star detection of Hocus Focus** (desktop and web), ported from the N.I.N.A. plugin and now the
  default. It also measures the large faint stars far from focus and the rings of mirror telescopes, where the detection
  so far often found nothing: 1 of 576 simulated focus runs failed, against 290. The detection so far stays selectable in
  the settings of the focuser. API: `starDetection` in the autofocus options. Not yet tried under a real sky.
- **Plugins decide the order of the fields in their forms** with `x-ferrosky-order` (desktop and web); so far they were
  always sorted by name.
  In the desktop app an optional field of such a form no longer needs a switch, and its help is below it.
- **Take the framing over from an old picture** (desktop and web): choose a FITS or XISF file on this device or on the
  computer of Ferrosky. The atlas opens at its position with the camera frame turned to the same angle. Ferrosky uses
  the position in the file or finds it by plate solving. If the old field differs from that of your camera, both sizes and a thin outline
  show it. The picture itself is not shown. API: `POST /framing/file` and `/framing/file/upload`.
- **More sky surveys for the atlas** (desktop and web): DSS2 red, SDSS9, PanSTARRS DR1, 2MASS infrared and NSNS H-alpha,
  each with its credit and terms. DSS2 Color stays the default and the only one for use without internet.
- **Search by surface brightness** (desktop and web). The catalogue knows the value for galaxies only.
- **Moving from N.I.N.A.** (desktop and web): profile files (as a new profile with site, optics, filters,
  autofocus, file names and trained flats; devices are listed for you to choose), horizon files (`.hrz`, `.hpts`),
  target sets, simple-sequencer XML (also as a sequence) and Telescopius or CSV target lists. A preview shows what
  is taken and what is not; nothing is replaced unless you allow it. API: `POST /import/nina/preview` and `/apply`.
  Not yet tried with the files of a long-used N.I.N.A. installation.
- **Judging pictures** (desktop and web):
  - *Course of the night:* HFR, stars, background and guiding RMS of every light frame, one colour and shape per
    filter. A click opens the picture.
  - *Mark stars* in the viewer puts a ring and the HFR on the detected stars.
  - *Tilt:* crops of the corners, sides and centre with their HFR, and the tilt in words, such as "The stars at the top
    left are 12 % worse than at the bottom right."
  - API: `GET /images/{id}/stars`, `/tilt` and `/aberration`, and `guidingRmsArcsec` in every image summary.
- **Comets and asteroids: a custom tracking rate.** Mount card (desktop and web) and
  `PUT /devices/mount/tracking-offset`, in arcseconds per hour or second on top of sidereal. For ASCOM,
  Alpaca, INDI, OnStepX and the simulator. A new tracking mode, park or a goto to another target ends it; a
  meridian flip and reconnecting keep it. Not yet tried with a mount.
- **ToupTek-family filter wheels and focusers** work natively with the same vendor library as the cameras.
  Not yet tried with a device.
- **Each vendor's camera library runs in its own process.** When a library crashes or stops answering, only the
  devices of this vendor are lost; guiding and all other devices go on, and a running sequence connects the lost ones
  again. On by default for all libraries of `[sdk]` except the MGEN-3; `[drivers] isolate = false` loads them into
  Ferrosky as before. Not yet tried with a camera.
- **Continue a sequence after a crash or restart of Ferrosky.** The progress is stored while a sequence runs. After
  the start the desktop app, the web interface and AI programs offer to continue; nothing moves before somebody
  says so. Continuing connects the equipment, checks the safety monitor, centers the target again and goes on with the
  interrupted step, with the remaining frames and loops. A parked mount stays parked.
- **Meridian flip settings in the profile:** pause before the meridian, autofocus after the flip, and pictures turned
  after the flip so that they match those before it.
- **Sky flats dither:** the mount moves a little between the pictures while it tracks. A switch turns it off.
- **The plugin commands of the command line speak German**, too: install, list, update, enable and remove.
- **Installation guide** for every system (`docs/INSTALL.md`). The macOS image gets an ad hoc signature, so macOS
  offers "Open Anyway" instead of calling the app damaged.
- **Video mode for ZWO, SVBony, Player One, QHY and ToupTek-family cameras** (native drivers). Frame streams of
  plugins run in the vendor's video mode instead of one exposure after the other, and frames the vendor library
  drops are counted as lost. Not yet tried with a camera.
- **Plugin SDK**, from what the first real plugin was missing. Plugins built with an older SDK keep running.
  - Frame streams take the camera offset and USB limit, can copy into the plugin's own buffer, can be closed
    with an answer when the camera is free, count the plugin's own and Ferrosky's lost frames apart and give a
    reason when they do not open.
  - A plugin can save its own settings section, and its errors can carry a stable reason.
  - Plugins get 5 seconds to clean up instead of 2.
  - `ferrosky plugin install`, `update` and `rollback` wait until the plugin runs or has failed and say which.
  - The plugin template has line-ending, format and toolchain files and a test.

### Fixed

- **The camera defaults of the profile take effect.** Gain, offset, binning, readout mode, colour pattern and the time limit
  for an image were stored, but the camera never got them. Ferrosky now sets them when the camera connects and when you change
  them; during an exposure it waits for the end. A value the connected camera does not have is left out. The same holds for
  the guide camera.
- **The log level** under Settings > Help (browser: Diagnostics) takes effect at once. It was stored, but nothing used it. A level in
  `ferroskyd.toml` or `RUST_LOG` still comes first.
- **Direction pad in the browser:** East is on the left, as in the desktop app and on a sky chart. It was the other way round.
- **Night plan in the browser** names the planned targets and exposures again. The API document described the field names
  `targetId`, `projectId`, `goalId`, `targetName`, `exposureS`, `rotationDeg`, `newVisit`, `nextTarget`, `windowMinutes` and
  `framesPerSwitch` of the scheduler with underscores. The daemon always sent and expected them as they are now documented.
- **Signed-in devices** appear in the browser under System → Access with their name only, as in the desktop app.
- The address on the browser's connection page no longer jumps while Ferrosky searches the network.
- **Phone and web** opens the default browser again. Sharing the web interface on the local
  network announces desktop and standalone daemons to phones until sharing is turned off.
  The mobile app searches again automatically and displays the computer name when available.
  The default desktop instance prefers port 7420 so phones can reconnect after a restart.
- Desktop and standalone daemons detect installed camera libraries, including Omegon and ToupTek,
  when using the default isolated drivers. See [Native vendor SDKs](docs/SDK.md).
- The Android release build now keeps the database constructor required by WorkManager at startup.
- Release packaging locates Linux builds with an explicit glibc version and writes the licence
  notices without passing them through the Windows console.
- **The 130 brightest stars were missing** from the star catalogue: a search for Vega or Sirius found nothing, and the atlas
  did not show them.
- macOS asks for access to the local network, so that devices and other computers with Ferrosky are found.
- **Web interface in older Safari:** the framing picture on the Targets page also appears before Safari 16.4.
- **MGEN:** disconnecting during a calibration could leave the guider shown as connected.
- **Plugins start with a relative data folder**, for example `ferroskyd --data-dir target/ferrosky-demo`.
- Linux without a time zone database (slim images and small systems): local times in file names, reports and the
  scheduler work. Ferrosky brings its own table for this case.
- Desktop app: in the smallest window the fields of the device settings and of the sequence no longer run out of the
  window, the device list shows the full names, and the settings list no longer breaks a German word in the middle. Selection lists
  have names for screen readers. An empty setting of a sequence step says so in the chosen language.
- **The scheduler shows its newest decision.** On a busy computer a slow, older calculation could replace it in the
  display, for example with "no filter" although the filters are set. The running sequence was not affected.
- PHD2: when guiding settled very quickly, Ferrosky could go on showing "settling", and the next dither waited until
  the time limit.
- FLI cameras connect with versions of the vendor library that have no TDI function.
- The script for the macOS disk image no longer stops at the check of the processor type.
- **Autofocus copes with a poor start.** When the best focus lies near the end of the sweep, the sweep goes on in that
  direction (at most as many steps again) instead of failing. Steps far out of focus where hardly any or no stars are
  left no longer spoil the curve or end the run; the focus view shows them as excluded.
- `ferrosky --instance NAME` with an unknown name is an error now. It used the default daemon before.
- A trigger whose steps are not inside a container says so when the sequence starts.
- AI programs cannot point the telescope below the horizon any more, and centering checks the horizon too, in the
  desktop app and the web interface as well (`guard` of `/observatory/center`). An administrator can insist with
  `force`.
- MCP: `sync_site` can move the site farther than the configured distance (`accept_far_move`); it was
  always refused. A client beyond the session limit gets the reason instead of a broken connection.
- Cameras without binning (ToupTek family, Canon, DSLRs) accept binning 1 instead of refusing it.
- **The dome never opens while a connected safety monitor does not report safe**, whoever asks: a person, a
  sequence or an AI program. "Open observatory" also ends when a roof without shutter control
  reports that it is not open.
- **Many ASCOM, Alpaca and INDI devices that failed or misled** after a comparison with the documents of the three
  standards:
  - INDI roofs that only park now open and close, and an unknown shutter no longer counts as closed.
  - Large images and slow commands over Alpaca no longer end after 5 seconds.
  - A failed exposure ends with an error instead of waiting forever, and a camera that cannot report its
    temperature for a moment no longer loses the picture.
  - Relative focusers move both ways, and older focusers move with temperature compensation on.
  - INDI cameras work with compression left on, cool without a cooler switch and keep settings that appear late.
  - Domes that follow the mount through their own driver are released before Ferrosky turns them.
  - Darks and bias frames may be shorter than the shortest light frame.
  - Rain, wind and the overall safety status of INDI weather stations are read.
  - A picture taken in the same second as an abort or as the picture before it is no longer thrown away when
    the INDI driver writes its times in whole seconds.
  - Drivers for ASCOM Platform 7 connect with its new commands, and very old ones connect at all.
- **`ferrosky mcp` follows the settings for AI programs.** It ignored the switch, the rights of programs on
  this computer and the chosen tools.
- Stopping or securing the observatory while guiding no longer reports a broken guide camera.
- The Rust example builds again.
- The web interface on a phone: buttons and names of devices no longer break in the middle of a word, links
  are easier to hit, and a silent network shows as offline after 10 instead of 25 seconds.
- The stop of an OnStepX or Alpaca mount goes out at once, also while the mount does not answer another call.
- The web interface on a tablet held upright: the stop button was on the left and the name of the
  computer was missing. Pictures that are no longer kept show a symbol instead of an empty box.
- A calibration that lost its star ends after the lost star timeout (60 s) also with a slow guide camera. It
  counted only exposure times and could hold up a sequence for many minutes.
- The error of a failed calibration disappears once guiding works.
- The simulated guide camera showed stars too small for the guider, so its calibration could fail.
- The constellation filter of the catalogue finds all objects. A missing constellation is calculated from
  the position.
- Switching the profile is refused while a sequence runs.
- The desktop app and the web interface refuse to slew to a target below the horizon of the site or
  during a sequence, and say why. API clients turn this on with `guard`.
- Explanations and advice of guiding alerts and of the guiding coach appear in German, not only in English.
- A sequence that another client loads or edits is updated on the screen at once.
- The desktop app joins a polar alignment that another client started.
- **Linux service:** it did not start when a package or an administrator had created `/etc/ferrosky`. The
  unit now gives the directory to the daemon, and a refused file is named in the message.
- `ferrosky setup --start` works in a script without a terminal.
- The web interface names every running job instead of showing entries such as `plugin.install`.
- **Mounts that forget time, site or position** when switched off can be connected and set up. Before,
  Ferrosky refused the connection until the mount knew where it points.
- **Goto with tracking switched off** works: Ferrosky turns tracking on for a target on the sky and off for
  a direction above the horizon, as ASCOM and Alpaca mounts demand.
- **Alpaca servers with few connections** (small devices such as the DWARF mini) no longer lose
  requests: Ferrosky asks at most two things at a time and repeats a reading that got lost.
  Commands that must not run twice are never repeated blindly.
- The location could stay readable in a diagnostics archive when a log was very long.
- A package signed by somebody else can no longer replace an installed plugin. Ferrosky remembers the
  key of the author; the next package of the same author needs no key again.
- The sky picture of the atlas trembled after the first opening. The map now waits for the site
  and turns in steps too small to see.
- AI programs that use `ferrosky mcp` (for example Claude Desktop) see the steps of a plugin as soon as
  it runs, without a restart.
- Plugins reach the REST API with their token again. Since the web server switch, the daemon refused
  every request of a plugin with `plugin-permission-denied`.
- Sequence templates load by their id. The web interface answered "not found" for every
  template, because the daemon only searched the saved sequences.
- The web interface could miss a change that happened while a page was opening, for example a
  question of the running sequence. It now reloads once the live connection holds.

### Changed

- **Documentation:** new pages for [plate solvers](docs/PLATE-SOLVERS.md) and the [API examples](examples/README.md); the links in the
  desktop app lead there. The records of the development are no longer part of the repository.
- **Christian Wöhrle is named as the author** in all crates, packages, installers and file headers.
- **"Visible tonight" keeps to the horizon of your site** in every search: an object must stand above it, not only 30° high.
  The search for targets by AI programs does the same.
- **HTTPS with a key exchange that is safe against quantum computers**, and certificates are checked by the operating
  system: a certificate authority that is installed there works without further settings. On Linux this needs the
  package `ca-certificates`.
- The desktop app is built with egui 0.38 and wgpu 30.
- Built with Rust 1.101 and the current versions of nearly all libraries. Access tokens, profiles and the API stay
  as they are.
- **`ferrosky plugin new` downloads the plugin template** from its own repository, at a commit that is fixed for each
  version. `--template <folder>` uses a local copy without the internet.
- **Cooling no longer blocks the camera.** Exposures, focusing and centering work while the sensor cools
  down or warms up. A cooling job holds the resource `cameraCooler` instead of `camera`.
- `ferrosky mcp config` says where its output belongs, knows Claude Code and can create the token
  (`--new-token`).
- **AI programs (MCP)** after a test night with a real one: `get_job` can wait for the end of a job,
  `capture_image` returns the star values and takes a target name, `find_targets` finds what stands high
  tonight, `get_target_visibility` is new, `get_status` includes weather, safety and dome, and a guiding
  incident comes without its hundreds of frames. `connect_equipment` connects everything,
  `start_guiding` connects the guider itself, answers are much shorter, refusals name the next step,
  and a switched off access says so over HTTP too. The same night takes a quarter of the steps.
- **Every operation of the API has a description**, in the API documentation and for AI programs that search
  for one.
- Starting the guider shows its progress: looking for a star, calibrating with the step, settling.
- "Resource busy" names what is running.
- **Targets page:** it always uses the full width. The search, coordinates and planetarium are on one side,
  the chosen target with its altitude tonight and one row of actions and the complete library on
  the other. Saved targets and typed coordinates now show their altitude too.
- **Desktop app, new layout:** one bar at the top with the profile, the computer in use, what runs
  now, red light and one Stop that always works; the bar at the bottom is gone. Single stop buttons
  show only while something runs, and devices that are not connected stay out of sight. Checked at
  810x550, on wide windows and in the red night theme.
- **Tonight as a dashboard:** while a sequence runs it shows the live stack or the latest image
  with the current step, progress, frames per filter, HFR and guiding. Otherwise it shows the
  night, the first steps and the next useful action, in local time.
- **Settings by task:** site, telescope, images, guiding, planning and so on, with plain words,
  units, a folder picker and building blocks with an example for file names. No more JSON.
- **Rig** is a list of devices with one page per device.
- **Atlas:** the map fills the page and its tools float over it. The search finds targets such as
  M31 and moves the map there; background and landscape load by themselves.
- **Plate solving:** the three solvers are equal rows with their state; Save stays visible.
- Blocked start buttons in the desktop app say what is missing. Times are local times, numbers
  use the decimal sign of the language, and the texts avoid technical terms.
- **Web interface, first use:** the home screen leads through the first steps (site, equipment,
  test exposure) until they are done or hidden. The stretch sits at the image: Auto or Linear in
  one press, brightness and black point with the histogram in a panel over the picture. 1:1 shows
  sensor pixels and loads the full resolution by itself. Guider, safety monitor and sequence appear
  in the status bar only when there is something to show, and equipment slots without a device wait
  behind a button. The start buttons for autofocus and polar alignment show why they are not
  available. Devices have names instead of ids, and the texts avoid technical terms.

### Added

- **Documentation for plugin developers** in `docs/PLUGINS.md` and `docs/plugins/`: a tutorial from the empty
  folder to update and rollback, and reference pages for the manifest, the SDK, panels, camera frames,
  testing, publishing and the protocol. The examples of the pages are compiled by the tests.
- `ferrosky plugin new` also writes the release workflow. `--public-key` takes the key file as well as the line,
  and `FERROSKY_URL` sets the daemon for a whole shell.
- **Filter wheel and rotator without a motor:** choose "Manual filter wheel" or "Manual rotator". Ferrosky then says which
  filter to put in or how far to turn the camera, on every connected screen, and goes on when somebody confirms.
  Without an answer within an hour the step fails, so a sequence can end the night.
- **The rotator can keep to a half or a quarter turn**, so that cables do not wind up. A field that needs another
  angle is framed upside down.
- **Backlash of the focuser holds for every move**, not only for autofocus, when it is set to "move past the target
  and back".
- **The command line speaks German**, following the language of the computer (`FERROSKY_LANG=en` or `de` forces
  one): setup, update, service, pairing, tokens, solvers, diagnostics, jobs and the errors of the daemon.
  `--help`, JSON, `ferrosky mcp` and the plugin author commands stay English.
- **A page for translators** (`docs/TRANSLATING.md`) and `cargo xtask i18n-status`, which counts missing texts.
  A few decimals and the guiding value in the web status bar now use the separator of the language.
- **Polar alignment at the pole:** point the camera at the pole, turn the RA axis once by about 90 degrees, and
  the live error starts after two pictures instead of three. The start card of the desktop app and the web
  interface offers both methods; three points anywhere in the sky stay the default.
- **Another program can move the polar axis:** choose "Other program" as the polar adjuster, and a plugin or script gets the
  measured error over the API and answers when its motors rest. Stop, pause and the emergency stop reach it.
- **Motors for the polar alignment:** Avalon UPA, OAPA, MLAstro RPA and AAPA turn the screws of the mount base
  themselves. After every measurement they correct before the next picture is taken; if they drop out, the
  alignment goes on by hand. The page Polar axis (desktop app and web interface) sets them up, moves both axes
  by hand, stores a home position and measures the gear ratio. The Stop button stops them too. Nobody has tried
  them with a real device yet.
- **Lacerta MGEN-2 and MGEN-3** as guiders. The MGEN-3 needs the maker's library (`sdk.mgen3`). Pause and the
  remote display are left out. Not tried with a real device yet.
- **32-bit ASCOM drivers** work on Windows: a small helper program runs them beside Ferrosky. If such a driver
  crashes or hangs, only its device disconnects.
- **Canon EOS cameras on Windows** with Canon's own EDSDK (`sdk.canon`). Not tried with a camera yet.
- **More cameras and accessories without ASCOM or INDI:** Atik and FLI cameras with their filter wheels, on
  Windows also Moravian and SBIG, and the Oasis focuser and filter wheel. The maker's library has to be installed;
  [SDK.md](docs/SDK.md) lists the settings. Not tried with real devices yet.
- **Wanderer cover, Wanderer rotators (Lite, Mini) and the Nitecrawler** (rotator and focuser) work over USB
  without ASCOM or INDI. Nobody has tried them with a real device yet.
- **OnStepX mounts** (firmware 10 or later) work over USB or the network without ASCOM or INDI. Not tried with a
  real mount yet. A mount in the network is entered as `onstep:tcp:<address>`. Older OnStep firmware connects
  through INDI.
- **DSLR and mirrorless cameras** work on Linux and macOS through the installed libgphoto2, without INDI: RAW
  pictures up to 30 s and bulb beyond, ISO, abort, battery. Tried with a Canon EOS 550D on a Raspberry Pi 5. The camera
  stands on M (or B), and its settings return when it is disconnected. A lens that finds no focus in the dark
  does not keep the camera from taking the picture.
- **Interlocks for dome and roof** (on the page of the dome): close by itself when it gets unsafe, open only
  with a safety monitor, park the mount or the dome first, never move the roof over a mount that is not
  parked, and unpark only under an open dome. They hold for the buttons, for sequences, for opening
  and securing the observatory and for AI programs.
- The catalogue finds what stands high at this moment (`visibleNow`, `visible_now` for AI programs), and AI
  programs get the visibility of a target in a few numbers instead of a long curve.
- **Open the observatory in one step,** the counterpart to securing it: it checks the safety monitor, opens
  the dome, unparks the mount, starts tracking, lets the dome follow, opens the flat cover and cools the camera
  if you want. It ends at the first step that fails and names it. In the desktop app, the web interface,
  the API and for AI programs.
- **The dome follows the mount** with a switch at the dome, not only inside a sequence.
- Securing the observatory shows how warm the camera is while it warms up.
- **Updates:** Ferrosky looks for a new version once a day and shows a quiet note on Tonight, never a
  dialog. The page in the desktop app and the web interface shows what is new and installs it after a
  confirmation. Downloads are checked against a signed release. On a Linux service the old version and the
  settings come back by themselves when the new one does not start. New command `ferrosky update`. Updates
  stay off until the first public release.
- **Polar alignment in knob turns:** the adjustment says how far each knob still has to turn, for example "1.25
  turns clockwise". Ferrosky learns once what a turn does, or takes the values from the mount settings.
- Every package contains the licence notices of the libraries in the programs and the web interface.
- **Well visible tonight:** the catalogue search can leave out objects that do not stand at least 30 degrees
  high while it is dark.
- Live stacking says why frames were not used, with the number of frames per reason.
- API: `GET /sky/visibility`, `GET /polar-alignment/sessions/active`, `visibleTonight`, `guard`, the event
  `sequence.changed`, the RMS in `guider.step`, the time of a polar measurement, `rejections` and
  `siteConfigured`.
- **Saved night plans:** save the projects of the night plan under a name, load them again with their
  progress, and delete them, in the desktop app and the web interface (`/scheduler/plans`). Loading
  switches other projects off and deletes none.
- **Example night plan:** one press plans four well-known targets over the coming night, chosen for the
  site of the profile.
- **Time and site for the mount:** Ferrosky sends both when the mount does not know them, or takes the site
  from the mount. The mount page says when the clocks or sites differ and offers both ways. **Settings
  > Telescope** decides what happens after connecting.
- **From your phone or laptop to the mount:** time and position taken from the device in your hand go on to
  the mount. When the clock of Ferrosky is wrong, for example on a Raspberry Pi without internet, every
  page says so and offers the clock of your device.
- **Installers:** all packages contain the web interface. The installer asks whether browsers and phones may
  operate Ferrosky and whether AI programs may connect; both can be changed later and an update does not ask
  again. New packages for Arch Linux and CachyOS.
- **`ferrosky setup`** for a computer without a screen: it starts the daemon, asks the same two questions,
  opens the firewall and shows a QR code to sign in the first phone. The command line also has
  completions for bash, zsh and fish.
- **Plugins page** in the desktop app (Settings) and the web interface (System): find plugins in the
  catalogue, install and update them, turn them on and off, read the log, go back to the previous
  version, remove them, or install a package file without internet. The question before an
  installation says in plain words, in your language, where a plugin comes from and what it may do.
- **Camera frames for plugins:** a plugin with the permission for frame streams can run the imaging
  or guide camera and reads its frames from shared memory, without files or network. The camera
  belongs to the plugin meanwhile; the stream appears among the jobs and can be cancelled there.
- **Plugin SDK:** the crate `ferrosky-plugin` takes the functions of a plugin and does the talking:
  steps, triggers, routes, settings, panels, frame streams and the API. `examples/plugin-hello` shows
  all of it. A plugin also reaches a Ferrosky that uses HTTPS (`FERROSKY_CERTIFICATE`).
- **Plugin catalogue:** Ferrosky downloads the list of plugins on request, checks its signature and keeps
  it for use without internet. `[plugins] catalogUrl` and `catalogKey` set a catalogue of your own.
  `ferrosky plugin catalog-check` and `catalog-index` maintain one.
- **Commands for plugin authors:** `ferrosky plugin new` creates a plugin from a template, `pack`,
  `keygen`, `sign` and `verify` make the package, and `catalog-entry` writes the entry for the
  catalogue. [Writing plugins](docs/PLUGINS.md) explains all of it.
- **Panels of plugins:** a plugin can describe values, charts, tables, pictures, buttons and forms.
  The desktop app and the web interface draw them in their own style: beside the devices, beside
  the image or on a page of their own. They come and go with the plugin.
- **MCP switch:** the desktop app turns the MCP server for AI programs on and off under
  **Settings > MCP**, without a restart. The page also sets what a program on the same computer
  may do without a token and which tools are offered, and has the address and the client commands
  to copy. API: `GET` and `PUT /system/mcp`.
- **Load of the computer:** an option under **Settings > Workstation** shows CPU, memory and free
  space for images in the top bar. The values belong to the computer that runs Ferrosky. A nearly
  full disk warns even when the option is off, and **Settings > Saving images** tells how many
  images still fit. `GET /system/metrics` has the new fields `hostCpuPercent`,
  `hostAvailableMemoryBytes` and `images`.
- **Web server switch:** the desktop app turns the optional web interface on and off under
  **Settings > Web interface**, without a daemon restart. It can let other devices on the
  network in, opens the browser already signed in, and shows a QR code that signs in a phone.
  The server is off until someone turns it on. API: `GET` and `PUT /system/web`.

- **Web observing console:** Home shows the latest exposure and links to the camera,
  connected equipment, sequence and guiding. Desktop navigation now pairs icons
  with text. Exposure presets wrap on phones. The sequence tree distinguishes
  the current step from its active parents. Focus and guiding plots scale up
  on larger displays. The polar adjustment view reserves room for pause and stop
  on short portrait screens.
- **Web controls:** the browser reads its granted permissions directly from the daemon.
  If a STOP request remains unanswered for three seconds, the button accepts another
  press. Ferrosky never retries STOP automatically.

- **Web System screen:** check the daemon, safety and storage, review jobs and alerts,
  browse and download files, change supported settings, manage notifications and access,
  and start or stop installed plugins where supported. The screen includes English and
  German text, touch layouts and the red night theme.

- **Plugins in the sequencer and the settings:** instructions and triggers of a plugin appear
  in the sequence palette under the plugin's name, take settings and expressions like built-in
  items, show their progress and can be cancelled. A sequence keeps the items of a missing or
  stopped plugin, but does not start and says which plugin it needs. A slow trigger delays an item
  by at most 2 s. A plugin's settings section appears in the profile settings; the daemon checks the
  values and shows secrets only as set or not set. The MCP server offers the items as tools while
  the plugin runs.
- **Plugin host (daemon side):** the daemon keeps installed plugins under
  `<data>/plugins/<id>/<version>/` with an atomically written `current` file, a `state.toml`
  (enabled, trust level, granted permissions) and the previous version for rollback. Install
  (from a signed archive or a catalogue release, downloads capped at 256 MiB), update, rollback
  and remove run as jobs (`plugin.install`, `plugin.update`, `plugin.rollback`,
  `plugin.remove`) and refuse with `plugin-in-use` or `plugin-busy`. Enabled plugins start with
  the daemon in their own process group or job object, restart after 1 s, 5 s and 30 s, end
  `failed` after three crashes in ten minutes, and stop with `shutdown` then a kill after 5 s.
  Their output goes to `<logs>/plugins/<id>.log` (4 MiB, two old files). The plugin channel
  (Unix socket or named pipe, length-prefixed JSON, protocol 1) carries the handshake,
  heartbeats, proxied requests, instructions, triggers and plugin events. New topics
  `plugin.state` and `plugin.log` (opt-in); config `[plugins] catalogUrl` and `frameSlots`.
- **Plugin API:** routes under `/plugins` list, install (from the catalogue or a signed
  upload), update, roll back, remove, enable, disable, start and stop plugins, read their logs and
  panels, and pass requests on to a plugin's own routes. Install and update ask for the
  permissions with a prompt, or take `?acceptPermissions=true`. Each plugin start gets its own
  token in memory, limited to the granted device kinds and the plugin's own routes, and revoked
  when it stops. The capabilities have `pluginsAvailable` and `pluginProtocol`. New command
  `ferrosky plugin`; MCP can list, start and stop plugins (with confirmation) but not install them.
  See [API.md section 22](docs/API.md#22-plugins).

## [0.2.0] - 2026-12-22

GUI 1.0, the frozen REST and WebSocket API v1 and the integrations.

### Added

- **GUI for the new features:** Settings tabs Notifications and Site and time, a "From planetarium" card in Targets, a Live stack tab in Capture (only when the daemon offers it) and the MCP address with a token hint in the Remote connection dialog. English and German, all themes, keyboard operable.
- **Live stacking:** the daemon stacks the light frames the camera saves while the night runs.
  Sessions per target and filter (`/livestack/sessions`, CRUD, start and stop) register every
  saved frame onto the first accepted one (triangle asterisms with a RANSAC similarity fit),
  calibrate with master bias, dark and flat (`PUT .../masters/{kind}`), debayer colour sensors,
  bin 1 to 4 and combine with a running mean or kappa-sigma rejection. Stacks come as a stretched
  JPEG or PNG preview, raw 16-bit pixels, an RGB PNG composite of three mono stacks, and
  `POST .../stack/save`, a job that writes FITS with `NCOMBINE` and `STACKCNT` and registers the
  image. It reads the saved file on one dedicated thread behind a queue of 2 that drops the
  oldest frame, shares a memory budget (`[livestack] memoryBudgetMiB`, 512) and holds nothing
  until a session starts; stopping frees it. Always built. Topics `livestack.frame` and
  `livestack.stack`; reasons `livestack-memory-budget` and `livestack-no-session`; capability
  `livestackAvailable`; crate `ferrosky-livestack` with criterion benches; typed client. API
  section 21.
- **MCP server (foundation):** the daemon serves the Model Context Protocol at `/mcp` (Streamable HTTP,
  protocol 2025-11-25 and 2026-07-28) behind the same TLS, request-id and token layers as the
  API, with the official `rmcp` SDK pinned to 3.16.0 (cargo feature `mcp`, on by default).
  Tools are generated from the OpenAPI document: `list_operations` and `call_operation`, and
  with `[mcp] toolsets = ["core", "operations"]` one `api_<operationId>` tool per operation with
  JSON Schema 2020-12 input and output schemas, annotations and job `waitS`. `tools/list`
  hides tools above the caller's scope; problems come back as error results with the reason.
  Callers without a token (loopback only) are capped to `[mcp] tokenlessScope` (default `read`);
  remote callers need a token. Browser origins outside loopback, private networks, `.local` and
  the host name get `403 mcp-origin-not-allowed`. New settings `[mcp] enabled, tokenlessScope,
  allowedOrigins, maxSessions, sessionIdleS, toolsets`; reasons `mcp-origin-not-allowed` and
  `mcp-session-limit`; `GET /system/principal`; capability `mcpEnabled`; typed client method.
  API section 20.
- **Safety routes and the curated MCP toolset:** `POST /observatory/stop` and
  `POST /observatory/secure` (`{warmCamera?}`) are jobs that claim every device resource, stop
  the sequence, guiding and motion and, for secure, park the mount, close and park the dome,
  close the flat cover and optionally warm the camera. Devices that are not connected are
  skipped and reported in the result; a failed step fails the job with reason
  `observatory-step-failed`. The MCP `core` toolset now has 55 curated tools (PINS `NINA.Mcp`
  names, plus `dither`, `get_image`, `get_night`, `sync_site`, `sync_time`,
  `get_planetarium_target`, `test_notification_channel`) with closed input schemas,
  hardware tools refused with `sequence-running` while a sequence runs (`force` needs admin),
  `stop_all` only for callers with a token (`mcp-token-required`) and JPEG image results for
  `capture_image` and `get_image`. Typed client methods `observatory_stop` and
  `observatory_secure`. API sections 8 and 20.
- **MCP resources, notifications, prompts, confirmation, sequencer tools and stdio:** seven
  resources (`ferrosky://status`, `sequence/current`, `logs/recent`, `images/latest` as JPEG,
  `session/report`, `site`, `night`) and templates for images, jobs and notification reports;
  `resources/updated` (subscribe and `subscriptions/listen`) coalesced to 1 Hz, `notifications/
  progress` from job progress at 4 Hz, `notifications/message` with a severity map and bounded
  per-client queues; prompts `plan_tonight`, `diagnose_guiding`, `start_session`,
  `end_of_night`, `troubleshoot_focus`; confirmation of admin operations, deletes, `force`,
  shutdown, token changes and sequence replacement by elicitation (`InputRequiredResult` on
  2026-07-28) or `confirm: true` (reasons `mcp-confirmation-required` and
  `mcp-confirmation-declined`); toolset `sequencer` with a `seq_add_<kind>` tool per item type
  and `tools/list_changed`; `ferrosky mcp` and `ferrosky mcp config --client generic|claude|
  vscode` for stdio clients; every REST operation is classified for MCP by a test. API
  sections 20.1 to 20.7.
- **Planetarium clients:** read the selected object, the chart centre and the site from
  Stellarium (HTTP, 8090), Cartes du Ciel (3292), TheSkyX (3040), HNSKY (7700) and C2A (5876),
  ported from NINA with 5 s timeouts and JNow converted to J2000. `GET /planetarium/target`
  returns the name, J2000 coordinates, the field-of-view rotation where the program has one and
  the catalogue object within 1 arcminute; `GET /planetarium/site`; `POST /site/sync` takes
  source `planetarium`; profile section `planetarium`; capability `planetariumSources`;
  reasons `planetarium-unreachable`, `-timeout`, `-no-selection`, `-not-configured` and
  `-bad-answer`. API section 19; typed client. SkytechX and planetarium server mode are not
  built.
- **GNSS, site sync and time sync:** read the position and satellite time from an NMEA serial
  receiver or gpsd (`settings.gnss`, `GET /site/gnss`, topic `gnss.state`); `POST /site/sync`
  takes the site from a client device or the receiver and asks for confirmation beyond
  `[site] confirmDistanceKm` (10 km); `POST /system/time/sync` sets a daemon clock offset from
  the client or GNSS time (image `DATE-OBS`, astrometry and the scheduler use it), and the host
  clock only with `[security] allowHostClock` on Linux. `GET /system/time` reports the clock
  source and offset. API section 18; typed client.
- **Notifications and session reports:** push messages to ntfy, Pushover, Discord and JSON
  webhooks for finished or failed sequences, unsafe weather, lost guide stars and more, with
  write-only secrets, bounded retries and a delivery history. One report per session (counts
  and exposure per target and filter, HFR, guiding, autofocus, flips) as JSON, Markdown or
  HTML, optionally with a preview image. API section 17; typed client; `ferrosky` CLI.
- **Equipment:** ASCOM COM, ASCOM Alpaca with direct static addresses, and INDI. INDI is a
  port of PINS `NINA.INDI`, with a managed `indiserver`. Vendor SDK cameras are loaded at
  run time. All 12 device kinds are in the API, and each kind has a simulator.
- **Imaging:** plate solving with ASTAP, astrometry.net and Skyshot, the latter as an opt-in
  feature. Also catalogues and astrometry at TPPA accuracy.
- **Guiding:** a native guider ported from the PINS GuideEngine with PHD2-parity algorithms,
  plus a PHD2 client and dithering. The guider also has predictive and periodic-error models,
  Dec drift correction, a guiding coach and incident reports.
- **Polar alignment:** TPPA-style polar alignment and Ferrosky's polar-alignment protocol.
- **Sequencer:**
  - Expressions and Ferrosky's own sequence format.
  - A converter that imports NINA sequences.
  - Autofocus, centering, meridian flip and their triggers.
  - Dome follow, a flat wizard, and switch, weather and safety hubs.
- **Dual rig:** leader and follower groups that coordinate dither, flip, centering, target,
  holds, guiding, sequence and safety.
- **Sky atlas and framing:** a HiPS survey cache and the Celestia Atlas renderer as an egui
  widget, with mosaic framing into sequences and landscapes.
- **Night scheduler:** multi-target planning across nights by priority, visibility, moon and
  per-filter progress.
- **Desktop GUI (egui):**
  - Night-phase workstation in English and German with Day, Dark and Night themes, simple and
    advanced modes.
  - NINA-style Rig and a sequence builder.
  - Autofocus view with step images.
  - Remote pairing, plus a desktop mode that starts its own daemon.
- **CLI:** the `ferrosky` command line covers the public operation inventory. That includes
  scoped tokens, job progress, cancellation and binary transfers. See [CLI.md](docs/CLI.md).
- **API tokens:** tokens can be listed, created and revoked over the API. The GUI pairing
  dialog shows every access and can revoke it.
- **Static web client:** the daemon can host a web client (`[api] staticDir`), with a fallback
  route for single-page apps.
- **Example apps:** TypeScript examples that cover every API area, including a full simulated
  night.

### Changed

- API v1 is frozen. CI gates breaking changes with `oasdiff` against
  `docs/api-snapshots/v1.json`.
- Sequence rows run one exposure at a time, so flip, dither and autofocus triggers are checked
  around every exposure.
- The GUI image viewer uploads large frames in slices and keeps recent images, so browsing
  holds 60 fps on a Raspberry Pi 5.
- GitHub Actions CI runs only when started by hand.
- The Jobs button is framed like the other top-bar buttons, so it no longer reads as plain
  text.
- The GUI walkthrough can render at a HiDPI scale (`FERROSKY_PIXELS_PER_POINT`).

### Fixed

- Code that only builds on Linux and macOS passes clippy again, a Windows-only path test no
  longer runs on macOS, and a device-claim test waits for the cancelled open to release.
- Built nights reconnect lost devices. Recovery restores camera cooling and the dew heater,
  restarts guiding with fresh device handles, unparks the mount and centers again. A
  centering attempt made while the camera is still away no longer counts.
- INDI:
  - Images, tracking and the night now survive dropped drivers.
  - One driver can serve several slots, for example a mount with a focuser.
  - An idle reply that shows the requested value counts as done.
  - A dome no longer reports "parked" before its motion has ended.

### Removed

- The unused workspace dependencies `arc-swap` and `smallvec`.

## [0.1.0] - 2026-11-19

### Added

- Foundation:
  - The workspace and device model, with simulator devices.
  - Exposure to FITS through pooled zero-copy frames.
  - The headless daemon `ferroskyd`.
  - API v1 foundations: REST, WebSocket events, jobs and the OpenAPI and AsyncAPI documents.
  - Secure daemon transport.

[Unreleased]: https://github.com/acocalypso/ferrosky/compare/v0.2.55...HEAD
[0.2.56]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.56
[0.2.55]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.55
[0.2.54]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.54
[0.2.53]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.53
[0.2.52]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.52
[0.2.51]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.51
[0.2.48]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.48
[0.2.46]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.46
[0.2.45]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.45
[0.2.44]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.44
[0.2.43]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.43
[0.2.40]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.40
[0.2.37]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.37
[0.2.35]: https://github.com/acocalypso/ferrosky/releases/tag/v0.2.35
