// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import type { Measurement } from "./model";
import { angle, place, radius } from "./target";

const at = (azimuthErrorArcmin: number, altitudeErrorArcmin: number, northern = true) =>
  place({ azimuthErrorArcmin, altitudeErrorArcmin, northern } as Measurement);

describe("polar target", () => {
  it("spaces the rings evenly and keeps far points at the edge", () => {
    expect([0, 1, 5, 15, 60, 300].map(radius)).toEqual([0, 0.25, 0.5, 0.75, 1, 1]);
    expect(radius(3)).toBeCloseTo(0.375);
  });

  it("puts the point opposite to the arrows", () => {
    // North: positive azimuth asks for left, positive altitude for down.
    const north = at(3, 4)!;
    expect(north.x).toBeCloseTo(0.3);
    expect(north.y).toBeCloseTo(-0.4);
    // South: positive altitude asks for up.
    expect(at(3, 4, false)!.y).toBeCloseTo(0.4);
    expect(at(-3, 4)!.x).toBeCloseTo(-0.3);
    expect(at(0, 0)).toEqual({ x: 0, y: 0 });
  });

  it("writes angles in the unit that fits", () => {
    expect([0.43, -2.333, 1, 25.2, 59.999, 72, undefined].map(angle)).toEqual([
      "26″",
      "2′ 20″",
      "1′",
      "25′ 12″",
      "1°",
      "1° 12′",
      "—",
    ]);
  });
});
