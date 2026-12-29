// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, describe, expect, it } from "vitest";
import { DASH, formatBytes, formatDateTime, formatDec, formatDuration, formatNumber, formatRa, formatTime } from "./format";
import { setLocale } from "./i18n.svelte";

afterEach(() => setLocale("en"));

describe("format", () => {
  it("returns a dash for missing values", () => {
    for (const f of [formatNumber, formatRa, formatDec, formatDuration, formatBytes]) {
      expect(f(null)).toBe(DASH);
      expect(f(undefined)).toBe(DASH);
      expect(f(Number.NaN)).toBe(DASH);
    }
    expect(formatTime(null)).toBe(DASH);
    expect(formatDateTime("nonsense")).toBe(DASH);
  });

  it("carries RA and Dec instead of printing 60", () => {
    expect(formatRa(83.822083)).toBe("05h 35m 17.3s");
    expect(formatRa(59.99 / 240)).toBe("00h 01m 00.0s");
    expect(formatRa(359.99999)).toBe("00h 00m 00.0s");
    expect(formatRa(-15)).toBe("23h 00m 00.0s");
    expect(formatDec(-5.391111)).toBe("-05° 23′ 28″");
    expect(formatDec(10 + 59.9999 / 60)).toBe("+11° 00′ 00″");
    expect(formatDec(-0.00001)).toBe("+00° 00′ 00″");
  });

  it("follows the locale and time zone", async () => {
    expect(formatNumber(1.5, 2)).toBe("1.50");
    expect(formatNumber(-0.04, 1)).toBe("0.0");
    expect(formatNumber(-0.05, 2)).toBe("-0.05");
    await setLocale("de");
    expect(formatNumber(1.5, 2)).toBe("1,50");
    expect(formatTime("2026-12-22T12:00:00Z", "Europe/Berlin")).toBe("13:00:00");
    expect(formatTime("2026-12-22T12:00:00Z", "No/Zone")).not.toBe(DASH);
  });

  it("formats durations and bytes", () => {
    expect(formatDuration(0.5)).toBe("0.5 s");
    expect(formatDuration(59.7)).toBe("1 min 00 s");
    expect(formatDuration(185)).toBe("3 min 05 s");
    expect(formatDuration(3599.6)).toBe("1 h 00 min");
    expect(formatDuration(7620)).toBe("2 h 07 min");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1024 * 1024 - 1)).toBe("1 MiB");
  });
});
