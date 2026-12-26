// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it, vi } from "vitest";
import { connectAll, pending, type SlotChoice } from "./connect";
import { guiderSource, pathOf, rateAvailable, rateDegS } from "./kinds";

const slots: SlotChoice[] = [
  { kind: "camera", deviceId: "sim:camera", connected: false },
  { kind: "mount", deviceId: "sim:mount", connected: false },
  { kind: "focuser", deviceId: "sim:focuser", connected: true },
  { kind: "dome", deviceId: null, connected: false },
  { kind: "filterWheel", deviceId: "sim:fw", connected: false },
];

describe("connect all", () => {
  it("takes chosen, unconnected slots in dependency order", () => {
    expect(pending(slots).map((s) => s.kind)).toEqual(["mount", "filterWheel", "camera"]);
  });

  it("goes on after a failure and reports every device", async () => {
    const progress = vi.fn();
    const results = await connectAll(
      slots,
      async (slot) => {
        if (slot.kind === "mount") throw new Error("no mount");
      },
      progress,
    );
    expect(results.map((r) => [r.kind, r.error === null])).toEqual([
      ["mount", false],
      ["filterWheel", true],
      ["camera", true],
    ]);
  });

  it("stops between devices when cancelled", async () => {
    let cancelled = false;
    const results = await connectAll(
      slots,
      async () => {
        cancelled = true;
      },
      () => {},
      () => cancelled,
    );
    expect(results).toHaveLength(1);
  });
});

describe("conversions", () => {
  it("maps kinds to URL segments and guider ids to sources", () => {
    expect(pathOf("guideCamera")).toBe("guide-camera");
    expect(pathOf("mount")).toBe("mount");
    expect(guiderSource("guider:phd2")).toBe("phd2");
    expect(guiderSource("sim:camera")).toBeNull();
  });

  it("limits the jog rate to what the mount reports", () => {
    expect(rateDegS(16, 3)).toBeCloseTo(0.066848);
    expect(rateDegS(64, 0.1)).toBe(0.1);
    expect(rateDegS(null, 3)).toBe(3);
    expect(rateAvailable(64, 0.1)).toBe(false);
    expect(rateAvailable(null, 0.1)).toBe(true);
  });
});
