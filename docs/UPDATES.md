# Updates

Ferrosky looks for a new version once a day and shows a quiet note on Tonight. Nothing is downloaded or
installed before a person confirms it. The page is under **Settings > Updates** in the desktop app and
under **System > Updates** in the web interface; on the command line it is `ferrosky update`.

The look reads one file from the release page. It sends nothing about the user or the equipment. The
switch on the same page turns it off.

Updates work from version 0.2.37 on. Install that version by hand over an older one.

## Stable and Beta

The same page has the choice between two channels:

- **Stable** offers finished versions only.
- **Beta** offers pre-releases too. They are newer, but less tested.

Before version 1.0 there are only pre-releases, so **Beta** is set until you choose. From 1.0 on it is
**Stable**. Going from Beta to Stable installs nothing older: Ferrosky waits for the next finished version.
On the command line it is `ferrosky update --channel stable` or `beta`.

The phone app has versions and a channel of its own, under **System > Updates**. It looks when it starts, at most once an hour, and
shows a note on its first page. Before it is connected, the page **Connect to Ferrosky** offers the update. It replaces only its pages; when a version needs a new app, it says so. Then install the
new `.apk` from the release page.

## Who installs it

| Installation | The update is installed by | What happens |
|---|---|---|
| Debian, Ubuntu, Raspberry Pi OS, Arch, CachyOS, with the service | the daemon, from any app | `ferrosky-update.service` downloads, checks and installs the packages and restarts the daemon |
| The same packages without the service | the desktop app | The system asks for the password, then `ferrosky update` runs |
| Windows | the desktop app on that computer | Ferrosky closes, Windows asks for permission, Ferrosky opens again |
| AppImage | the desktop app | The file is replaced; the old one stays beside it as `.previous` |
| macOS | the desktop app | The disk image opens; drag Ferrosky into the Applications folder |
| Unpacked by hand or built from source | nobody | The page links to the download |

`ferrosky update` works in every installation but AppImage; on Linux it needs `sudo`. `--check` only
says whether there is a new version, `--yes` does not ask.

An update waits while an exposure, guiding, a sequence or another job runs. The page says why.

## If something goes wrong

- A download that stops can be started again. Nothing was changed.
- A file that does not match the signed release is deleted. Nothing is installed.
- Linux service: before the installation the settings and profiles are saved, and the packages of the
  installed version are kept. If the new daemon does not start and keep running for ten seconds, the
  old packages and settings come back by themselves. The page says so afterwards.
- Images, sky surveys, star catalogues, solver data, plugins and logs are not part of the saved
  settings, because an update never changes them.

## Rights on Linux

The daemon has no right to install anything. After the confirmation it writes the wanted version to
`/run/ferrosky/update-request`. `ferrosky-update.path` notices that file and starts
`ferrosky-update.service`, which runs as root. It does not trust the daemon: it reads the release
of that version itself, checks the signature with the key inside the program, accepts only a newer version, and
installs only files whose SHA-256 the signed release names.

To forbid updates from the apps on a computer:

```sh
sudo systemctl mask --now ferrosky-update.path
```

`sudo ferrosky update` still works then.

## The release feed

A release on GitHub contains the packages, `ferrosky-release.json` and its signature
`ferrosky-release.json.minisig`. Ferrosky reads
`<releases>/latest/download/ferrosky-release.json`, and `<releases>/download/v<version>/...` for a
certain version. GitHub never names a pre-release as the latest one: for the Beta channel Ferrosky reads the
list `releases.atom` and takes the highest version that has a feed.

```json
{
  "schemaVersion": 1,
  "version": "0.3.0",
  "published": "2027-01-02T03:04:05Z",
  "changes": [{ "version": "0.3.0", "notes": "### Added\n\n- ..." }],
  "packages": [
    {
      "component": "ferrosky",
      "os": "linux",
      "arch": "x86_64",
      "format": "deb",
      "name": "ferrosky_0.3.0_amd64.deb",
      "url": "https://github.com/acocalypso/ferrosky/releases/download/v0.3.0/ferrosky_0.3.0_amd64.deb",
      "size": 31457280,
      "sha256": "..."
    }
  ]
}
```

`component` is `ferrosky-gui` for the separate desktop package on Linux; both are always updated
together. `format` is `deb`, `pacman`, `appimage`, `msi` or `dmg`. A version without a suffix never moves
to one with a suffix such as `0.4.0-beta.1`. Pre-releases have plain numbers and are marked on GitHub.

## Publishing a release

1. Give the changes under **Unreleased** in `CHANGELOG.md` the heading `## [<version>] - <date>`, with the
   version from `Cargo.toml`.
2. Start the workflow **Release** on GitHub by hand, with or without the packages for the Mac. It builds all
   packages and the Android app. Then it waits until the owner lets it use the keys. It signs the app, writes the
   feed with `cargo xtask release-feed`, signs it, checks both against the keys of the installed versions and
   creates a draft marked as a pre-release. It stops when a file is missing or the version exists already.
3. Read the draft, try the packages and publish it. From then on every Ferrosky on the Beta channel finds it. For
   a finished version, take the mark away before you publish: then every Ferrosky finds it.

The same without the workflow, with all packages in one folder:

```sh
cargo xtask release-feed <folder>
FERROSKY_PLUGIN_KEY_PASSWORD=... ferrosky plugin sign --key ferrosky-release.key <folder>/ferrosky-release.json
```

Put the feed and its `.minisig` into the release together with the packages, `Ferrosky-<version>.apk` and
`ferrosky-app-<version>-shell<n>.zip`. `SHA256SUMS` lists the last two as well, the feed does not: run
`release-feed` after the app is signed.

What the maintainer has to do once:

- Create the key: `FERROSKY_PLUGIN_KEY_PASSWORD=... ferrosky plugin keygen ferrosky-release.key`. Keep it
  and a copy offline. Whoever has it can install programs on every computer with Ferrosky.
- Write the public key into `OFFICIAL_KEY` in `crates/app/src/updates/feed.rs`. A program only trusts
  releases signed with the key it was built with, so a lost key means installing the next version by hand.
- Put the key and its password into the secrets `FERROSKY_RELEASE_KEY` and
  `FERROSKY_RELEASE_KEY_PASSWORD` of the environment `release`, allow that environment only for the
  owner and the branch `main`, and set the repository variable `FERROSKY_PACKAGE_EMAIL` to the address for the
  Debian packages.
- Put the keystore of the Android app (PKCS #12, alias `ferrosky`), encoded with Base64, into
  `FERROSKY_ANDROID_KEYSTORE_BASE64` and its password into `FERROSKY_ANDROID_KEYSTORE_PASSWORD` of the same
  environment. Android refuses an update signed with another key, so the workflow compares the certificate.

## Another source, for tests

A release server on the same computer may use plain HTTP; every other one needs HTTPS. The key is
always needed.

| Program | Setting |
|---|---|
| Daemon | `[updates]` in `ferroskyd.toml` with `url` and `key` |
| Desktop app and `ferrosky update` | `FERROSKY_RELEASES` and `FERROSKY_RELEASES_KEY` in the environment |
| `ferrosky-update.service` | the same two variables in a drop-in (`systemctl edit ferrosky-update.service`) |

`packaging/test/run.sh` uses this to update real containers from one version to the next, with a
changed file, an interrupted download, a running exposure and a version that does not start.
