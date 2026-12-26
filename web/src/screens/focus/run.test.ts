// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import { applyEvent, emptyRun, plot } from "./run";

const point = (index: number, position: number, value: number) => ({
  runId: "r",
  point: { position, value },
  step: { index, position, value },
});

describe("run", () => {
  it("collects points once, also when the replay and a live event overlap", () => {
    let run = applyEvent(emptyRun("r"), "autofocus.point", point(0, 100, 3));
    expect(applyEvent(run, "autofocus.point", point(0, 100, 3))).toBe(run);
    run = applyEvent(run, "autofocus.point", point(1, 200, 2));
    expect(run.points.map((p) => p.position)).toEqual([100, 200]);
    run = applyEvent(run, "autofocus.fit", {
      runId: "r",
      fit: { position: 180, value: 1.5, rSquared: 0.9 },
      curve: { samples: [[100, 3]] },
    });
    expect(run.fit?.position).toBe(180);
    expect(run.curve).toEqual([[100, 3]]);
  });

  it("scales into the box, also with a single point", () => {
    expect(plot(emptyRun("r"), 300, 200)).toBeNull();
    const one = plot(applyEvent(emptyRun("r"), "autofocus.point", point(0, 100, 3)), 300, 200);
    expect(one?.x(100)).toBe(166);
    expect(Number.isFinite(one?.y(3))).toBe(true);
  });
});
