**This is a pre-release for testers.** Ferrosky controls the equipment of an astrophotography rig: cameras, mount, focuser, filter wheel, guiding, plate solving, sequences and more. It is in active development and tested against simulators and on a Raspberry Pi 5. We cannot try every feature with every device ourselves, so reports from real rigs help a lot. Stay next to your mount while it moves, and keep the software you use now installed.

## Which file

| Your computer | File |
|---|---|
| Windows 10 or 11, 64 bit | `Ferrosky-@VERSION@-x64.msi` |
@MAC@| Mac with Apple Silicon (M1 or newer) | `Ferrosky-@VERSION@-arm64.dmg`, not tested yet |
@MAC@| Mac with an Intel processor | `Ferrosky-@VERSION@-x86_64.dmg`, not tested yet |
| Debian 12 or newer, Ubuntu 24.04 or newer | `ferrosky_@VERSION@_amd64.deb`, with a desktop also `ferrosky-gui_@VERSION@_amd64.deb` |
| Raspberry Pi OS, 64 bit | `ferrosky_@VERSION@_arm64.deb`, with a desktop also `ferrosky-gui_@VERSION@_arm64.deb` |
| Arch Linux, CachyOS | `ferrosky-@VERSION@-1-x86_64.pkg.tar.zst`, with a desktop also `ferrosky-gui-@VERSION@-1-x86_64.pkg.tar.zst` |
| Another Linux desktop | `Ferrosky-@VERSION@-x86_64.AppImage` or `Ferrosky-@VERSION@-aarch64.AppImage` |
| Android phone or tablet | `Ferrosky-@VERSION@.apk`, the remote control for a Ferrosky in the same Wi-Fi |

On a Raspberry Pi take the files with `arm64`; `amd64` is for PCs. A `.deb` is installed, not started: `sudo apt install ./ferrosky_@VERSION@_arm64.deb`.

@MAC@**The Mac packages are new and nobody has tested them on a real rig.** Apple has not notarized them, so macOS refuses to open Ferrosky at first. Close the message and choose **System Settings > Privacy & Security > Open Anyway**. On an iPhone or iPad use the browser.
@NOMAC@There is no package for the Mac in this version. On an iPhone or iPad use the browser.

[Install Ferrosky](@FILES@/docs/INSTALL.md) describes every step. The **hands-on guide** ([English](@FILES@/docs/HANDSON.md), [Deutsch](@FILES@/docs/HANDSON.de.md)) leads you through a first night with pictures, also without equipment.

**On a computer without a screen** (a NUC or Raspberry Pi at the telescope), install the package without `-gui` and run:

```sh
sudo ferrosky setup
```

It starts the service, asks whether browsers, phones and AI programs may connect, and shows the address and how to sign in. It also installs the INDI server and drivers for your mount and accessories, if you need them.

**Cameras on Arch Linux and CachyOS:** for ZWO and Player One devices install `libasi` and `libplayerone` from the AUR. Then open **Device not found?** on the page with your devices and choose the INDI drivers.

## New in @VERSION@

@CHANGES@

The [changelog](@FILES@/CHANGELOG.md) has the earlier versions.

## Good to know

- **Windows warns when you open it**, because the package has no paid certificate. Choose **More info > Run anyway**.
- **The first device in the network sets a password**, and every other one signs in with it.
- **From 0.2.37 or newer, update inside Ferrosky:** open **Updates** in the settings and choose **Check now**. Over an older version, install this one by hand. Pictures, profiles and settings stay.
- **If the first update from 0.2.37 or 0.2.40 under Linux says that installing failed** (`file changed as we read it`), start it again. Those versions still have this fault. They keep running until then, and the second try works.
- **An Android app installed before 28 December 2026** needs the new `.apk` by hand once. Later ones update themselves.
- **Plugins:** open **Plugins** in the settings. The first one in the catalogue is Lucky Imaging, which records videos of the Moon, the Sun and planets.
- **You can try everything without equipment:** see chapter 3 of the hands-on guide.
- `SHA256SUMS` lists the checksum of every package. Ferrosky itself reads `ferrosky-release.json` and its signature to find updates; you do not need to download them. `ferrosky-app-@VERSION@-shell1.zip` updates the pages of the Android app; you do not need to download it either.

Please report problems as an [issue](https://github.com/acocalypso/ferrosky/issues), with your system, your devices and what you did before it happened.
