// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it } from "vitest";
import type { Schemas } from "$core/api";
import { separationDeg, type Night } from "../targets/logic";
import {
  always,
  autoStarLimit,
  bestTonight,
  cameraPoint,
  facets,
  findNode,
  fromWallClock,
  lineFigures,
  mosaicSize,
  outline,
  panels,
  pixelCap,
  readTarget,
  retarget,
  toggled,
  wallClock,
  wantedFov,
  type DeepSky,
} from "./logic";

describe("map", () => {
  it("caps the pixels of large and sharp screens", () => {
    expect(pixelCap(390, 700)).toBe(2);
    expect(pixelCap(1900, 1000)).toBeCloseTo(1.17, 2);
    expect(pixelCap(4000, 3000)).toBe(1);
    expect(pixelCap(0, 0)).toBe(2);
  });

  it("zooms only when the object does not show well", () => {
    expect(wantedFov(178, 5, 60)).toBe(10);
    expect(wantedFov(178, 5, 12)).toBeNull();
    // Larger than the view.
    expect(wantedFov(178, null, 2)).toBeCloseTo(8.9);
    expect(wantedFov(null, null, 60)).toBe(0.5);
  });

  it("draws fewer stars in a wide view", () => {
    expect(autoStarLimit(100)).toBeLessThan(autoStarLimit(60));
    expect(autoStarLimit(60)).toBeLessThan(autoStarLimit(20));
  });
});

describe("filters", () => {
  it("counts values, the most frequent first", () => {
    expect(facets([["a"], ["b", "a"], ["b"], ["b"]], (keys) => keys, (_, key) => key.toUpperCase())).toEqual([
      { key: "b", count: 3, name: "B" },
      { key: "a", count: 2, name: "A" },
    ]);
  });

  it("is `null` again when everything is chosen", () => {
    const all = ["a", "b", "c"];
    const without = toggled(null, all, "b");
    expect(without).toEqual(["a", "c"]);
    expect(toggled(without, all, "b")).toBeNull();
    expect(toggled(["a"], all, "a")).toEqual([]);
  });
});

describe("framing", () => {
  const center = { raDeg: 0.5, decDeg: 40 };

  it("counts the camera angle north through east", () => {
    // At 0 degrees the top points north and the right edge west.
    const top = cameraPoint(center, 0, 0, 1);
    expect(top.decDeg).toBeGreaterThan(40.9);
    expect(top.raDeg).toBeCloseTo(0.5, 6);
    const right = cameraPoint(center, 0, 1, 0);
    expect(right.raDeg).toBeGreaterThan(359);
    // At 90 degrees the top points east.
    const turned = cameraPoint(center, 90, 0, 1);
    expect(turned.raDeg).toBeGreaterThan(1.7);
    expect(turned.decDeg).toBeCloseTo(40, 1);
  });

  it("works at the pole", () => {
    const points = outline({ raDeg: 0, decDeg: 90 }, { widthDeg: 2, heightDeg: 2 }, 0, 1);
    for (const point of points) expect(90 - point.decDeg).toBeCloseTo(Math.SQRT2, 2);
  });

  it("outlines the field with its true size", () => {
    const [topLeft, topRight, , bottomLeft] = outline(center, { widthDeg: 3, heightDeg: 2 }, 33, 1);
    const middleTop = cameraPoint(center, 33, 0, (2 * Math.tan(Math.PI / 180) * 180) / Math.PI / 2);
    expect(separationDeg(center, middleTop)).toBeCloseTo(1, 6);
    expect(separationDeg(topLeft!, topRight!)).toBeCloseTo(3, 2);
    expect(separationDeg(topLeft!, bottomLeft!)).toBeCloseTo(2, 2);
    expect(outline(center, { widthDeg: 3, heightDeg: 2 }, 0)).toHaveLength(16);
  });

  it("lays panels out in rows from the top left", () => {
    const shape = { columns: 3, rows: 2, overlap: 0.2 };
    const all = panels(center, { widthDeg: 2, heightDeg: 1 }, 0, shape);
    expect(all).toHaveLength(6);
    expect(separationDeg(all[0]!, all[1]!)).toBeCloseTo(1.6, 2);
    expect(separationDeg(all[0]!, all[3]!)).toBeCloseTo(0.8, 2);
    expect(all[0]!.decDeg).toBeGreaterThan(all[3]!.decDeg);
    expect(all[0]!.raDeg).toBeGreaterThan(center.raDeg);
    expect(mosaicSize({ widthDeg: 2, heightDeg: 1 }, shape)).toEqual({ widthDeg: 5.2, heightDeg: 1.8 });
    const [only] = panels(center, { widthDeg: 2, heightDeg: 1 }, 45, { columns: 1, rows: 1, overlap: 0.2 });
    expect(separationDeg(only!, center)).toBeLessThan(1e-9);
  });
});

describe("site time", () => {
  it("goes there and back, also around a clock change", () => {
    const zone = "Europe/Berlin";
    const winter = Date.parse("2026-12-26T20:30:00Z");
    expect(wallClock(winter, zone)).toEqual({ date: "2026-12-26", time: "21:30" });
    for (const at of ["2026-12-26T20:30:00Z", "2026-07-01T23:15:00Z", "2026-03-29T00:59:00Z", "2026-03-29T01:01:00Z"]) {
      const ms = Date.parse(at);
      const { date, time } = wallClock(ms, zone);
      expect(fromWallClock(date, time, zone)).toBe(ms);
    }
  });

  it("refuses what is no time and survives an unknown zone", () => {
    expect(fromWallClock("", "21:30", "Europe/Berlin")).toBeNull();
    expect(() => wallClock(0, "Nowhere/Land")).not.toThrow();
  });
});

describe("always", () => {
  const forecast = (altitudes: number[], extra = {}) =>
    ({ curve: altitudes.map((altitudeDeg) => ({ altitudeDeg, horizonDeg: 0 })), ...extra }) as unknown as Schemas["CatalogVisibility"];
  it("tells circumpolar from never rising", () => {
    expect(always(forecast([10, 40]))).toBe("circumpolar");
    expect(always(forecast([-10, -40]))).toBe("never");
    expect(always(forecast([-10, 40]))).toBeNull();
    expect(always(forecast([10], { set: "2026-12-26T20:00:00Z" }))).toBeNull();
    expect(always(forecast([]))).toBeNull();
  });
});

describe("tonight", () => {
  const site = { latitudeDeg: 48, longitudeDeg: 11, horizon: [] };
  const night = (dark: boolean, nautical = true) =>
    ({
      darkWindows: dark ? [{ start: "2026-12-26T17:00:00Z", end: "2026-12-27T05:00:00Z" }] : [],
      nautical: nautical ? { falling: ["2026-12-26T16:30:00Z"], rising: ["2026-12-26T05:30:00Z", "2026-12-27T05:30:00Z"] } : { falling: [], rising: [] },
    }) as unknown as Night;
  const object = (id: string, raDeg: number, decDeg: number, extra: Partial<DeepSky> = {}): DeepSky => ({
    id, name: id, type: "Galaxy", raDeg, decDeg, ...extra,
  });
  const M31 = object("M31", 10.68, 41.27, { name: "Andromeda Galaxy", mag: 3.4, catalogueGroups: ["messier"], shape: { majorArcmin: 178 } });
  const M42 = object("M42", 83.8, -5.4, { name: "Orion Nebula", mag: 4, catalogueGroups: ["messier"], shape: { majorArcmin: 85 } });
  const faint = object("NGC1", 1.8, 27.7, { mag: 13 });
  const southern = object("NGC104", 6, -72, { name: "47 Tuc", mag: 4, shape: { majorArcmin: 50 } });

  it("lists known objects that stand high, the best first", () => {
    const result = bestTonight([faint, M42, southern, M31], night(true), site);
    expect(result.state === "ok" && result.items.map((b) => b.object.id)).toEqual(["M31", "M42"]);
    expect(result.state === "ok" && result.items[0]!.altitudeDeg).toBeGreaterThan(75);
    expect(result).toMatchObject({ twilight: false });
  });

  it("falls back to nautical darkness and says when there is none", () => {
    expect(bestTonight([M31], night(false), site)).toMatchObject({ state: "ok", twilight: true });
    expect(bestTonight([M31], night(false, false), site)).toEqual({ state: "bright" });
    expect(bestTonight([southern, faint], night(true), site)).toEqual({ state: "low" });
  });

  it("respects the horizon of the site", () => {
    const walled = { ...site, horizon: [{ azimuthDeg: 0, altitudeDeg: 85 }, { azimuthDeg: 180, altitudeDeg: 85 }] };
    expect(bestTonight([M42], night(true), walled)).toEqual({ state: "low" });
  });
});

describe("constellation lines", () => {
  it("reads figures and skips the rest", () => {
    const lines = lineFigures([{ iau: "Ori", name: "Orion", lines: [[1, 2]], vertices: { 1: [0, 0], 2: [1, 1] } }, { id: "x" }]);
    expect(lines.constellations).toEqual([{ iau: "Ori", name: "Orion", lines: [[1, 2]] }]);
    expect(Object.keys(lines.vertices)).toEqual(["1", "2"]);
  });
});

describe("sequence target", () => {
  type Node = Schemas["Node"];
  const old = { raDeg: 10, decDeg: 20 };
  const block = (items: unknown[], target: unknown = old) =>
    ({ id: "b", kind: "container.deepSkyObject", params: { name: "Old", target, keep: 1 }, items }) as unknown as Node;
  const goal = { raDeg: 30, decDeg: -5, name: "New" };

  it("reads name, position and angle", () => {
    expect(readTarget(block([{ id: "r", kind: "plateSolve.centerAndRotate", params: { positionAngleDeg: 12 } }]))).toEqual({
      name: "Old", position: old, rotationDeg: 12,
    });
    expect(readTarget(block([], { raDeg: 400, decDeg: 0 }))?.position).toBeNull();
    expect(readTarget({ id: "x", kind: "wait" } as unknown as Node)).toBeNull();
  });

  it("finds a step at any depth", () => {
    const root = { id: "r", kind: "container.root", items: [{ id: "a", kind: "x", items: [{ id: "z", kind: "y" }] }] } as unknown as Node;
    expect(findNode(root, "z")?.kind).toBe("y");
    expect(findNode(root, "none")).toBeNull();
  });

  it("keeps everything but name, place and angle", () => {
    const before = block([
      { id: "c", kind: "plateSolve.center", params: { target: old, x: 1 } },
      { id: "i", kind: "container.deepSkyObject", items: [{ id: "n", kind: "plateSolve.center" }] },
    ]);
    const copy = structuredClone(before);
    const after = retarget(before, goal, 45);
    expect(before).toEqual(copy);
    expect(after.params).toEqual({ name: "New", keep: 1, target: { raDeg: 30, decDeg: -5, epoch: "j2000" } });
    expect(after.items![0]).toMatchObject({ kind: "plateSolve.centerAndRotate", params: { x: 1, positionAngleDeg: 45 } });
    expect(after.items![0]!.params).not.toHaveProperty("target");
    // The target inside is another one.
    expect(after.items![1]!.items![0]!.kind).toBe("plateSolve.center");
  });

  it("leaves a plain centring alone without an angle", () => {
    expect(retarget(block([{ id: "c", kind: "plateSolve.center" }]), goal, null).items![0]!.kind).toBe("plateSolve.center");
  });
});
