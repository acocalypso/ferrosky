#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

set -eu
umask 022
export LC_ALL=C

fail() {
    printf 'ferrosky dmg: %s\n' "$*" >&2
    exit 1
}

[ "$#" -eq 4 ] ||
    fail 'usage: sh packaging/macos/build-dmg.sh <arm64|x86_64|universal> <version> <binary-dir> <output-dir>'

architecture=$1
version=$2
binaries=$3
output_dir=$4
package_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo_dir=$(CDPATH='' cd -- "$package_dir/../.." && pwd)
[ "$(uname -s)" = Darwin ] || fail 'build on macOS with hdiutil and the Xcode command line tools'
case "$architecture" in
    arm64|x86_64) architectures=$architecture ;;
    universal) architectures='arm64 x86_64' ;;
    *) fail "unsupported architecture: $architecture" ;;
esac
printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+$' ||
    fail 'provide a three-part numeric version'
for binary in ferrosky-gui ferroskyd ferrosky; do
    [ -f "$binaries/$binary" ] || fail "binary not found: $binaries/$binary"
    # architectures is one or two of the fixed tokens above.
    # shellcheck disable=SC2086
    lipo "$binaries/$binary" -verify_arch $architectures ||
        fail "wrong Mach-O architecture: $binaries/$binary"
done
[ -f "$repo_dir/web/dist/index.html" ] ||
    fail 'build the web interface first: npm ci && npm run build in web/'

mkdir -p -- "$output_dir"
[ -f "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" ] ||
    fail 'write the licence notices first: cargo xtask licences'
staging=$(mktemp -d "$output_dir/.ferrosky.XXXXXX")
staging=$(CDPATH='' cd -- "$staging" && pwd -P)
trap 'rm -rf -- "$staging"' EXIT
trap 'exit 1' HUP INT TERM
disk="$staging/disk"
bundle="$disk/Ferrosky.app/Contents"
mkdir -p -- "$bundle/MacOS" "$bundle/Resources"
for binary in ferrosky-gui ferroskyd ferrosky; do
    install -m 0755 -- "$binaries/$binary" "$bundle/MacOS/$binary"
done
sed "s/@VERSION@/$version/g" "$package_dir/Info.plist" > "$bundle/Info.plist"
plutil -lint "$bundle/Info.plist"
mkdir -p -- "$bundle/Resources/catalog"
install -m 0644 -- "$repo_dir/assets/catalog/"* "$bundle/Resources/catalog/"
cp -R -- "$repo_dir/web/dist" "$bundle/Resources/web"
chmod -R u=rwX,go=rX "$bundle/Resources/web"
install -m 0644 -- "$repo_dir/assets/icons/macos/ferrosky.icns" "$bundle/Resources/"
install -m 0644 -- "$repo_dir/LICENSE" "$repo_dir/THIRD_PARTY_NOTICES.md" \
    "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" "$bundle/Resources/"
# An ad hoc signature costs nothing and names no developer. It seals the bundle: without it macOS calls a
# downloaded app "damaged" and offers no way to open it. With it, the user can choose "Open Anyway".
for binary in ferroskyd ferrosky; do
    codesign --force --sign - "$bundle/MacOS/$binary"
done
codesign --force --sign - "$disk/Ferrosky.app"
codesign --verify --deep --strict "$disk/Ferrosky.app" || fail 'the signature of the bundle is not valid'
ln -s /Applications "$disk/Applications"

dmg="Ferrosky-$version-$architecture.dmg"
hdiutil create -quiet -volname Ferrosky -srcfolder "$disk" -format UDZO "$staging/$dmg"
mv -f -- "$staging/$dmg" "$output_dir/$dmg"
printf 'Wrote %s\n' "$output_dir/$dmg"
