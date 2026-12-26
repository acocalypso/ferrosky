// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it, vi } from "vitest";
import type { Schemas } from "$core/api";
import type { Summary } from "./logic";
import { filtersOf, loadNight, nightStart, range, ticks, timeTicks, valueOf } from "./night";
import { marks, type Stars } from "./stars";
import { isWorse, zonePlace, type Zone } from "./tilt";

const picture = (id: string, at: Date, more: Partial<Summary> = {}) =>
  ({ id, capturedAt: at.toISOString(), filter: null, ...more }) as Summary;
const page = (items: Summary[], nextCursor: string | null = null) =>
  ({ items, nextCursor }) as Schemas["Page_ImageSummary"];

describe("night", () => {
  it("starts at the local noon before the picture", () => {
    const noon = new Date(2026, 11, 24, 12);
    expect(nightStart(new Date(2026, 11, 25, 3, 30))).toEqual(noon);
    expect(nightStart(new Date(2026, 11, 24, 22, 0))).toEqual(noon);
    expect(nightStart(noon)).toEqual(noon);
  });

  it("loads pages until the night before, oldest first", async () => {
    const load = vi
      .fn()
      .mockResolvedValueOnce(page([picture("c", new Date(2026, 11, 25, 2))], "next"))
      .mockResolvedValueOnce(
        page([picture("b", new Date(2026, 11, 24, 23)), picture("a", new Date(2026, 11, 24, 4))], "more"),
      );
    expect((await loadNight(load)).map((image) => image.id)).toEqual(["b", "c"]);
    expect(load.mock.calls).toEqual([[undefined], ["next"]]);
    expect(await loadNight(() => Promise.resolve(page([])))).toEqual([]);
  });

  it("reads only values that were measured", () => {
    const image = picture("a", new Date(), { starCount: 0, guidingRmsArcsec: 0.61 });
    expect(valueOf("stars", image)).toBe(0);
    expect(valueOf("guiding", image)).toBe(0.61);
    expect(valueOf("hfr", image)).toBeNull();
    expect(valueOf("background", image)).toBeNull();
  });

  it("keeps the order of the filters", () => {
    const at = new Date();
    const items = ["Ha", null, "Ha", "OIII"].map((filter, n) => picture(String(n), at, { filter }));
    expect(filtersOf(items)).toEqual(["Ha", "", "OIII"]);
  });

  it("puts round numbers and full hours on the axes", () => {
    expect(ticks(1.93, 2.94, 4)).toEqual([2, 2.5]);
    expect(ticks(0.05, 0.42, 4)).toEqual([0.1, 0.2, 0.3, 0.4]);
    expect(ticks(799.52, 801.48, 5).length).toBeGreaterThan(1);
    expect(ticks(5, 5, 4)).toEqual([5]);
    const [low, high] = [new Date(2026, 11, 24, 18, 20), new Date(2026, 11, 25, 5, 10)].map(Number);
    const hours = timeTicks(low!, high!, 6).map((at) => new Date(at));
    expect(hours.length).toBeGreaterThan(2);
    expect(hours.every((at) => at.getMinutes() === 0)).toBe(true);
  });

  it("gives a single value a readable range", () => {
    const [low, high] = range([2.5]);
    expect(low).toBeLessThan(2.5);
    expect(high).toBeGreaterThan(2.5);
    expect(range([0])).toEqual([-1, 1]);
    const [from, to] = range([1.282, 1.287]);
    expect(to - from).toBeCloseTo(0.1287);
  });
});

describe("star marks", () => {
  const star = (xPx: number, yPx: number) => ({ xPx, yPx, hfrPx: 2, fwhmPx: 4, eccentricity: 0.1 });
  const stars = (...found: ReturnType<typeof star>[]): Stars => ({
    widthPx: 1000,
    heightPx: 800,
    starCount: found.length,
    hfrPx: 2,
    stars: found,
  });

  it("turns with the picture", () => {
    expect(marks(stars(star(100, 50)), 1, false)[0]).toMatchObject({ x: 100.5, y: 50.5 });
    expect(marks(stars(star(100, 50)), 1, true)[0]).toMatchObject({ x: 899.5, y: 749.5 });
  });

  it("marks only the brightest stars of a small picture", () => {
    const many = stars(...Array.from({ length: 100 }, (_, n) => star(n * 10, 400)));
    expect(marks(many, 0.2, false)).toHaveLength(36);
    expect(marks(many, 1, false)).toHaveLength(100);
  });

  it("stays visible when small and leaves out numbers without room", () => {
    const found = marks(stars(star(100, 50), star(110, 50), star(999, 400)), 0.25, false);
    expect(found.map((mark) => mark.r * 0.25)).toEqual([6, 6, 6]);
    expect(found.map((mark) => mark.labelled)).toEqual([true, false, false]);
  });
});

describe("tilt", () => {
  const zones: Zone[] = Array.from({ length: 9 }, (_, n) => ({
    row: Math.floor(n / 3),
    column: n % 3,
    starCount: 9,
    hfrPx: 2,
  }));
  const worse = (place: Schemas["FieldPlaceDto"], level: Schemas["TiltLevelDto"] = "clear") =>
    zones
      .filter((zone) => isWorse(zone, { worse: place, better: "bottom", percent: 20, level }))
      .map(zonePlace);

  it("marks a corner, or both corners of a side", () => {
    expect(worse("topLeft")).toEqual(["topLeft"]);
    expect(worse("top")).toEqual(["topLeft", "topRight"]);
    expect(worse("left")).toEqual(["topLeft", "bottomLeft"]);
    expect(worse("top", "none")).toEqual([]);
    expect(isWorse(zones[0]!, null)).toBe(false);
  });
});
