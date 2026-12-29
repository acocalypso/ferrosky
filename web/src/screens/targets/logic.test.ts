// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { afterEach, describe, expect, it, vi } from "vitest";
import {
  altAz,
  asks,
  bestTime,
  chartSpan,
  clock,
  debounced,
  fieldDiffers,
  horizonAt,
  hourTicks,
  isPicture,
  levelAt,
  nightOver,
  parseDec,
  parsePair,
  parseRa,
  separationDeg,
  shades,
  slewRefusal,
  zonesDiffer,
  type Night,
  type SlewState,
} from "./logic";

describe("coordinates", () => {
  it("reads sexagesimal and decimal right ascension in hours", () => {
    const m42 = (5 + 35 / 60 + 17.3 / 3600) * 15;
    for (const text of ["05 35 17.3", "5h35m17.3s", "05:35:17,3", "5h 35m 17,3s"]) {
      expect(parseRa(text), text).toBeCloseTo(m42, 8);
    }
    expect(parseRa("5,588")).toBeCloseTo(83.82, 8);
    expect(parseRa("5.588")).toBeCloseTo(83.82, 8);
    expect(parseRa("0")).toBe(0);
  });

  it("reads right ascension in degrees by unit or sign", () => {
    expect(parseRa("83.82", "degrees")).toBeCloseTo(83.82, 8);
    expect(parseRa("83,82°")).toBeCloseTo(83.82, 8);
    expect(parseRa("83° 49' 12\"")).toBeCloseTo(83.82, 8);
    expect(parseRa("5h", "degrees")).toBe(75);
  });

  it("refuses what is not a right ascension", () => {
    for (const text of ["", "24 00 00", "-1", "5 60", "5 10 60", "5.5 10", "1 2 3 4", "abc", "5e1"]) {
      expect(parseRa(text), text).toBeNull();
    }
    expect(parseRa("360", "degrees")).toBeNull();
  });

  it("keeps the sign of -0 degrees", () => {
    expect(parseDec("-0 30")).toBe(-0.5);
    expect(parseDec("−00° 30′")).toBe(-0.5);
    expect(parseDec("-00 00 36")).toBeCloseTo(-0.01, 10);
    expect(parseDec("+0 30")).toBe(0.5);
    expect(Object.is(parseDec("-0"), 0)).toBe(true);
  });

  it("reads declinations and checks the range", () => {
    expect(parseDec("-05 23 28")).toBeCloseTo(-5.391111, 5);
    expect(parseDec("+41,269")).toBe(41.269);
    expect(parseDec("-90")).toBe(-90);
    for (const text of ["90 00 01", "-91", "5h", "", "--5"]) expect(parseDec(text), text).toBeNull();
  });

  it("finds a coordinate pair in the search text but not a name", () => {
    const pair = parsePair("05 35 17 -05 23 28");
    expect(pair?.raDeg).toBeCloseTo(83.8208, 3);
    expect(pair?.decDeg).toBeCloseTo(-5.3911, 3);
    expect(parsePair("0h42m44s +41°16′09″")?.decDeg).toBeCloseTo(41.269, 2);
    expect(parsePair("5:35:17, -0 30")?.decDeg).toBe(-0.5);
    for (const text of ["M 42", "NGC 7000", "Sh2-101", "Abell-31", "PK 111-11.1", "C/2023 A3", "2 -3"]) {
      expect(parsePair(text), text).toBeNull();
    }
  });
});

const site = { latitudeDeg: 48, longitudeDeg: 0, horizon: [] };

describe("sky position", () => {
  it("puts the pole at the latitude", () => {
    const pole = altAz({ raDeg: 0, decDeg: 90 }, site, Date.parse("2026-12-22T00:00:00Z"));
    expect(pole.altitudeDeg).toBeCloseTo(48, 6);
  });

  it("interpolates the horizon around north", () => {
    const points = [
      { azimuthDeg: 350, altitudeDeg: 10 },
      { azimuthDeg: 10, altitudeDeg: 30 },
    ];
    expect(horizonAt(points, 0)).toBeCloseTo(20);
    expect(horizonAt(points, 180)).toBeCloseTo(20);
    expect(horizonAt([], 5)).toBe(0);
  });

  it("reads a horizon that closes the circle at 360 and is not in order", () => {
    const points = [
      { azimuthDeg: 270, altitudeDeg: 33 },
      { azimuthDeg: 269, altitudeDeg: 27 },
      { azimuthDeg: 360, altitudeDeg: 13 },
      { azimuthDeg: 0, altitudeDeg: 10 },
    ];
    expect(horizonAt(points, 269.5)).toBeCloseTo(30);
    expect(horizonAt(points, 315)).toBeCloseTo(23);
    expect(horizonAt(points, 0)).toBeCloseTo(10);
    expect(horizonAt([{ azimuthDeg: 0, altitudeDeg: 10 }, { azimuthDeg: 360, altitudeDeg: 20 }], 180)).toBeCloseTo(15);
  });

  it("measures separations", () => {
    expect(separationDeg({ raDeg: 359, decDeg: 0 }, { raDeg: 1, decDeg: 0 })).toBeCloseTo(2);
  });
});

const night: Night = {
  at: "2026-12-21T20:00:00Z",
  windowStart: "2026-12-21T11:00:00Z",
  windowEnd: "2026-12-22T11:00:00Z",
  sunHorizon: { falling: ["2026-12-21T15:30:00Z"], rising: ["2026-12-22T07:00:00Z"] },
  civil: { falling: ["2026-12-21T16:00:00Z"], rising: ["2026-12-22T06:25:00Z"] },
  nautical: { falling: ["2026-12-21T16:40:00Z"], rising: ["2026-12-22T05:45:00Z"] },
  astronomical: { falling: ["2026-12-21T17:20:00Z"], rising: ["2026-12-22T05:05:00Z"] },
  darkWindows: [{ start: "2026-12-21T17:20:00Z", end: "2026-12-22T05:05:00Z" }],
  moon: { altitudeDeg: 0, azimuthDeg: 0, illuminationFraction: 0.5, horizon: { rising: [], falling: [] } },
};

describe("chart data around midnight", () => {
  const curve = Array.from({ length: 49 }, (_, i) => {
    const ms = Date.parse(night.windowStart) + i * 1_800_000;
    return { at: new Date(ms).toISOString(), ...altAz({ raDeg: 90, decDeg: 20 }, site, ms), horizonDeg: 0 };
  });

  it("covers the day change without a jump", () => {
    expect(curve).toHaveLength(49);
    expect(curve.at(-1)?.at).toBe("2026-12-22T11:00:00.000Z");
    const before = levelAt(curve, Date.parse("2026-12-21T23:59:00Z"))?.altitudeDeg ?? NaN;
    const after = levelAt(curve, Date.parse("2026-12-22T00:01:00Z"))?.altitudeDeg ?? NaN;
    expect(Math.abs(after - before)).toBeLessThan(1);
    expect(levelAt(curve, Date.parse("2026-12-22T11:01:00Z"))).toBeNull();
    // The screen's clock is a little older than a forecast just asked for.
    const start = Date.parse(night.windowStart);
    expect(levelAt(curve, start - 30_000)?.altitudeDeg).toBe(curve[0]?.altitudeDeg);
    expect(levelAt(curve, start - 3_600_000)).toBeNull();
  });

  it("spans sunset to sunrise on the next day", () => {
    expect(chartSpan(night)).toEqual({
      start: Date.parse("2026-12-21T14:30:00Z"),
      end: Date.parse("2026-12-22T08:00:00Z"),
    });
    const polar = { ...night, sunHorizon: { rising: [], falling: [] } };
    expect(chartSpan(polar).start).toBe(Date.parse(night.windowStart));
  });

  it("shades the night, also when the sun is already down at the start", () => {
    expect(shades(night).at(-1)).toEqual({
      start: Date.parse("2026-12-21T17:20:00Z"),
      end: Date.parse("2026-12-22T05:05:00Z"),
    });
    const down = { ...night, sunHorizon: { falling: [], rising: ["2026-12-21T13:00:00Z"] } };
    expect(shades(down)[0]?.start).toBe(Date.parse(night.windowStart));
  });

  it("finds the best time near the transit", () => {
    const best = bestTime(curve, night) ?? NaN;
    // Right ascension 6 h culminates around local midnight at the winter solstice.
    expect(Math.abs(best - Date.parse("2026-12-22T00:00:00Z"))).toBeLessThan(20 * 60_000);
  });

  it("knows when the night is over", () => {
    expect(nightOver(night, Date.parse("2026-12-22T06:59:00Z"))).toBe(false);
    expect(nightOver(night, Date.parse("2026-12-22T07:01:00Z"))).toBe(true);
  });

  it("labels hours of the site's zone, across midnight and half hour zones", () => {
    const span = { start: Date.parse("2026-12-21T21:10:00Z"), end: Date.parse("2026-12-22T02:00:00Z") };
    expect(hourTicks(span, "Europe/Berlin", 2).map((t) => clock(t, "Europe/Berlin", "de"))).toEqual([
      "00:00",
      "02:00",
    ]);
    expect(hourTicks(span, "Asia/Kolkata", 2).map((t) => clock(t, "Asia/Kolkata", "de"))).toEqual([
      "04:00",
      "06:00",
    ]);
    expect(zonesDiffer("Europe/Berlin", "Europe/Paris", span.start)).toBe(false);
    expect(zonesDiffer("Europe/Berlin", "UTC", span.start)).toBe(true);
    expect(zonesDiffer(null, "UTC", span.start)).toBe(false);
  });
});

describe("refusals", () => {
  const ok: SlewState = {
    online: true,
    control: true,
    connected: true,
    parked: false,
    sequence: false,
    busy: false,
    level: { altitudeDeg: 40, horizonDeg: 10 },
  };
  it("names the first reason", () => {
    expect(slewRefusal(ok)).toBeNull();
    expect(slewRefusal({ ...ok, parked: true, sequence: true })).toBe("parked");
    expect(slewRefusal({ ...ok, sequence: true })).toBe("sequence");
    expect(slewRefusal({ ...ok, level: null })).toBe("unknown");
    expect(slewRefusal({ ...ok, level: { altitudeDeg: -1, horizonDeg: -5 } })).toBe("below");
    expect(slewRefusal({ ...ok, level: { altitudeDeg: 8, horizonDeg: 10 } })).toBe("hidden");
  });
});

describe("search", () => {
  afterEach(() => vi.useRealTimers());

  it("asks only the newest and drops a late older answer", async () => {
    vi.useFakeTimers();
    const answers = new Map<string, (value: string) => void>();
    const done: unknown[] = [];
    const search = debounced<string, string>(
      (q) => new Promise((resolve) => answers.set(q, resolve)),
      (result) => done.push(result),
    );
    search.request("M");
    search.request("M4");
    await vi.advanceTimersByTimeAsync(300);
    expect([...answers.keys()]).toEqual(["M4"]);
    search.request("M42");
    await vi.advanceTimersByTimeAsync(300);
    answers.get("M42")?.("new");
    answers.get("M4")?.("old");
    await vi.advanceTimersByTimeAsync(0);
    expect(done).toEqual([{ value: "new" }]);
  });

  const nothing = { text: "", type: "", maxMagnitude: null, maxSurfaceBrightness: null, constellation: "", tonight: false };
  it("asks nothing for an empty query", () => {
    expect(asks({ ...nothing, text: " " })).toBe(false);
    expect(asks({ ...nothing, type: "Galaxy" })).toBe(true);
    expect(asks({ ...nothing, maxSurfaceBrightness: 22 })).toBe(true);
  });
});

describe("framing from a picture", () => {
  it("knows pictures by their name", () => {
    for (const name of ["a.fits", "B.FIT", "c.fts", "d.fits.fz", "e.xisf"]) expect(isPicture(name)).toBe(true);
    for (const name of ["a.jpg", "fits", "a.fits.txt"]) expect(isPicture(name)).toBe(false);
  });

  it("speaks up only for a clearly different field", () => {
    const own = { widthDeg: 2, heightDeg: 1 };
    expect(fieldDiffers({ widthDeg: 1.9, heightDeg: 0.95 }, own)).toBe(false);
    expect(fieldDiffers({ widthDeg: 1, heightDeg: 2 }, own)).toBe(true);
    expect(fieldDiffers({ widthDeg: 2, heightDeg: 1.2 }, own)).toBe(true);
  });
});
