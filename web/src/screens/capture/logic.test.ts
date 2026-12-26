// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { describe, expect, it } from "vitest";
import {
  DEFAULTS,
  MAX_COUNT,
  STRETCH,
  captureRequest,
  latest,
  mergeImages,
  parseSettings,
  previewWidth,
  profileDefaults,
  pump,
  rejections,
  remaining,
  stretchQuery,
  type CameraCaps,
  type Summary,
} from "./logic";

const caps = {
  exposureMinS: 0.001,
  exposureMaxS: 600,
  binningModes: [1, 2],
  readoutModes: ["normal"],
  gain: { canSet: true, min: 0, max: 300, default: 100, presets: [] },
  offset: { canSet: false, min: 0, max: 0, default: 0, presets: [] },
} as unknown as CameraCaps;

const deferred = <T>() => {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((done) => (resolve = done));
  return { promise, resolve };
};
const tick = () => new Promise((done) => setTimeout(done, 0));

describe("latest", () => {
  it("never lets a slow older preview replace a newer one", async () => {
    const shown: string[] = [];
    const loader = latest<string>((v) => shown.push(v), () => shown.push("error"));
    const old = deferred<string>();
    const fresh = deferred<string>();
    let oldSignal: AbortSignal | undefined;
    loader.run((signal) => ((oldSignal = signal), old.promise));
    loader.run(() => fresh.promise);
    fresh.resolve("new");
    await tick();
    old.resolve("old");
    await tick();
    expect(shown).toEqual(["new"]);
    expect(oldSignal?.aborted).toBe(true);
  });

  it("drops the answer after cancel", async () => {
    const shown: string[] = [];
    const loader = latest<string>((v) => shown.push(v), () => shown.push("error"));
    loader.run(async () => "late");
    loader.cancel();
    await tick();
    expect(shown).toEqual([]);
  });
});

describe("pump", () => {
  it("loads one frame at a time and skips to the newest", async () => {
    const asked: string[] = [];
    const gates: ((v: string) => void)[] = [];
    const shown: string[] = [];
    const frames = pump<string>(
      (key) => {
        asked.push(key);
        return new Promise((done) => gates.push(done));
      },
      (v) => shown.push(v),
    );
    frames.push("1");
    frames.push("2");
    frames.push("3");
    gates[0]?.("one");
    await tick();
    expect(asked).toEqual(["1", "3"]);
    frames.stop();
    gates[1]?.("three");
    await tick();
    expect(shown).toEqual(["one"]);
  });
});

describe("settings", () => {
  it("falls back field by field", () => {
    expect(parseSettings("not json")).toEqual(DEFAULTS);
    expect(parseSettings('{"exposureS":"9","count":0,"type":"x","gain":12}')).toMatchObject({
      exposureS: 1,
      count: 1,
      type: "light",
      gain: 12,
    });
  });

  it("builds a request the camera can take", () => {
    const request = captureRequest(
      { ...DEFAULTS, exposureS: 5000, binning: 4, gain: 999, offset: 5, filter: "Ha", loop: true },
      {},
      caps,
      [],
    );
    expect(request).toMatchObject({
      exposureS: 600,
      binning: null,
      gain: null,
      offset: null,
      filter: null,
      count: MAX_COUNT,
      targetName: null,
    });
  });

  it("takes the profile's values where nothing was entered", () => {
    const defaults = profileDefaults({ camera: { gain: 120, binning: 2 } });
    expect(captureRequest(DEFAULTS, defaults, caps, [])).toMatchObject({ gain: 120, binning: 2 });
    expect(captureRequest({ ...DEFAULTS, gain: 7 }, defaults, caps, []).gain).toBe(7);
  });
});

describe("conversions", () => {
  it("asks for a preview that fits the screen", () => {
    expect(previewWidth(344, 3, 6248)).toBe(1280);
    expect(previewWidth(344, 1, 320)).toBe(320);
    expect(previewWidth(0, 1, 6248)).toBe(256);
  });

  it("sends stretch parameters only when changed", () => {
    expect(stretchQuery(512, STRETCH)).toBe("width=512&stretch=auto");
    expect(stretchQuery(512, { ...STRETCH, targetMedian: 0.3, linked: false })).toBe(
      "width=512&stretch=auto&targetMedian=0.3&linked=false",
    );
    expect(stretchQuery(512, { ...STRETCH, mode: "none", targetMedian: 0.3 })).toBe(
      "width=512&stretch=none",
    );
  });

  it("merges pages", () => {
    const image = (id: string) => ({ id }) as Summary;
    const merged = mergeImages([image("c"), image("b")], [image("b"), image("a")], new Set(["c"]));
    expect(merged.map((i) => i.id)).toEqual(["b", "a"]);
  });

  it("counts down without trusting the clocks", () => {
    const exposure = {
      startedAt: "2026-01-01T00:00:00Z",
      endsAt: "2026-01-01T00:00:10Z",
      durationS: 10,
    };
    const start = Date.parse(exposure.startedAt);
    expect(remaining(exposure, start + 4000)).toBe(6);
    expect(remaining(exposure, start - 60_000)).toBe(10);
    expect(remaining(exposure, start + 60_000)).toBe(0);
    expect(remaining(null, start)).toBeNull();
  });
});

describe("live stack rejections", () => {
  it("adds up the reasons this client does not know", () => {
    expect(rejections()).toEqual([]);
    expect(rejections({ hfr: 2, new: 1, newer: 3 })).toEqual([["hfr", 2], ["other", 4]]);
  });
});
