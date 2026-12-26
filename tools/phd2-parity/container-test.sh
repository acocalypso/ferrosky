#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Runs the PHD2 parity test (crates/guide-engine/tests/parity_phd2_parity.rs) entirely inside a
# gcc:14 container: builds PHD2's unmodified star.cpp at the pinned commit with build.sh's recipe,
# installs the pinned Rust toolchain and runs the test with PHD2_PARITY_CLI set. Useful on hosts
# that cannot execute the Linux binary (Windows).
#
# Usage (from the repository root, Docker running):
#   docker run --rm -v "$PWD:/src:ro" -v ferrosky-parity-target:/target \
#     -v ferrosky-parity-cargo:/root/.cargo gcc:14 bash /src/tools/phd2-parity/container-test.sh
# Remove the volumes afterwards with
#   docker volume rm ferrosky-parity-target ferrosky-parity-cargo
set -euo pipefail

COMMIT=a6c027227c3dcbc2978185c8abf3979ac1d39d32

# Writable copy of the sources (rustup reads rust-toolchain.toml from here).
rm -rf /work && mkdir /work
tar -C /src --exclude=./target --exclude=./reference --exclude=./.git -cf - . | tar -C /work -xf -
cd /work/tools/phd2-parity

phd2=/tmp/phd2
git clone -q --filter=blob:none --no-checkout https://github.com/OpenPHDGuiding/phd2.git "$phd2"
git -C "$phd2" fetch -q origin "$COMMIT"
git -C "$phd2" checkout -q "$COMMIT"

# Same steps as build.sh, without the nested docker call.
rm -rf gen && mkdir -p gen bin
cp "$phd2/src/star.cpp" "$phd2/src/star.h" "$phd2/src/point.h" gen/
cp stub/phd.h gen/phd.h
{
    echo '#include "phd.h"'
    awk '/^bool Median3\(usImage& img\)/{p=1} /^static unsigned short MedianBorderingPixels/{p=0} p' "$phd2/src/image_math.cpp"
} > gen/image_math_median3.cpp
grep -q 'void Median3(unsigned short \*dst' gen/image_math_median3.cpp
g++ -O2 -std=c++17 -static -Wall -Wno-unused-variable -Wno-unused-but-set-variable -Wno-sign-compare \
    -Wno-misleading-indentation -I gen -o bin/phd2-parity src/main.cpp gen/star.cpp gen/image_math_median3.cpp
echo "built phd2-parity from PHD2 $COMMIT"

export CARGO_HOME=/root/.cargo
export PATH="$CARGO_HOME/bin:$PATH"
if ! command -v rustup >/dev/null; then
    curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
fi
cd /work
export CARGO_TARGET_DIR=/target CARGO_INCREMENTAL=0
export PHD2_PARITY_CLI=/work/tools/phd2-parity/bin/phd2-parity
cargo test --locked -p ferrosky-guide-engine --test parity_phd2_parity -- --nocapture
echo "PHD2-PARITY: PASS"
