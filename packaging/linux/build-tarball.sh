#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Pack a release for Linux: the tree below /usr that the Arch package installs, also usable on
# other distributions. Runs on any system with GNU tar.

set -eu
umask 022
export LC_ALL=C

fail() {
    printf 'ferrosky tarball: %s\n' "$*" >&2
    exit 1
}

[ "$#" -eq 4 ] ||
    fail 'usage: sh packaging/linux/build-tarball.sh <x86_64|aarch64> <version> <binary-dir> <output-dir>'
architecture=$1
version=$2
binaries=$3
output_dir=$4
linux_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo_dir=$(CDPATH='' cd -- "$linux_dir/../.." && pwd)

case "$architecture" in
    x86_64 | aarch64) ;;
    *) fail "unsupported architecture: $architecture" ;;
esac
case "$version" in
    '' | [!0-9]* | *[!0-9A-Za-z.]*) fail 'provide a version of digits, letters and dots' ;;
esac
case "${SOURCE_DATE_EPOCH-}" in
    '' | *[!0-9]*) fail 'set SOURCE_DATE_EPOCH to the release timestamp in Unix seconds' ;;
esac
for binary in ferroskyd ferrosky ferrosky-gui; do
    [ -f "$binaries/$binary" ] || fail "binary not found: $binaries/$binary"
done
[ -f "$repo_dir/web/dist/index.html" ] ||
    fail 'build the web interface first: npm ci && npm run build in web/'

[ -f "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" ] ||
    fail 'write the licence notices first: cargo xtask licences'

mkdir -p -- "$output_dir"
staging=$(mktemp -d)
trap 'rm -rf -- "$staging"' EXIT
trap 'exit 1' HUP INT TERM
name="ferrosky-$version-linux-$architecture"
root="$staging/$name"

put() {
    mkdir -p -- "$(dirname -- "$root/$3")"
    install -m "$1" -- "$2" "$root/$3"
}

for binary in ferroskyd ferrosky ferrosky-gui; do
    put 0755 "$binaries/$binary" "bin/$binary"
done
put 0755 "$linux_dir/ferrosky-hotspot" bin/ferrosky-hotspot
put 0755 "$linux_dir/ferrosky-usb" bin/ferrosky-usb
for file in "$repo_dir"/assets/catalog/*; do
    put 0644 "$file" "share/ferrosky/catalog/$(basename -- "$file")"
done
cp -R -- "$repo_dir/web/dist" "$root/share/ferrosky/web"
put 0644 "$linux_dir/ferroskyd@.service" 'lib/systemd/system/ferroskyd@.service'
for unit in ferrosky-update.path ferrosky-update.service ferrosky-hotspot.service \
    ferrosky-usb@.service; do
    put 0644 "$linux_dir/$unit" "lib/systemd/system/$unit"
done
mkdir -p -- "$root/lib/systemd/system/paths.target.wants"
ln -s ../ferrosky-update.path "$root/lib/systemd/system/paths.target.wants/ferrosky-update.path"
put 0644 "$linux_dir/72-ferrosky.rules" lib/udev/rules.d/72-ferrosky.rules
put 0644 "$linux_dir/50-ferrosky-host-power.rules" share/polkit-1/rules.d/50-ferrosky-host-power.rules
put 0644 "$repo_dir/LICENSE" share/licenses/ferrosky/LICENSE
put 0644 "$repo_dir/THIRD_PARTY_NOTICES.md" share/licenses/ferrosky/THIRD_PARTY_NOTICES.md
put 0644 "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" share/licenses/ferrosky/THIRD_PARTY_LICENSES.txt
put 0644 "$linux_dir/completions/ferrosky.bash" share/bash-completion/completions/ferrosky
put 0644 "$linux_dir/completions/_ferrosky" share/zsh/site-functions/_ferrosky
put 0644 "$linux_dir/completions/ferrosky.fish" share/fish/vendor_completions.d/ferrosky.fish
put 0644 "$linux_dir/ferrosky.desktop" share/applications/ferrosky.desktop
for size in 16 24 32 48 64 128 256 512; do
    put 0644 "$repo_dir/assets/icons/png/windows-linux/$size.png" \
        "share/icons/hicolor/${size}x${size}/apps/ferrosky.png"
done
find "$root" -type d -exec chmod 0755 {} +
find "$root/share" -type f -exec chmod 0644 {} +

archive="$output_dir/$name.tar.gz"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$SOURCE_DATE_EPOCH" \
    -C "$staging" -cf - "$name" | gzip -n > "$archive.part"
mv -f -- "$archive.part" "$archive"
printf 'Wrote %s\n' "$archive"
