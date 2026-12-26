// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { EMPTY, apply, staleness, stepsOf, type Measurement, type Session, type View } from "./model";

const start: View = { ...EMPTY, session: { id: "s", status: "running", step: "adjusting" } as Session };
const measurement = (sampleIndex: number, status: Measurement["status"] = "valid"): Measurement =>
  ({
    sampleIndex,
    status,
    azimuthErrorArcmin: status === "valid" ? 3 : null,
    altitudeErrorArcmin: status === "valid" ? -2 : null,
    totalErrorArcmin: status === "valid" ? 3.6 : null,
  }) as Measurement;

describe("staleness", () => {
  const one = apply(start, "polar.measurement", measurement(1), 1000);

  it("waits for the first measurement", () => {
    expect(staleness(start, 1000, true)).toBe("waiting");
    expect(staleness(one, 2000, true)).toBeNull();
  });

  it("marks old data, scaled by the measuring rhythm", () => {
    expect(staleness(one, 14_000, true)).toBe("old");
    const slow = apply(one, "polar.measurement", measurement(2), 11_000);
    expect(staleness(slow, 35_000, true)).toBeNull();
    expect(staleness(slow, 45_000, true)).toBe("old");
  });

  it("keeps the last good values after a failed solve and says so", () => {
    const failed = apply(one, "polar.measurement", measurement(2, "captureFailed"), 2000);
    expect(failed.good?.m.sampleIndex).toBe(1);
    expect(staleness(failed, 2000, true)).toBe("failed");
    expect(staleness(apply(one, "polar.measurement", measurement(2, "unstable"), 2000), 2000, true)).toBe("unstable");
  });

  it("is stale while paused or offline", () => {
    const paused = apply(one, "polar.progress", { sessionId: "s", status: "paused" }, 1000);
    expect(paused.session?.status).toBe("paused");
    expect(staleness(paused, 1000, true)).toBe("paused");
    expect(staleness(one, 1000, false)).toBe("offline");
  });

  it("ignores a sample it already has", () => {
    expect(apply(one, "polar.measurement", measurement(1), 9000)).toBe(one);
  });

  it("corrects the browser clock with the daemon's", () => {
    expect(staleness({ ...one, skewMs: -60_000 }, 62_000, true)).toBeNull();
  });
});

describe("stepsOf", () => {
  it("leaves out the third point at the pole", () => {
    expect(stepsOf({ method: "pole" } as Session)).toEqual(["measuring1", "measuring2", "adjusting"]);
    expect(stepsOf({ method: "threePoint" } as Session)).toHaveLength(4);
    expect(stepsOf(null)).toHaveLength(4);
  });
});
