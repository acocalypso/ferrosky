// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { expect, test } from "vitest";
import { knobPatch, learn, turnsLeft } from "./knobs";

test("a turn is learned from the error before and after it", () => {
  expect(learn("azimuth", 40, 10, 1, true)).toEqual({ arcminPerTurn: 30, clockwise: "left" });
  expect(learn("azimuth", 40, 100, 2, false)).toEqual({ arcminPerTurn: 30, clockwise: "right" });
  expect(learn("altitude", 5, -15, 1, true)).toEqual({ arcminPerTurn: 20, clockwise: "down" });
  expect(learn("altitude", 5, -15, 1, false)).toEqual({ arcminPerTurn: 20, clockwise: "up" });
  expect(learn("altitude", 5, 15, 1, true)).toEqual({ arcminPerTurn: 10, clockwise: "up" });
  expect(learn("azimuth", 5, 6, 1, true)).toBeNull();
  expect(learn("azimuth", 5, 60, 0, true)).toBeNull();
  expect(learn("azimuth", 5, Number.NaN, 1, true)).toBeNull();
});

test("the patch names the settings of the axis", () => {
  expect(knobPatch("altitude", { arcminPerTurn: 20, clockwise: "up" })).toEqual({
    telescope: { altitudeKnobArcminPerTurn: 20, altitudeKnobClockwise: "up" },
  });
});

test("nothing to turn below a fiftieth of a turn", () => {
  expect(turnsLeft(-1.25)).toEqual({ amount: 1.25, clockwise: false });
  expect(turnsLeft(0.01)).toBeNull();
  expect(turnsLeft(undefined)).toBeNull();
});
