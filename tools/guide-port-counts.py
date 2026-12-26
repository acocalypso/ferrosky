#!/usr/bin/env python3
# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

"""Compare local PI.N.S. NUnit declarations with their linked Rust tests."""

import argparse
from collections import defaultdict
from fnmatch import fnmatchcase
from pathlib import Path
import re
import sys


ROOT = Path(__file__).resolve().parent.parent
SUITE = "NINA.GuideEngine.Test"
ORIGIN = re.compile(rf"(?m)^// Ported-From: pins@\S+ {re.escape(SUITE)}/(.+\.cs)$")
DEFERRED = re.compile(rf"(?m)^\| `pins@[^:]+:{re.escape(SUITE)}/([^`]+)` \|")
CS_TEST = re.compile(
    r"(?m)^\s*(?P<attributes>(?:\[[^\n]+\][ \t]*(?://[^\n]*)?\n[ \t]*)+)"
    r"(?:public|internal|private|protected)\b[^\n()]+\s+(?P<name>\w+)\s*\("
)
RUST_TEST = re.compile(
    r"(?m)^[ \t]*(?P<attributes>(?:#\[[^\]]+\][ \t]*(?://[^\n]*)?\n[ \t]*)+)"
    r"(?:async )?fn \$?\w+\s*\("
)
RUST_TEST_ATTR = re.compile(r"#\[(?:\w+::)*test(?:\(|\])")


def source_tests(source):
    for test in CS_TEST.finditer(source):
        attributes = test["attributes"]
        cases = len(re.findall(r"\[TestCase\(", attributes))
        sources = len(re.findall(r"\[TestCaseSource\(", attributes))
        if not cases and not sources:
            cases = int(bool(re.search(r"\[Test[\],(]", attributes)))
        if cases or sources:
            yield test["name"], cases, sources


def deferred_test(path, name, patterns):
    return any(
        fnmatchcase(path, pattern) or pattern == f"{path}.{name}"
        for pattern in patterns
    )


def rust_tests():
    counts = defaultdict(lambda: [0, 0])
    engine = ROOT / "crates" / "guide-engine"
    for path in engine.rglob("*.rs"):
        source = path.read_text(encoding="utf-8")
        origins = set(ORIGIN.findall(source))
        if not origins:
            continue
        attributes = [
            match["attributes"]
            for match in RUST_TEST.finditer(source)
            if RUST_TEST_ATTR.search(match["attributes"])
        ]
        for origin in origins:
            counts[origin][0] += len(attributes)
            counts[origin][1] += sum("#[ignore" in attr for attr in attributes)
    return counts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--pins",
        type=Path,
        default=ROOT / "reference" / "pins",
        help="PI.N.S. checkout at the revision listed in PORTS.md",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="fail if any linked PI.N.S. guide-engine test is still deferred",
    )
    args = parser.parse_args()
    suite = args.pins / SUITE
    if not suite.is_dir():
        parser.error(f"source test suite not found at {suite}")

    ports = (ROOT / "PORTS.md").read_text(encoding="utf-8")
    excluded = ports.split("## Excluded tests", 1)[1]
    patterns = DEFERRED.findall(excluded)
    linked = rust_tests()

    print("| PI.N.S. suite | Static cases | Case sources | Deferred declarations | Rust tests | Ignored Rust |")
    print("|---|---:|---:|---:|---:|---:|")
    unmapped = []
    for path in sorted(suite.rglob("*.cs")):
        if not {"bin", "obj"}.isdisjoint(path.relative_to(suite).parts):
            continue
        relative = path.relative_to(suite).as_posix()
        cases = sources = deferred = 0
        for name, static_count, source_count in source_tests(path.read_text(encoding="utf-8-sig")):
            if deferred_test(relative, name, patterns):
                deferred += static_count + source_count
            else:
                cases += static_count
                sources += source_count
        rust, ignored = linked[relative]
        if cases or sources or deferred or rust:
            print(f"| {relative} | {cases} | {sources} | {deferred} | {rust} | {ignored} |")
        if (cases or sources) and not rust:
            unmapped.append(relative)

    print()
    print("Case sources count NUnit TestCaseSource declarations. Rust tests may loop over cases.")
    print("Rust counts follow Ported-From links. Macro-generated tests count by declaration.")
    if unmapped:
        print(f"Suites with no linked Rust tests: {', '.join(unmapped)}", file=sys.stderr)
    if args.strict and patterns:
        print(f"Deferred PI.N.S. test entries: {', '.join(patterns)}", file=sys.stderr)
    return int(bool(unmapped or (args.strict and patterns)))


if __name__ == "__main__":
    sys.exit(main())
