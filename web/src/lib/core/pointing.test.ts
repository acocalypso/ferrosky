// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { afterEach, describe, expect, it, vi } from "vitest";
import { backDirection, canPoint, followDevice, smoother, type Pointing } from "./pointing";

const PLACE = { latitudeDeg: 48, longitudeDeg: 11, elevationM: 500 };
const at = (azimuthDeg: number, altitudeDeg = 0): Pointing => ({ azimuthDeg, altitudeDeg, accuracyDeg: null, trueNorth: true });

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("backDirection", () => {
  it("turns device angles into a direction", () => {
    expect(backDirection(0, 90, 0).azimuthDeg).toBeCloseTo(0);
    expect(backDirection(0, 90, 0).altitudeDeg).toBeCloseTo(0);
    // The angle of the device counts to the west.
    expect(backDirection(90, 90, 0).azimuthDeg).toBeCloseTo(270);
    // Flat on a table the back looks down; held overhead it looks up.
    expect(backDirection(0, 0, 0).altitudeDeg).toBeCloseTo(-90);
    expect(backDirection(0, 180, 0).altitudeDeg).toBeCloseTo(90);
    expect(backDirection(0, 135, 0).altitudeDeg).toBeCloseTo(45);
  });
});

describe("smoother", () => {
  it("goes through north the short way", () => {
    const smooth = smoother(0.5);
    smooth(at(350));
    const { azimuthDeg } = smooth(at(10));
    expect(Math.min(azimuthDeg, 360 - azimuthDeg)).toBeLessThan(0.01);
  });
  it("starts again on opposite directions", () => {
    const smooth = smoother(0.5);
    smooth(at(0));
    expect(smooth(at(180)).azimuthDeg).toBeCloseTo(180);
  });
});

/** An app with the plugin; `emit` sends an event of it. */
function app(granted: boolean) {
  const listeners = new Map<string, (data: unknown) => void>();
  const plugin = { start: vi.fn(async (_place: unknown) => ({ granted })), stop: vi.fn(async (_none: unknown) => ({})) };
  vi.stubGlobal("Capacitor", {
    isNativePlatform: () => true,
    isPluginAvailable: (name: string) => name === "SkyPointing",
    nativePromise: (_name: string, method: "start" | "stop", options: unknown) => plugin[method](options),
    addListener: (_name: string, event: string, run: (data: unknown) => void) => {
      listeners.set(event, run);
      return { remove: async () => void listeners.delete(event) };
    },
  });
  return { plugin, emit: (event: string, data: unknown) => listeners.get(event)?.(data) };
}

describe("followDevice", () => {
  it("is not offered without sensors", async () => {
    expect(canPoint()).toBe(false);
    const problem = vi.fn();
    followDevice(PLACE, vi.fn(), problem);
    await vi.waitFor(() => expect(problem).toHaveBeenCalledWith("unavailable"));
  });

  it("follows the plugin of the app until it is stopped", async () => {
    const { plugin, emit } = app(true);
    expect(canPoint()).toBe(true);
    const [pointing, problem] = [vi.fn(), vi.fn()];
    const stop = followDevice(PLACE, pointing, problem);
    await vi.waitFor(() => expect(plugin.start).toHaveBeenCalledWith(PLACE));
    emit("pointing", at(120, 30));
    expect(pointing).toHaveBeenCalledWith(at(120, 30));
    stop();
    await vi.waitFor(() => expect(plugin.stop).toHaveBeenCalled());
    emit("pointing", at(121, 30));
    expect(pointing).toHaveBeenCalledTimes(1);
    expect(problem).not.toHaveBeenCalled();
  });

  it("tells when the user refuses and when the sensors stop", async () => {
    app(false);
    const refused = vi.fn();
    followDevice(PLACE, vi.fn(), refused);
    await vi.waitFor(() => expect(refused).toHaveBeenCalledWith("denied"));

    const { plugin, emit } = app(true);
    const stopped = vi.fn();
    followDevice(PLACE, vi.fn(), stopped);
    await vi.waitFor(() => expect(plugin.start).toHaveBeenCalled());
    emit("problem", { reason: "failed" });
    emit("problem", { reason: "failed" });
    expect(stopped).toHaveBeenCalledExactlyOnceWith("failed");
  });

  it("gives up on a device that stays silent", async () => {
    vi.useFakeTimers();
    app(true);
    const problem = vi.fn();
    followDevice(PLACE, vi.fn(), problem);
    await vi.advanceTimersByTimeAsync(3100);
    expect(problem).toHaveBeenCalledWith("unavailable");
  });
});
