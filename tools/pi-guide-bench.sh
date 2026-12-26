#!/usr/bin/env bash
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

set -euo pipefail

exec python3 - "$@" <<'PY'
import argparse
import json
import math
import os
import statistics
import sys
import time
from urllib.error import URLError
from urllib.request import Request, urlopen


def guiding_cursor(state):
    if (
        state["source"] != "internal"
        or state["connected"] is not True
        or state["state"] != "guiding"
    ):
        raise ValueError("start internal guiding and leave it running for the measurement")
    return state["lastStepSeq"]


def guide_steps(get, start, end):
    cursor = start
    while cursor < end:
        page = get(f"/guider/steps?after={cursor}&limit=2000")
        if page["gap"]:
            raise ValueError(f"guide step history has a gap after sequence {cursor}")
        steps = page["steps"]
        if not steps or page["lastSeq"] != steps[-1]["seq"]:
            raise ValueError(f"guide step history ended before sequence {end}")
        for step in steps:
            if step["seq"] != cursor + 1:
                raise ValueError(f"guide step history has a gap after sequence {cursor}")
            cursor = step["seq"]
            yield step
            if cursor == end:
                return


def milliseconds(value):
    if not isinstance(value, (int, float)) or isinstance(value, bool):
        raise ValueError("missing or invalid timing measurement")
    if not math.isfinite(value) or value < 0:
        raise ValueError("invalid timing measurement in milliseconds")
    return value


def p99(values):
    """Nearest rank, indexed from one."""
    return sorted(values)[math.ceil(len(values) * 0.99) - 1]


def summarize(steps):
    processing = []
    first_pulse = []
    jitter = []
    previous_elapsed = None
    for step in steps:
        elapsed = step["elapsedS"]
        if previous_elapsed is not None and elapsed < previous_elapsed:
            raise ValueError("guiding restarted during the measurement")
        previous_elapsed = elapsed
        timing = step.get("timing")
        if timing is None:
            raise ValueError(f"step {step['seq']} has no internal guider timing")
        processing.append(milliseconds(timing["processingMs"]))
        pulses = timing["pulses"]
        if pulses:
            first_pulse.append(milliseconds(timing["frameToPulseMs"]))
        for pulse in pulses:
            if pulse["elapsedMs"] is None:
                raise ValueError(f"a pulse output failed in step {step['seq']}")
            jitter.append(abs(milliseconds(pulse["elapsedMs"]) - milliseconds(pulse["commandedMs"])))

    if not processing or not jitter:
        raise ValueError("measurement needs guide steps and at least one completed mount pulse")
    return [
        ("Median frame processing", statistics.median(processing), 60, len(processing)),
        ("p99 absolute pulse jitter", p99(jitter), 20, len(jitter)),
        (
            "Frame-to-first-pulse p99 minus p50",
            p99(first_pulse) - statistics.median(first_pulse),
            20,
            len(first_pulse),
        ),
    ]


def measure(get, seconds):
    start = guiding_cursor(get("/guider/state"))
    print(f"Collecting {seconds} seconds of internal guide steps after sequence {start}.", file=sys.stderr)
    time.sleep(seconds)
    end = guiding_cursor(get("/guider/state"))
    if end <= start:
        raise ValueError("the guide step cursor did not advance")
    return summarize(guide_steps(get, start, end))


def main():
    parser = argparse.ArgumentParser(
        description="Measure the M5 guider timing budgets over ten minutes on Raspberry Pi.",
        epilog=(
            "Before measuring, use ferroskyd --sim with a 6248x4176 main camera in a "
            "1 s capture loop and internal guiding on the 2 MP guide camera with mount pulses. "
            "Provide a read token via FERROSKY_TOKEN if authentication is enabled. "
            "Run cargo bench -p ferrosky-guide-engine --bench guide_cycle separately."
        ),
    )
    parser.add_argument("--url", default="http://127.0.0.1:7420/api/v1", help="Ferrosky API base URL")
    args = parser.parse_args()
    base = args.url.rstrip("/")
    token = os.environ.get("FERROSKY_TOKEN")
    headers = {"Authorization": f"Bearer {token}"} if token else {}

    def get(path):
        request = Request(base + path, headers=headers)
        with urlopen(request, timeout=10) as response:
            return json.load(response)

    try:
        metrics = measure(get, 600)
    except (KeyError, TypeError, ValueError, URLError, TimeoutError) as error:
        print(f"Measurement incomplete: {error}", file=sys.stderr)
        return 2

    print("| Metric | Observed (ms) | Limit (ms) | Samples | Result |")
    print("|---|---:|---:|---:|---|")
    for name, value, limit, samples in metrics:
        result = "PASS" if value < limit else "FAIL"
        print(f"| {name} | {value:.3f} | < {limit} | {samples} | {result} |")
    return int(any(value >= limit for _, value, limit, _ in metrics))


if __name__ == "__main__":
    sys.exit(main())
PY
