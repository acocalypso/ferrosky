// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

import { describe, expect, it } from "vitest";
import de from "../../locales/de/profile.json";
import en from "../../locales/en/profile.json";
import { blocks, devices, difference, exampleName, nest, pages, parseHorizon, rows, shown, visible, type CameraCaps } from "./sheets";

const range = (canSet: boolean) => ({ canSet, min: 0, max: 100, default: 0, presets: [] });
const caps = (cooler: boolean, modes: string[]) =>
  ({ gain: range(true), offset: range(false), canSetTemperature: cooler, readoutModes: modes }) as unknown as CameraCaps;

describe("settings sheets", () => {
  it("name every row, section, choice and block in both languages", () => {
    const all = [...Object.values(devices), ...Object.values(pages)];
    const sections = all.flatMap((page) => [...page.main, ...page.more]);
    const keys = [
      ...all.map((page) => page.name),
      ...sections.flatMap((section) => section.title ?? []),
      ...Object.values(rows).flatMap((row) => [row.name, row.help, row.unitText, ...(row.choices ?? []).map((c) => c.name)]),
      ...blocks.map((block) => block.name),
    ].filter((key) => key !== undefined);
    for (const key of keys) {
      expect(en, key).toHaveProperty([key]);
      expect(de, key).toHaveProperty([key]);
    }
    for (const pointer of sections.flatMap((section) => section.rows)) expect(rows, pointer).toHaveProperty([pointer]);
  });

  it("hide what has no effect", () => {
    const settings = { imaging: { fileFormat: "fits" }, dome: null };
    expect(shown("/imaging/fits/compression", settings)).toBe(true);
    expect(shown("/imaging/xisf/compression", settings)).toBe(false);
    expect(shown("/dome/mountUpMm", settings)).toBe(false);
    expect(shown("/dome/mountUpMm", { dome: { radiusMm: 1000 } })).toBe(true);
  });

  it("follow the connected camera", () => {
    const uncooled = visible(devices.camera.main, {}, caps(false, ["Normal"])).flatMap((s) => s.rows);
    expect(uncooled).toEqual(["/camera/gain", "/camera/binning"]);
    expect(shown("/camera/readoutMode", {}, caps(true, ["Normal", "Low noise"]))).toBe(true);
    expect(shown("/camera/readoutMode", {})).toBe(false);
    expect(shown("/camera/coolingTargetC", {})).toBe(true);
  });

  it("make narrow merge patches", () => {
    expect(difference({ mode: "overshoot", steps: 9 }, { mode: "disabled" })).toEqual({ mode: "disabled", steps: null });
    expect(difference([1], [1])).toBeUndefined();
    expect(difference(null, 5)).toBe(5);
    expect(nest("/camera/gain", null)).toEqual({ camera: { gain: null } });
  });

  it("read horizons and show file names", () => {
    expect(parseHorizon("0 10\n\n90 25,5\n")).toEqual([
      { azimuthDeg: 0, altitudeDeg: 10 },
      { azimuthDeg: 90, altitudeDeg: 25.5 },
    ]);
    expect(parseHorizon("0 10\n5")).toBe(2);
    expect(parseHorizon("# my garden\n0 13\n360 13")).toHaveLength(2);
    expect(parseHorizon("0 13\n361 13")).toBe(2);
    expect(parseHorizon("0 13\n90 x")).toBe(2);
    expect(exampleName("{date12}/{type}/{target}_{exposureS}s_{frame:04}", "/x/dark", "xisf")).toBe(
      "2026-12-22/DARK/M31_180.00s_0042.xisf",
    );
  });
});
