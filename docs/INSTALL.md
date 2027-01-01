# Install Ferrosky

[Deutsche Fassung](INSTALL.de.md)

For a Raspberry Pi at the telescope there is a guide that starts at the very beginning:
[Ferrosky on the Raspberry Pi](RASPBERRY-PI.md).

Ferrosky is available as a **pre-release** for testers on the
[release page](https://github.com/acocalypso/ferrosky/releases). To build the packages yourself, see the
[packaging folder](../packaging/README.md).

Download Ferrosky only from that page. `SHA256SUMS` lists the SHA-256 checksum of each file, and so does
`ferrosky-release.json`, which is signed. From version 0.2.37 on the built-in [update](UPDATES.md) checks both by
itself and offers new versions. Install 0.2.37 by hand over an older version.

## Which file

| Your computer | File |
|---|---|
| Windows 10 or 11, 64 bit | `Ferrosky-<version>-x64.msi` |
| Mac with Apple Silicon (M1 or newer) | `Ferrosky-<version>-arm64.dmg` |
| Mac with an Intel processor | `Ferrosky-<version>-x86_64.dmg` |
| Debian, Ubuntu, Raspberry Pi OS, without a screen | `ferrosky_<version>_<amd64 or arm64>.deb` |
| The same with a desktop | also `ferrosky-gui_<version>_<amd64 or arm64>.deb` |
| Arch Linux, CachyOS | `ferrosky-<version>-1-x86_64.pkg.tar.zst`, with a desktop also `ferrosky-gui-...` |
| Another Linux desktop | `Ferrosky-<version>-<x86_64 or aarch64>.AppImage` |
| Android phone or tablet | `Ferrosky-<version>.apk` |

`amd64` and `x86_64` are normal PCs with Intel or AMD, `arm64` and `aarch64` the Raspberry Pi. Not every version has a file for the
Mac. iPad and iPhone need no file, they operate Ferrosky in the browser.

## Windows

1. Open the MSI file.
2. Windows may say **"Windows protected your PC"**. It says so about every program without a paid
   certificate that few people have downloaded. Choose **More info**, then **Run anyway**.
3. Choose the setup type. **Desktop** is right for a computer you sit at. **Headless service only** is for a
   small computer at the telescope that you operate from elsewhere.
4. Answer who may connect. You can change the answers later in the settings.

ASCOM drivers need the [ASCOM Platform](https://ascom-standards.org/). Cameras need the driver of their maker.

## macOS

The packages for the Mac are new and not tested on a real rig yet.

1. Open the DMG file and drag Ferrosky into **Applications**.
2. Open Ferrosky. macOS says that it cannot check the app for malicious software, because the project does not
   take part in Apple's paid developer program. Close the message with **Done**.
3. Open **System Settings > Privacy & Security**, scroll down to the line about Ferrosky and choose **Open
   Anyway**. Confirm with your password. macOS asks only once per version.

## Debian, Ubuntu, Raspberry Pi OS

```sh
sudo apt install ./ferrosky_*.deb                       # without a screen
sudo apt install ./ferrosky_*.deb ./ferrosky-gui_*.deb  # with a desktop
sudo ferrosky setup
```

`ferrosky setup` starts Ferrosky as a service, asks who may connect, and shows the address and how to sign in a
phone or another computer. With a desktop you can skip it: the app starts Ferrosky by itself.

It also asks whether a mount or another device runs through INDI, and installs the INDI server with the drivers you choose, for
example `indi-eqmod` for HEQ5 and EQ6 mounts. Later: `sudo ferrosky setup --indi indi-eqmod`.

## Arch Linux, CachyOS

```sh
sudo pacman -U ferrosky-*.pkg.tar.zst
sudo ferrosky setup
```

The setup can install the INDI server. Further drivers are in the AUR as `libindi-<name>`, for example `libindi-eqmod`.

## Another Linux desktop

```sh
chmod +x Ferrosky-*.AppImage
./Ferrosky-*.AppImage
```

If cameras or mounts are not found, your user probably may not use USB and serial devices. The packages set
this up; with the AppImage add yourself to the groups `dialout` (Arch: `uucp`), `plugdev` and `video`, then log in again.

## Hotspot for Linux computers without a screen

From version 0.2.60 on, the packages for Debian, Ubuntu, Raspberry Pi OS and Arch can open a Wi-Fi network of their own when the
computer finds no known network after a start. `sudo ferrosky setup` asks about it. By itself it is:

```sh
sudo ferrosky-hotspot on
```

The computer needs Wi-Fi and NetworkManager. Raspberry Pi OS and the usual desktop systems have it, Ubuntu Server and a small Debian mostly
do not. All commands are in the [guide for the Raspberry Pi](RASPBERRY-PI.md#6-in-the-field-without-wi-fi-the-hotspot).

## Remove it

Windows: **Settings > Apps**. macOS: drag the app into the bin. Debian: `sudo apt remove ferrosky`. Arch:
`sudo pacman -R ferrosky`. Your pictures, profiles and settings stay.

## More

- Hands-on guide: your first night with Ferrosky, [English](HANDSON.md) or [Deutsch](HANDSON.de.md)
- [Several instances, start at boot, settings of the service](SERVICES.md)
- [Updates](UPDATES.md)
- [Web interface for phones and tablets](WEB.md)
