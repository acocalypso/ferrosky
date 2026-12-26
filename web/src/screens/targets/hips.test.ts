// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { direction, locate, orderFor, sampling, tilePath, type Cutout } from "./hips";

describe("survey cut-out", () => {
  // The astropy vectors of crates/hips/src/tests.rs.
  it("addresses tiles and pixels like the daemon's renderer", () => {
    for (const [ra, dec, index, column, row] of [
      [12.3, -17.2, 263, 0, 1],
      [123.4, 56.7, 114, 3, 1],
      [359.999, -20, 259, 3, 3],
      [217.42, -13.81, 699, 0, 3],
      [83.82, -5.39, 334, 3, 3],
    ] as const) {
      expect(locate(ra, dec, 3, 4)).toEqual({ index, column, row });
    }
  });

  const cutout: Cutout = { width: 40, height: 30, fovDeg: 2, raDeg: 83.82, decDeg: -5.39 };

  it("has north up and east left", () => {
    expect(direction(cutout, 20, 15).raDeg).toBeCloseTo(83.82, 6);
    expect(direction(cutout, 20, 0).decDeg).toBeGreaterThan(-5.39);
    expect(direction(cutout, 0, 15).raDeg).toBeGreaterThan(83.82);
    expect(direction(cutout, 0, 15).decDeg).toBeCloseTo(-5.39, 1);
  });

  it("samples few tiles at a fitting order", () => {
    const order = orderFor({ ...cutout, width: 640 }, 512, 9);
    expect(order).toBe(6);
    const plan = sampling(cutout, 3, 512);
    expect(plan.tiles.length).toBeLessThanOrEqual(4);
    expect(plan.tile).toHaveLength(1200);
    expect(tilePath("dss2-color", 3, 334)).toBe("/surveys/dss2-color/tiles/3/0/334.jpg");
    expect(tilePath("dss2-color", 9, 123456)).toBe("/surveys/dss2-color/tiles/9/120000/123456.jpg");
  });
});
