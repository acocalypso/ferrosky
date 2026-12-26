# SPDX-License-Identifier: MPL-2.0
# Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

"""Run the locally compiled NINA reference and record typed results as UTF-8."""

import json
import subprocess
import sys
from pathlib import Path


FIXTURE = Path("crates/expr/tests/fixtures/ncalc-v7.json")


def main():
    oracle = Path(sys.argv[1])
    source = Path(sys.argv[2]) if len(sys.argv) > 2 else FIXTURE
    result = subprocess.run(
        ["dotnet", oracle],
        input=source.read_bytes(),
        capture_output=True,
        check=True,
    )
    observed = json.loads(result.stdout)
    for case in observed["cases"]:
        if not case["nCalc"]:
            del case["nCalc"]
        if case["symbols"] is None:
            del case["symbols"]
        if case["expected"].get("message") is None:
            case["expected"].pop("message", None)
    FIXTURE.parent.mkdir(parents=True, exist_ok=True)
    FIXTURE.write_text(
        json.dumps(observed, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
        newline="\n",
    )
    print(f"Recorded {len(observed['cases'])} cases using NCalc {observed['oracle']['ncalc']}")


if __name__ == "__main__":
    main()
