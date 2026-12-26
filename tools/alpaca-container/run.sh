#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Local replacement for the paused hosted `alpaca-omnisim` CI job (M2 acceptance):
# runs the official ASCOM Alpaca OmniSim v0.4.0 for Linux and Ferrosky's shared Alpaca
# acceptance suites inside an ubuntu:24.04 container.
#
# Usage (from the repository root, Docker running):
#   docker run --rm -v "$PWD:/src:ro" -v ferrosky-alpaca-target:/target \
#     -v ferrosky-alpaca-cargo:/root/.cargo ubuntu:24.04 bash /src/tools/alpaca-container/run.sh
#
# The repository is mounted read-only; build output and the Cargo home live in named
# volumes, so nothing is written to the host checkout. Remove them afterwards with
#   docker volume rm ferrosky-alpaca-target ferrosky-alpaca-cargo
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install --no-install-recommends -y -qq build-essential ca-certificates curl git \
  libicu74 libssl3t64 xz-utils >/dev/null

export CARGO_HOME=/root/.cargo
export PATH="$CARGO_HOME/bin:$PATH"
if ! command -v rustup >/dev/null; then
  curl --proto '=https' --tlsv1.2 -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain none
fi

# Work on a writable copy of the sources (rustup reads rust-toolchain.toml from here).
rm -rf /work && mkdir /work
tar -C /src --exclude=./target --exclude=./reference --exclude=./.git -cf - . | tar -C /work -xf -
cd /work
export CARGO_TARGET_DIR=/target CARGO_INCREMENTAL=0
cargo build --locked -p ferroskyd

work="$(mktemp -d)"
asset=ascom.alpaca.simulators.linux-x64.tar.xz
curl -fsSL --retry 3 \
  "https://github.com/ASCOMInitiative/ASCOM.Alpaca.Simulators/releases/download/v0.4.0/$asset" \
  -o "$work/$asset"
echo "c004a13c869473f4e2f110a231c2bcadbaa43ccabc324deb47bb7f2e79a5d6a6  $work/$asset" | sha256sum --check
tar -xJf "$work/$asset" -C "$work"
app="$work/ascom.alpaca.simulators.linux-x64"
export FERROSKY_OMNISIM_URL=http://127.0.0.1:32323
export FERROSKYD_BIN=/target/debug/ferroskyd
(
  cd "$app"
  export XDG_DATA_HOME="$work/data"
  exec ./ascom.alpaca.simulators --urls="$FERROSKY_OMNISIM_URL"
) >"$work/omnisim.log" 2>&1 &
simulator=$!
trap 'kill "$simulator" 2>/dev/null || true; wait "$simulator" || true; tail -20 "$work/omnisim.log"' EXIT
inventory="$FERROSKY_OMNISIM_URL/management/v1/configureddevices"
for _ in {1..40}; do
  curl --fail --silent "$inventory" >/dev/null && break
  sleep 1
done
curl --fail --silent --show-error "$inventory" >/dev/null
cargo test --locked -p ferrosky-dev-alpaca --test omnisim_observatory -- --ignored
cargo test --locked -p ferrosky-e2e --test api_e2e_ascom -- --ignored
echo "ALPACA-CONTAINER-ACCEPTANCE: PASS"
