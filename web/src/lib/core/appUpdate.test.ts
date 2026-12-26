// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
import { afterEach, describe, expect, it, vi } from "vitest";
import { compareVersions, install, newest, type Release } from "./appUpdate";

const digest = `sha256:${"a".repeat(64)}`;
const release = (name: string, more: Partial<Release> = {}, asset: object = {}): Release => ({
  draft: false,
  prerelease: false,
  published_at: "2027-01-02T00:00:00Z",
  body: "",
  assets: [{ name, size: 5, digest, browser_download_url: `https://example.org/${name}`, ...asset }],
  ...more,
});

it("compares versions as numbers", () => {
  expect(compareVersions("0.10.0", "0.9.9")).toBeGreaterThan(0);
  expect(compareVersions("1.0.0", "1.0.0")).toBe(0);
  expect(compareVersions("0.2.9", "0.2.10")).toBeLessThan(0);
});

describe("newest", () => {
  it("picks the highest version of the channel and reads the shell", () => {
    const all = [
      release("ferrosky-app-0.3.1-shell1.zip"),
      release("ferrosky-app-0.4.0-shell2.zip", { prerelease: true }),
      release("ferrosky-app-0.9.0-shell1.zip", { draft: true }),
    ];
    expect(newest(all, "stable")?.version).toBe("0.3.1");
    expect(newest(all, "test")).toMatchObject({ version: "0.4.0", shell: 2, sha256: "a".repeat(64) });
  });

  it("takes no file without a checksum and no other package", () => {
    expect(newest([release("ferrosky-app-0.4.0-shell1.zip", {}, { digest: null })], "test")).toBeNull();
    expect(newest([release("ferrosky_0.4.0_amd64.deb")], "test")).toBeNull();
  });
});

describe("install", () => {
  afterEach(() => vi.unstubAllGlobals());

  function shell(download: () => Promise<unknown>) {
    const calls: unknown[][] = [];
    const remove = vi.fn(async () => {});
    vi.stubGlobal("Capacitor", {
      nativePromise: (...call: unknown[]) => {
        calls.push(call);
        return call[1] === "download" ? download() : Promise.resolve();
      },
      addListener: (_plugin: string, _event: string, callback: (data: object) => void) => {
        callback({ type: "download", data: { percent: 50 } });
        callback({ type: "noNeedUpdate", data: {} });
        return { remove };
      },
    });
    return { calls, remove };
  }
  const update = newest([release("ferrosky-app-0.4.0-shell1.zip")], "test")!;

  it("hands the checksum to the updater and starts what it stored", async () => {
    const { calls, remove } = shell(async () => ({ id: "x1" }));
    const progress = vi.fn();
    await install(update, progress);
    expect(calls).toEqual([
      ["CapacitorUpdater", "download", { url: update.url, version: "0.4.0", checksum: "a".repeat(64) }],
      ["CapacitorUpdater", "set", { id: "x1" }],
    ]);
    expect(progress.mock.calls).toEqual([[0.5]]);
    expect(remove).toHaveBeenCalled();
  });

  it("starts nothing when the download fails", async () => {
    const { calls, remove } = shell(() => Promise.reject(new Error("checksum")));
    await expect(install(update, () => {})).rejects.toThrow("checksum");
    expect(calls).toHaveLength(1);
    expect(remove).toHaveBeenCalled();
  });
});
