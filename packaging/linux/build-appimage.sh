#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

set -eu
umask 022
export LC_ALL=C

fail() {
    printf 'ferrosky appimage: %s\n' "$*" >&2
    exit 1
}

[ "$#" -eq 5 ] ||
    fail 'usage: sh packaging/linux/build-appimage.sh <x86_64|aarch64> <version> <binary-dir> <type-2-runtime> <output-dir>'

architecture=$1
version=$2
binaries=$3
runtime=$4
output_dir=$5
package_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo_dir=$(CDPATH='' cd -- "$package_dir/../.." && pwd)

case "$architecture" in
    x86_64) machine='Advanced Micro Devices X86-64' ;;
    aarch64) machine='AArch64' ;;
    *) fail "unsupported architecture: $architecture" ;;
esac
case "$version" in
    ''|[!0-9]*|*[!0-9A-Za-z.+-]*) fail 'provide a version beginning with a digit' ;;
esac
case "${SOURCE_DATE_EPOCH-}" in
    ''|*[!0-9]*) fail 'set SOURCE_DATE_EPOCH to the release timestamp in Unix seconds' ;;
esac
export SOURCE_DATE_EPOCH
command -v appimagetool >/dev/null || fail 'appimagetool with --runtime-file support is required'

check_elf() {
    [ -f "$1" ] || fail "file not found: $1"
    header=$(readelf -h -- "$1") || fail "cannot inspect ELF: $1"
    printf '%s\n' "$header" | grep -Eq 'Class:[[:space:]]+ELF64$' &&
        printf '%s\n' "$header" | grep -Eq 'Data:.*little endian$' &&
        printf '%s\n' "$header" | grep -Eq "Machine:[[:space:]]+$machine\$" &&
        printf '%s\n' "$header" | grep -Eq 'Entry point address:[[:space:]]+0x[0-9a-fA-F]*[1-9a-fA-F][0-9a-fA-F]*$' ||
        fail "expected an executable Linux $architecture ELF: $1"
}

for binary in ferrosky-gui ferroskyd ferrosky; do
    check_elf "$binaries/$binary"
done
check_elf "$runtime"
[ "$(od -An -tx1 -j8 -N3 -- "$runtime" | tr -d '[:space:]')" = '414902' ] ||
    fail 'the supplied runtime is missing the Type 2 AppImage magic'
runtime=$(CDPATH='' cd -- "$(dirname -- "$runtime")" && pwd)/$(basename -- "$runtime")

mkdir -p -- "$output_dir"
[ -f "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" ] ||
    fail 'write the licence notices first: cargo xtask licences'
staging=$(mktemp -d "$output_dir/.ferrosky.XXXXXX")
staging=$(CDPATH='' cd -- "$staging" && pwd)
trap 'rm -rf -- "$staging"' EXIT
trap 'exit 1' HUP INT TERM

app_dir="$staging/Ferrosky.AppDir"
mkdir -p -- "$app_dir/usr/bin" "$app_dir/usr/share/doc/ferrosky"
for binary in ferrosky-gui ferroskyd ferrosky; do
    install -m 0755 -- "$binaries/$binary" "$app_dir/usr/bin/$binary"
done
install -m 0755 -- "$package_dir/AppRun" "$app_dir/"
mkdir -p -- "$app_dir/usr/bin/ferrosky-catalog"
install -m 0644 -- "$repo_dir/assets/catalog/"* "$app_dir/usr/bin/ferrosky-catalog/"
[ -f "$repo_dir/web/dist/index.html" ] || fail 'build the web interface first: npm ci && npm run build in web/'
mkdir -p -- "$app_dir/usr/share/ferrosky"
cp -R -- "$repo_dir/web/dist" "$app_dir/usr/share/ferrosky/web"
install -m 0644 -- "$package_dir/ferrosky.desktop" "$app_dir/"
install -m 0644 -- "$repo_dir/assets/icons/png/windows-linux/256.png" "$app_dir/ferrosky.png"
ln -s ferrosky.png "$app_dir/.DirIcon"
install -m 0644 -- "$repo_dir/LICENSE" "$repo_dir/THIRD_PARTY_NOTICES.md" \
    "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" "$app_dir/usr/share/doc/ferrosky/"
find "$app_dir" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +

image="Ferrosky-$version-$architecture.AppImage"
archive="$output_dir/$image"
pending="$staging/$image"
ARCH="$architecture" appimagetool --no-appstream --runtime-file "$runtime" "$app_dir" "$pending"
[ -s "$pending" ] || fail 'appimagetool did not write an image'
chmod 0755 "$pending"
mv -f -- "$pending" "$archive"
printf 'Wrote %s\n' "$archive"
