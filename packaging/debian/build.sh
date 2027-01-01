#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

set -eu
umask 022
export LC_ALL=C

fail() {
    printf 'ferrosky deb: %s\n' "$*" >&2
    exit 1
}

split=false
if [ "${1-}" = '--split' ]; then
    split=true
    shift
    [ "$#" -ge 5 ] && [ "$#" -le 6 ] ||
        fail 'usage: sh packaging/debian/build.sh --split <amd64|arm64> <version> <ferroskyd> <output-dir> <ferrosky> [<ferrosky-gui>]'
else
    [ "$#" -ge 4 ] && [ "$#" -le 5 ] ||
        fail 'usage: sh packaging/debian/build.sh <amd64|arm64> <version> <ferroskyd> <output-dir> [<ferrosky>]'
fi

architecture=$1
version=$2
daemon=$3
output_dir=$4
cli=${5-}
gui=${6-}
if "$split" && [ -z "$cli" ]; then
    fail 'the split service package requires the matching ferrosky CLI'
fi
package_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
repo_dir=$(CDPATH='' cd -- "$package_dir/../.." && pwd)

case "$architecture" in
    amd64) machine='Advanced Micro Devices X86-64' ;;
    arm64) machine='AArch64' ;;
    *) fail "unsupported architecture: $architecture" ;;
esac
if [ "$(dpkg --print-architecture)" != "$architecture" ]; then
    fail "build on Debian $architecture so dpkg-shlibdeps can resolve the target libraries"
fi
dpkg --validate-version "$version"

case "${SOURCE_DATE_EPOCH-}" in
    ''|*[!0-9]*) fail 'set SOURCE_DATE_EPOCH to the release timestamp in Unix seconds' ;;
esac
export SOURCE_DATE_EPOCH
case "${DEBEMAIL-}" in
    ''|*[[:space:]]*|*'<'*|*'>'*) fail 'set DEBEMAIL to the package maintainer address' ;;
    ?*@?*) ;;
    *) fail 'set DEBEMAIL to the package maintainer address' ;;
esac

check_elf() {
    [ -f "$1" ] || fail "binary not found: $1"
    header=$(readelf -h -- "$1") || fail "cannot inspect ELF binary: $1"
    printf '%s\n' "$header" | grep -Eq 'Class:[[:space:]]+ELF64$' &&
        printf '%s\n' "$header" | grep -Eq 'Data:.*little endian$' &&
        printf '%s\n' "$header" | grep -Eq "Machine:[[:space:]]+$machine\$" &&
        printf '%s\n' "$header" | grep -Eq 'Entry point address:[[:space:]]+0x[0-9a-fA-F]*[1-9a-fA-F][0-9a-fA-F]*$' ||
        fail "expected an executable Linux $architecture ELF binary: $1"
}

check_elf "$daemon"
if [ -n "$cli" ]; then
    check_elf "$cli"
fi
if [ -n "$gui" ]; then
    check_elf "$gui"
fi

[ -f "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" ] ||
    fail 'write the licence notices first: cargo xtask licences'
staging=$(mktemp -d)
staging=$(CDPATH='' cd -- "$staging" && pwd)
pending=
cleanup() {
    if [ -n "$pending" ]; then
        rm -f -- "$pending"
    fi
    rm -rf -- "$staging"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mkdir -p -- "$output_dir" "$staging/debian"

init_package() {
    package=$1
    root="$staging/$package"
    doc_path="$root/usr/share/doc/$package"
    mkdir -p -- "$root/DEBIAN" "$root/usr/bin" "$doc_path"
    {
        printf 'Ferrosky is copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors.\n'
        printf 'Source: https://github.com/acocalypso/ferrosky\n\n'
        cat -- "$repo_dir/LICENSE"
    } > "$doc_path/copyright"
    install -m 0644 -- "$repo_dir/THIRD_PARTY_NOTICES.md" "$doc_path/"
    install -m 0644 -- "$repo_dir/target/licences/THIRD_PARTY_LICENSES.txt" "$doc_path/"
}

write_control() {
    depends=$1
    description=$2
    shift 2
    printf 'Source: ferrosky\n\nPackage: %s\nArchitecture: any\n' "$package" > "$staging/debian/control"
    substitutions=$(cd -- "$staging" && dpkg-shlibdeps -O "$@")
    runtime_depends=$(printf '%s\n' "$substitutions" | sed -n 's/^shlibs:Depends=//p')
    cat > "$root/DEBIAN/control" <<EOF
Package: $package
Version: $version
Architecture: $architecture
Section: science
Priority: optional
Maintainer: Christian Wöhrle <$DEBEMAIL>
Depends: $depends${runtime_depends:+, $runtime_depends}
Homepage: https://github.com/acocalypso/ferrosky
Description: $description
EOF
}

write_archive() {
    find "$root" -exec touch -h -d "@$SOURCE_DATE_EPOCH" {} +
    archive="$output_dir/${package}_${version#*:}_$architecture.deb"
    pending=$(mktemp "$output_dir/.ferrosky.XXXXXX")
    dpkg-deb --root-owner-group --uniform-compression -Zgzip --build "$root" "$pending"
    chmod 0644 "$pending"
    mv -f -- "$pending" "$archive"
    pending=
    printf 'Wrote %s\n' "$archive"
}

# The daemon package keeps the name `ferrosky` in both layouts, so `apt upgrade` on a headless
# host never installs desktop libraries. The split build adds `ferrosky-gui`.
init_package ferrosky
unit_path="$root/usr/lib/systemd/system"
udev_path="$root/usr/lib/udev/rules.d"
mkdir -p -- "$unit_path" "$udev_path"
install -m 0755 -- "$daemon" "$root/usr/bin/ferroskyd"
mkdir -p -- "$root/usr/share/ferrosky/catalog"
install -m 0644 -- "$repo_dir/assets/catalog/"* "$root/usr/share/ferrosky/catalog/"
[ -f "$repo_dir/web/dist/index.html" ] || fail 'build the web interface first: npm ci && npm run build in web/'
cp -R -- "$repo_dir/web/dist" "$root/usr/share/ferrosky/web"
find "$root/usr/share/ferrosky/web" -type d -exec chmod 0755 {} + -o -type f -exec chmod 0644 {} +
if [ -n "$cli" ]; then
    install -m 0755 -- "$cli" "$root/usr/bin/ferrosky"
    completions=$repo_dir/packaging/linux/completions
    install -D -m 0644 -- "$completions/ferrosky.bash" "$root/usr/share/bash-completion/completions/ferrosky"
    install -D -m 0644 -- "$completions/_ferrosky" "$root/usr/share/zsh/vendor-completions/_ferrosky"
    install -D -m 0644 -- "$completions/ferrosky.fish" "$root/usr/share/fish/vendor_completions.d/ferrosky.fish"
fi
install -m 0644 -- "$repo_dir/packaging/linux/ferroskyd@.service" "$unit_path/"
install -m 0644 -- "$repo_dir/packaging/linux/72-ferrosky.rules" "$udev_path/"
if [ -n "$cli" ]; then
    install -m 0755 -- "$repo_dir/packaging/linux/ferrosky-hotspot" "$root/usr/bin/ferrosky-hotspot"
    install -m 0644 -- "$repo_dir/packaging/linux/ferrosky-hotspot.service" "$unit_path/"
    install -m 0755 -- "$repo_dir/packaging/linux/ferrosky-usb" "$root/usr/bin/ferrosky-usb"
    install -m 0644 -- "$repo_dir/packaging/linux/ferrosky-usb@.service" "$unit_path/"
    # Installs a confirmed update. The link starts the listener with the computer.
    install -m 0644 -- "$repo_dir/packaging/linux/ferrosky-update.path" \
        "$repo_dir/packaging/linux/ferrosky-update.service" "$unit_path/"
    mkdir -p -- "$unit_path/paths.target.wants"
    ln -s ../ferrosky-update.path "$unit_path/paths.target.wants/ferrosky-update.path"
fi
# Give Debian's service helper a concrete file for the named default instance.
ln -- "$unit_path/ferroskyd@.service" "$unit_path/ferroskyd@default.service"
install -m 0755 -- "$package_dir/config" "$root/DEBIAN/config"
install -m 0644 -- "$package_dir/templates" "$root/DEBIAN/templates"
for script in postinst prerm postrm; do
    install -m 0755 -- "$package_dir/$script" "$root/DEBIAN/$script"
done
install -D -m 0644 -- "$repo_dir/packaging/linux/50-ferrosky-host-power.rules" \
    "$root/usr/share/polkit-1/rules.d/50-ferrosky-host-power.rules"

set -- "-e$root/usr/bin/ferroskyd"
if [ -n "$cli" ]; then
    set -- "$@" "-e$root/usr/bin/ferrosky"
fi
write_control 'adduser, ca-certificates, debconf (>= 0.5) | debconf-2.0, init-system-helpers, systemd' 'Headless astrophotography acquisition daemon
 Ferrosky provides equipment control, image acquisition and an HTTP API for
 operating an astrophotography rig.' "$@"
printf 'Recommends: polkitd | policykit-1\nSuggests: indi-bin\n' >> "$root/DEBIAN/control"
if "$split"; then
    # Pre-release G2 builds shipped the daemon as ferrosky-daemon.
    cat >> "$root/DEBIAN/control" <<EOF
Breaks: ferrosky-daemon
Replaces: ferrosky-daemon
EOF
    for script in postinst prerm; do
        install -m 0755 -- "$package_dir/$script-split" "$root/DEBIAN/$script"
    done
fi
write_archive

if [ -n "$gui" ]; then
    init_package ferrosky-gui
    install -m 0755 -- "$gui" "$root/usr/bin/ferrosky-gui"
    install -D -m 0644 -- "$repo_dir/packaging/linux/ferrosky.desktop" \
        "$root/usr/share/applications/ferrosky.desktop"
    for size in 16 24 32 48 64 128 256 512; do
        install -D -m 0644 -- "$repo_dir/assets/icons/png/windows-linux/$size.png" \
            "$root/usr/share/icons/hicolor/${size}x${size}/apps/ferrosky.png"
    done
    desktop_depends="ferrosky (= $version), libegl1, libvulkan1, libwayland-client0, libx11-6, libx11-xcb1, libxcursor1, libxi6, libxkbcommon0, libxrandr2"
    write_control "$desktop_depends" 'Desktop workstation for astrophotography
 Ferrosky provides a native workstation for operating an astrophotography rig
 and viewing captured images. It can start a local daemon or connect to a
 headless installation.' "-e$root/usr/bin/ferrosky-gui"
    # Pre-release G2 builds shipped the GUI files in a package named ferrosky.
    cat >> "$root/DEBIAN/control" <<EOF
Recommends: mesa-vulkan-drivers
Breaks: ferrosky (<< $version)
Replaces: ferrosky (<< $version)
EOF
    write_archive
fi
