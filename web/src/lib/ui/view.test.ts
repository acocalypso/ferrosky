// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { fitView, MAX_SCALE, minScale, zoomAt } from "./view";

const image = { width: 2000, height: 1000 };
const frame = { width: 500, height: 500 };

describe("view", () => {
  it("fits and centres the whole image", () => {
    expect(fitView(image, frame)).toEqual({ scale: 0.25, x: 0, y: 125 });
  });

  it("keeps the image point under the pointer while zooming", () => {
    const before = fitView(image, frame);
    const after = zoomAt(before, 1, 100, 250, image, frame);
    expect((100 - after.x) / after.scale).toBeCloseTo((100 - before.x) / before.scale);
    expect((250 - after.y) / after.scale).toBeCloseTo((250 - before.y) / before.scale);
  });

  it("limits the scale", () => {
    const view = fitView(image, frame);
    expect(zoomAt(view, 1000, 0, 0, image, frame).scale).toBe(MAX_SCALE);
    expect(zoomAt(view, 0, 0, 0, image, frame).scale).toBe(minScale(image, frame));
  });
});
