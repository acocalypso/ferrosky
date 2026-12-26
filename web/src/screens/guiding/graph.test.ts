// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { MAX_STEPS, append, series, starPixels, yRange, type Step } from "./graph";

const step = (seq: number, second: number, ra = 0.5): Step =>
  ({
    seq,
    at: new Date(second * 1000).toISOString(),
    raDistanceRaw: ra,
    decDistanceRaw: -ra,
    raArcsec: ra * 3,
    decArcsec: -ra * 3,
  }) as Step;

describe("buffer", () => {
  it("ignores known steps and stays bounded", () => {
    let steps: readonly Step[] = [step(1, 1)];
    expect(append(steps, step(1, 1))).toBe(steps);
    for (let i = 2; i <= MAX_STEPS + 50; i += 1) steps = append(steps, step(i, i));
    expect(steps).toHaveLength(MAX_STEPS);
    expect(steps.at(-1)?.seq).toBe(MAX_STEPS + 50);
  });
});

describe("series", () => {
  const steps = [step(1, 10), step(2, 12), step(3, 14), step(4, 60), step(5, 62)];

  it("breaks the line across a pause", () => {
    const data = series(steps, "arcsec", 0);
    expect(data.x).toEqual([10, 12, 14, 37, 60, 62]);
    expect(data.ra).toEqual([1.5, 1.5, 1.5, null, 1.5, 1.5]);
  });

  it("limits the time range and uses pixels on request", () => {
    expect(series(steps, "px", 5)).toEqual({ x: [60, 62], ra: [0.5, 0.5], dec: [-0.5, -0.5] });
  });

  it("chooses a symmetric range", () => {
    expect(yRange(series(steps, "arcsec", 0), 0)).toEqual([-2, 2]);
    expect(yRange(series(steps, "arcsec", 0), 8)).toEqual([-8, 8]);
    expect(yRange(series([], "arcsec", 0), 0)).toEqual([-0.5, 0.5]);
  });
});

describe("star crop", () => {
  it("reads little endian 16 bit pixels", () => {
    const buffer = new ArrayBuffer(8);
    const view = new DataView(buffer);
    [100, 200, 300, 500].forEach((v, i) => view.setUint16(i * 2, v, true));
    expect(starPixels(buffer)).toEqual({ side: 2, grey: Uint8Array.from([0, 128, 180, 255]) });
    expect(starPixels(new ArrayBuffer(6))).toBeNull();
  });
});
