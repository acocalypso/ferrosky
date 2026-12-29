// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { side, spanTooSmall } from "./tilt";

describe("tilt of the mount", () => {
  it("names the direction", () => {
    expect([0, 359, 22, 23, 146.3, 180, 270, 337].map(side)).toEqual(["North", "North", "North", "NorthEast", "SouthEast", "South", "West", "NorthWest"]);
  });
  it("measures a range clockwise", () => {
    expect([spanTooSmall(100, 130), spanTooSmall(350, 20), spanTooSmall(130, 130)]).toEqual([true, true, true]);
    expect([spanTooSmall(320, 80), spanTooSmall(130, 100), spanTooSmall(0, 360)]).toEqual([false, false, false]);
  });
});
