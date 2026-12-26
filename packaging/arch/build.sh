#!/bin/sh
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Build the pacman packages from a tarball of packaging/linux/build-tarball.sh. Runs on Arch or
# in a container of it, as a normal user, because makepkg refuses root.

set -eu

[ "$#" -eq 3 ] || {
    echo 'usage: sh packaging/arch/build.sh <version> <tarball> <output-dir>' >&2
    exit 1
}
version=$1
tarball=$2
mkdir -p -- "$3"
output=$(CDPATH='' cd -- "$3" && pwd)
arch_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
trap 'exit 1' HUP INT TERM

cp -- "$arch_dir/PKGBUILD" "$arch_dir/ferrosky.install" "$arch_dir/ferrosky.sysusers" \
    "$arch_dir/setup.toml" "$work/"
cp -- "$tarball" "$work/"
sum=$(sha256sum -- "$tarball" | cut -d' ' -f1)
machine=$(uname -m)
sed -i -e "s/^pkgver=.*/pkgver=$version/" \
    -e "s/^sha256sums_$machine=.*/sha256sums_$machine=('$sum')/" "$work/PKGBUILD"
cd -- "$work"
# The graphics libraries are needed to run the app, not to pack it.
PKGDEST=$output makepkg --nodeps --clean
