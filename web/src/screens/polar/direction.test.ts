// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { altitudeMove, azimuthMove } from "./direction";

// The cases of `azimuth_move` and `altitude_move` in bins/ferrosky-gui/src/polar/tppa_view.rs.
describe("azimuth", () => {
  it.each([
    [1, true, "left", "west"],
    [1, false, "left", "east"],
    [-1, true, "right", "east"],
    [-1, false, "right", "west"],
  ])("error %s, northern %s: %s (%s)", (error, northern, arrow, compass) => {
    expect(azimuthMove(error as number, northern as boolean)).toEqual({ arrow, compass });
  });
});

describe("altitude", () => {
  it.each([
    [1, true, "down"],
    [1, false, "up"],
    [-1, true, "up"],
    [-1, false, "down"],
  ])("error %s, northern %s: %s", (error, northern, arrow) => {
    expect(altitudeMove(error as number, northern as boolean)).toEqual({ arrow });
  });

  it("asks for nothing on target or without a number", () => {
    for (const value of [0, 0.04, -0.04, Number.NaN]) {
      expect(altitudeMove(value, true)).toBeNull();
      expect(azimuthMove(value, true)).toBeNull();
    }
  });
});
