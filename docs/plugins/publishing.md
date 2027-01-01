# Publishing a plugin

## The package

`ferrosky plugin pack` writes `dist/<id>-<version>-<target>.zip` for Windows and `.tar.gz` for the other systems.
It contains `plugin.toml`, `LICENSE` and the program, and with `--include <path>` further files or folders. At
run time they are in the working directory of the program.

| Rule | |
| --- | --- |
| Size | 256 MiB packed, 1 GiB unpacked, 20,000 files |
| Content | ordinary files and folders only, no links |
| Libraries of others | allowed when their licence allows it. Add their licence texts |

For another system, name the target and the finished program:

```sh
ferrosky plugin pack --target aarch64-unknown-linux-gnu --binary target/aarch64-unknown-linux-gnu/release/my-plugin
```

## The key

The signature proves that a package comes from you. The format is that of
[minisign](https://jedisct1.github.io/minisign/).

```sh
ferrosky plugin keygen my-plugin.key                 # once. Writes my-plugin.key and my-plugin.key.pub
ferrosky plugin sign --key my-plugin.key dist/my-plugin-*
ferrosky plugin verify --public-key my-plugin.key.pub dist/my-plugin-1.0.0-x86_64-unknown-linux-gnu.tar.gz
```

Set `FERROSKY_PLUGIN_KEY_PASSWORD` for `keygen` and `sign` to protect the key with a password.

**Keep the private key secret and keep a copy in a safe place.** Ferrosky updates a plugin only with the key
that signed the installed version. Without the key you cannot update your plugin; whoever has it can.
The template tells git to ignore `*.key`.

## A release on GitHub

The template contains `.github/workflows/release.yml`. It builds, packs and signs the plugin for Windows, Linux,
the Raspberry Pi and macOS.

1. Save the content of the private key as the secret `FERROSKY_PLUGIN_KEY` in the settings of the
   repository (Settings > Secrets and variables > Actions), and its password, if it has one, as
   `FERROSKY_PLUGIN_KEY_PASSWORD`.
2. Raise the version in `Cargo.toml` and `plugin.toml` and commit.
3. Push a tag: `git tag v1.0.0 && git push origin v1.0.0`.

The release contains the packages, their signatures and `SHA256SUMS`. `FERROSKY` in the workflow names the
version of the tools.

Users can already install such a package from a file, with your public key. Ferrosky calls it "Unlisted".

## Into the catalogue

The [catalogue](https://github.com/acocalypso/ferrosky-plugins) is the list that Ferrosky offers in
Settings > Plugins. Your plugin stays in your repository. The catalogue gets one small file about it:

```sh
ferrosky plugin catalog-entry --public-key my-plugin.key.pub \
  --description "One line about the plugin." --category capture \
  --file plugins/my-plugin.toml *.zip *.tar.gz
```

Send the file as a pull request. For a new version, run the same command with the new packages; the file is
extended. A check downloads the packages and compares them, and a person reviews every entry. The rules
are in the README of the catalogue.

| Level | Meaning for the user |
| --- | --- |
| Official | made by the Ferrosky project |
| Catalogue | reviewed entry; the package is the one the author published |
| Unlisted | installed from a file. Nobody but the user checked where it comes from |

No level promises that a plugin is free of faults. It is a program with the rights of the user who runs Ferrosky.

## Versions

- Follow [semantic versioning](https://semver.org). A published version never changes; publish a new one.
- Raise the lower limit of `ferrosky` only when you need something new. The API and the protocol of version 1 only
  grow, so a plugin keeps working with later versions. Later versions can add values to an enum, for example a new
  state of the camera. From `ferrosky-plugin` 0.2.60 on, such a value arrives as `Unknown`, as `None`, or is left
  out of its list, and the rest of the answer stays readable. Treat an unknown state as "not ready".
- Users can return to the version before. Files in `data_dir()` should therefore stay readable for it.
- Settings and saved sequences outlive an update, see [schemas](manifest.md#schemas).
