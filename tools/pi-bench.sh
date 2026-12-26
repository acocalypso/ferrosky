#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
#
# Raspberry Pi performance measurement for the M4 acceptance record (T39 / T47).
#
# Runs the image benches (stats, stretch, preview, star metrics at 26 MP) and the FITS IO
# benches, then writes a Markdown results file with the machine description and the
# ARCHITECTURE section 9 budget next to each measured median.
#
#   tools/pi-bench.sh [--quick] [--out FILE] [--model pi4|pi5]
#
# Run on an idle machine from the repository root, ideally with the CPU governor set to
# "performance" and FERROSKY_BENCH_DIR pointing at the USB3 SSD or a RAM disk.
# Needs: cargo, and python3 for reading the criterion output.

set -euo pipefail

quick=""
out=""
model=""
while [ $# -gt 0 ]; do
    case "$1" in
        --quick) quick="-- --quick" ;;
        --out) out="$2"; shift ;;
        --model) model="$2"; shift ;;
        -h|--help) sed -n '2,15p' "$0"; exit 0 ;;
        *) echo "unknown argument: $1" >&2; exit 2 ;;
    esac
    shift
done

cd "$(dirname "$0")/.."
host="$(hostname)"
stamp="$(date -u +%Y%m%dT%H%M%SZ)"
out="${out:-target/pi-bench-${host}-${stamp}.md}"
target="${CARGO_TARGET_DIR:-target}"
mkdir -p "$(dirname "$out")"

cpu_model="$(grep -m1 -E 'Model|model name|Hardware' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | xargs || true)"
pi_model="$(tr -d '\0' < /proc/device-tree/model 2>/dev/null || true)"
if [ -z "$model" ]; then
    case "$pi_model" in
        *"Pi 5"*) model=pi5 ;;
        *"Pi 4"*) model=pi4 ;;
        *) model=other ;;
    esac
fi
governor="$(cat /sys/devices/system/cpu/cpu0/cpufreq/scaling_governor 2>/dev/null || echo unknown)"
temp="$(cat /sys/class/thermal/thermal_zone0/temp 2>/dev/null || echo 0)"
throttled="$(vcgencmd get_throttled 2>/dev/null || echo n/a)"

echo "== cargo bench (image) =="
# shellcheck disable=SC2086
cargo bench -p ferrosky-image --bench image $quick
echo "== cargo bench (imageio fits) =="
# shellcheck disable=SC2086
cargo bench -p ferrosky-imageio --bench fits $quick

export TARGET_DIR="$target" OUT="$out" MODEL="$model" HOST="$host" STAMP="$stamp"
export CPU_MODEL="$cpu_model" PI_MODEL="$pi_model" GOVERNOR="$governor" TEMP_MC="$temp"
export THROTTLED="$throttled" RUSTC_VERSION="$(rustc --version)"
python3 - <<'PY'
import json, os, pathlib

target = pathlib.Path(os.environ["TARGET_DIR"]) / "criterion"
model = os.environ["MODEL"]

# Budgets in milliseconds from ARCHITECTURE section 9 (26 MP, 6248x4176 u16).
budget = {
    "26mp/stats": {"pi5": 120, "pi4": 250},
    "26mp/stars_hfr": {"pi5": 500, "pi4": 1200},
    "26mp/preview_1280_jpeg_mono": {"pi5": 120, "pi4": None},
    "26mp/preview_1280_jpeg_osc": {"pi5": 120, "pi4": None},
}

rows = []
for est in sorted(target.glob("*/*/new/estimates.json")):
    name = f"{est.parent.parent.parent.name}/{est.parent.parent.name}"
    data = json.loads(est.read_text())
    median_ms = data["median"]["point_estimate"] / 1e6
    limit = budget.get(name, {}).get(model)
    verdict = "-" if limit is None else ("PASS" if median_ms <= limit else "FAIL")
    rows.append((name, median_ms, limit, verdict))

lines = [
    f"# Pi benchmark results {os.environ['STAMP']}",
    "",
    f"- host: {os.environ['HOST']}",
    f"- device: {os.environ['PI_MODEL'] or 'n/a'}",
    f"- cpu: {os.environ['CPU_MODEL'] or 'n/a'}",
    f"- budget column: {model}",
    f"- governor: {os.environ['GOVERNOR']}, SoC temperature: {int(os.environ['TEMP_MC']) / 1000:.1f} C, throttled: {os.environ['THROTTLED']}",
    f"- toolchain: {os.environ['RUSTC_VERSION']}",
    "",
    "| Benchmark | Median (ms) | Budget (ms) | Result |",
    "|---|---:|---:|---|",
]
for name, ms, limit, verdict in rows:
    lines.append(f"| {name} | {ms:.1f} | {limit if limit is not None else '-'} | {verdict} |")
failed = [r for r in rows if r[3] == "FAIL"]
lines += ["", "Overall: " + ("FAIL (" + ", ".join(r[0] for r in failed) + ")" if failed else "PASS")]
pathlib.Path(os.environ["OUT"]).write_text("\n".join(lines) + "\n")
print("\n".join(lines))
PY
echo "results written to $out"
