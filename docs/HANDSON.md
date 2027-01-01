# Hands-on: your first night with Ferrosky

[Deutsch](HANDSON.de.md)

This guide takes you from the installation to a finished sequence. You can do all of it at your desk with
simulated devices, and later the same way at the telescope. The pictures were taken with the simulator.

**Contents:** [Install](#1-install) · [First start](#2-first-start) · [Practise with the simulator](#3-practise-with-the-simulator) ·
[Site](#4-site-and-telescope) · [Devices](#5-connect-your-devices) · [Plate solving](#6-plate-solving) ·
[Polar alignment](#7-polar-alignment) · [Focus](#8-focus) · [Target](#9-choose-a-target) · [Guiding](#10-guiding) ·
[Take pictures](#11-take-pictures) · [Sequence](#12-let-a-sequence-run) · [Night plan](#13-night-plan) · [Flats](#14-flats) ·
[Phone and browser](#15-phone-tablet-and-browser) · [End](#16-end-the-night) · [Several cameras](#17-several-cameras-on-one-mount) · [Trouble](#19-when-something-does-not-work)

## Two things to know first

- **STOP** at the top right is always there. It stops everything that moves or exposes. On the keyboard: `Shift+Esc`.
- **Red light** beside it turns the whole screen red and dark. On the keyboard: `Ctrl+Shift+N`.

![The interface in red light](images/handson/gui-night-en.webp)

## 1. Install

Take the file for your computer from the [release page](https://github.com/acocalypso/ferrosky/releases):

| Computer | File |
|---|---|
| Windows 10 or 11 | `Ferrosky-<version>-x64.msi` |
| Debian, Ubuntu, Raspberry Pi OS | `ferrosky_<version>_<amd64 or arm64>.deb`, with a desktop also `ferrosky-gui_...deb` |
| Arch Linux, CachyOS | `ferrosky-<version>-1-x86_64.pkg.tar.zst`, with a desktop also `ferrosky-gui-...` |
| Another Linux desktop | `Ferrosky-<version>-<x86_64 or aarch64>.AppImage` |
| Android phone or tablet | `Ferrosky-<version>.apk` |

Windows may warn you, because the project has no paid certificate: choose **More info**, then **Run anyway**. The steps for
every system are in [Install Ferrosky](INSTALL.md), for the Raspberry Pi from the very beginning in [Ferrosky on the Raspberry Pi](RASPBERRY-PI.md).

Your computer needs the drivers of your devices: on Windows the ASCOM Platform with the ASCOM drivers, or the drivers of the
camera maker; on Linux INDI or the vendor libraries ([details](SDK.md)). Ferrosky finds what is installed by itself. Ferrosky also finds Alpaca devices in the network.

## 2. First start

**With a screen:** open Ferrosky and choose **Connect to this computer**. Ferrosky starts in the background by itself.

**Without a screen** (a small computer at the telescope): run `sudo ferrosky setup` there once. It asks who may connect and
shows the address and a QR code. Then, in Ferrosky on your laptop, choose **Find a computer and sign in**.

The first device that connects over the network chooses the **access password** (at least 8 characters). Every other device
signs in with it. If you forget it, run `ferrosky password` on the computer with Ferrosky.

**Tonight** is the start page. **First steps** lists what is still missing, and on the right you see how long it stays
dark and what is well placed.

![Tonight with the first steps](images/handson/gui-tonight-en.webp)

## 3. Practise with the simulator

You need no telescope to learn Ferrosky:

1. Open **Equipment** and unfold **Practise without a telescope**.
2. Choose **Practise with simulators**. Ferrosky restarts, which takes a moment.
3. Choose **Connect all**.

Centring and polar alignment work with them too. **Stop practising** at the same place takes the simulated devices out again. This works
in the browser and in the app. In the desktop program the switch is under **Rig > Add another device**.

## 4. Site and telescope

1. **Settings > Site and time:** enter latitude, longitude and height. A phone in the browser can send its own
   position.
2. **Settings > Telescope:** enter the focal length, including a reducer, and the aperture.

Ferrosky needs both for darkness, altitudes, plate solving and the size of the picture in the atlas. Every change is saved at once.

## 5. Connect your devices

Open **Rig**. On the left are your devices, on the right the page of the selected one.

1. Choose **Add another device**, then the kind and your device. **Rescan** searches again.
2. **Connect all** connects everything. When a device fails, its line says why.
3. Below the live values of a device are its settings, for example the default gain and the readout mode of the camera.

![The camera in the rig](images/handson/gui-rig-en.webp)

**Check the mount:** press an arrow of the direction pad briefly. If it moves the wrong way, turn on **Swap east and
west on the direction pad** or the same for north and south in its settings.

**A device does not appear?** Open **Device not found? INDI and Alpaca servers** in the same place. It shows the devices attached
over USB, whether a driver for them is installed and otherwise what to install.

An Alpaca server that Ferrosky does not find by itself, for example in another part of the network, is entered in the desktop app on the
page of the device and in the browser in the list of devices under **Change**: **Not found? Enter an Alpaca address**, for example
`192.168.1.20:11111`. Ferrosky then searches again right away.

On Linux many mounts and accessories work through **INDI**:

1. `sudo ferrosky setup` installs the INDI server and the drivers you choose. Without it, Ferrosky shows the command. Then choose
   **Search again**.
2. Keep **Started by Ferrosky**. Suggested drivers for your USB devices are at the top. For all others type the model, for example
   `GEM28`, and choose **Add**. Drivers of other makers (INDI 3rd party) appear as soon as their package is installed.
3. **Save and start**, then choose the device above. If a driver does not find its device, choose the serial port yourself.

If Ekos or another program already runs an INDI server, choose **Already running** instead.

A **profile** keeps the devices and settings of one setup. With several telescopes, create one profile for each under **Manage
profiles**.

## 6. Plate solving

Plate solving finds out from the stars where the telescope points. Ferrosky needs it for centring and polar alignment.

Open **Settings > Plate solving**. The built-in Skyshot needs a star catalogue that is downloaded once (838 MB in full size, for
non-commercial use). Choose **Set up**. When ASTAP or Arcsec is installed, Ferrosky can use it too ([details](PLATE-SOLVERS.md)).

## 7. Polar alignment

1. Point the telescope at a free part of the sky and open **Polar alignment**.
2. Choose **Start alignment**. Ferrosky takes pictures at several positions and turns the mount in between.
3. Turn the screws of the mount as shown. The celestial pole is in the middle of the target, the green ring is the tolerance. Every
   exposure adds a point, which should move into the green ring.
4. When the error is inside the tolerance, continue with **Next: focus**.

![Polar alignment with direction and turns](images/handson/gui-polar-en.webp)

## 8. Focus

1. Open **Focus** and bring the stars roughly into focus by hand with **In** and **Out**.
2. Choose **Run autofocus**. Ferrosky measures the stars at several positions and moves to the best one.

A good curve looks like a V or a U with its lowest point in the middle. If it only falls or only rises, start closer to the
focus or raise the step size under **Edit autofocus settings**.

![Autofocus with curve and star pictures](images/handson/gui-focus-en.webp)

## 9. Choose a target

**Targets** searches the catalogue: enter a name such as `M 42`. You see the altitude over the night and the distance to the Moon.

![A target with its course](images/handson/gui-targets-en.webp)

**Atlas** shows the sky as a map. Click an object, open **Framing** and turn the camera field as you want your picture.

![The atlas](images/handson/gui-atlas-en.webp)

**Slew and center** moves the telescope there, takes a picture, solves it and corrects until the target is centred. **Add
to sequence** keeps the target for the night.

## 10. Guiding

1. Under **Settings > Guiding** choose the built-in guider with your guide camera, or PHD2.
2. Open **Guiding** and choose **Start guiding**. Ferrosky picks the stars and calibrates by itself the first time.
3. Watch **Total RMS**. As a rule of thumb it should stay below the size of one pixel of your main camera in the sky.

The **Coach** measures your mount and suggests settings.

![Guiding live](images/handson/gui-guiding-en.webp)

## 11. Take pictures

Open **Capture**, set exposure and number, and choose **Capture**. A cooled camera should reach its target temperature first:
**Cool to target**.

![Capture](images/handson/gui-capture-en.webp)

The pictures are in `Documents\Ferrosky\<instance>`. Change the folder and the file names under **Settings > Saving images**.
**Course of the night** shows how sharpness, background and guiding develop, **Tilt** compares the corners.

## 12. Let a sequence run

A sequence does everything one after the other: connect, cool, slew, focus, guide, expose, flip at the meridian, park.

1. Open **Sequence** and choose **Templates** or **Add target**. You get a complete sequence that you only adapt.
2. Click a step to change it on the right, for example exposure, number and filter.
3. Choose **Start**. If something is missing, the step says what.

![A sequence with one target](images/handson/gui-sequence-en.webp)

You may close the window: the sequence goes on in the background. After a crash or a power cut Ferrosky offers to continue.

## 13. Night plan

For several targets in one night, open **Sequence > Night plan**. Ferrosky chooses what to expose and when, by altitude, Moon,
priority and progress. **Load example plan** creates four targets that suit your site, a good start for trying it out.

The chart shows how high each target stands, thick while it is recorded, the Moon as a dashed line, and the dark hours. Below it,
every visit is one line. **Load night plan** (desktop app: **Load into the sequencer**) turns the night into a sequence that you
check and start. **Delete** at a project removes it with its progress; pictures and saved plans stay.

![The night plan in the browser](images/handson/web-night-plan-en.webp)

## 14. Flats

Open **Flats**, choose **Add all filters** and then **Start flats**. Ferrosky finds the exposure for every filter by itself, with a flat
panel or with the twilight sky.

## 15. Phone, tablet and browser

1. Open **Settings > Phone and web** and choose **Turn web server on**.
2. Turn on **Let other devices on the network in**. When Windows asks, allow private networks only.
3. Scan the QR code with the phone and sign in with the access password.

| Sign in | At the telescope | Take pictures |
|---|---|---|
| ![Choose the password](images/handson/web-setup-en.webp) | ![Home on the phone](images/handson/web-phone-home-en.webp) | ![Capture on the phone](images/handson/web-phone-capture-en.webp) |

The browser can do what the desktop app can, with the same pages and settings:

![The equipment in the browser](images/handson/web-equipment-en.webp)

![A running sequence in the browser](images/handson/web-sequence-running-en.webp)

**Android:** install the APK file. Android asks once whether your browser or file manager may install apps. The app searches the
network for Ferrosky by itself; phone and Ferrosky must be in the same Wi-Fi. **iPhone:** use the browser for now.

The connection in your network is not encrypted. Use it only in a network that you trust, never directly from the
internet ([details](WEB.md)).

## 16. End the night

**End session** on the Tonight and Rig pages offers to warm the camera, park the mount and disconnect everything. Warm a cooled
camera slowly before you switch off its power.

When a sequence ends, Ferrosky writes the report of the night. Open **Sequence > Night reports**. It shows

- what the time went into: exposures, autofocus, centering, waiting, clouds,
- each target with its sharpest frame, its altitude and the exposure per filter, for this night and for all nights,
- HFR, stars, background and guiding over the night,
- **Frames to look at**: the ones that are clearly less sharp or have far fewer stars than the others. Look at them before you stack.

**Save as page** writes one HTML file that opens in every browser. Ferrosky also puts it into the folder `Reports` of your picture folder.
Under **Settings > Notifications** you choose the language and add a channel, for example email. The report then comes to you in the morning
with the page attached.

## 17. Several cameras on one mount

Each camera gets an instance of Ferrosky of its own, with its own filter wheel, focuser and sequence. A group coordinates the
instances, so that no dither falls into a running exposure.

1. Open **Settings > Instances and group**, in the browser and the phone app **System > Instances and group**.
2. Enter a name, for example `camera-2`, and choose **Create and start**. Repeat this for each further camera.
3. Under **Group**, choose the leader. That is the instance that has the mount and the guiding. Switch the others on.
4. Set the longest wait to at least your longest exposure and choose **Set up group**. The instances restart. After that the mount of
   the other instances is that of the leader.
5. **Open** takes you to an instance. Connect its camera, filter wheel and focuser there.

![Instances and group](images/handson/web-instances-en.webp)

If a camera runs on another computer, set up the group on the leader first. Create a code there under **Invite another computer** and
paste it on the same page of the other computer. Both computers must be in the same network and accept connections from it
(section 15).

## 18. Keep Ferrosky up to date

Once a day Ferrosky looks for a new version and says so on the start page. It installs nothing before you confirm it.

- **Desktop app:** **Settings > Updates**. **Browser and phone app:** **System > Updates**. **Check now** looks at once.
- **Stable** offers finished versions only, **Beta** also pre-releases. Before version 1.0 there are only pre-releases,
  so keep **Beta**.
- The phone app has a version of its own, on the same page. Update it too. It also offers the update before you connect.
- An update waits while something runs, for example an exposure or a sequence. The page says why.

Pictures, profiles and settings stay. Which installation updates in which way is in [Updates](UPDATES.md).

## 19. When something does not work

| Problem | Try this |
|---|---|
| A device is missing from the list | Does the program of its maker find it? Close that program, then **Rescan**. Most devices serve only one program. |
| A button is grey | The line beside or below it says why. |
| Plate solving finds nothing | Check the focal length, bring the stars into focus, expose longer. Is the star catalogue installed? |
| Centring ends beside the target | Check time and site, turn on **Allow mount sync when centering**. |
| Autofocus finds no curve | Focus roughly by hand first, use a longer exposure or a larger step size. |
| The phone does not find Ferrosky | Same Wi-Fi? Is the web server on and other devices let in? A guest Wi-Fi often separates devices. Otherwise enter the address shown under **Phone and web**. |
| Password forgotten | `ferrosky password` on the computer with Ferrosky. |
| An update fails | Start it again. The version you have keeps working. |

**Report a problem:** choose **Settings > Help > Create diagnostics bundle**, or **System > Report a problem** in the
browser. The file holds everything that happened in the last days, from the devices to the sequence. Then open an
[issue](https://github.com/acocalypso/ferrosky/issues). Look through the file before you attach it, because an issue is public. Say
what you did, what you expected and what happened, with system, version and device.

Ferrosky is in active development, and we cannot test every device ourselves. Stay near the telescope on the first nights, and
first try slews and the meridian flip in daylight, with the telescope covered.
