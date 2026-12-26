// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { clockSkew, skewText } from "./clock";

describe("clock of the daemon", () => {
  const at = Date.parse("2026-12-22T18:00:00Z");

  it("ignores small differences and the time on the way", () => {
    expect(clockSkew("2026-12-22T18:00:30Z", at, at)).toBe(0);
    expect(clockSkew("2026-12-22T18:00:59Z", at - 4000, at + 4000)).toBe(0);
  });

  it("reports a clock that is behind in days", () => {
    const skew = clockSkew("2026-12-12T18:00:00Z", at, at);
    expect(skew).toBe(-864_000);
    const names = (key: string, { n }: { n: number }) => `${n} ${key}`;
    expect(skewText(skew, names)).toBe("10 shell.skewDays");
    expect(skewText(7200, names)).toBe("2 shell.skewHours");
    expect(skewText(-300, names)).toBe("5 shell.skewMinutes");
  });
});
