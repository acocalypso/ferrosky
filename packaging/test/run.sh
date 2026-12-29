#!/bin/bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Build the Linux packages in containers and test installation, first start, both questions, removal
# and updates on every supported distribution. Needs Docker and about 4 GB of memory.
#
#   bash packaging/test/run.sh <x86_64 binary-dir> <version> <output-dir>
#
# The update goes to the same programs with the next patch number written into them, and then to a
# version whose daemon does not start.

set -eu
export MSYS_NO_PATHCONV=1
[ "$#" -eq 3 ] || { sed -n '8p' "$0" >&2; exit 1; }
path() { if command -v cygpath >/dev/null; then cygpath -am "$1"; else realpath "$1"; fi; }
next() { echo "${1%.*}.$((${1##*.} + $2))"; }
repo=$(path "$(dirname "$0")/../..")
binaries=$(path "$1") old=$2 new=$(next "$2" 1) broken=$(next "$2" 2)
[ "${#old}" -eq "${#broken}" ] || { echo "the next versions need as many digits as $old" >&2; exit 1; }
mkdir -p "$3"
out=$(path "$3")
mounts=(-v "$repo:/w:ro" -v "$binaries:/bin-dir:ro" -v "$out:/out")

docker run --rm "${mounts[@]}" debian:12 sh -euc '
    # A dead connection can stop apt for ever.
    timeout 90 apt-get update -qq || timeout 300 apt-get update -qq
    timeout 600 apt-get install -y -qq dpkg-dev binutils python3 libudev1 libusb-1.0-0 >/dev/null
    export SOURCE_DATE_EPOCH=1766400000 DEBEMAIL=test@example.org
    cd /w
    for v in "$@"; do
        mkdir "/tmp/$v"
        for program in ferroskyd ferrosky ferrosky-gui; do
            python3 -I packaging/test/patch.py "$1" "$v" "/bin-dir/$program" "/tmp/$v/$program"
            chmod 755 "/tmp/$v/$program"
        done
        sh packaging/debian/build.sh --split amd64 "$v" \
            "/tmp/$v/ferroskyd" /out "/tmp/$v/ferrosky" "/tmp/$v/ferrosky-gui"
        if [ "$v" = "$3" ]; then
            printf "#!/bin/sh\n[ \"\$1\" != --version ] || { echo ferroskyd %s; exit; }\nexit 1\n" "$v" > "/tmp/$v/ferroskyd"
            dpkg-deb -R "/out/ferrosky_${v}_amd64.deb" /tmp/broken
            cp "/tmp/$v/ferroskyd" /tmp/broken/usr/bin/ferroskyd
            dpkg-deb --root-owner-group -Zgzip -b /tmp/broken "/out/ferrosky_${v}_amd64.deb"
        fi
        sh packaging/linux/build-tarball.sh x86_64 "$v" "/tmp/$v" /out
    done' sh "$old" "$new" "$broken"
docker run --rm "${mounts[@]}" archlinux:latest sh -euc '
    pacman -Syu --noconfirm --needed base-devel >/dev/null 2>&1
    useradd -m builder
    install -d -o builder /tmp/packages
    for v in "$@"; do
        su builder -c "sh /w/packaging/arch/build.sh $v /out/ferrosky-$v-linux-x86_64.tar.gz /tmp/packages"
    done
    cp /tmp/packages/*.pkg.tar.zst /out/' sh "$old" "$new" "$broken"
docker run --rm "${mounts[@]}" debian:12 sh -euc '
    timeout 90 apt-get update -qq || timeout 300 apt-get update -qq
    timeout 600 apt-get install -y -qq python3 libudev1 libusb-1.0-0 >/dev/null
    python3 /w/packaging/test/feed.py /out "$@"
    rm -f /out/test.key /out/test.key.pub
    /bin-dir/ferrosky plugin keygen /out/test.key >/dev/null
    for v in "$@"; do
        /bin-dir/ferrosky plugin sign --key /out/test.key "/out/v$v/ferrosky-release.json" >/dev/null
    done' sh "$old" "$new" "$broken"

failed=0
check() {
    local name=ferrosky-pkg-$1 kind=$2 log=$out/$1.log
    docker build -q -t "$name" --build-arg "BASE=$3" -f "$repo/packaging/test/$kind.Dockerfile" \
        "$repo/packaging/test" > "$log"
    for script in check update; do
        docker rm -f "$name" >/dev/null 2>&1 || true
        docker run -d --name "$name" --privileged --cgroupns=private --tmpfs /run --tmpfs /tmp:exec \
            "${mounts[@]}" "$name" >> "$log"
        docker exec "$name" bash "/w/packaging/test/$script.sh" "$kind" "$old" "$new" "$broken" \
            > "$out/$1-$script.log" 2>&1 || true
        docker rm -f "$name" >/dev/null
        echo "$1 $script: $(grep '^RESULT' "$out/$1-$script.log" || echo 'RESULT missing')"
        grep '^FAIL' "$out/$1-$script.log" || true
        grep -q '^RESULT ok' "$out/$1-$script.log" || failed=1
    done
}
check debian12 deb debian:12
check debian13 deb debian:13
check ubuntu2404 deb ubuntu:24.04
check arch arch archlinux:latest
check cachyos arch cachyos/cachyos:latest
exit "$failed"
